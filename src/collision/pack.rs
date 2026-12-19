//! Build named, translated static collision resources from a local placement list.
use super::{Chunk, Primitive, TargetSurface, read_ybn, write_static_composite};
use crate::{
    building::valid_name,
    codec::{joaat::joaat_lower, murmur3::rage9_asset_key},
    placement::Transform,
};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::Path,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Row<'a> {
    name: &'a str,
    path: &'a str,
    child: usize,
    surface: TargetSurface,
    transform: Transform,
}

fn hex(field: &str) -> Result<u64> {
    let digits = field
        .strip_prefix("0x")
        .ok_or("expected hexadecimal value with 0x prefix")?;
    Ok(u64::from_str_radix(digits, 16)?)
}

impl<'a> Row<'a> {
    fn parse(line: &'a str) -> Result<Self> {
        let fields: Vec<_> = line.splitn(18, '\t').collect();
        let [name, path, child, material, a, b, c, d, placement @ ..] = fields.as_slice() else {
            return Err("short bounds row".into());
        };
        if !valid_name(name) || path.is_empty() {
            return Err("invalid bounds name or missing source".into());
        }
        let mut filter = [0; 4];
        for (out, field) in filter.iter_mut().zip([a, b, c, d]) {
            *out = u32::try_from(hex(field)?)?;
        }
        Ok(Self {
            name,
            path,
            child: child.parse()?,
            surface: TargetSurface {
                material: hex(material)?,
                filter,
            },
            transform: Transform::parse(placement)?,
        })
    }
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len())? > limit {
        return Err(format!("{} exceeds {limit} bytes", path.display()).into());
    }
    Ok(bytes)
}

/// Each row selects one composite child. Local children need a placement for
/// each instance. World-space children normally need only the map offset.
pub fn pack_bounds(manifest: &Path, out: &Path) -> Result<String> {
    pack(manifest, out, false)
}

/// Consecutive rows with the same output name form one collision composite.
pub fn pack_grouped_bounds(manifest: &Path, out: &Path) -> Result<String> {
    pack(manifest, out, true)
}

fn pack(manifest: &Path, out: &Path, grouped: bool) -> Result<String> {
    if out.try_exists()? {
        return Err("choose a new output directory".into());
    }
    let root = manifest.parent().ok_or("missing manifest path")?;
    let input = String::from_utf8(read_limited(manifest, 32 * 1024 * 1024)?)?;
    let mut names = BTreeSet::new();
    let mut hashes = BTreeSet::new();
    let mut rows: Vec<Row<'_>> = Vec::new();
    for (n, line) in input.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let row = Row::parse(line).map_err(|why| format!("line {}: {why}", n + 1))?;
        let continuation = grouped && rows.last().is_some_and(|last| last.name == row.name);
        if !continuation
            && (!names.insert(rage9_asset_key(row.name)) || !hashes.insert(joaat_lower(row.name)))
        {
            return Err(format!("duplicate bounds name or key on line {}", n + 1).into());
        }
        rows.push(row);
        if names.len() > usize::from(u16::MAX) {
            return Err("too many loose bounds".into());
        }
    }
    if rows.is_empty() {
        return Err("empty bounds manifest".into());
    }
    let mut previous = None;
    let mut source = Vec::<Chunk>::new();
    let mut output = Vec::with_capacity(names.len());
    let mut bytes = 0_usize;
    let mut triangles = 0_u64;
    let mut boxes = 0_u64;
    for group in rows.chunk_by(|a, b| a.name == b.name) {
        let name = group[0].name;
        if group.len() > 16 {
            return Err(format!("too many children for {name}").into());
        }
        let mut chunks = Vec::with_capacity(group.len());
        for row in group {
            if previous != Some(row.path) {
                let path = root.join(row.path);
                let file = read_limited(&path, 256 * 1024 * 1024)
                    .map_err(|why| format!("{}: {why}", path.display()))?;
                source = read_ybn(&file).map_err(|why| format!("{}: {why}", path.display()))?;
                previous = Some(row.path);
            }
            let mut chunk = source
                .get(row.child)
                .ok_or_else(|| format!("{} has no child {}", row.path, row.child))?
                .clone();
            row.transform.apply_positions(&mut chunk.positions);
            for face in &chunk.faces {
                match face.shape {
                    Primitive::Triangle(_) => triangles += 1,
                    Primitive::Box(_) => boxes += 1,
                }
            }
            chunks.push((chunk, row.surface));
        }
        let parts: Vec<_> = chunks
            .iter()
            .map(|(chunk, surface)| (chunk, *surface))
            .collect();
        let bound = write_static_composite(&parts)
            .map_err(|why| format!("{name}: {why}"))?
            .to_rsc8_bytes_uncompressed()?;
        bytes = bytes
            .checked_add(bound.len())
            .filter(|&n| n <= 512 * 1024 * 1024)
            .ok_or("split bounds into jobs of at most 512 MiB")?;
        output.push((name, bound));
    }
    let count = output.len();
    fs::create_dir(out)?;
    for (name, file) in output {
        fs::File::create_new(out.join(format!("{name}.zbn")))?.write_all(&file)?;
    }
    Ok(format!(
        "bounds={count} triangles={triangles} boxes={boxes} bytes={bytes}"
    ))
}
