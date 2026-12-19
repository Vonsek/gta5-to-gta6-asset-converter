//! Shared metadata tables for binary map types and placements.
use super::ModelError;
use crate::rsc::{decode_sys_ptr, read_u16, read_u32, read_u64};

/// `0DRP` magic bytes at system segment `+0x10`.
pub const ODRP_MAGIC: [u8; 4] = *b"0DRP";
/// `0DRP` version (`0x7A` = 122).
pub const ODRP_VERSION: u32 = 0x7A;

/// Decoded `0DRP` struct descriptor (32 bytes on disk).
#[derive(Debug, Clone)]
pub struct OdrpStructDef {
    pub name_hash: u32,
    pub signature: u32,
    pub flags: u32,
    pub member_offset: usize,
    pub byte_size: u32,
    pub member_count: u16,
    pub members: Vec<OdrpMemberDef>,
}

/// Decoded `0DRP` member descriptor (16 bytes on disk).
#[derive(Debug, Clone, Copy)]
pub struct OdrpMemberDef {
    pub name_hash: u32,
    pub byte_offset: u32,
    pub field_type: u8,
    pub subtype: u8,
    pub reference: u16,
    pub extra: u32,
}

/// Decoded `0DRP` instance block descriptor (16 bytes on disk).
#[derive(Debug, Clone, Copy)]
pub struct OdrpBlockDef {
    pub struct_hash: u32,
    pub byte_size: u32,
    pub sys_offset: usize,
    /// Offset of this 16-byte entry inside the `0DRP` block table.
    pub table_entry_offset: usize,
}

/// Encode a `0DRP` intra-resource block pointer `(byte_offset << 20) | block_1based`.
#[inline]
pub const fn encode_odrp_ptr(block_1based: u32, byte_offset: u64) -> u64 {
    (byte_offset << 20) | (block_1based as u64 & 0xF_FFFF)
}

/// Decode a `0DRP` intra-resource block pointer into `(block_1based, byte_offset)`.
#[inline]
pub const fn decode_odrp_ptr(ptr: u64) -> (u32, usize) {
    let block_1based = (ptr & 0xF_FFFF) as u32;
    let byte_offset = (ptr >> 20) as usize;
    (block_1based, byte_offset)
}

pub(super) struct OdrpLayout {
    pub version: u32,
    pub root_block_1based: u32,
    pub structs: Vec<OdrpStructDef>,
    pub blocks: Vec<OdrpBlockDef>,
}
impl OdrpLayout {
    pub fn parse(sys: &[u8]) -> Result<Self, ModelError> {
        if sys.len() < 0x60 {
            return Err(ModelError::Truncated("0DRP header"));
        }
        if sys[0x10..0x14] != ODRP_MAGIC {
            return Err(ModelError::Invalid(format!(
                "missing 0DRP magic at +0x10 (got {:02X?})",
                &sys[0x10..0x14]
            )));
        }
        let version = read_u32(sys, 0x14);
        if version != ODRP_VERSION {
            return Err(ModelError::Invalid(format!(
                "unsupported 0DRP version {version:#x} (expected {ODRP_VERSION:#x})"
            )));
        }

        let root_block_1based = read_u32(sys, 0x20);
        let st_ptr = read_u64(sys, 0x28);
        let en_ptr = read_u64(sys, 0x30);
        let blk_ptr = read_u64(sys, 0x38);
        let n_structs = read_u16(sys, 0x48) as usize;
        let n_enums = read_u16(sys, 0x4A) as usize;
        let n_blocks = read_u16(sys, 0x4C) as usize;

        // Validate every non-zero header virtual pointer strictly `< 0x50000000 + sys.len()`
        // (`datResource::PointerFixup` asserts at `title+0x04da6315` if `ptr >= sys_end`).
        for hdr_off in [0x08usize, 0x28, 0x30, 0x38, 0x40, 0x50] {
            let p = read_u64(sys, hdr_off);
            if p != 0 && decode_sys_ptr(p, sys.len()).is_none() {
                return Err(ModelError::Invalid(format!(
                    "0DRP header pointer at +{hdr_off:#x} ({p:#x}) is out of bounds for sys len {:#x}",
                    sys.len()
                )));
            }
        }
        if en_ptr != 0 {
            let en_off = decode_sys_ptr(en_ptr, sys.len()).ok_or_else(|| {
                ModelError::Invalid("0DRP enum table pointer out of range".into())
            })?;
            if en_off + n_enums * 24 > sys.len() {
                return Err(ModelError::Truncated("0DRP enum table"));
            }
            for i in 0..n_enums {
                let vptr = read_u64(sys, en_off + i * 24 + 8);
                if vptr != 0 && decode_sys_ptr(vptr, sys.len()).is_none() {
                    return Err(ModelError::Invalid(format!(
                        "0DRP enum[{i}] value pointer {vptr:#x} out of range"
                    )));
                }
            }
        }

        let st_off = decode_sys_ptr(st_ptr, sys.len())
            .ok_or_else(|| ModelError::Invalid("0DRP struct table pointer out of range".into()))?;
        let blk_off = decode_sys_ptr(blk_ptr, sys.len())
            .ok_or_else(|| ModelError::Invalid("0DRP block table pointer out of range".into()))?;

        if st_off
            .checked_add(n_structs.saturating_mul(32))
            .is_none_or(|e| e > sys.len())
        {
            return Err(ModelError::Truncated("0DRP struct table"));
        }
        if blk_off
            .checked_add(n_blocks.saturating_mul(16))
            .is_none_or(|e| e > sys.len())
        {
            return Err(ModelError::Truncated("0DRP block table"));
        }

        let mut structs = Vec::with_capacity(n_structs);
        for i in 0..n_structs {
            let o = st_off + i * 32;
            let name_hash = read_u32(sys, o);
            let signature = read_u32(sys, o + 4);
            let flags = read_u32(sys, o + 8);
            let mptr = read_u64(sys, o + 16);
            let byte_size = read_u32(sys, o + 24);
            let member_count = read_u16(sys, o + 30);
            let moff = decode_sys_ptr(mptr, sys.len()).ok_or_else(|| {
                ModelError::Invalid(format!(
                    "struct {name_hash:#010x} member pointer out of range"
                ))
            })?;
            if moff
                .checked_add((member_count as usize).saturating_mul(16))
                .is_none_or(|e| e > sys.len())
            {
                return Err(ModelError::Truncated("0DRP member table"));
            }
            let mut members = Vec::with_capacity(member_count as usize);
            for j in 0..member_count as usize {
                let mo = moff + j * 16;
                members.push(OdrpMemberDef {
                    name_hash: read_u32(sys, mo),
                    byte_offset: read_u32(sys, mo + 4),
                    field_type: sys[mo + 8],
                    subtype: sys[mo + 9],
                    reference: read_u16(sys, mo + 10),
                    extra: read_u32(sys, mo + 12),
                });
            }
            structs.push(OdrpStructDef {
                name_hash,
                signature,
                flags,
                member_offset: moff,
                byte_size,
                member_count,
                members,
            });
        }

        let mut blocks = Vec::with_capacity(n_blocks);
        for i in 0..n_blocks {
            let o = blk_off + i * 16;
            let struct_hash = read_u32(sys, o);
            let byte_size = read_u32(sys, o + 4);
            let ptr = read_u64(sys, o + 8);
            let sys_offset = decode_sys_ptr(ptr, sys.len()).ok_or_else(|| {
                ModelError::Invalid(format!("block[{i}] pointer {ptr:#x} out of range"))
            })?;
            if sys_offset
                .checked_add(byte_size as usize)
                .is_none_or(|e| e > sys.len())
            {
                return Err(ModelError::Truncated("0DRP instance block"));
            }
            blocks.push(OdrpBlockDef {
                struct_hash,
                byte_size,
                sys_offset,
                table_entry_offset: o,
            });
        }

        Ok(Self {
            version,
            root_block_1based,
            structs,
            blocks,
        })
    }
}
