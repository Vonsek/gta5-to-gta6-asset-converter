//! RAGE9 RSC8 resource container, virtual segment layout, block graph, and pointer relinker.

pub mod header;
pub mod relinker;

use crate::codec::CodecError;

/// Virtual base address of the system segment (CPU-side structs, pointers, metadata).
pub const SYS_BASE: u64 = 0x5000_0000;
/// Virtual base address of the graphics segment (GPU vertex/index buffers).
pub const GFX_BASE: u64 = 0x6000_0000;
/// Chunk split granularity: 64 KiB for big chunk, remainder (< 64 KiB) in tail chunk.
pub const BIG_CHUNK_UNIT: usize = 65_536;
/// Alignment for all resource blocks and chunk sizes.
pub const ALIGN: usize = 16;

#[derive(Debug)]
pub enum RscError {
    BadMagic,
    InvalidHeader(String),
    VersionMismatch {
        kind: &'static str,
        expected: u8,
        actual: u8,
    },
    SegmentTooLarge {
        segment: &'static str,
        size: usize,
    },
    OutOfBounds {
        segment: &'static str,
        offset: usize,
        len: usize,
    },
    UnclaimedBytes {
        count: usize,
        first: usize,
    },
    Codec(CodecError),
}

#[inline]
pub fn align_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

#[inline]
pub fn read_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
pub fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

#[inline]
pub fn read_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

#[inline]
pub fn read_f32(buf: &[u8], off: usize) -> f32 {
    f32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

#[inline]
pub fn write_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

#[inline]
pub fn write_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
pub fn write_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

#[inline]
pub fn write_f32(buf: &mut [u8], off: usize, v: f32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
pub fn decode_sys_ptr(ptr: u64, sys_len: usize) -> Option<usize> {
    if ptr >= SYS_BASE {
        let off = (ptr - SYS_BASE) as usize;
        if off < sys_len {
            return Some(off);
        }
    }
    None
}

#[inline]
pub fn decode_gfx_ptr(ptr: u64, gfx_len: usize) -> Option<usize> {
    if ptr >= GFX_BASE {
        let off = (ptr - GFX_BASE) as usize;
        if off <= gfx_len {
            return Some(off);
        }
    }
    None
}

impl From<CodecError> for RscError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}
impl std::fmt::Display for RscError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for RscError {}
pub mod block_graph;
