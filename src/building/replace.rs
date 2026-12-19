//! Replace stock assets by rewriting stock templates into a new resource folder:
//! `resource.toml` and `stream/<template file name>` per manifest row.
//!
//! Each tab-separated manifest row names a template (`.zdr`), a source YDR, `-` to keep the
//! template's textures, and a shader mapping such as `spec=0,emissive=2`. Paths resolve
//! relative to the manifest; empty lines and `#` comments are ignored. Every row is built and
//! verified before the folder exists, and verified again after reading it back.
use super::legacy::{SourceLods, read_lods};
use super::resource_folder::{entries, read_manifest, reserved, resource_toml};
use super::{Result, YDR_VERSION, load, read_input, valid_name};
use crate::codec::joaat::joaat_lower;
use crate::model::{
    drawable::DrawableMeshInput,
    splice::{SpliceCheck, splice, verify},
    template::Template,
};
use crate::rsc::header::{ResourceKind, Rsc8Container};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// One manifest row.
struct Row {
    line: usize,
    template: PathBuf,
    kind: ResourceKind,
    /// The template's file name, which the output keeps.
    output: String,
    source: PathBuf,
    mapping: ShaderMapping,
}

/// A row's shader mapping: lowercase source shader names to template shader indices.
struct ShaderMapping(Vec<(String, u16)>);

impl ShaderMapping {
    /// The template shader index the source shader named by `hash` maps to.
    fn index(&self, hash: u32) -> Option<u16> {
        self.0
            .iter()
            .find(|(name, _)| joaat_lower(name) == hash)
            .map(|&(_, index)| index)
    }

    /// The first mapped name whose hash is not in `hashes`.
    fn first_outside(&self, hashes: &BTreeSet<u32>) -> Option<&str> {
        self.0
            .iter()
            .map(|(name, _)| name.as_str())
            .find(|name| !hashes.contains(&joaat_lower(name)))
    }
}

fn parse_mapping(text: &str) -> Result<ShaderMapping> {
    let mut mapping: Vec<(String, u16)> = Vec::new();
    for pair in text.split(',') {
        let (name, index) = pair
            .split_once('=')
            .filter(|(n, _)| !n.trim().is_empty())
            .ok_or_else(|| format!("expected a shader mapping such as spec=0, got {pair:?}"))?;
        let name = name.trim().to_ascii_lowercase();
        let index = index
            .trim()
            .parse()
            .map_err(|_| format!("invalid template shader index in {pair:?}"))?;
        if mapping.iter().any(|(n, _)| *n == name) {
            return Err(format!("source shader {name} is mapped twice").into());
        }
        mapping.push((name, index));
    }
    Ok(ShaderMapping(mapping))
}

fn parse_row(line: usize, text: &str, base: &Path) -> Result<Row> {
    let [template, source, textures, mapping] = text.split('\t').collect::<Vec<_>>()[..] else {
        return Err(
            "expected 4 tab-separated columns: template, source YDR, source YTD or -, \
                    shader mapping"
                .into(),
        );
    };
    if textures != "-" {
        return Err("texture rebinding from a YTD is not supported yet; use -".into());
    }
    let output = Path::new(template)
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("the template path has no file name")?
        .to_owned();
    let (stem, extension) = output
        .rsplit_once('.')
        .ok_or("the template has no extension")?;
    let kind = match extension {
        "zdr" => ResourceKind::Drawable,
        "zft" => ResourceKind::Fragment,
        _ => return Err("a template is a .zdr or .zft file".into()),
    };
    if !valid_name(stem) {
        return Err(format!("template name {stem} is not a lowercase asset name").into());
    }
    Ok(Row {
        line,
        template: base.join(template),
        kind,
        output,
        source: base.join(source),
        mapping: parse_mapping(mapping)?,
    })
}

fn parse_manifest(text: &str, base: &Path) -> Result<Vec<Row>> {
    let mut rows: Vec<Row> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let row = parse_row(i + 1, line, base).map_err(|e| format!("line {}: {e}", i + 1))?;
        if rows.iter().any(|r| r.output == row.output) {
            return Err(format!("line {}: duplicate output name {}", i + 1, row.output).into());
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err("the manifest names no assets".into());
    }
    Ok(rows)
}

/// One verified replacement in memory.
struct Replaced {
    output: String,
    template: Template,
    lods: Vec<Vec<DrawableMeshInput>>,
    bytes: Vec<u8>,
    check: SpliceCheck,
}

/// Point each source mesh at its mapped template shader.
fn map_shaders(row: &Row, source: SourceLods) -> Result<Vec<Vec<DrawableMeshInput>>> {
    let SourceLods {
        materials,
        mut lods,
    } = source;
    if lods.iter().all(Vec::is_empty) {
        return Err("the source has no geometry".into());
    }
    let shaders: BTreeSet<u32> = materials.iter().map(|m| m.name_hash).collect();
    if let Some(name) = row.mapping.first_outside(&shaders) {
        return Err(format!("mapped source shader {name} is not a shader of the source").into());
    }
    // Only shaders the source's geometry uses need a mapping.
    let used: BTreeSet<u16> = lods.iter().flatten().map(|m| m.shader_index).collect();
    let mut targets = BTreeMap::new();
    for &i in &used {
        let hash = materials[usize::from(i)].name_hash;
        let index = row
            .mapping
            .index(hash)
            .ok_or_else(|| format!("source shader {i} (name hash {hash:#010x}) has no mapping"))?;
        targets.insert(i, index);
    }
    let used: BTreeSet<u32> = used
        .iter()
        .map(|&i| materials[usize::from(i)].name_hash)
        .collect();
    if let Some(name) = row.mapping.first_outside(&used) {
        return Err(format!("mapped source shader {name} is used by no geometry").into());
    }
    for mesh in lods.iter_mut().flatten() {
        mesh.shader_index = targets[&mesh.shader_index];
    }
    Ok(lods)
}

fn build(row: &Row) -> Result<Replaced> {
    let template = Template::read(&read_input(&row.template)?, row.kind)?;
    let lods = map_shaders(row, read_lods(&load(&row.source, YDR_VERSION)?)?)?;
    let output = splice(&template, &lods)?;
    let check = verify(&template, &output, &lods)?;
    Ok(Replaced {
        output: row.output.clone(),
        bytes: output.to_rsc8_bytes_uncompressed()?,
        template,
        lods,
        check,
    })
}

impl Replaced {
    fn verify(&self, bytes: &[u8]) -> Result<()> {
        if bytes != self.bytes {
            return Err(
                format!("{} readback differs from the verified output", self.output).into(),
            );
        }
        verify(
            &self.template,
            &Rsc8Container::from_rsc8_bytes(bytes)?,
            &self.lods,
        )?;
        Ok(())
    }

    fn report(&self) -> String {
        let check = &self.check;
        let lods: Vec<String> = check
            .lods
            .iter()
            .map(|c| {
                format!(
                    "lod{level}_vertices={} lod{level}_triangles={}",
                    c.vertices,
                    c.triangles,
                    level = c.level
                )
            })
            .collect();
        let template = self.template.drawable.bounds;
        format!(
            "{} lods={} {} max_position_error={} max_uv_error={} source_bounds={:?}..{:?} template_bounds={:?}..{:?}",
            self.output,
            check.lods.len(),
            lods.join(" "),
            check.position_error,
            check.uv_error,
            check.bounds.min,
            check.bounds.max,
            template.min,
            template.max,
        )
    }
}

fn write_resource(
    out: &Path,
    name: &str,
    text: &str,
    assets: &[String],
    replaced: &[Replaced],
) -> Result<()> {
    let stream = out.join("stream");
    fs::create_dir(&stream)?;
    for r in replaced {
        fs::File::create_new(stream.join(&r.output))?.write_all(&r.bytes)?;
    }
    fs::File::create_new(out.join("resource.toml"))?.write_all(text.as_bytes())?;
    // Readback: the manifest, the exact folder contents, then every file through the verifier.
    let back = fs::read_to_string(out.join("resource.toml"))?;
    if back != text || read_manifest(&back)? != (name.to_owned(), assets.to_vec()) {
        return Err("resource.toml readback mismatch".into());
    }
    let listed: BTreeSet<String> = replaced.iter().map(|r| r.output.clone()).collect();
    if entries(&stream)? != listed
        || entries(out)? != BTreeSet::from(["resource.toml".into(), "stream".into()])
    {
        return Err("resource folder holds unexpected files".into());
    }
    for r in replaced {
        r.verify(&fs::read(stream.join(&r.output))?)?;
    }
    Ok(())
}

/// Replace the stock assets `manifest` names in a new resource folder `out` named `name`.
pub fn replace(name: &str, manifest: &Path, out: &Path) -> Result<String> {
    if !valid_name(name) || reserved(name) {
        return Err(format!("{name} is not a usable resource name").into());
    }
    if out.try_exists()? {
        return Err("choose a new resource directory".into());
    }
    let base = manifest.parent().unwrap_or(Path::new(""));
    let rows = parse_manifest(&fs::read_to_string(manifest)?, base)?;
    let replaced = rows
        .iter()
        .map(|row| build(row).map_err(|e| format!("line {}: {e}", row.line).into()))
        .collect::<Result<Vec<_>>>()?;
    let assets: Vec<String> = replaced
        .iter()
        .map(|r| format!("stream/{}", r.output))
        .collect();
    let text = resource_toml(
        name,
        "# Generated by americasm-assetconv replace from stock templates.\n\
         # Each stream asset replaces the stock asset of the same name.\n",
        "Stock assets replaced from templates offline",
        &assets,
    );
    if read_manifest(&text)? != (name.to_owned(), assets.clone()) {
        return Err("generated resource.toml does not read back".into());
    }
    fs::create_dir(out)?;
    if let Err(e) = write_resource(out, name, &text, &assets, &replaced) {
        // The directory is ours: it did not exist before this run.
        let _ = fs::remove_dir_all(out);
        return Err(e);
    }
    let mut report: Vec<String> = replaced.iter().map(Replaced::report).collect();
    report.push(format!("resource={name} stream_assets={}", assets.len()));
    Ok(report.join("\n"))
}
