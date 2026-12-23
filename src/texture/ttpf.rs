//! Clean-room RAGE9 `.ttpf` (`RDS5` + `ETPF`) texture pool reader and writer.
//!
//! Format facts verified against `game_scarlett_master.exe` (`sub_143BDD340`, `sub_140F435F0`),
//! `ASSET_FORMAT_SPEC.md §6`, and stock `ttdb_vehicles.ttpf`:
//! - Outer `RDS5` container: 16-byte header (`'RDS5'`, `entry_count`, 56-bit `virtual_size` + `0x16`
//!   top byte), followed by `entry_count` 8-byte chunk entries at `+0x10` (entry 0 is the ETPF
//!   index chunk, entries `1..entry_count-1` are texture data chunks, last entry is the sentinel).
//! - Chunk codecs: `0` = raw, `1..=7` = hardware BCPack (read-skip/unsupported), `8` = RFC 1950 zlib.
//! - Inner `ETPF` index at `align(0x18 + (entry_count - 1) * 8, 0x100)`: 16-byte header (`'ETPF'`,
//!   `0x027A` version/flags with byte 5 bit 1 set, `count`, `area`), `count * 16` bytes of texture
//!   records, and `count * 8` bytes of **strictly ascending sorted `u64` asset keys**.
//! - Hard engine limits: max 65,535 textures per pool; max 255 pools total (57 stock, 198 free).

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use crate::codec::deflate::zlib_compress;
use crate::codec::inflate::zlib_decompress;
use crate::texture::TextureError;
use crate::texture::mips::{generate_rgba8_mips, parse_dds_texture};
use crate::texture::tiling::{
    DxgiFormat, SurfaceLayout, TileMode, choose_tile_mode, compute_surface_layout, detile_surface,
    tile_surface,
};

/// Maximum textures allowed in a single `.ttpf` pool (`sub_143BDD340`).
pub const MAX_TEXTURES_PER_POOL: usize = 65_535;

/// Default virtual chunk size when emitting `.ttpf` pools (256 KiB, 4 KiB aligned).
pub const DEFAULT_CHUNK_VIRTUAL_BYTES: usize = 256 * 1024;

const RDS5_MAGIC: &[u8; 4] = b"RDS5";
const ETPF_MAGIC: &[u8; 4] = b"ETPF";
pub(super) const ETPF_VERSION_FLAGS: u32 = 0x027A;
pub(super) const RDS5_VSPACE_TOP_BYTE: u64 = 0x16u64 << 56;

/// Compression codec for an `RDS5` chunk.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ChunkCodec {
    Raw,
    BcPack(u8),
    Zlib,
}

impl ChunkCodec {
    pub const fn from_raw(code: u8) -> Result<Self, TextureError> {
        match code {
            0 => Ok(Self::Raw),
            1..=7 => Ok(Self::BcPack(code)),
            8 => Ok(Self::Zlib),
            other => Err(TextureError::UnsupportedCodec(other)),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Raw => 0,
            Self::BcPack(c) => c,
            Self::Zlib => 8,
        }
    }
}

/// Decoded 8-byte `RDS5` chunk table entry.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Rds5ChunkEntry {
    pub phys_offset: u64,
    pub codec: ChunkCodec,
    pub virt_offset: u64,
    pub padding: u16,
}

impl Rds5ChunkEntry {
    pub fn decode(word: u64) -> Result<Self, TextureError> {
        let phys_offset = (word & 0x03FF_FFFF) * 256;
        let codec = ChunkCodec::from_raw(((word >> 26) & 0xF) as u8)?;
        let virt_offset = ((word >> 30) & 0x003F_FFFF) * 4096;
        let padding = ((word >> 52) & 0xFFF) as u16;
        Ok(Self {
            phys_offset,
            codec,
            virt_offset,
            padding,
        })
    }

    pub fn encode(self) -> Result<u64, TextureError> {
        if !self.phys_offset.is_multiple_of(256) || !self.virt_offset.is_multiple_of(4096) {
            return Err(TextureError::InvalidContainer(
                "RDS5 chunk offsets must be 256B (phys) and 4KiB (virt) aligned".into(),
            ));
        }
        let phys_units = self.phys_offset / 256;
        let virt_units = self.virt_offset / 4096;
        if phys_units > 0x03FF_FFFF || virt_units > 0x003F_FFFF || self.padding > 0xFFF {
            return Err(TextureError::InvalidContainer(
                "RDS5 chunk entry exceeds bitfield range".into(),
            ));
        }
        Ok(phys_units
            | (u64::from(self.codec.to_raw()) << 26)
            | (virt_units << 30)
            | (u64::from(self.padding) << 52))
    }
}

/// Two-dimensional stream descriptors use read groups. A group can include
/// several separately tiled mip levels before the physical packed tail.
struct MipReads {
    mode: u16,
    separate: u8,
    high: u16,
    aux: u32,
}

pub(super) fn has_separate_read(layout: &SurfaceLayout) -> bool {
    MipReads::for_layout(layout).separate != 0
}

impl MipReads {
    fn for_layout(layout: &SurfaceLayout) -> Self {
        if layout.tile_mode == TileMode::Sw64KbD {
            return Self {
                mode: 0,
                separate: layout.first_tail_mip.min(3) as u8,
                high: 0,
                aux: 0,
            };
        }
        let whole = Self {
            mode: 2,
            separate: 0,
            high: 0,
            aux: 0,
        };
        if layout.mips.len() < 2 || layout.format.block_dim() != 4 {
            return whole;
        }
        let pages = |level: usize| layout.mips.get(level).map_or(0, |m| m.region_bytes / 4096);
        let total = layout.total_bytes / 4096;
        let base = pages(0);
        let rest = total.saturating_sub(base);
        // Observed single-read page codes for the largest mip. Low five
        // bits hold the page count of the remaining read.
        if (2..=8).contains(&rest) && matches!(base, 4 | 8 | 16) {
            let code = if base == 16 { 11 } else { base as u16 };
            return Self {
                mode: 4,
                separate: 1,
                high: code * 32 + rest as u16,
                aux: 0,
            };
        }
        let sizes = (base, pages(1), pages(2));
        if layout.mips.len() == 3 {
            let (mode, high, aux) = match sizes {
                (32, 8, 2) => (4, 1282, 0x00d0_0006),
                (64, 16, 4) => (4, 1380, 0x0188_0007),
                (128, 32, 8) => (2, 424, 0x0108_0008),
                _ => return whole,
            };
            return Self {
                mode,
                separate: 3,
                high,
                aux,
            };
        }
        // Three individually streamable top mips and a packed remainder.
        // Match on actual padded page spans, including narrow rectangles.
        let tail = total.saturating_sub(base + sizes.1 + sizes.2);
        let (mode, high, aux) = match (sizes, tail) {
            ((32, 8, 2), 1..=2) => (6, 64, 0x00d8_00d4),
            ((32, 8, 4), 3..=4) => (6, 128, 0x0098_00d4),
            ((64, 16, 4), 2..=4) => (4, 1152, 0x0190_00f5),
            ((64, 16, 8), 7..=8) => (4, 1280, 0x0110_00f5),
            ((128, 32, 8), 3..=4 | 7..=8) => (4, 1280, 0x0110_0106),
            _ => return whole,
        };
        Self {
            mode,
            separate: 3,
            high: high + tail as u16,
            aux: aux - ((tail as u32) << 21),
        }
    }
}

/// Decoded 16-byte `ETPF` texture descriptor record.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct EtpfRecord {
    pub width: u32,
    pub height: u32,
    pub mips_packed: u8,
    pub non_tail: u8,
    pub format: DxgiFormat,
    pub depth: u16,
    pub dimension: u8,
    pub mode: u16,
    pub virt_page: u32,
    pub c_high: u16,
    pub aux_d: u32,
}

impl EtpfRecord {
    pub(super) fn matches_streaming_layout(self, layout: &SurfaceLayout) -> bool {
        let reads = MipReads::for_layout(layout);
        (self.mode, self.non_tail, self.c_high, self.aux_d)
            == (reads.mode, reads.separate, reads.high, reads.aux)
    }

    pub fn total_mips(self) -> u32 {
        u32::from(self.mips_packed) + u32::from(self.non_tail)
    }

    pub fn virt_offset(self) -> u64 {
        u64::from(self.virt_page) * 4096
    }

    pub fn decode(bytes: &[u8; 16]) -> Self {
        let a = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let b = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let c = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let d = u32::from_le_bytes(bytes[12..16].try_into().unwrap());

        Self {
            width: (a & 0x3FFF) + 1,
            height: ((a >> 14) & 0x3FFF) + 1,
            mips_packed: ((a >> 28) & 0xF) as u8,
            non_tail: (b & 0x7) as u8,
            format: DxgiFormat::from_dxgi(((b >> 3) & 0x7F) as u8),
            depth: (((b >> 10) & 0x7FF) + 1) as u16,
            dimension: ((b >> 21) & 0x3) as u8,
            mode: ((b >> 23) & 0x1FF) as u16,
            virt_page: c & 0x001F_FFFF,
            c_high: ((c >> 21) & 0x7FF) as u16,
            aux_d: d,
        }
    }

    pub fn encode(self) -> Result<[u8; 16], TextureError> {
        if self.width == 0
            || self.width > 16_384
            || self.height == 0
            || self.height > 16_384
            || self.depth == 0
            || self.depth > 2048
            || self.virt_page > 0x001F_FFFF
        {
            return Err(TextureError::InvalidDimensions {
                width: self.width,
                height: self.height,
                mips: self.total_mips(),
            });
        }
        let a = (self.width - 1)
            | ((self.height - 1) << 14)
            | (u32::from(self.mips_packed & 0xF) << 28);
        let b = u32::from(self.non_tail & 0x7)
            | (u32::from(self.format.to_dxgi() & 0x7F) << 3)
            | (u32::from((self.depth - 1) & 0x7FF) << 10)
            | (u32::from(self.dimension & 0x3) << 21)
            | (u32::from(self.mode & 0x1FF) << 23);
        let c = (self.virt_page & 0x001F_FFFF) | (u32::from(self.c_high & 0x7FF) << 21);
        let d = self.aux_d;

        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&a.to_le_bytes());
        out[4..8].copy_from_slice(&b.to_le_bytes());
        out[8..12].copy_from_slice(&c.to_le_bytes());
        out[12..16].copy_from_slice(&d.to_le_bytes());
        Ok(out)
    }
}

/// Decoded linear texture read from a `.ttpf` pool.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedTexture {
    pub key: u64,
    pub width: u32,
    pub height: u32,
    pub format: DxgiFormat,
    pub tile_mode: TileMode,
    pub mips: Vec<Vec<u8>>,
}

/// Parsed `.ttpf` texture pool (`RDS5` + `ETPF`).
#[derive(Clone, Debug)]
pub struct TtpfPool {
    pub virtual_size: u64,
    pub chunks: Vec<Rds5ChunkEntry>,
    pub etpf_offset: usize,
    pub etpf_flags: u32,
    pub etpf_area: u32,
    pub records: Vec<EtpfRecord>,
    pub keys: Vec<u64>,
    raw_bytes: Vec<u8>,
}

impl TtpfPool {
    pub(super) fn as_bytes(&self) -> &[u8] {
        &self.raw_bytes
    }

    /// Recover the original pool allocation after verification.
    pub fn into_bytes(self) -> Vec<u8> {
        self.raw_bytes
    }

    /// Open and parse a `.ttpf` file from disk.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, TextureError> {
        let bytes = fs::read(path)?;
        Self::parse(bytes)
    }

    /// Parse a `.ttpf` pool from an in-memory buffer.
    pub fn parse(raw_bytes: Vec<u8>) -> Result<Self, TextureError> {
        if raw_bytes.len() < 32 || &raw_bytes[0..4] != RDS5_MAGIC {
            return Err(TextureError::InvalidContainer(
                "missing RDS5 magic or truncated header".into(),
            ));
        }
        let entry_count = u32::from_le_bytes(raw_bytes[4..8].try_into().unwrap()) as usize;
        if entry_count < 2 {
            return Err(TextureError::InvalidContainer(format!(
                "RDS5 entry_count too small: {entry_count}"
            )));
        }
        let vspace_q = u64::from_le_bytes(raw_bytes[8..16].try_into().unwrap());
        let virtual_size = vspace_q & ((1u64 << 56) - 1);

        let table_end = 16usize
            .checked_add(entry_count.checked_mul(8).ok_or_else(|| {
                TextureError::InvalidContainer("RDS5 chunk table overflow".into())
            })?)
            .ok_or_else(|| TextureError::InvalidContainer("RDS5 chunk table overflow".into()))?;
        if table_end > raw_bytes.len() {
            return Err(TextureError::InvalidContainer(
                "truncated RDS5 chunk table".into(),
            ));
        }

        let mut chunks: Vec<Rds5ChunkEntry> = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            let off = 16 + i * 8;
            let word = u64::from_le_bytes(raw_bytes[off..off + 8].try_into().unwrap());
            let entry = Rds5ChunkEntry::decode(word)?;
            if let Some(prev) = chunks.last()
                && (entry.virt_offset < prev.virt_offset || entry.phys_offset < prev.phys_offset)
            {
                return Err(TextureError::InvalidContainer(format!(
                    "RDS5 chunk[{i}] offsets not monotonic (prev virt={:#x}/phys={:#x}, curr virt={:#x}/phys={:#x})",
                    prev.virt_offset, prev.phys_offset, entry.virt_offset, entry.phys_offset
                )));
            }
            chunks.push(entry);
        }

        let etpf_offset = align_up(0x18 + (entry_count - 1) * 8, 0x100);
        if etpf_offset + 16 > raw_bytes.len() {
            return Err(TextureError::InvalidContainer(
                "ETPF header offset out of bounds".into(),
            ));
        }
        if &raw_bytes[etpf_offset..etpf_offset + 4] != ETPF_MAGIC {
            return Err(TextureError::InvalidContainer(format!(
                "missing ETPF magic at offset {etpf_offset:#x}"
            )));
        }
        let etpf_flags = u32::from_le_bytes(
            raw_bytes[etpf_offset + 4..etpf_offset + 8]
                .try_into()
                .unwrap(),
        );
        if ((etpf_flags >> 8) & 0x2) == 0 {
            return Err(TextureError::InvalidContainer(format!(
                "ETPF byte-5 flag bit 1 not set (flags={etpf_flags:#x})"
            )));
        }
        let tex_count = u32::from_le_bytes(
            raw_bytes[etpf_offset + 8..etpf_offset + 12]
                .try_into()
                .unwrap(),
        ) as usize;
        let etpf_area = u32::from_le_bytes(
            raw_bytes[etpf_offset + 12..etpf_offset + 16]
                .try_into()
                .unwrap(),
        );
        if tex_count > MAX_TEXTURES_PER_POOL {
            return Err(TextureError::PoolLimitExceeded(tex_count));
        }

        let records_start = etpf_offset + 16;
        let keys_start = records_start + tex_count * 16;
        let keys_end = keys_start + tex_count * 8;
        if keys_end > raw_bytes.len() {
            return Err(TextureError::InvalidContainer(
                "ETPF records or keys truncated".into(),
            ));
        }

        let mut records = Vec::with_capacity(tex_count);
        for i in 0..tex_count {
            let off = records_start + i * 16;
            let rec_bytes: [u8; 16] = raw_bytes[off..off + 16].try_into().unwrap();
            records.push(EtpfRecord::decode(&rec_bytes));
        }

        let mut keys = Vec::with_capacity(tex_count);
        let mut prev_key = 0u64;
        for i in 0..tex_count {
            let off = keys_start + i * 8;
            let key = u64::from_le_bytes(raw_bytes[off..off + 8].try_into().unwrap());
            if i > 0 {
                if key == prev_key {
                    return Err(TextureError::DuplicateKey(key));
                }
                if key < prev_key {
                    return Err(TextureError::UnsortedKeys {
                        index: i,
                        prev: prev_key,
                        curr: key,
                    });
                }
            }
            prev_key = key;
            keys.push(key);
        }

        Ok(Self {
            virtual_size,
            chunks,
            etpf_offset,
            etpf_flags,
            etpf_area,
            records,
            keys,
            raw_bytes,
        })
    }

    /// Number of textures indexed in this pool.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Returns `true` if the pool contains zero textures.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Binary search for a texture index by its 64-bit asset key.
    pub fn find_by_key(&self, key: u64) -> Option<usize> {
        self.keys.binary_search(&key).ok()
    }

    /// Compute the tiled surface layout for texture `index`.
    pub fn surface_layout(&self, index: usize) -> Result<SurfaceLayout, TextureError> {
        let rec = *self
            .records
            .get(index)
            .ok_or(TextureError::IndexOutOfBounds(index))?;
        if rec.dimension != 1 || rec.depth != 1 {
            return Err(TextureError::UnsupportedTileMode(rec.mode));
        }
        let tile_mode = TileMode::from_etpf_mode(rec.mode)?;
        compute_surface_layout(
            rec.width,
            rec.height,
            rec.total_mips(),
            rec.format,
            tile_mode,
        )
    }

    /// Whether texture `index` has the detail-level read data this converter writes for its size
    /// and format. The game reads each detail level by that data, so another value can be wrong.
    pub fn has_known_streaming_data(&self, index: usize) -> Result<bool, TextureError> {
        let layout = self.surface_layout(index)?;
        Ok(self.records[index].matches_streaming_layout(&layout))
    }

    /// Read and decompress a virtual byte range `[virt_start .. virt_start + len]` from `RDS5` chunks.
    pub fn read_virtual_range(&self, virt_start: u64, len: usize) -> Result<Vec<u8>, TextureError> {
        let virt_end = virt_start
            .checked_add(len as u64)
            .ok_or_else(|| TextureError::InvalidContainer("virtual range overflow".into()))?;
        let mut out = vec![0u8; len];
        let mut filled = 0usize;

        for pair in self.chunks.windows(2) {
            let cur = pair[0];
            let nxt = pair[1];
            let c_vstart = cur.virt_offset;
            let c_vend = nxt.virt_offset;
            if c_vend <= virt_start || c_vstart >= virt_end {
                continue;
            }
            let p_start = cur.phys_offset as usize;
            let p_end_raw = nxt.phys_offset as usize;
            let pad = usize::from(cur.padding);
            if p_end_raw < p_start + pad || p_end_raw > self.raw_bytes.len() {
                return Err(TextureError::InvalidContainer(format!(
                    "RDS5 chunk physical range [{p_start:#x}..{p_end_raw:#x}] (pad {pad}) out of bounds"
                )));
            }
            let p_end = p_end_raw - pad;
            let chunk_vlen = (c_vend - c_vstart) as usize;
            let chunk_data = match cur.codec {
                ChunkCodec::Raw => {
                    let slice = &self.raw_bytes[p_start..p_end];
                    if slice.len() < chunk_vlen {
                        let mut padded = vec![0u8; chunk_vlen];
                        padded[..slice.len()].copy_from_slice(slice);
                        padded
                    } else {
                        slice[..chunk_vlen].to_vec()
                    }
                }
                ChunkCodec::Zlib => {
                    let dec = zlib_decompress(&self.raw_bytes[p_start..p_end])
                        .map_err(|e| TextureError::Codec(e.to_string()))?;
                    if dec.len() < chunk_vlen {
                        let mut padded = vec![0u8; chunk_vlen];
                        padded[..dec.len()].copy_from_slice(&dec);
                        padded
                    } else {
                        dec
                    }
                }
                ChunkCodec::BcPack(code) => {
                    return Err(TextureError::UnsupportedCodec(code));
                }
            };

            let ov_start = virt_start.max(c_vstart);
            let ov_end = virt_end.min(c_vend);
            let copy_len = (ov_end - ov_start) as usize;
            let src_off = (ov_start - c_vstart) as usize;
            let dst_off = (ov_start - virt_start) as usize;
            out[dst_off..dst_off + copy_len]
                .copy_from_slice(&chunk_data[src_off..src_off + copy_len]);
            filled += copy_len;
        }

        if filled < len {
            return Err(TextureError::TruncatedSurface {
                expected: len,
                actual: filled,
            });
        }
        Ok(out)
    }

    /// Decode and de-tile texture at `index` into linear mip payloads.
    pub fn decode_texture(&self, index: usize) -> Result<DecodedTexture, TextureError> {
        let rec = *self
            .records
            .get(index)
            .ok_or(TextureError::IndexOutOfBounds(index))?;
        let key = self.keys[index];
        let layout = self.surface_layout(index)?;
        let tiled = self.read_virtual_range(rec.virt_offset(), layout.total_bytes)?;
        let mips = detile_surface(&tiled, &layout)?;
        Ok(DecodedTexture {
            key,
            width: rec.width,
            height: rec.height,
            format: rec.format,
            tile_mode: layout.tile_mode,
            mips,
        })
    }

    /// Decode and de-tile texture by its 64-bit asset key.
    pub fn decode_by_key(&self, key: u64) -> Result<DecodedTexture, TextureError> {
        let idx = self
            .find_by_key(key)
            .ok_or(TextureError::KeyNotFound(key))?;
        self.decode_texture(idx)
    }
}

/// Input texture to pack into a new `.ttpf` pool.
#[derive(Clone, Debug)]
pub struct TextureInput {
    pub key: u64,
    pub width: u32,
    pub height: u32,
    pub format: DxgiFormat,
    /// Optional explicit tile mode override; defaults to `choose_tile_mode`.
    pub tile_mode: Option<TileMode>,
    /// Linear mip payloads from mip 0 (largest) to smallest.
    pub mips: Vec<Vec<u8>>,
}

/// Options controlling `.ttpf` serialization.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct TtpfWriteOptions {
    /// Chunk codec: `ChunkCodec::Raw` (0) or `ChunkCodec::Zlib` (8).
    pub codec: ChunkCodec,
    /// Target virtual chunk size (must be a non-zero multiple of 4096).
    pub chunk_virtual_bytes: usize,
}

impl Default for TtpfWriteOptions {
    fn default() -> Self {
        Self {
            codec: ChunkCodec::Zlib,
            chunk_virtual_bytes: DEFAULT_CHUNK_VIRTUAL_BYTES,
        }
    }
}

/// Clean-room builder for emitting RAGE9 `.ttpf` (`RDS5` + `ETPF`) texture pools.
#[derive(Clone, Debug, Default)]
pub struct TtpfPoolBuilder {
    textures: Vec<TextureInput>,
    keys_seen: HashSet<u64>,
    reserved_keys: HashSet<u64>,
}

impl TtpfPoolBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register stock asset keys to reject accidental collisions at build time.
    pub fn with_reserved_keys(mut self, keys: impl IntoIterator<Item = u64>) -> Self {
        self.reserved_keys.extend(keys);
        self
    }

    /// Add a pre-mipmapped linear texture (BC1/BC3/BC4/BC5/BC7/RGBA8).
    pub fn add_texture(&mut self, input: TextureInput) -> Result<(), TextureError> {
        if self.textures.len() >= MAX_TEXTURES_PER_POOL {
            return Err(TextureError::PoolLimitExceeded(self.textures.len() + 1));
        }
        if self.reserved_keys.contains(&input.key) || !self.keys_seen.insert(input.key) {
            return Err(TextureError::DuplicateKey(input.key));
        }
        self.textures.push(input);
        Ok(())
    }

    /// Add an RGBA8 texture and automatically generate its full box-filter mip chain.
    pub fn add_rgba8(
        &mut self,
        key: u64,
        width: u32,
        height: u32,
        rgba8: &[u8],
    ) -> Result<(), TextureError> {
        let mips = generate_rgba8_mips(width, height, rgba8)?
            .into_iter()
            .map(|m| m.data)
            .collect();
        self.add_texture(TextureInput {
            key,
            width,
            height,
            format: DxgiFormat::R8G8B8A8Unorm,
            tile_mode: None,
            mips,
        })
    }

    /// Add a DDS texture directly (preserving its BC1/BC3/BC4/BC5/BC7/RGBA8 format and mip chain).
    pub fn add_dds(&mut self, key: u64, dds_bytes: &[u8]) -> Result<(), TextureError> {
        let parsed = parse_dds_texture(dds_bytes)?;
        self.add_texture(TextureInput {
            key,
            width: parsed.width,
            height: parsed.height,
            format: parsed.format,
            tile_mode: None,
            mips: parsed.mips,
        })
    }

    /// Add a DDS texture and automatically validate/generate at least 4 LOD mip levels
    /// so custom ped face and world textures do not vanish at normal camera distance.
    pub fn add_dds_with_lod_repair(
        &mut self,
        key: u64,
        dds_bytes: &[u8],
    ) -> Result<crate::texture::mips::LodMipValidation, TextureError> {
        let parsed = parse_dds_texture(dds_bytes)?;
        let (mips, validation) = crate::texture::mips::ensure_lod_mips(
            parsed.width,
            parsed.height,
            parsed.format,
            parsed.mips,
        )?;
        self.add_texture(TextureInput {
            key,
            width: parsed.width,
            height: parsed.height,
            format: parsed.format,
            tile_mode: None,
            mips,
        })?;
        Ok(validation)
    }

    /// Serialize the pool into a complete `.ttpf` (`RDS5` + `ETPF`) byte buffer.
    pub fn build(mut self, options: TtpfWriteOptions) -> Result<Vec<u8>, TextureError> {
        match options.codec {
            ChunkCodec::Raw | ChunkCodec::Zlib => {}
            ChunkCodec::BcPack(c) => return Err(TextureError::UnsupportedCodec(c)),
        }
        if options.chunk_virtual_bytes == 0 || !options.chunk_virtual_bytes.is_multiple_of(4096) {
            return Err(TextureError::InvalidContainer(
                "chunk_virtual_bytes must be a non-zero multiple of 4096".into(),
            ));
        }

        // Engine requires strictly ascending sorted u64 keys (sub_143BDD340).
        self.textures.sort_by_key(|t| t.key);

        let tex_count = self.textures.len();
        let etpf_virt_size = Self::index_size(tex_count);

        // Tile every texture and concatenate into the virtual texture data stream.
        let mut virt_cursor = etpf_virt_size as u64;
        let mut records = Vec::with_capacity(tex_count);
        let mut keys = Vec::with_capacity(tex_count);
        let mut tiled_data = Vec::new();

        for tex in self.textures {
            let tile_mode = tex
                .tile_mode
                .unwrap_or_else(|| choose_tile_mode(tex.width, tex.height, tex.format));
            let mip_count = tex.mips.len() as u32;
            let layout =
                compute_surface_layout(tex.width, tex.height, mip_count, tex.format, tile_mode)?;
            let tiled = tile_surface(&tex.mips, &layout)?;
            let padded_len = align_up(tiled.len(), 4096);

            let reads = MipReads::for_layout(&layout);
            let non_tail = reads.separate;
            let mips_packed = (mip_count.saturating_sub(u32::from(non_tail))).min(15) as u8;
            let rec = EtpfRecord {
                width: tex.width,
                height: tex.height,
                mips_packed,
                non_tail,
                format: tex.format,
                depth: 1,
                dimension: 1,
                mode: reads.mode,
                virt_page: (virt_cursor / 4096) as u32,
                c_high: reads.high,
                aux_d: reads.aux,
            };
            records.push(rec);
            keys.push(tex.key);

            tiled_data.extend_from_slice(&tiled);
            tiled_data.resize(tiled_data.len() + (padded_len - tiled.len()), 0);
            virt_cursor += padded_len as u64;
        }

        Self::encode_tiled(&records, &keys, &tiled_data, options)
    }

    pub(super) fn index_size(count: usize) -> usize {
        // 16B header, then 16B descriptor and 8B key per texture.
        align_up(16 + count * 24, 4096)
    }

    // Both new textures and moved pages use the same chunk table and sentinel.
    pub(super) fn encode_tiled(
        records: &[EtpfRecord],
        keys: &[u64],
        tiled_data: &[u8],
        options: TtpfWriteOptions,
    ) -> Result<Vec<u8>, TextureError> {
        let tex_count = records.len();
        let etpf_virt_size = Self::index_size(tex_count);
        let virt_cursor = (etpf_virt_size + tiled_data.len()) as u64;
        // Build ETPF index buffer (chunk 0, raw).
        let mut etpf_buf = vec![0u8; etpf_virt_size];
        etpf_buf[0..4].copy_from_slice(ETPF_MAGIC);
        etpf_buf[4..8].copy_from_slice(&ETPF_VERSION_FLAGS.to_le_bytes());
        etpf_buf[8..12].copy_from_slice(&(tex_count as u32).to_le_bytes());
        let area = (tex_count * 16) as u32;
        etpf_buf[12..16].copy_from_slice(&area.to_le_bytes());
        for (i, rec) in records.iter().enumerate() {
            let off = 16 + i * 16;
            etpf_buf[off..off + 16].copy_from_slice(&rec.encode()?);
        }
        let keys_off = 16 + tex_count * 16;
        for (i, &key) in keys.iter().enumerate() {
            let off = keys_off + i * 8;
            etpf_buf[off..off + 8].copy_from_slice(&key.to_le_bytes());
        }

        // Split texture data into virtual chunks and compress (or store raw).
        use std::borrow::Cow;
        let mut data_chunks = Vec::new();
        let mut v_off = etpf_virt_size as u64;
        for slice in tiled_data.chunks(options.chunk_virtual_bytes) {
            let (codec, payload) = match options.codec {
                ChunkCodec::Raw => (ChunkCodec::Raw, Cow::Borrowed(slice)),
                ChunkCodec::Zlib => {
                    let compressed = zlib_compress(slice);
                    if compressed.len() < slice.len() {
                        (ChunkCodec::Zlib, Cow::Owned(compressed))
                    } else {
                        (ChunkCodec::Raw, Cow::Borrowed(slice))
                    }
                }
                ChunkCodec::BcPack(c) => return Err(TextureError::UnsupportedCodec(c)),
            };
            data_chunks.push((v_off, codec, payload));
            v_off += slice.len() as u64;
        }

        // entry_count = 1 (ETPF chunk 0) + data_chunks.len() + 1 (sentinel)
        let entry_count = 1 + data_chunks.len() + 1;
        let etpf_phys_offset = align_up(0x18 + (entry_count - 1) * 8, 0x100);
        let mut entries = Vec::with_capacity(entry_count);

        // Chunk 0: ETPF index (raw, virt=0)
        let mut phys_cursor = etpf_phys_offset as u64;
        let etpf_padded = align_up(etpf_buf.len(), 256);
        let etpf_pad = (etpf_padded - etpf_buf.len()) as u16;
        entries.push(Rds5ChunkEntry {
            phys_offset: phys_cursor,
            codec: ChunkCodec::Raw,
            virt_offset: 0,
            padding: etpf_pad,
        });
        phys_cursor += etpf_padded as u64;

        // Data chunks
        for (chunk_voff, codec, payload) in &data_chunks {
            let padded = align_up(payload.len(), 256);
            let pad = (padded - payload.len()) as u16;
            entries.push(Rds5ChunkEntry {
                phys_offset: phys_cursor,
                codec: *codec,
                virt_offset: *chunk_voff,
                padding: pad,
            });
            phys_cursor += padded as u64;
        }

        // Sentinel entry
        entries.push(Rds5ChunkEntry {
            phys_offset: phys_cursor,
            codec: ChunkCodec::Raw,
            virt_offset: virt_cursor,
            padding: 0,
        });

        // Assemble final file
        let mut out = vec![0u8; phys_cursor as usize];
        out[0..4].copy_from_slice(RDS5_MAGIC);
        out[4..8].copy_from_slice(&(entry_count as u32).to_le_bytes());
        let vspace_word = RDS5_VSPACE_TOP_BYTE | (virt_cursor & ((1u64 << 56) - 1));
        out[8..16].copy_from_slice(&vspace_word.to_le_bytes());
        for (i, entry) in entries.iter().enumerate() {
            let off = 16 + i * 8;
            out[off..off + 8].copy_from_slice(&entry.encode()?.to_le_bytes());
        }

        // Copy ETPF chunk 0
        out[etpf_phys_offset..etpf_phys_offset + etpf_buf.len()].copy_from_slice(&etpf_buf);

        // Copy texture data chunks
        for (entry, (_, _, payload)) in entries[1..1 + data_chunks.len()].iter().zip(&data_chunks) {
            let off = entry.phys_offset as usize;
            out[off..off + payload.len()].copy_from_slice(payload);
        }

        Ok(out)
    }

    /// Build and write the `.ttpf` pool directly to disk.
    pub fn write_to_file(
        self,
        path: impl AsRef<Path>,
        options: TtpfWriteOptions,
    ) -> Result<usize, TextureError> {
        let bytes = self.build(options)?;
        let len = bytes.len();
        fs::write(path, bytes)?;
        Ok(len)
    }
}

#[inline]
const fn align_up(val: usize, align: usize) -> usize {
    (val + (align - 1)) & !(align - 1)
}
