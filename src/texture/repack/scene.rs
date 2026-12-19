//! Resolve the texture working set of converter-generated static drawables.
use super::{
    BTreeMap, BTreeSet, EtpfRecord, File, MAX_REPACK_BYTES, MIB, Path, PathBuf, Read, Result,
    TtpfPool, export_pools, parse_raw, read_file, relative_input, validate_output,
};
use crate::model::drawable::Drawable;
use crate::rsc::header::{ResourceKind, Rsc8Container, Rsc8Header};
use std::io::{Seek, SeekFrom};

#[derive(Default)]
struct Scene {
    draws: BTreeSet<PathBuf>,
    sources: BTreeSet<PathBuf>,
    reused: BTreeSet<PathBuf>,
}

impl Scene {
    fn read(path: &Path) -> Result<Self> {
        let parent = path.parent().ok_or("missing manifest directory")?;
        let text = String::from_utf8(read_file(path, 32 * MIB)?)?;
        let mut scene = Self::default();
        for (i, line) in text.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let n = i + 1;
            let (role, value) = line
                .split_once('\t')
                .ok_or_else(|| format!("expected role and path on line {n}"))?;
            let (set, ext) = match role {
                "draw" => (&mut scene.draws, "zdr"),
                "source" => (&mut scene.sources, "ttpf"),
                "reuse" => (&mut scene.reused, "ttpf"),
                _ => return Err(format!("unknown scene role on line {n}").into()),
            };
            let file = parent.join(relative_input(value, ext, n)?);
            if !set.insert(file) {
                return Err(format!("duplicate {role} on line {n}").into());
            }
        }
        if scene.draws.is_empty() {
            return Err("no drawables".into());
        }
        if scene.sources.is_empty() {
            return Err("no source pools".into());
        }
        Ok(scene)
    }
}

fn collect_draw(path: &Path, keys: &mut BTreeSet<u64>) -> Result<()> {
    let bytes = read_file(path, 256 * MIB)?;
    let head = Rsc8Header::from_bytes(&bytes)?;
    if head.version != ResourceKind::Drawable.version()
        || head
            .sys_total_size()
            .checked_add(head.gfx_total_size())
            .is_none_or(|n| n > 256 * MIB)
    {
        return Err("unsupported drawable size or version".into());
    }
    let container = Rsc8Container::from_rsc8_bytes(&bytes)?;
    let draw = Drawable::parse(&container.sys, container.gfx.len(), 0)?;
    let group = draw.shader_group.ok_or("missing shader group")?;
    if group.embedded_texdict_off.is_some() {
        return Err("embedded textures are unsupported".into());
    }
    let mut geometries = draw
        .lods
        .iter()
        .flat_map(|l| &l.models)
        .flat_map(|m| &m.geometries)
        .peekable();
    if geometries.peek().is_none()
        || geometries.any(|g| usize::from(g.shader_index) >= group.shaders.len())
    {
        return Err("missing geometry or invalid shader index".into());
    }
    // Include all declared bindings. The engine can request a shader even
    // when the nearest LOD doesn't use it.
    for shader in group.shaders {
        let [Some(texture)] = shader.textures.as_slice() else {
            return Err("expected one bound texture per static shader".into());
        };
        if texture.asset_key == 0 {
            return Err("invalid texture key".into());
        }
        keys.insert(texture.asset_key);
    }
    Ok(())
}

struct Existing<'a> {
    path: &'a Path,
    record: EtpfRecord,
    offset: u64,
}

impl Existing<'_> {
    fn verify(&self, key: u64, pool: &TtpfPool, i: usize) -> Result<()> {
        let mut record = pool.records[i];
        let offset = pool.etpf_offset + usize::try_from(record.virt_offset())?;
        let len = pool.surface_layout(i)?.total_bytes.next_multiple_of(4096);
        record.virt_page = self.record.virt_page;
        let mut file = File::open(self.path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut compared = vec![0; len];
        file.read_exact(&mut compared)?;
        if record != self.record || compared != pool.as_bytes()[offset..offset + len] {
            return Err(format!("{}: reuse mismatch for {key:016x}", self.path.display()).into());
        }
        Ok(())
    }
}

fn raw_pool(path: &Path, limit: usize) -> Result<TtpfPool> {
    parse_raw(read_file(path, limit)?)
        .map_err(|e| format!("{}: invalid raw pool: {e}", path.display()).into())
}

/// Repack static material references, excluding byte-verified existing pools.
/// Returns the number of unique references, verified hits and output statistics.
pub fn repack_scene(
    name: &str,
    manifest: &Path,
    output: Option<&Path>,
    limit: usize,
) -> Result<String> {
    validate_output(name, limit)?;
    let scene = Scene::read(manifest)?;
    let mut needed = BTreeSet::new();
    for path in &scene.draws {
        collect_draw(path, &mut needed).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let total = needed.len();
    let mut reuse = BTreeMap::new();
    for path in &scene.reused {
        let pool = raw_pool(path, MAX_REPACK_BYTES)?;
        for (&key, &record) in pool.keys.iter().zip(&pool.records) {
            let offset = pool.etpf_offset as u64 + record.virt_offset();
            if reuse
                .insert(
                    key,
                    Existing {
                        path,
                        record,
                        offset,
                    },
                )
                .is_some()
            {
                return Err(format!("duplicate reused texture {key:016x}").into());
            }
        }
    }
    let mut existing = 0;
    let mut inputs = BTreeMap::<PathBuf, Vec<u64>>::new();
    let mut resolved = BTreeSet::new();
    for path in &scene.sources {
        let pool = raw_pool(path, 256 * MIB)?;
        for (i, &key) in pool.keys.iter().enumerate() {
            if !needed.contains(&key) {
                continue;
            }
            if !resolved.insert(key) {
                return Err(format!("ambiguous source for {key:016x}").into());
            }
            if let Some(found) = reuse.get(&key) {
                found.verify(key, &pool, i)?;
                existing += 1;
            } else {
                inputs.entry(path.clone()).or_default().push(key);
            }
        }
    }
    if let Some(k) = needed.difference(&resolved).next() {
        return Err(format!("missing {k:016x}").into());
    }
    let result = export_pools(name, inputs, output, limit)?;
    Ok(format!("required={total} reused={existing} {result}"))
}
