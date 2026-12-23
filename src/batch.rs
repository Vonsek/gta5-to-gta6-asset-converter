//! 1-command batch GTA V (`.yft` / `.ydr` / `.ytd` / `.ymap` / `.ytyp` / `.ybn` / `.dds`)
//! -> RAGE9 asset conversion, 4-LOD mip validation & generation, and collision verification.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Error, Result};
use std::path::{Path, PathBuf};

use crate::bounds;
use crate::meta;
use crate::rsc7;
use crate::texture::{
    DxgiFormat, TtpfPoolBuilder, TtpfWriteOptions, custom_texture_key, ensure_lod_mips,
    parse_dds_texture, validate_lod_mips,
};
use crate::textures;

/// Options controlling batch GTA V -> RAGE9 conversion.
#[derive(Clone, Debug)]
pub struct BatchOptions {
    /// Pack/pool name used for emitted RAGE9 `.ttpf` and manifest files.
    pub pack_name: String,
    /// When true, fail if any texture has fewer than 4 LOD mips instead of auto-repairing.
    pub strict_mips: bool,
    /// When true, verify `.ybn` and embedded `.ydr` collision bounds and fail on invalid bounds.
    pub verify_collision: bool,
}

impl Default for BatchOptions {
    fn default() -> Self {
        Self {
            pack_name: "batch_pack".to_owned(),
            strict_mips: false,
            verify_collision: true,
        }
    }
}

/// Summary report emitted by [`batch_convert`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BatchReport {
    pub pack_name: String,
    pub yft_count: usize,
    pub ydr_count: usize,
    pub ytd_count: usize,
    pub ymap_count: usize,
    pub ytyp_count: usize,
    pub ybn_count: usize,
    pub dds_count: usize,
    pub textures_validated: usize,
    pub textures_lod_repaired: usize,
    pub textures_failed_lod: usize,
    pub collisions_verified: usize,
    pub collisions_failed: usize,
    pub placements_verified: usize,
    pub archetypes_verified: usize,
    pub ttpf_written: bool,
    pub warnings: Vec<String>,
}

impl std::fmt::Display for BatchReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "pack={} yft={} ydr={} ytd={} ymap={} ytyp={} ybn={} dds={} textures_ok={} lod_repaired={} lod_failed={} collisions_ok={} collisions_failed={} placements={} archetypes={} ttpf={}",
            self.pack_name,
            self.yft_count,
            self.ydr_count,
            self.ytd_count,
            self.ymap_count,
            self.ytyp_count,
            self.ybn_count,
            self.dds_count,
            self.textures_validated,
            self.textures_lod_repaired,
            self.textures_failed_lod,
            self.collisions_verified,
            self.collisions_failed,
            self.placements_verified,
            self.archetypes_verified,
            self.ttpf_written,
        )
    }
}

/// Maximum recursive directory depth scanned by [`batch_convert`].
const MAX_BATCH_SCAN_DEPTH: usize = 32;

/// Validates `pack_name` against `^[A-Za-z0-9_-]{1,64}$` to block path traversal.
fn validate_pack_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(Error::other(format!(
            "invalid pack_name '{name}': must match ^[A-Za-z0-9_-]{{1,64}}$"
        )));
    }
    Ok(())
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Runs 1-command batch GTA V -> RAGE9 conversion on `input_dir` into `output_dir`.
pub fn batch_convert(
    input_dir: &Path,
    output_dir: &Path,
    options: &BatchOptions,
) -> Result<BatchReport> {
    validate_pack_name(&options.pack_name)?;
    if !input_dir.is_dir() {
        return Err(Error::other(format!(
            "batch input directory does not exist: {}",
            input_dir.display()
        )));
    }
    fs::create_dir_all(output_dir)?;

    let mut files = Vec::new();
    collect_files_sorted(input_dir, 0, &mut files)?;

    let mut report = BatchReport {
        pack_name: options.pack_name.clone(),
        ..BatchReport::default()
    };
    let mut pool_builder = TtpfPoolBuilder::new();
    let mut has_pool_textures = false;
    let mut ydr_by_stem: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut ytd_by_stem: BTreeMap<String, PathBuf> = BTreeMap::new();

    for path in &files {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext_lc = ext.to_ascii_lowercase();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("asset")
            .to_ascii_lowercase();

        match ext_lc.as_str() {
            "dds" => {
                report.dds_count += 1;
                let bytes = fs::read(path)?;
                let parsed = parse_dds_texture(&bytes)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                let check = validate_lod_mips(
                    parsed.width,
                    parsed.height,
                    parsed.format,
                    parsed.mips.len() as u32,
                );
                if !check.passed && options.strict_mips {
                    report.textures_failed_lod += 1;
                    return Err(Error::other(format!(
                        "4-LOD mip check failed for {}: has {} mips, requires {} ({}x{})",
                        path.display(),
                        check.original_mips,
                        check.required_mips,
                        check.width,
                        check.height
                    )));
                }
                let key = custom_texture_key(&options.pack_name, &stem);
                let (mips, validation) =
                    ensure_lod_mips(parsed.width, parsed.height, parsed.format, parsed.mips)
                        .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                if validation.repaired {
                    report.textures_lod_repaired += 1;
                }
                report.textures_validated += 1;
                pool_builder
                    .add_texture(crate::texture::TextureInput {
                        key,
                        width: parsed.width,
                        height: parsed.height,
                        format: parsed.format,
                        tile_mode: None,
                        mips,
                    })
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                has_pool_textures = true;
            }
            "ytd" => {
                report.ytd_count += 1;
                ytd_by_stem.insert(stem.clone(), path.clone());
                let bytes = fs::read(path)?;
                let rsc = rsc7::decode(&bytes, 13)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                let dicts = textures::inspect(&rsc, "ytd")
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                for tex in &dicts.textures {
                    let fmt = legacy_format_to_dxgi(tex.format);
                    let check = validate_lod_mips(
                        tex.width as u32,
                        tex.height as u32,
                        fmt,
                        u32::from(tex.levels),
                    );
                    if !check.passed {
                        report.textures_failed_lod += 1;
                        if options.strict_mips {
                            return Err(Error::other(format!(
                                "4-LOD mip check failed in {}: {}x{} has {} mips (requires {})",
                                path.display(),
                                tex.width,
                                tex.height,
                                tex.levels,
                                check.required_mips
                            )));
                        }
                        report.warnings.push(format!(
                            "{}: texture {}x{} has {} mips (< {} required for 4 LODs); not repaired in-place — re-export .ytd with >= {} mips",
                            path.display(),
                            tex.width,
                            tex.height,
                            tex.levels,
                            check.required_mips,
                            check.required_mips
                        ));
                    } else {
                        report.textures_validated += 1;
                    }
                }
            }
            "ydr" => {
                report.ydr_count += 1;
                ydr_by_stem.insert(stem.clone(), path.clone());
                let bytes = fs::read(path)?;
                let rsc = rsc7::decode(&bytes, 165)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                if let Ok(dicts) = textures::inspect(&rsc, "ydr") {
                    for tex in &dicts.textures {
                        let fmt = legacy_format_to_dxgi(tex.format);
                        let check = validate_lod_mips(
                            tex.width as u32,
                            tex.height as u32,
                            fmt,
                            u32::from(tex.levels),
                        );
                        if !check.passed {
                            report.textures_failed_lod += 1;
                        } else {
                            report.textures_validated += 1;
                        }
                    }
                }
                if options.verify_collision {
                    let embedded = bounds::drawable(&rsc)
                        .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                    if let Some(info) = embedded {
                        if info.status() == "ok" {
                            report.collisions_verified += 1;
                        } else {
                            report.collisions_failed += 1;
                            return Err(Error::other(format!(
                                "collision verification failed for {}: {}",
                                path.display(),
                                info.status()
                            )));
                        }
                    }
                }
            }
            "yft" => {
                report.yft_count += 1;
                let bytes = fs::read(path)?;
                let rsc = rsc7::decode(&bytes, 162)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                let dicts = textures::inspect(&rsc, "yft")
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                for tex in &dicts.textures {
                    let fmt = legacy_format_to_dxgi(tex.format);
                    let check = validate_lod_mips(
                        tex.width as u32,
                        tex.height as u32,
                        fmt,
                        u32::from(tex.levels),
                    );
                    if !check.passed {
                        report.textures_failed_lod += 1;
                        if options.strict_mips {
                            return Err(Error::other(format!(
                                "4-LOD mip check failed in {}: {}x{} has {} mips (requires {})",
                                path.display(),
                                tex.width,
                                tex.height,
                                tex.levels,
                                check.required_mips
                            )));
                        }
                        report.warnings.push(format!(
                            "{}: texture {}x{} has {} mips (< {} required for 4 LODs); re-export .yft with >= {} mips",
                            path.display(),
                            tex.width,
                            tex.height,
                            tex.levels,
                            check.required_mips,
                            check.required_mips
                        ));
                    } else {
                        report.textures_validated += 1;
                    }
                }
            }
            "ymap" => {
                report.ymap_count += 1;
                let bytes = fs::read(path)?;
                let rsc = rsc7::decode(&bytes, 2)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                let parsed = meta::parse(&rsc, false)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                report.placements_verified += parsed.entities.len();
            }
            "ytyp" => {
                report.ytyp_count += 1;
                let bytes = fs::read(path)?;
                let rsc = rsc7::decode(&bytes, 2)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                let parsed = meta::parse(&rsc, true)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                report.archetypes_verified += parsed.definitions.len();
            }
            "ybn" => {
                report.ybn_count += 1;
                if options.verify_collision {
                    let bytes = fs::read(path)?;
                    let rsc = rsc7::decode(&bytes, 43)
                        .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                    let info = bounds::ybn(&rsc)
                        .map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
                    if info.status() == "ok" {
                        report.collisions_verified += 1;
                    } else {
                        report.collisions_failed += 1;
                        return Err(Error::other(format!(
                            "collision verification failed for {}: {}",
                            path.display(),
                            info.status()
                        )));
                    }
                }
            }
            _ => {}
        }
    }

    // Convert matched YDR + YTD pairs into RAGE9 bundles under output_dir/<stem>/.
    for (stem, ydr_path) in &ydr_by_stem {
        if let Some(ytd_path) = ytd_by_stem.get(stem) {
            let sub_out = output_dir.join(stem);
            if let Err(err) =
                crate::building::convert_with_parents(stem, ydr_path, ytd_path, &sub_out, &[])
            {
                report
                    .warnings
                    .push(format!("building convert '{stem}' skipped: {err}"));
            }
        }
    }

    // Write RAGE9 .ttpf texture pool if any DDS textures were processed.
    if has_pool_textures {
        let ttpf_bytes = pool_builder
            .build(TtpfWriteOptions::default())
            .map_err(|e| Error::other(format!("ttpf build failed: {e}")))?;
        let ttpf_path = output_dir.join(format!("{}.ttpf", options.pack_name));
        fs::write(&ttpf_path, ttpf_bytes)?;
        report.ttpf_written = true;
    }

    // Emit machine-readable batch_report.json with proper JSON string escaping.
    let warnings_json: Vec<String> = report
        .warnings
        .iter()
        .map(|w| format!("\"{}\"", escape_json_str(w)))
        .collect();
    let report_json = format!(
        "{{\n  \"pack_name\": \"{}\",\n  \"yft_count\": {},\n  \"ydr_count\": {},\n  \"ytd_count\": {},\n  \"ymap_count\": {},\n  \"ytyp_count\": {},\n  \"ybn_count\": {},\n  \"dds_count\": {},\n  \"textures_validated\": {},\n  \"textures_lod_repaired\": {},\n  \"textures_failed_lod\": {},\n  \"collisions_verified\": {},\n  \"collisions_failed\": {},\n  \"placements_verified\": {},\n  \"archetypes_verified\": {},\n  \"ttpf_written\": {},\n  \"warnings\": [{}]\n}}\n",
        escape_json_str(&report.pack_name),
        report.yft_count,
        report.ydr_count,
        report.ytd_count,
        report.ymap_count,
        report.ytyp_count,
        report.ybn_count,
        report.dds_count,
        report.textures_validated,
        report.textures_lod_repaired,
        report.textures_failed_lod,
        report.collisions_verified,
        report.collisions_failed,
        report.placements_verified,
        report.archetypes_verified,
        report.ttpf_written,
        warnings_json.join(", "),
    );
    fs::write(output_dir.join("batch_report.json"), report_json)?;

    Ok(report)
}

fn collect_files_sorted(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<()> {
    if depth >= MAX_BATCH_SCAN_DEPTH {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|de| de.path()))
        .collect();
    entries.sort();
    for path in entries {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files_sorted(&path, depth + 1, out)?;
        } else if meta.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn legacy_format_to_dxgi(format: u32) -> DxgiFormat {
    match format {
        0x3154_5844 => DxgiFormat::Bc1Unorm,
        0x3554_5844 | 0x3354_5844 => DxgiFormat::Bc3Unorm,
        0x3149_5441 => DxgiFormat::Bc4Unorm,
        0x3249_5441 => DxgiFormat::Bc5Unorm,
        0x2037_4342 | 0x0037_4342 | 98 => DxgiFormat::Bc7Unorm,
        _ => DxgiFormat::R8G8B8A8Unorm,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texture::{TtpfPool, write_dds_texture};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("am50_batch_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn batch_repairs_1_mip_ped_face_dds_into_4_lod_ttpf_pool() {
        let input = tmp_dir("in");
        let output = tmp_dir("out");

        // Create a 1-mip 64x64 BC1 ped face DDS
        let mip0 = vec![0x7Eu8; DxgiFormat::Bc1Unorm.mip_linear_bytes(64, 64).unwrap()];
        let dds = write_dds_texture(64, 64, DxgiFormat::Bc1Unorm, &[mip0]).unwrap();
        fs::write(input.join("head_diff_000_a_whi.dds"), &dds).unwrap();

        let opts = BatchOptions {
            pack_name: "ped_faces".to_owned(),
            strict_mips: false,
            verify_collision: true,
        };
        let report = batch_convert(&input, &output, &opts).unwrap();
        assert_eq!(report.dds_count, 1);
        assert_eq!(report.textures_validated, 1);
        assert_eq!(report.textures_lod_repaired, 1);
        assert!(report.ttpf_written);

        // Verify the emitted .ttpf pool actually contains 4 LOD mips!
        let ttpf_bytes = fs::read(output.join("ped_faces.ttpf")).unwrap();
        let pool = TtpfPool::parse(ttpf_bytes).unwrap();
        let decoded = pool.decode_texture(0).unwrap();
        assert_eq!(decoded.mips.len(), 4);

        // Strict mode must reject the same 1-mip DDS.
        let strict_opts = BatchOptions {
            pack_name: "ped_faces_strict".to_owned(),
            strict_mips: true,
            verify_collision: true,
        };
        assert!(batch_convert(&input, &output.join("strict"), &strict_opts).is_err());

        let _ = fs::remove_dir_all(&input);
        let _ = fs::remove_dir_all(&output);
    }

    #[test]
    fn high_14_rejects_pack_name_traversal_accepts_full_dds_chain_and_escapes_json() {
        let input = tmp_dir("in_sec");
        let output = tmp_dir("out_sec");

        for bad_name in ["../evil", "a/b", "a\\b", "", "bad name", "bad\"quote"] {
            let opts = BatchOptions {
                pack_name: bad_name.to_owned(),
                strict_mips: false,
                verify_collision: true,
            };
            assert!(
                batch_convert(&input, &output, &opts).is_err(),
                "must reject traversal/invalid pack_name '{bad_name}'"
            );
        }

        // Valid full-chain 64x64 BC1 DDS (7 mips down to 1x1) must pass even under --strict-mips!
        let full_mips: Vec<Vec<u8>> = (0..7u32)
            .map(|lvl| {
                let w = (64u32 >> lvl).max(1);
                let h = (64u32 >> lvl).max(1);
                vec![0x42u8; DxgiFormat::Bc1Unorm.mip_linear_bytes(w, h).unwrap()]
            })
            .collect();
        let dds = write_dds_texture(64, 64, DxgiFormat::Bc1Unorm, &full_mips).unwrap();
        fs::write(input.join("full_chain.dds"), &dds).unwrap();

        let strict_opts = BatchOptions {
            pack_name: "full_chain_pack".to_owned(),
            strict_mips: true,
            verify_collision: true,
        };
        let report = batch_convert(&input, &output, &strict_opts).unwrap();
        assert_eq!(report.textures_validated, 1);
        assert_eq!(report.textures_lod_repaired, 0);
        assert_eq!(report.textures_failed_lod, 0);
        assert!(report.ttpf_written);

        // JSON escaping properly escapes backslashes, quotes, and control chars.
        assert_eq!(
            escape_json_str("C:\\dir\\\"q\"\n\x01"),
            "C:\\\\dir\\\\\\\"q\\\"\\n\\u0001"
        );

        let _ = fs::remove_dir_all(&input);
        let _ = fs::remove_dir_all(&output);
    }
}
