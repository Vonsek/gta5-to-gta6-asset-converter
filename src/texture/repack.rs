//! Select exact raw texture pages from converter-generated pools.
mod scene;
use super::ttpf::{ETPF_VERSION_FLAGS, RDS5_VSPACE_TOP_BYTE};
use super::{
    ChunkCodec, DEFAULT_CHUNK_VIRTUAL_BYTES, EtpfRecord, MAX_TEXTURES_PER_POOL, TtpfPool,
    TtpfPoolBuilder, TtpfWriteOptions, detile_surface,
};
use crate::building::valid_name;
pub use scene::repack_scene;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MIB: usize = 1 << 20;
/// Per-pool ceiling, including the complete index and all page padding.
pub const MAX_REPACK_BYTES: usize = 64 * MIB;

fn read_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let info = file.metadata()?;
    if !info.is_file() || info.len() > limit as u64 {
        return Err(format!("invalid input or exceeds size limit: {}", path.display()).into());
    }
    let mut bytes = Vec::with_capacity(info.len() as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != info.len() {
        return Err(format!("input size changed: {}", path.display()).into());
    }
    Ok(bytes)
}

fn relative_input<'a>(value: &'a str, ext: &str, line: usize) -> Result<&'a Path> {
    let source = Path::new(value);
    if value.contains('\t')
        || source.is_absolute()
        || source.extension().is_none_or(|e| e != ext)
        || source.components().any(|c| {
            matches!(
                c,
                std::path::Component::Prefix(_) | std::path::Component::RootDir
            )
        })
    {
        return Err(format!("expected relative .{ext} path on line {line}").into());
    }
    Ok(source)
}

fn selection(path: &Path) -> Result<BTreeMap<PathBuf, Vec<u64>>> {
    let text = String::from_utf8(read_file(path, 32 * MIB)?)?;
    let parent = path.parent().ok_or("missing selection directory")?;
    let mut seen = BTreeSet::new();
    let mut sources = BTreeMap::<PathBuf, Vec<u64>>::new();
    for (n, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, source) = line
            .split_once('\t')
            .ok_or_else(|| format!("expected key and pool on line {}", n + 1))?;
        if key.len() != 16
            || !key
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return Err(format!("invalid key on line {}", n + 1).into());
        }
        let key = u64::from_str_radix(key, 16)?;
        if !seen.insert(key) {
            return Err(format!("duplicate key {key:016x}").into());
        }
        let source = relative_input(source, "ttpf", n + 1)?;
        sources.entry(parent.join(source)).or_default().push(key);
    }
    if seen.is_empty() {
        return Err("empty texture selection".into());
    }
    for keys in sources.values_mut() {
        keys.sort_unstable();
    }
    Ok(sources)
}

// A raw chunk has a one-to-one mapping between virtual and physical bytes.
// Reject damaged sentinels, aliased pages and gaps before copying any ranges.
fn parse_raw(bytes: Vec<u8>) -> Result<TtpfPool> {
    let len = bytes.len();
    let pool = TtpfPool::parse(bytes)?;
    let index = TtpfPoolBuilder::index_size(pool.len()) as u64;
    let chunks = &pool.chunks;
    if pool.is_empty()
        || pool.as_bytes()[15] != (RDS5_VSPACE_TOP_BYTE >> 56) as u8
        || pool.etpf_flags != ETPF_VERSION_FLAGS
        || pool.etpf_area as usize != pool.len() * 16
        || chunks.len() < 3
        || chunks[0].virt_offset != 0
        || chunks[1].virt_offset != index
        || chunks
            .last()
            .is_none_or(|c| c.virt_offset != pool.virtual_size || c.phys_offset != len as u64)
        || chunks
            .windows(2)
            .any(|w| w[0].virt_offset >= w[1].virt_offset)
        || chunks.iter().any(|c| {
            c.codec != ChunkCodec::Raw
                || c.padding != 0
                || c.virt_offset + pool.etpf_offset as u64 != c.phys_offset
        })
    {
        return Err("unexpected raw chunk layout".into());
    }
    let mut cursor = index;
    for (i, rec) in pool.records.iter().enumerate() {
        if rec.virt_offset() != cursor {
            return Err(format!("invalid page at index {i}").into());
        }
        let layout = pool.surface_layout(i)?;
        if !rec.matches_streaming_layout(&layout) {
            return Err(format!(
                "invalid streaming metadata for {:016x} at index {i}",
                pool.keys[i]
            )
            .into());
        }
        cursor += layout.total_bytes.next_multiple_of(4096) as u64;
    }
    if cursor != pool.virtual_size {
        return Err("invalid final page".into());
    }
    Ok(pool)
}

fn raw_size(count: usize, pages: usize) -> usize {
    let entries = 2 + pages.div_ceil(DEFAULT_CHUNK_VIRTUAL_BYTES);
    (16 + 8 * entries).next_multiple_of(256) + TtpfPoolBuilder::index_size(count) + pages
}

#[derive(Default)]
struct Batch {
    textures: BTreeMap<u64, (EtpfRecord, Vec<u8>)>,
    pages: usize,
}

impl Batch {
    fn encode(&self) -> Result<TtpfPool> {
        let n = self.textures.len();
        let index = TtpfPoolBuilder::index_size(n);
        let mut keys = Vec::with_capacity(n);
        let mut records = Vec::with_capacity(n);
        let mut pages = Vec::with_capacity(self.pages);
        for (&key, &(mut record, ref bytes)) in &self.textures {
            record.virt_page = ((index + pages.len()) / 4096) as u32;
            records.push(record);
            keys.push(key);
            pages.extend_from_slice(bytes);
        }
        let raw = TtpfPoolBuilder::encode_tiled(
            &records,
            &keys,
            &pages,
            TtpfWriteOptions {
                codec: ChunkCodec::Raw,
                ..Default::default()
            },
        )?;
        let pool = parse_raw(raw)?;
        if pool.keys != keys
            || pool.records != records
            || pool.as_bytes().len() != raw_size(n, self.pages)
            || pool.as_bytes()[pool.etpf_offset + index..] != pages
        {
            return Err("texture pool byte verification failed".into());
        }
        for (i, (&key, (_, original))) in self.textures.iter().enumerate() {
            if pool.decode_texture(i)?.mips != detile_surface(original, &pool.surface_layout(i)?)? {
                return Err(format!("mip mismatch for {key:016x}").into());
            }
        }
        Ok(pool)
    }
}

#[derive(Default)]
struct Export {
    table: String,
    count: usize,
    parts: usize,
    bytes: u64,
    largest: usize,
    written: Vec<PathBuf>,
}

impl Export {
    fn write(&mut self, root: Option<&Path>, file: &str, bytes: &[u8]) -> Result<()> {
        if let Some(dir) = root {
            let path = dir.join(file);
            let mut handle = File::create_new(&path)?;
            self.written.push(path);
            handle.write_all(bytes)?;
            handle.flush()?;
        }
        Ok(())
    }

    fn emit(&mut self, batch: Batch, root: Option<&Path>, name: &str) -> Result<()> {
        let stem = format!("{name}_{:04}", self.parts);
        if !valid_name(&stem) {
            return Err("invalid pool name".into());
        }
        let pool = batch.encode()?;
        let file = format!("{stem}.ttpf");
        self.write(root, &file, pool.as_bytes())?;
        for key in &pool.keys {
            use std::fmt::Write as _;
            writeln!(self.table, "{key:016x}\t{file}")?;
        }
        let size = pool.as_bytes().len();
        self.largest = self.largest.max(size);
        self.bytes += size as u64;
        self.count += pool.len();
        self.parts += 1;
        Ok(())
    }

    fn pack(
        &mut self,
        name: &str,
        sources: BTreeMap<PathBuf, Vec<u64>>,
        root: Option<&Path>,
        limit: usize,
    ) -> Result<()> {
        let mut batch = Batch::default();
        for (path, keys) in sources {
            let pool = parse_raw(read_file(&path, 256 * MIB)?)
                .map_err(|e| format!("{}: invalid raw pool: {e}", path.display()))?;
            for key in keys {
                let i = pool
                    .find_by_key(key)
                    .ok_or_else(|| format!("{}: missing {key:016x}", path.display()))?;
                let record = pool.records[i];
                let size = pool.surface_layout(i)?.total_bytes.next_multiple_of(4096);
                if raw_size(1, size) > limit {
                    return Err(format!("texture {key:016x} exceeds size limit {limit}").into());
                }
                let n = batch.textures.len();
                if n == MAX_TEXTURES_PER_POOL || raw_size(n + 1, batch.pages + size) > limit {
                    self.emit(std::mem::take(&mut batch), root, name)?;
                }
                let start = pool.etpf_offset + record.virt_offset() as usize;
                let pages = &pool.as_bytes()[start..start + size];
                batch.textures.insert(key, (record, pages.to_vec()));
                batch.pages += size;
            }
        }
        if !batch.textures.is_empty() {
            self.emit(batch, root, name)?;
        }
        let table = std::mem::take(&mut self.table);
        self.write(root, "keys.tsv", table.as_bytes())
    }
}

/// Copy selected converter-generated texture pages to fresh size-bounded pools.
/// With no destination, perform the same assembly and verification in memory.
pub fn repack_pools(
    name: &str,
    manifest: &Path,
    output: Option<&Path>,
    limit: usize,
) -> Result<String> {
    validate_output(name, limit)?;
    export_pools(name, selection(manifest)?, output, limit)
}

fn validate_output(name: &str, limit: usize) -> Result<()> {
    if !valid_name(name) || !valid_name(&format!("{name}_0000")) {
        return Err("invalid pool name".into());
    }
    if !(1..=MAX_REPACK_BYTES).contains(&limit) {
        return Err("invalid pool size limit".into());
    }
    Ok(())
}

fn export_pools(
    name: &str,
    sources: BTreeMap<PathBuf, Vec<u64>>,
    output: Option<&Path>,
    limit: usize,
) -> Result<String> {
    if let Some(dir) = output {
        fs::create_dir(dir)?;
    }
    let mut export = Export::default();
    if let Err(e) = export.pack(name, sources, output, limit) {
        if let Some(dir) = output {
            let mut failures = Vec::new();
            for path in export.written.iter().rev() {
                if let Err(err) = fs::remove_file(path) {
                    failures.push(format!("{}: {err}", path.display()));
                }
            }
            if let Err(err) = fs::remove_dir(dir) {
                failures.push(format!("{}: {err}", dir.display()));
            }
            if !failures.is_empty() {
                return Err(format!("{e}, cleanup failed: {}", failures.join(", ")).into());
            }
        }
        return Err(e);
    }
    Ok(format!(
        "textures={} pools={} bytes={} largest={}",
        export.count, export.parts, export.bytes, export.largest
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_stem_overflow_before_serializing() {
        let mut out = Export {
            parts: 10_000,
            ..Default::default()
        };
        let error = out
            .emit(Batch::default(), None, &"a".repeat(58))
            .unwrap_err();
        assert_eq!(error.to_string(), "invalid pool name");
    }
}
