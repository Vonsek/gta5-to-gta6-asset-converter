//! Replace stock assets by rewriting stock templates into a new resource folder:
//! `resource.toml`, `stream/<template file name>` per manifest row, and `stream/NAME.ttpf`
//! holding every bound source texture once.
//!
//! Each tab-separated manifest row names a template (`.zdr` or `.zft`), a source YDR, a source
//! YTD (or `-` to keep the template's textures), and a shader mapping such as
//! `spec=0,emissive=2`.
//! With a YTD, each mapped template shader's diffuse slot is bound to its source shader's
//! diffuse texture, keyed from the resource name and the texture name, and its other texture
//! slots to the no-texture key. Paths resolve relative to the manifest; empty lines and `#`
//! comments are ignored. Every row is built and verified before the folder exists, and
//! verified again after reading it back.
use super::legacy::{SourceLods, load_images, read_lods};
use super::resource_folder::{entries, read_manifest, reserved, resource_toml};
use super::{Result, YDR_VERSION, YTD_VERSION, load, pool, read_input, valid_name, verify_pool};
use crate::codec::joaat::joaat_lower;
use crate::model::{
    drawable::DrawableMeshInput,
    splice::{SpliceCheck, TextureRebinds, splice, verify},
    template::Template,
};
use crate::rsc::header::{ResourceKind, Rsc8Container};
use crate::texture::{TextureInput, TtpfPool};
use crate::textures;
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
    /// The source YTD, or `None` to keep the template's textures.
    textures: Option<PathBuf>,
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
    // The output keeps the name, and Windows reads con.zdr as the device con.
    if reserved(stem) {
        return Err(format!("template name {stem} is a Windows device name").into());
    }
    Ok(Row {
        line,
        template: base.join(template),
        kind,
        output,
        source: base.join(source),
        textures: (textures != "-").then(|| base.join(textures)),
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
    rebinds: TextureRebinds,
    /// The source textures `rebinds` binds, by name.
    textures: BTreeMap<String, TextureInput>,
    bytes: Vec<u8>,
    check: SpliceCheck,
}

/// The source meshes on their mapped template shaders, and per template shader the diffuse
/// textures of the source shaders mapped to it.
struct Mapped {
    lods: Vec<Vec<DrawableMeshInput>>,
    diffuse: BTreeMap<u16, BTreeSet<String>>,
}

/// Point each source mesh at its mapped template shader.
fn map_shaders(row: &Row, source: SourceLods) -> Result<Mapped> {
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
    let mut diffuse: BTreeMap<u16, BTreeSet<String>> = BTreeMap::new();
    for (&source, &target) in &targets {
        let texture = materials[usize::from(source)].diffuse.clone();
        diffuse.entry(target).or_default().insert(texture);
    }
    Ok(Mapped { lods, diffuse })
}

/// The rebinds that bind each template shader in `diffuse` to its source diffuse texture from
/// the YTD at `path`, and those textures, keyed from the resource `name` and their names.
fn bind_textures(
    name: &str,
    path: &Path,
    diffuse: &BTreeMap<u16, BTreeSet<String>>,
) -> Result<(TextureRebinds, BTreeMap<String, TextureInput>)> {
    let mut names = BTreeMap::new();
    for (&index, textures) in diffuse {
        let mut textures = textures.iter();
        let (Some(texture), None) = (textures.next(), textures.next()) else {
            let all: Vec<&str> = diffuse[&index].iter().map(String::as_str).collect();
            return Err(format!(
                "template shader {index} would get two diffuse textures ({})",
                all.join(", ")
            )
            .into());
        };
        names.insert(index, texture);
    }
    let needed: BTreeSet<String> = names.values().map(|&n| n.clone()).collect();
    let dictionary = load(path, YTD_VERSION)?;
    let mut images = BTreeMap::new();
    let mut budget = 128 * 1024 * 1024;
    load_images(
        name,
        &dictionary,
        textures::inspect(&dictionary, "ytd")?.textures,
        &mut images,
        &mut budget,
        Some(&needed),
    )?;
    let missing: Vec<&str> = needed
        .iter()
        .filter(|n| !images.contains_key(*n))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!("missing texture(s): {}", missing.join(", ")).into());
    }
    let rebinds = names.iter().map(|(&i, &n)| (i, images[n].key)).collect();
    Ok((rebinds, images))
}

fn build(name: &str, row: &Row) -> Result<Replaced> {
    let template = Template::read(&read_input(&row.template)?, row.kind)?;
    let Mapped { lods, diffuse } = map_shaders(row, read_lods(&load(&row.source, YDR_VERSION)?)?)?;
    let (rebinds, textures) = match &row.textures {
        None => Default::default(),
        Some(path) => bind_textures(name, path, &diffuse)?,
    };
    let output = splice(&template, &lods, &rebinds)?;
    let pool = textures.values().map(|t| t.key).collect();
    let check = verify(&template, &output, &lods, &rebinds, &pool)?;
    Ok(Replaced {
        output: row.output.clone(),
        bytes: output.to_rsc8_bytes_uncompressed()?,
        template,
        lods,
        rebinds,
        textures,
        check,
    })
}

impl Replaced {
    /// Check `bytes` read back against the verified output, its rebound keys against `pool`.
    fn verify(&self, bytes: &[u8], pool: &BTreeSet<u64>) -> Result<()> {
        if bytes != self.bytes {
            return Err(
                format!("{} readback differs from the verified output", self.output).into(),
            );
        }
        verify(
            &self.template,
            &Rsc8Container::from_rsc8_bytes(bytes)?,
            &self.lods,
            &self.rebinds,
            pool,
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

/// The resource's texture pool: every texture the rows bind, once.
struct Pool {
    /// Its file name, `NAME.ttpf`.
    file: String,
    textures: BTreeMap<String, TextureInput>,
    bytes: Vec<u8>,
}

impl Pool {
    /// The pool of `replaced`'s textures, or `None` when no row binds one. Two rows may bind a
    /// texture of the same name only if it is the same image.
    fn new(name: &str, rows: &[Row], replaced: &[Replaced]) -> Result<Option<Self>> {
        let mut textures: BTreeMap<String, TextureInput> = BTreeMap::new();
        for (row, built) in rows.iter().zip(replaced) {
            for (texture, input) in &built.textures {
                match textures.get(texture) {
                    None => {
                        textures.insert(texture.clone(), input.clone());
                    }
                    Some(have)
                        if (have.width, have.height, have.format, &have.mips)
                            == (input.width, input.height, input.format, &input.mips) => {}
                    Some(_) => {
                        return Err(format!(
                            "line {}: texture {texture} differs from the one an earlier row binds",
                            row.line
                        )
                        .into());
                    }
                }
            }
        }
        if textures.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            file: format!("{name}.ttpf"),
            bytes: pool(&textures)?,
            textures,
        }))
    }

    /// Check pool `bytes`, as built or as read back from disk, and return its keys.
    fn verify(&self, bytes: Vec<u8>) -> Result<BTreeSet<u64>> {
        if bytes != self.bytes {
            return Err(format!("{} readback differs from the verified pool", self.file).into());
        }
        let bytes = verify_pool(&self.textures, bytes)?;
        Ok(TtpfPool::parse(bytes)?.keys.into_iter().collect())
    }
}

fn write_resource(
    out: &Path,
    name: &str,
    text: &str,
    assets: &[String],
    replaced: &[Replaced],
    pool: Option<&Pool>,
) -> Result<()> {
    let stream = out.join("stream");
    fs::create_dir(&stream)?;
    for r in replaced {
        fs::File::create_new(stream.join(&r.output))?.write_all(&r.bytes)?;
    }
    if let Some(pool) = pool {
        fs::File::create_new(stream.join(&pool.file))?.write_all(&pool.bytes)?;
    }
    fs::File::create_new(out.join("resource.toml"))?.write_all(text.as_bytes())?;
    // Readback: the manifest, the exact folder contents, then every file through the verifier.
    let back = fs::read_to_string(out.join("resource.toml"))?;
    if back != text || read_manifest(&back)? != (name.to_owned(), assets.to_vec()) {
        return Err("resource.toml readback mismatch".into());
    }
    let listed: BTreeSet<String> = replaced
        .iter()
        .map(|r| r.output.clone())
        .chain(pool.map(|p| p.file.clone()))
        .collect();
    if entries(&stream)? != listed
        || entries(out)? != BTreeSet::from(["resource.toml".into(), "stream".into()])
    {
        return Err("resource folder holds unexpected files".into());
    }
    let keys = match pool {
        None => BTreeSet::new(),
        Some(pool) => pool.verify(fs::read(stream.join(&pool.file))?)?,
    };
    for r in replaced {
        r.verify(&fs::read(stream.join(&r.output))?, &keys)?;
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
        .map(|row| build(name, row).map_err(|e| format!("line {}: {e}", row.line).into()))
        .collect::<Result<Vec<_>>>()?;
    let pool = Pool::new(name, &rows, &replaced)?;
    // Every row's rebound keys against the pool as built, before any output.
    let keys = match &pool {
        None => BTreeSet::new(),
        Some(pool) => pool.verify(pool.bytes.clone())?,
    };
    for (row, built) in rows.iter().zip(&replaced) {
        built
            .verify(&built.bytes, &keys)
            .map_err(|e| format!("line {}: {e}", row.line))?;
    }
    let assets: Vec<String> = replaced
        .iter()
        .map(|r| &r.output)
        .chain(pool.as_ref().map(|p| &p.file))
        .map(|file| format!("stream/{file}"))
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
    if let Err(e) = write_resource(out, name, &text, &assets, &replaced, pool.as_ref()) {
        // The directory is ours: it did not exist before this run.
        let _ = fs::remove_dir_all(out);
        return Err(e);
    }
    let mut report: Vec<String> = replaced.iter().map(Replaced::report).collect();
    report.push(format!("resource={name} stream_assets={}", assets.len()));
    Ok(report.join("\n"))
}
