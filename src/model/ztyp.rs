//! Clean-room RAGE9 binary `.ztyp` (`RSC8` + `0DRP` v`0x7A` `CMapTypes`) reader, cloner, and writer.
//!
//! Layout verified on stock `levels.rpf` `.ztyp` resources and `game_scarlett_master.exe`
//! (`MapTypesStore` at `sub_145BB1EE0`, `sub_1419CA0B0`, `sub_14258E220`):
//! - Outer container: `RSC8` (version `0x7A` = 122, `sys_chunks >= 1`, `gfx_chunks = 0`).
//! - Inner system segment: `0DRP` v`0x7A` self-describing metadata resource:
//!   - `+0x00`: `u64` 0 (vtable slot)
//!   - `+0x08`: `u64` page-map pointer (`0x50000000 | off`)
//!   - `+0x10`: `b"0DRP"` + `u32` `0x7A`
//!   - `+0x20`: `u32` `root_block_1based`
//!   - `+0x28`: `u64` struct table pointer (32 B per struct)
//!   - `+0x30`: `u64` enum table pointer (24 B per enum)
//!   - `+0x38`: `u64` instance block table pointer (16 B per block)
//!   - `+0x48`: `u16 n_structs, u16 n_enums, u16 n_blocks, u16 n_aux`
//! - `CMapTypes` (`0xD98BB561`, `0x50` B) references an array of `CBaseArchetypeDef` (`0x82D6FC83`, `0xB8` B)
//!   via a pointer-array block (`0x00000007`) using `0DRP` block pointers `(byte_off << 20) | block_1based`.

use std::collections::HashMap;

use crate::codec::joaat::joaat_lower;
use crate::codec::murmur3::rage9_asset_key;
use crate::model::{Aabb, ModelError};
use crate::rsc::header::{ResourceKind, Rsc8Container};
use crate::rsc::{ALIGN, align_up, read_f32, read_u32, read_u64};

const VIRTUAL_BASE: u64 = 0x5000_0000;

pub mod lights;

use super::odrp::OdrpLayout;
pub use super::odrp::{
    ODRP_MAGIC, ODRP_VERSION, OdrpBlockDef, OdrpMemberDef, OdrpStructDef, decode_odrp_ptr,
    encode_odrp_ptr,
};

/// Case-sensitive JOAAT of `"CMapTypes"`.
pub const HASH_CMAPTYPES: u32 = 0xD98B_B561;
/// Case-sensitive JOAAT of `"CBaseArchetypeDef"`.
pub const HASH_CBASE_ARCHETYPE_DEF: u32 = 0x82D6_FC83;
/// Stock vehicle `.ztyp` root struct hash (verified in `packs.rpf` `banshee` @ `0x9607010`, `bmx` @ `0x97AE010`).
pub const HASH_VEHICLE_PACK_ROOT: u32 = 0xD25F_FB01;
/// Stock vehicle archetype definition struct hash (`0x480` B, 161 members, `sub_14598ACE0` / `sub_1432E4A80`).
pub const HASH_VEHICLE_ARCHETYPE_DEF: u32 = 0xE59A_A857;
/// Block struct tag for `0DRP` pointer arrays (`type = 0x07`).
pub const HASH_PTR_BLOCK: u32 = 0x0000_0007;
/// Block struct tag for `0DRP` ASCII string tables (`type = 0x10`).
pub const HASH_STRING_BLOCK: u32 = 0x0000_0010;
/// `0xE59AA857` member hash for `modelName` (`+0x08`, `ty=0x42` string ptr; hashed via `sub_144F66800(5, ...)` & `(7, ...)`).
pub const MEM_VEH_MODEL_NAME: u32 = 0x0B93_9623;

/// `CBaseArchetypeDef.assetType` enum values (verified on stock `.ztyp`).
pub const ASSET_TYPE_FRAGMENT: u32 = 1; // .zft (vehicles, breakable props)
pub const ASSET_TYPE_DRAWABLE: u32 = 2; // .zdr (static props, weapons)
pub const ASSET_TYPE_DRAWABLE_DICT: u32 = 3; // .zdd

/// Default `CBaseArchetypeDef` record size (`0xB8` bytes).
pub const CBASE_ARCHETYPE_DEF_SIZE: usize = 0xB8;
/// Default `CMapTypes` root record size (`0x50` bytes).
pub const CMAPTYPES_SIZE: usize = 0x50;

/// Verified `CBaseArchetypeDef` member hashes (case-sensitive JOAAT).
pub const MEM_KEY_MODEL_NS5: u32 = 0x8BFB_6095; // +0x08 u64 (sub=5, model/archetype key)
pub const MEM_KEY_BOUNDS_NS2: u32 = 0x3594_390A; // +0x10 u64 (sub=2, physics/txd key)
pub const MEM_KEY_CLIP_NS6: u32 = 0x4101_BA4D; // +0x18 u64 (sub=6, clip dict key)
pub const MEM_KEY_DRAWABLE_NS3: u32 = 0x99D5_6B7B; // +0x20 u64 (sub=3, .zdr asset key)
pub const MEM_KEY_FRAGMENT_NS7: u32 = 0xD76A_C020; // +0x28 u64 (sub=7, .zft asset key)
pub const MEM_LOD_DIST: u32 = 0xBF74_DFA7; // +0x38 f32
pub const MEM_BB_MIN: u32 = 0xD9EF_8236; // +0x40 vec3
pub const MEM_BB_MAX: u32 = 0xE78A_A618; // +0x4C vec3
pub const MEM_BS_CENTRE: u32 = 0xD618_72FF; // +0x58 vec3
pub const MEM_BS_RADIUS: u32 = 0x82E8_C5DE; // +0x64 f32
pub const MEM_FLAGS: u32 = 0x67D2_6872; // +0x68 u32
pub const MEM_HD_TEX_DIST: u32 = 0xAD5D_5B4C; // +0x70 f32
pub const MEM_TXD_NAME: u32 = 0x66D9_CB52; // +0x74 u32 joaat_lower (external .ztd dict name)
pub const MEM_NAME: u32 = 0xE6E1_7F14; // +0x78 u32 joaat_lower
pub const MEM_CLIP_DICT: u32 = 0x1947_1791; // +0x7C u32 joaat_lower
pub const MEM_PHYSICS_DICT: u32 = 0xD3C7_17FC; // +0x80 u32 joaat_lower
pub const MEM_ASSET_TYPE: u32 = 0x0690_04B2; // +0x84 u32 enum
pub const MEM_ASSET_NAME: u32 = 0x9A77_C7C5; // +0x88 u32 joaat_lower
pub const MEM_EXTRA_DICT: u32 = 0x96B4_753E; // +0x8C u32 joaat_lower
pub const MEM_EXTENSIONS: u32 = 0xF17E_7F28; // +0x90 array

/// Default stock fragment flags observed on `CBaseArchetypeDef` with `assetType = 1`.
pub const DEFAULT_FRAGMENT_FLAGS: u32 = 0x0903_0000;
/// Default stock drawable flags observed on `CBaseArchetypeDef` with `assetType = 2`.
pub const DEFAULT_DRAWABLE_FLAGS: u32 = 0x0000_0000;

/// Decoded `CBaseArchetypeDef` record from a binary `.ztyp`.
#[derive(Debug, Clone, PartialEq)]
pub struct ArchetypeRecord {
    pub model_key: u64,
    pub bounds_key: u64,
    pub clip_key: u64,
    pub drawable_key: u64,
    pub fragment_key: u64,
    pub lod_dist: f32,
    pub bb_min: [f32; 3],
    pub bb_max: [f32; 3],
    pub bs_centre: [f32; 3],
    pub bs_radius: f32,
    pub flags: u32,
    pub name_hash: u32,
    pub physics_dict_hash: u32,
    pub asset_type: u32,
    pub asset_name_hash: u32,
}

/// Decoded binary `.ztyp` (`0DRP` v`0x7A` `CMapTypes` or stock vehicle `0xE59AA857`) document.
#[derive(Debug, Clone)]
pub struct ZtypDocument {
    pub odrp_version: u32,
    pub root_block_1based: u32,
    pub map_types_name_hash: u32,
    /// Present when this `.ztyp` contains a stock vehicle archetype def (`0xE59AA857`, `0x480` B).
    pub vehicle_model_name: Option<String>,
    pub structs: Vec<OdrpStructDef>,
    pub blocks: Vec<OdrpBlockDef>,
    pub archetypes: Vec<ArchetypeRecord>,
}

fn read_odrp_cstr(sys: &[u8], blocks: &[OdrpBlockDef], odrp_ptr: u64) -> Option<String> {
    let (blk_1based, off) = decode_odrp_ptr(odrp_ptr);
    if blk_1based == 0 || (blk_1based as usize) > blocks.len() {
        return None;
    }
    let sb = &blocks[(blk_1based - 1) as usize];
    let start = sb.sys_offset.saturating_add(off);
    let end = (sb.sys_offset + sb.byte_size as usize).min(sys.len());
    if start >= end {
        return None;
    }
    let slice = &sys[start..end];
    let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    Some(String::from_utf8_lossy(&slice[..nul]).into_owned())
}

impl ZtypDocument {
    /// True when this `.ztyp` is a real vehicle archetype resource (`0xE59AA857` -> `CVehicleModelInfo`).
    pub fn is_vehicle_ztyp(&self) -> bool {
        self.vehicle_model_name.is_some()
            || self
                .blocks
                .iter()
                .any(|b| b.struct_hash == HASH_VEHICLE_ARCHETYPE_DEF)
    }
}

/// Specification for cloning or building a custom binary `.ztyp` archetype.
#[derive(Debug, Clone)]
pub struct ZtypCloneSpec {
    /// Name hash written into `CMapTypes.name` (`joaat_lower`).
    pub ztyp_name: String,
    /// Archetype / model name (hashed via `rage9_asset_key` for `+0x08` and `joaat_lower` for `+0x78`).
    pub archetype_name: String,
    /// Underlying asset name (`.zft`/`.zdr` stem; defaults to `archetype_name`).
    pub asset_name: String,
    /// `ASSET_TYPE_FRAGMENT` (1 = `.zft`) or `ASSET_TYPE_DRAWABLE` (2 = `.zdr`).
    pub asset_type: u32,
    /// Physics dictionary name (defaults to `archetype_name`).
    pub physics_dict: Option<String>,
    /// Optional bounding box override; preserves donor bounds when `None`.
    pub bounds: Option<Aabb>,
    /// Optional LOD distance override; preserves donor `lodDist` when `None`.
    pub lod_dist: Option<f32>,
    /// Optional flags override; preserves donor flags when `None`.
    pub flags: Option<u32>,
    /// Optional donor archetype `model_key` to select as template.
    pub donor_key: Option<u64>,
}

impl ZtypCloneSpec {
    pub fn for_vehicle(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            ztyp_name: name.clone(),
            archetype_name: name.clone(),
            asset_name: name,
            asset_type: ASSET_TYPE_FRAGMENT,
            physics_dict: None,
            bounds: None,
            lod_dist: Some(250.0),
            flags: Some(DEFAULT_FRAGMENT_FLAGS),
            donor_key: None,
        }
    }

    pub fn for_prop(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            ztyp_name: name.clone(),
            archetype_name: name.clone(),
            asset_name: name,
            asset_type: ASSET_TYPE_DRAWABLE,
            physics_dict: None,
            bounds: None,
            lod_dist: Some(150.0),
            flags: None,
            donor_key: None,
        }
    }
}

fn member_offset_map(st: &OdrpStructDef) -> HashMap<u32, usize> {
    let mut map = HashMap::with_capacity(st.members.len());
    for m in &st.members {
        if m.name_hash != 0x0000_0100 {
            map.insert(m.name_hash, m.byte_offset as usize);
        }
    }
    map
}

fn read_vec3(buf: &[u8], off: usize) -> [f32; 3] {
    [
        read_f32(buf, off),
        read_f32(buf, off + 4),
        read_f32(buf, off + 8),
    ]
}

fn write_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn write_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn write_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn write_f32(buf: &mut [u8], off: usize, v: f32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn write_vec3(buf: &mut [u8], off: usize, v: [f32; 3]) {
    write_f32(buf, off, v[0]);
    write_f32(buf, off + 4, v[1]);
    write_f32(buf, off + 8, v[2]);
}

impl ZtypDocument {
    /// Parse a loose `RSC8` `.ztyp` file (or raw `0DRP` `.sys` segment if not `RSC8`-framed).
    pub fn parse_rsc8(bytes: &[u8]) -> Result<Self, ModelError> {
        if bytes.len() >= 4 && &bytes[0..4] == b"RSC8" {
            let container = Rsc8Container::from_rsc8_bytes(bytes)?;
            Self::parse_sys(&container.sys)
        } else {
            Self::parse_sys(bytes)
        }
    }

    /// Parse an inflated `0DRP` v`0x7A` system segment.
    pub fn parse_sys(sys: &[u8]) -> Result<Self, ModelError> {
        let OdrpLayout {
            version,
            root_block_1based,
            structs,
            blocks,
        } = OdrpLayout::parse(sys)?;

        // Branch 1: Stock vehicle `.ztyp` (`0xE59AA857`, 0x480 B, 161 members -> `CVehicleModelInfo`).
        if let Some(veh_blk) = blocks
            .iter()
            .find(|b| b.struct_hash == HASH_VEHICLE_ARCHETYPE_DEF && b.byte_size >= 0x30)
        {
            let name_odrp = read_u64(sys, veh_blk.sys_offset + 0x08);
            let vehicle_name = read_odrp_cstr(sys, &blocks, name_odrp).unwrap_or_default();
            let model_key = rage9_asset_key(&vehicle_name);
            let name_hash = joaat_lower(&vehicle_name);
            let archetypes = vec![ArchetypeRecord {
                model_key,
                bounds_key: 0,
                clip_key: 0,
                drawable_key: 0,
                fragment_key: model_key,
                lod_dist: 250.0,
                bb_min: [-1.5, -2.5, -0.5],
                bb_max: [1.5, 2.5, 1.5],
                bs_centre: [0.0, 0.0, 0.5],
                bs_radius: 3.1,
                flags: DEFAULT_FRAGMENT_FLAGS,
                name_hash,
                physics_dict_hash: name_hash,
                asset_type: ASSET_TYPE_FRAGMENT,
                asset_name_hash: name_hash,
            }];
            return Ok(Self {
                odrp_version: version,
                root_block_1based,
                map_types_name_hash: name_hash,
                vehicle_model_name: Some(vehicle_name),
                structs,
                blocks,
                archetypes,
            });
        }

        // Branch 2: Standard `CMapTypes` (`0xD98BB561`) + `CBaseArchetypeDef` (`0x82D6FC83`).
        let root_blk = blocks
            .iter()
            .find(|b| b.struct_hash == HASH_CMAPTYPES)
            .ok_or_else(|| {
                ModelError::Invalid(
                    "0DRP resource contains neither CMapTypes (0xD98BB561) nor vehicle def (0xE59AA857)"
                        .into(),
                )
            })?;
        let map_types_name_hash = if root_blk.byte_size >= 0x2C {
            read_u32(sys, root_blk.sys_offset + 0x28)
        } else {
            0
        };

        // Resolve CBaseArchetypeDef member offsets dynamically from schema.
        let arch_struct = structs
            .iter()
            .find(|s| s.name_hash == HASH_CBASE_ARCHETYPE_DEF);
        let arch_stride = arch_struct
            .map(|s| s.byte_size as usize)
            .unwrap_or(CBASE_ARCHETYPE_DEF_SIZE);
        let mmap = arch_struct.map(member_offset_map).unwrap_or_default();

        let off_k5 = *mmap.get(&MEM_KEY_MODEL_NS5).unwrap_or(&0x08);
        let off_k2 = *mmap.get(&MEM_KEY_BOUNDS_NS2).unwrap_or(&0x10);
        let off_k6 = *mmap.get(&MEM_KEY_CLIP_NS6).unwrap_or(&0x18);
        let off_k3 = *mmap.get(&MEM_KEY_DRAWABLE_NS3).unwrap_or(&0x20);
        let off_k7 = *mmap.get(&MEM_KEY_FRAGMENT_NS7).unwrap_or(&0x28);
        let off_lod = *mmap.get(&MEM_LOD_DIST).unwrap_or(&0x38);
        let off_bbmin = *mmap.get(&MEM_BB_MIN).unwrap_or(&0x40);
        let off_bbmax = *mmap.get(&MEM_BB_MAX).unwrap_or(&0x4C);
        let off_bsc = *mmap.get(&MEM_BS_CENTRE).unwrap_or(&0x58);
        let off_bsr = *mmap.get(&MEM_BS_RADIUS).unwrap_or(&0x64);
        let off_flags = *mmap.get(&MEM_FLAGS).unwrap_or(&0x68);
        let off_name = *mmap.get(&MEM_NAME).unwrap_or(&0x78);
        let off_phys = *mmap.get(&MEM_PHYSICS_DICT).unwrap_or(&0x80);
        let off_atype = *mmap.get(&MEM_ASSET_TYPE).unwrap_or(&0x84);
        let off_aname = *mmap.get(&MEM_ASSET_NAME).unwrap_or(&0x88);

        let max_field_end = [
            off_k5.saturating_add(8),
            off_k2.saturating_add(8),
            off_k6.saturating_add(8),
            off_k3.saturating_add(8),
            off_k7.saturating_add(8),
            off_lod.saturating_add(4),
            off_bbmin.saturating_add(12),
            off_bbmax.saturating_add(12),
            off_bsc.saturating_add(12),
            off_bsr.saturating_add(4),
            off_flags.saturating_add(4),
            off_name.saturating_add(4),
            off_phys.saturating_add(4),
            off_atype.saturating_add(4),
            off_aname.saturating_add(4),
        ]
        .into_iter()
        .max()
        .unwrap_or(0);

        let mut archetypes = Vec::new();
        for blk in blocks
            .iter()
            .filter(|b| b.struct_hash == HASH_CBASE_ARCHETYPE_DEF)
        {
            if arch_stride == 0 || max_field_end > arch_stride {
                return Err(ModelError::Invalid(
                    "CBaseArchetypeDef member offset exceeds struct stride".into(),
                ));
            }
            let count = (blk.byte_size as usize) / arch_stride;
            for i in 0..count {
                let o = blk.sys_offset + i * arch_stride;
                if o.checked_add(arch_stride).is_none_or(|e| e > sys.len()) {
                    break;
                }
                archetypes.push(ArchetypeRecord {
                    model_key: read_u64(sys, o + off_k5),
                    bounds_key: read_u64(sys, o + off_k2),
                    clip_key: read_u64(sys, o + off_k6),
                    drawable_key: read_u64(sys, o + off_k3),
                    fragment_key: read_u64(sys, o + off_k7),
                    lod_dist: read_f32(sys, o + off_lod),
                    bb_min: read_vec3(sys, o + off_bbmin),
                    bb_max: read_vec3(sys, o + off_bbmax),
                    bs_centre: read_vec3(sys, o + off_bsc),
                    bs_radius: read_f32(sys, o + off_bsr),
                    flags: read_u32(sys, o + off_flags),
                    name_hash: read_u32(sys, o + off_name),
                    physics_dict_hash: read_u32(sys, o + off_phys),
                    asset_type: read_u32(sys, o + off_atype),
                    asset_name_hash: read_u32(sys, o + off_aname),
                });
            }
        }

        Ok(Self {
            odrp_version: version,
            root_block_1based,
            map_types_name_hash,
            vehicle_model_name: None,
            structs,
            blocks,
            archetypes,
        })
    }
}

/// Clone a donor binary `.ztyp` (`RSC8` or raw `0DRP` v`0x7A` `.sys`) into a new single-archetype
/// binary `RSC8` v`0x7A` `.ztyp`, patching all keys/hashes/bounds in-place so every `0x50xxxxxx`
/// pointer and auxiliary schema table stays 100% byte-exact.
pub fn clone_ztyp_from_donor(
    donor_bytes: &[u8],
    spec: &ZtypCloneSpec,
) -> Result<Vec<u8>, ModelError> {
    let mut sys = if donor_bytes.len() >= 4 && &donor_bytes[0..4] == b"RSC8" {
        Rsc8Container::from_rsc8_bytes(donor_bytes)?.sys
    } else {
        donor_bytes.to_vec()
    };

    let doc = ZtypDocument::parse_sys(&sys)?;

    // Vehicle `.ztyp` donor (`0xD25FFB01` root + `0xE59AA857` 0x480-byte vehicle def):
    // preserves ALL 161 vehicle fields (handling, layout, audio, wheels, doors, seats, flags,
    // modkits) and patches only the `modelName` string block (`+0x08`/`+0x28`) + exact donor
    // key/joaat references inside instance data blocks.
    if doc.is_vehicle_ztyp() {
        return clone_vehicle_ztyp_sys(sys, &doc, spec);
    }

    let root_blk = doc
        .blocks
        .iter()
        .find(|b| b.struct_hash == HASH_CMAPTYPES)
        .ok_or_else(|| ModelError::Invalid("donor .ztyp missing CMapTypes block".into()))?;

    let (arch_blk_idx, arch_blk) = doc
        .blocks
        .iter()
        .enumerate()
        .find(|(_, b)| {
            b.struct_hash == HASH_CBASE_ARCHETYPE_DEF
                && b.byte_size as usize >= CBASE_ARCHETYPE_DEF_SIZE
        })
        .ok_or_else(|| ModelError::Invalid("donor .ztyp missing CBaseArchetypeDef block".into()))?;
    let arch_block_1based = (arch_blk_idx + 1) as u32;

    let arch_struct = doc
        .structs
        .iter()
        .find(|s| s.name_hash == HASH_CBASE_ARCHETYPE_DEF)
        .ok_or_else(|| {
            ModelError::Invalid("donor .ztyp missing CBaseArchetypeDef struct def".into())
        })?;
    let stride = arch_struct.byte_size as usize;
    let donor_count = (arch_blk.byte_size as usize) / stride;
    if donor_count == 0 {
        return Err(ModelError::Invalid(
            "donor CBaseArchetypeDef block is empty".into(),
        ));
    }

    // Choose donor template record: exact key match -> matching assetType -> index 0.
    let template_idx = if let Some(want_key) = spec.donor_key {
        doc.archetypes
            .iter()
            .position(|a| a.model_key == want_key)
            .unwrap_or(0)
    } else {
        doc.archetypes
            .iter()
            .position(|a| a.asset_type == spec.asset_type)
            .unwrap_or(0)
    }
    .min(donor_count - 1);

    let mut template = vec![0u8; stride];
    let src_off = arch_blk.sys_offset + template_idx * stride;
    template.copy_from_slice(&sys[src_off..src_off + stride]);

    // Patch template fields via resolved member table offsets.
    let mmap = member_offset_map(arch_struct);
    let off_k5 = *mmap.get(&MEM_KEY_MODEL_NS5).unwrap_or(&0x08);
    let off_k2 = *mmap.get(&MEM_KEY_BOUNDS_NS2).unwrap_or(&0x10);
    let off_k6 = *mmap.get(&MEM_KEY_CLIP_NS6).unwrap_or(&0x18);
    let off_k3 = *mmap.get(&MEM_KEY_DRAWABLE_NS3).unwrap_or(&0x20);
    let off_k7 = *mmap.get(&MEM_KEY_FRAGMENT_NS7).unwrap_or(&0x28);
    let off_lod = *mmap.get(&MEM_LOD_DIST).unwrap_or(&0x38);
    let off_bbmin = *mmap.get(&MEM_BB_MIN).unwrap_or(&0x40);
    let off_bbmax = *mmap.get(&MEM_BB_MAX).unwrap_or(&0x4C);
    let off_bsc = *mmap.get(&MEM_BS_CENTRE).unwrap_or(&0x58);
    let off_bsr = *mmap.get(&MEM_BS_RADIUS).unwrap_or(&0x64);
    let off_flags = *mmap.get(&MEM_FLAGS).unwrap_or(&0x68);
    let off_txd = *mmap.get(&MEM_TXD_NAME).unwrap_or(&0x74);
    let off_name = *mmap.get(&MEM_NAME).unwrap_or(&0x78);
    let off_clip = *mmap.get(&MEM_CLIP_DICT).unwrap_or(&0x7C);
    let off_phys = *mmap.get(&MEM_PHYSICS_DICT).unwrap_or(&0x80);
    let off_atype = *mmap.get(&MEM_ASSET_TYPE).unwrap_or(&0x84);
    let off_aname = *mmap.get(&MEM_ASSET_NAME).unwrap_or(&0x88);
    let off_extra_dict = *mmap.get(&MEM_EXTRA_DICT).unwrap_or(&0x8C);
    let off_ext = *mmap.get(&MEM_EXTENSIONS).unwrap_or(&0x90);

    let model_key = rage9_asset_key(&spec.archetype_name);
    let asset_key = rage9_asset_key(&spec.asset_name);
    let name_hash = joaat_lower(&spec.archetype_name);
    let asset_hash = joaat_lower(&spec.asset_name);
    // Only set external physicsDictionary when explicitly supplied; otherwise 0 so
    // `have_assets_loaded` does not wait forever for a non-existent `.zbn` / `.ztd`.
    let phys_hash = spec.physics_dict.as_deref().map(joaat_lower).unwrap_or(0);

    write_u64(&mut template, off_k5, model_key);
    // Clear donor external TXD/bounds dictionary key (`+0x10`, e.g. `0xF09C1663D83B9A1E`)
    // so `CBaseModelInfo` does not stall `have_assets_loaded` waiting on a missing stock dict.
    write_u64(&mut template, off_k2, 0);
    write_u64(&mut template, off_k6, 0);
    if spec.asset_type == ASSET_TYPE_FRAGMENT {
        write_u64(&mut template, off_k3, 0);
        write_u64(&mut template, off_k7, asset_key);
    } else {
        write_u64(&mut template, off_k3, asset_key);
        write_u64(&mut template, off_k7, 0);
    }
    if let Some(lod) = spec.lod_dist {
        write_f32(&mut template, off_lod, lod);
    }
    if let Some(bb) = spec.bounds
        && bb.is_valid()
    {
        write_vec3(&mut template, off_bbmin, bb.min);
        write_vec3(&mut template, off_bbmax, bb.max);
        write_vec3(&mut template, off_bsc, bb.center());
        write_f32(&mut template, off_bsr, bb.radius());
    }
    if let Some(flags) = spec.flags {
        write_u32(&mut template, off_flags, flags);
    }
    write_u32(&mut template, off_txd, 0);
    write_u32(&mut template, off_name, name_hash);
    write_u32(&mut template, off_clip, 0);
    write_u32(&mut template, off_phys, phys_hash);
    write_u32(&mut template, off_atype, spec.asset_type);
    write_u32(&mut template, off_aname, asset_hash);
    write_u32(&mut template, off_extra_dict, 0);
    // Clear extensions array (u64 ptr + u16 count + u16 cap) to prevent dangling refs.
    if off_ext + 16 <= stride {
        template[off_ext..off_ext + 16].fill(0);
    }

    // Write single patched record at slot 0 and zero unused donor slots (compresses cleanly).
    let arch_end = arch_blk.sys_offset + arch_blk.byte_size as usize;
    sys[arch_blk.sys_offset..arch_end].fill(0);
    sys[arch_blk.sys_offset..arch_blk.sys_offset + stride].copy_from_slice(&template);
    // Update block[arch_blk_idx].byte_size = stride (1 archetype).
    write_u32(&mut sys, arch_blk.table_entry_offset + 4, stride as u32);

    // Update the archetype pointer-array block referenced by CMapTypes + 0x18.
    let ptr_arr_odrp = read_u64(&sys, root_blk.sys_offset + 0x18);
    let (ptr_blk_1based, _) = decode_odrp_ptr(ptr_arr_odrp);
    let ptr_blk_idx = if ptr_blk_1based > 0 && (ptr_blk_1based as usize) <= doc.blocks.len() {
        (ptr_blk_1based - 1) as usize
    } else {
        doc.blocks
            .iter()
            .position(|b| b.struct_hash == HASH_PTR_BLOCK && b.byte_size >= 8)
            .ok_or_else(|| {
                ModelError::Invalid("donor .ztyp missing archetype pointer-array block".into())
            })?
    };
    let ptr_blk = doc.blocks[ptr_blk_idx];
    let ptr_end = ptr_blk.sys_offset + ptr_blk.byte_size as usize;
    sys[ptr_blk.sys_offset..ptr_end].fill(0);
    write_u64(
        &mut sys,
        ptr_blk.sys_offset,
        encode_odrp_ptr(arch_block_1based, 0),
    );
    write_u32(&mut sys, ptr_blk.table_entry_offset + 4, 8);

    // Update CMapTypes root fields: extensions=0, archetypes=(ptr_blk, 1, 1), name=joaat, deps/composites=0.
    let ro = root_blk.sys_offset;
    sys[ro + 0x08..ro + 0x18].fill(0);
    write_u64(
        &mut sys,
        ro + 0x18,
        encode_odrp_ptr((ptr_blk_idx + 1) as u32, 0),
    );
    write_u16(&mut sys, ro + 0x20, 1);
    write_u16(&mut sys, ro + 0x22, 1);
    write_u32(&mut sys, ro + 0x28, joaat_lower(&spec.ztyp_name));
    if root_blk.byte_size as usize >= CMAPTYPES_SIZE {
        sys[ro + 0x30..ro + CMAPTYPES_SIZE].fill(0);
    }

    let container =
        Rsc8Container::from_segments(ResourceKind::MapTypes.version(), sys, Vec::new())?;
    Ok(container.to_rsc8_bytes_uncompressed()?)
}

/// Clone a stock vehicle `.ztyp` (`0xD25FFB01` + `0xE59AA857`, 161 fields) in-place by
/// relocating only the `0x00000010` string block into the free 16-aligned tail (zero relocation
/// of any other block or pointer) and updating `0xE59AA857 + 0x08` (`modelName`) + exact donor
/// model key / joaat occurrences inside instance blocks.
fn clone_vehicle_ztyp_sys(
    mut sys: Vec<u8>,
    doc: &ZtypDocument,
    spec: &ZtypCloneSpec,
) -> Result<Vec<u8>, ModelError> {
    let veh_blk = doc
        .blocks
        .iter()
        .find(|b| b.struct_hash == HASH_VEHICLE_ARCHETYPE_DEF && b.byte_size >= 0x30)
        .ok_or_else(|| {
            ModelError::Invalid("donor vehicle .ztyp missing 0xE59AA857 block".into())
        })?;

    let donor_name = doc.vehicle_model_name.as_deref().unwrap_or("");
    let donor_key = rage9_asset_key(donor_name);
    let donor_joaat = joaat_lower(donor_name);

    let new_name_lower = spec.archetype_name.to_ascii_lowercase();
    let new_key = rage9_asset_key(&new_name_lower);
    let new_joaat = joaat_lower(&new_name_lower);

    // Resolve the string block pointed to by 0xE59AA857 + 0x08.
    let name_odrp = read_u64(&sys, veh_blk.sys_offset + 0x08);
    let (str_blk_1based, _) = decode_odrp_ptr(name_odrp);
    if str_blk_1based == 0 || (str_blk_1based as usize) > doc.blocks.len() {
        return Err(ModelError::Invalid(
            "donor vehicle 0xE59AA857 +0x08 does not reference a valid string block".into(),
        ));
    }
    let str_blk = doc.blocks[(str_blk_1based - 1) as usize];

    // Preserve donor `+0x28` string convention: e.g. `dominator` has empty `""` at `+0x28`
    // while `BMX` duplicates the model name at `+0x28`.
    let donor_secondary =
        read_odrp_cstr(&sys, &doc.blocks, read_u64(&sys, veh_blk.sys_offset + 0x28))
            .unwrap_or_default();
    let dup_secondary =
        !donor_secondary.is_empty() && donor_secondary.eq_ignore_ascii_case(donor_name);

    let mut new_str_buf = Vec::with_capacity(new_name_lower.len() * 2 + 2);
    new_str_buf.extend_from_slice(new_name_lower.as_bytes());
    new_str_buf.push(0);
    if dup_secondary {
        new_str_buf.extend_from_slice(new_name_lower.as_bytes());
    }
    new_str_buf.push(0);

    // Zero old string block bytes.
    let old_end = (str_blk.sys_offset + str_blk.byte_size as usize).min(sys.len());
    sys[str_blk.sys_offset..old_end].fill(0);

    // Place new string block either in-place (if it fits inside old block) or in the free 16-aligned tail.
    let new_str_off = if new_str_buf.len() <= str_blk.byte_size as usize {
        str_blk.sys_offset
    } else {
        let last_nz = sys.iter().rposition(|&b| b != 0).unwrap_or(0);
        let tail_off = align_up(last_nz + 1, ALIGN);
        if tail_off + new_str_buf.len() > sys.len() {
            let new_len = align_up(tail_off + new_str_buf.len(), ALIGN);
            sys.resize(new_len, 0);
        }
        tail_off
    };
    sys[new_str_off..new_str_off + new_str_buf.len()].copy_from_slice(&new_str_buf);

    // Update string block table entry (byte_size + virtual ptr).
    write_u32(
        &mut sys,
        str_blk.table_entry_offset + 4,
        new_str_buf.len() as u32,
    );
    write_u64(
        &mut sys,
        str_blk.table_entry_offset + 8,
        VIRTUAL_BASE + new_str_off as u64,
    );

    // Update 0xE59AA857 + 0x08 (modelName) and +0x28 (secondary string).
    write_u64(
        &mut sys,
        veh_blk.sys_offset + 0x08,
        encode_odrp_ptr(str_blk_1based, 0),
    );
    write_u64(
        &mut sys,
        veh_blk.sys_offset + 0x28,
        encode_odrp_ptr(str_blk_1based, (new_name_lower.len() + 1) as u64),
    );
    // Clear `0xE59AA857 + 0xA8` (`hasLoAsset` = 1 on stock `dominator`/`bmx`).
    // On `--console series-s` (`byte_1492E32E0 == 1`), `sub_1432E56F0` and `sub_1437711B0`
    // redirect `modelName` -> `"%s_lo"` when `+0xA8 == 1`, causing custom vehicles without a
    // `*_lo.zft` file to lose their FragmentStore link (invisible mesh / seat_failed).
    if veh_blk.byte_size as usize > 0xA8 {
        sys[veh_blk.sys_offset + 0xA8] = 0;
    }

    // Remap exact donor_key (u64) and donor_joaat (u32) occurrences inside auxiliary instance
    // blocks (skipping schema tables, string blocks, and `0xE59AA857` itself so stock donor
    // `handlingId`/`gameName` hashes at `+0xAC`/`+0xB0` stay valid in `handling.meta`).
    if !donor_name.is_empty() && donor_key != new_key {
        let old_k = donor_key.to_le_bytes();
        let new_k = new_key.to_le_bytes();
        let old_j = donor_joaat.to_le_bytes();
        let new_j = new_joaat.to_le_bytes();
        for blk in &doc.blocks {
            if blk.struct_hash == HASH_STRING_BLOCK {
                continue;
            }
            let start = blk.sys_offset;
            let end = (start + blk.byte_size as usize).min(sys.len());
            if end <= start {
                continue;
            }
            // Aligned 8-byte scan for u64 murmur3 keys
            let mut o = start;
            while o + 8 <= end {
                if sys[o..o + 8] == old_k {
                    sys[o..o + 8].copy_from_slice(&new_k);
                }
                o += 8;
            }
            // Preserve donor handlingId/gameName inside 0xE59AA857 (+0xAC/+0xB0).
            if blk.struct_hash == HASH_VEHICLE_ARCHETYPE_DEF {
                continue;
            }
            // Aligned 4-byte scan for u32 joaat hashes
            let mut o4 = start;
            while o4 + 4 <= end {
                if sys[o4..o4 + 4] == old_j {
                    sys[o4..o4 + 4].copy_from_slice(&new_j);
                }
                o4 += 4;
            }
        }
    }

    let container =
        Rsc8Container::from_segments(ResourceKind::MapTypes.version(), sys, Vec::new())?;
    Ok(container.to_rsc8_bytes_uncompressed()?)
}

/// Build a self-contained synthetic binary `RSC8` + `0DRP` v`0x7A` `.ztyp` when no stock donor
/// `.ztyp` file is present (e.g. clean CI runs). Uses the exact `CMapTypes` + `CBaseArchetypeDef`
/// binary layout verified on stock `levels.rpf` `.ztyp` resources.
pub fn build_synthetic_ztyp(spec: &ZtypCloneSpec) -> Result<Vec<u8>, ModelError> {
    // Layout (all virtual pointers = VIRTUAL_BASE | offset):
    // 0x0000..0x0060 : 0DRP v0x7A header (96 B)
    // 0x0060..0x0118 : block[2] CBaseArchetypeDef[1] (0xB8 B)
    // 0x0120..0x0128 : block[1] pointer array[1] (8 B, padded to 16 B)
    // 0x0130..0x0180 : block[0] CMapTypes (0x50 B)
    // 0x0180..0x01B0 : block table (3 * 16 B = 48 B)
    // 0x01B0..0x01D0 : page map (header + system chunk address, padded)
    // 0x01D0..0x0260 : CMapTypes member table (9 * 16 B = 144 B)
    // 0x0260..0x0410 : CBaseArchetypeDef member table (27 * 16 B = 432 B)
    // 0x0410..0x0450 : struct table (2 * 32 B = 64 B)
    const OFF_ARCH: usize = 0x0060;
    const OFF_PTRS: usize = 0x0120;
    const OFF_ROOT: usize = 0x0130;
    const OFF_BLKTBL: usize = 0x0180;
    const OFF_PM: usize = 0x01B0;
    const OFF_MEM_CMAP: usize = 0x01D0;
    const OFF_MEM_ARCH: usize = 0x0260;
    const OFF_STTBL: usize = 0x0410;
    let total_len = align_up(OFF_STTBL + 64, ALIGN);
    let mut sys = vec![0u8; total_len];

    // 0DRP v0x7A header
    write_u64(&mut sys, 0x08, VIRTUAL_BASE + OFF_PM as u64);
    sys[0x10..0x14].copy_from_slice(&ODRP_MAGIC);
    write_u32(&mut sys, 0x14, ODRP_VERSION);
    write_u32(&mut sys, 0x20, 1); // root block 1-based = block[0]
    write_u64(&mut sys, 0x28, VIRTUAL_BASE + OFF_STTBL as u64);
    write_u64(&mut sys, 0x30, 0); // 0 enums
    write_u64(&mut sys, 0x38, VIRTUAL_BASE + OFF_BLKTBL as u64);
    write_u16(&mut sys, 0x48, 2); // n_structs
    write_u16(&mut sys, 0x4A, 0); // n_enums
    write_u16(&mut sys, 0x4C, 3); // n_blocks
    write_u16(&mut sys, 0x4E, 0); // n_aux

    // Populate CBaseArchetypeDef[0] at OFF_ARCH
    let model_key = rage9_asset_key(&spec.archetype_name);
    let asset_key = rage9_asset_key(&spec.asset_name);
    let name_hash = joaat_lower(&spec.archetype_name);
    let asset_hash = joaat_lower(&spec.asset_name);
    let phys_hash = spec.physics_dict.as_deref().map(joaat_lower).unwrap_or(0);
    let bb = spec.bounds.filter(|b| b.is_valid()).unwrap_or(Aabb {
        min: [-1.5, -2.5, -0.5],
        max: [1.5, 2.5, 1.5],
    });
    let lod = spec.lod_dist.unwrap_or(150.0);
    let flags = spec
        .flags
        .unwrap_or(if spec.asset_type == ASSET_TYPE_FRAGMENT {
            DEFAULT_FRAGMENT_FLAGS
        } else {
            DEFAULT_DRAWABLE_FLAGS
        });

    write_u64(&mut sys, OFF_ARCH + 0x08, model_key);
    write_u64(&mut sys, OFF_ARCH + 0x10, 0);
    write_u64(&mut sys, OFF_ARCH + 0x18, 0);
    if spec.asset_type == ASSET_TYPE_FRAGMENT {
        write_u64(&mut sys, OFF_ARCH + 0x28, asset_key);
    } else {
        write_u64(&mut sys, OFF_ARCH + 0x20, asset_key);
    }
    write_f32(&mut sys, OFF_ARCH + 0x38, lod);
    write_vec3(&mut sys, OFF_ARCH + 0x40, bb.min);
    write_vec3(&mut sys, OFF_ARCH + 0x4C, bb.max);
    write_vec3(&mut sys, OFF_ARCH + 0x58, bb.center());
    write_f32(&mut sys, OFF_ARCH + 0x64, bb.radius());
    write_u32(&mut sys, OFF_ARCH + 0x68, flags);
    write_f32(&mut sys, OFF_ARCH + 0x70, 50.0); // hdTextureDist
    write_u32(&mut sys, OFF_ARCH + 0x78, name_hash);
    write_u32(&mut sys, OFF_ARCH + 0x80, phys_hash);
    write_u32(&mut sys, OFF_ARCH + 0x84, spec.asset_type);
    write_u32(&mut sys, OFF_ARCH + 0x88, asset_hash);

    // Pointer array block[1] -> block[2] (1-based = 3) offset 0
    write_u64(&mut sys, OFF_PTRS, encode_odrp_ptr(3, 0));

    // CMapTypes root block[0]
    write_u64(&mut sys, OFF_ROOT + 0x18, encode_odrp_ptr(2, 0));
    write_u16(&mut sys, OFF_ROOT + 0x20, 1);
    write_u16(&mut sys, OFF_ROOT + 0x22, 1);
    write_u32(&mut sys, OFF_ROOT + 0x28, joaat_lower(&spec.ztyp_name));

    // Block table (3 entries)
    // block[0]: CMapTypes
    write_u32(&mut sys, OFF_BLKTBL, HASH_CMAPTYPES);
    write_u32(&mut sys, OFF_BLKTBL + 4, CMAPTYPES_SIZE as u32);
    write_u64(&mut sys, OFF_BLKTBL + 8, VIRTUAL_BASE + OFF_ROOT as u64);
    // block[1]: pointer array
    write_u32(&mut sys, OFF_BLKTBL + 16, HASH_PTR_BLOCK);
    write_u32(&mut sys, OFF_BLKTBL + 20, 8);
    write_u64(&mut sys, OFF_BLKTBL + 24, VIRTUAL_BASE + OFF_PTRS as u64);
    // block[2]: CBaseArchetypeDef
    write_u32(&mut sys, OFF_BLKTBL + 32, HASH_CBASE_ARCHETYPE_DEF);
    write_u32(&mut sys, OFF_BLKTBL + 36, CBASE_ARCHETYPE_DEF_SIZE as u32);
    write_u64(&mut sys, OFF_BLKTBL + 40, VIRTUAL_BASE + OFF_ARCH as u64);

    // Page map (1 sys chunk, 0 gfx chunks)
    sys[OFF_PM + 8] = 1;
    sys[OFF_PM + 9] = 0;

    // Member tables (matching verified stock schema)
    let write_mem = |buf: &mut [u8],
                     base: usize,
                     idx: usize,
                     h: u32,
                     off: u32,
                     ty: u8,
                     sub: u8,
                     rf: u16,
                     ext: u32| {
        let o = base + idx * 16;
        write_u32(buf, o, h);
        write_u32(buf, o + 4, off);
        buf[o + 8] = ty;
        buf[o + 9] = sub;
        write_u16(buf, o + 10, rf);
        write_u32(buf, o + 12, ext);
    };

    let cmap_mems: [(u32, u32, u8, u8, u16, u32); 9] = [
        (0x0000_0100, 0x00, 0x07, 0x00, 0, 0),
        (MEM_EXTENSIONS, 0x08, 0x52, 0x00, 0, 0),
        (0x0000_0100, 0x00, 0x07, 0x00, 0, 0),
        (0x018A_3B1B, 0x18, 0x52, 0x00, 2, 0),
        (MEM_NAME, 0x28, 0x4A, 0x00, 0, 0),
        (0x0000_0100, 0x00, 0x4A, 0x00, 0, 0),
        (0x3C6F_8844, 0x30, 0x52, 0x00, 5, 0),
        (0x0000_0100, 0x00, 0x05, 0x00, 0, 0x46AD_6DFF),
        (0x65E9_D4EB, 0x40, 0x52, 0x00, 7, 0),
    ];
    for (i, &(h, off, ty, sub, rf, ext)) in cmap_mems.iter().enumerate() {
        write_mem(&mut sys, OFF_MEM_CMAP, i, h, off, ty, sub, rf, ext);
    }

    let arch_mems: [(u32, u32, u8, u8, u16, u32); 27] = [
        (MEM_KEY_MODEL_NS5, 0x08, 0x4F, 0x05, 0, 0),
        (MEM_KEY_BOUNDS_NS2, 0x10, 0x4F, 0x02, 0, 0),
        (MEM_KEY_CLIP_NS6, 0x18, 0x4F, 0x06, 0, 0),
        (MEM_KEY_DRAWABLE_NS3, 0x20, 0x4F, 0x03, 0, 0),
        (MEM_KEY_FRAGMENT_NS7, 0x28, 0x4F, 0x07, 0, 0),
        (0xC067_A638, 0x30, 0x17, 0x00, 0, 0),
        (MEM_LOD_DIST, 0x38, 0x21, 0x00, 0, 0),
        (0x6C15_23E4, 0x3C, 0x15, 0x00, 0, 0),
        (MEM_BB_MIN, 0x40, 0x32, 0x00, 0, 0),
        (MEM_BB_MAX, 0x4C, 0x32, 0x00, 0, 0),
        (MEM_BS_CENTRE, 0x58, 0x32, 0x00, 0, 0),
        (MEM_BS_RADIUS, 0x64, 0x21, 0x00, 0, 0),
        (MEM_FLAGS, 0x68, 0x15, 0x00, 0, 0),
        (0x8F21_5E15, 0x6C, 0x15, 0x00, 0, 0),
        (MEM_HD_TEX_DIST, 0x70, 0x21, 0x00, 0, 0),
        (0x66D9_CB52, 0x74, 0x4A, 0x00, 0, 0),
        (MEM_NAME, 0x78, 0x4A, 0x00, 0, 0),
        (MEM_CLIP_DICT, 0x7C, 0x4A, 0x00, 0, 0),
        (MEM_PHYSICS_DICT, 0x80, 0x4A, 0x00, 0, 0),
        (MEM_ASSET_TYPE, 0x84, 0x62, 0x00, 0, 0x76BA_F7C7),
        (MEM_ASSET_NAME, 0x88, 0x4A, 0x00, 0, 0),
        (0x96B4_753E, 0x8C, 0x4A, 0x00, 0, 0),
        (0x0000_0100, 0x00, 0x07, 0x00, 0, 0),
        (MEM_EXTENSIONS, 0x90, 0x52, 0x00, 22, 0),
        (0x9A7B_6E6D, 0xA0, 0x17, 0x00, 0, 0),
        (0x1B60_404D, 0xA8, 0x08, 0x00, 0, 0),
        (0x07D1_64A8, 0xB0, 0x62, 0x00, 0, 0x0795_25DA),
    ];
    for (i, &(h, off, ty, sub, rf, ext)) in arch_mems.iter().enumerate() {
        write_mem(&mut sys, OFF_MEM_ARCH, i, h, off, ty, sub, rf, ext);
    }

    // Struct table (2 entries * 32 B)
    write_u32(&mut sys, OFF_STTBL, HASH_CMAPTYPES);
    write_u32(&mut sys, OFF_STTBL + 4, 0x5F69_E035);
    write_u32(&mut sys, OFF_STTBL + 8, 0x0300);
    write_u64(&mut sys, OFF_STTBL + 16, VIRTUAL_BASE + OFF_MEM_CMAP as u64);
    write_u32(&mut sys, OFF_STTBL + 24, CMAPTYPES_SIZE as u32);
    write_u16(&mut sys, OFF_STTBL + 30, 9);

    write_u32(&mut sys, OFF_STTBL + 32, HASH_CBASE_ARCHETYPE_DEF);
    write_u32(&mut sys, OFF_STTBL + 36, 0x5EA0_EAC2);
    write_u32(&mut sys, OFF_STTBL + 40, 0x0300);
    write_u64(&mut sys, OFF_STTBL + 48, VIRTUAL_BASE + OFF_MEM_ARCH as u64);
    write_u32(&mut sys, OFF_STTBL + 56, CBASE_ARCHETYPE_DEF_SIZE as u32);
    write_u16(&mut sys, OFF_STTBL + 62, 27);

    let container =
        Rsc8Container::from_segments(ResourceKind::MapTypes.version(), sys, Vec::new())?;
    Ok(container.to_rsc8_bytes_uncompressed()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stock_dir() -> std::path::PathBuf {
        std::env::var_os("AMERICASM_TEST_ZTYP_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local-samples/stock-ztyp")
            })
    }

    #[test]
    fn synthetic_ztyp_roundtrips_vehicle_and_prop() {
        let veh_spec = ZtypCloneSpec::for_vehicle("am_proofcar");
        let veh_bytes = build_synthetic_ztyp(&veh_spec).unwrap();
        assert_eq!(&veh_bytes[0..4], b"RSC8");
        assert_eq!(veh_bytes[4], 0x7A);
        let veh_c = Rsc8Container::from_rsc8_bytes(&veh_bytes).unwrap();
        assert_eq!(veh_bytes.len(), 16 + veh_c.sys.len());
        let parsed = ZtypDocument::parse_rsc8(&veh_bytes).unwrap();
        assert_eq!(parsed.odrp_version, 0x7A);
        assert_eq!(parsed.map_types_name_hash, joaat_lower("am_proofcar"));
        assert_eq!(parsed.archetypes.len(), 1);
        let a = &parsed.archetypes[0];
        assert_eq!(a.model_key, rage9_asset_key("am_proofcar"));
        assert_eq!(a.fragment_key, rage9_asset_key("am_proofcar"));
        assert_eq!(a.drawable_key, 0);
        assert_eq!(a.bounds_key, 0);
        assert_eq!(a.physics_dict_hash, 0);
        assert_eq!(a.asset_type, ASSET_TYPE_FRAGMENT);
        assert_eq!(a.name_hash, joaat_lower("am_proofcar"));

        // Clone the synthetic vehicle ztyp into a prop ztyp via clone_ztyp_from_donor
        let mut prop_spec = ZtypCloneSpec::for_prop("am_proofprop");
        prop_spec.bounds = Some(Aabb {
            min: [-2.0, -4.0, 0.0],
            max: [2.0, 4.0, 1.5],
        });
        let prop_bytes = clone_ztyp_from_donor(&veh_bytes, &prop_spec).unwrap();
        let prop_c = Rsc8Container::from_rsc8_bytes(&prop_bytes).unwrap();
        assert_eq!(prop_bytes.len(), 16 + prop_c.sys.len());
        let parsed_prop = ZtypDocument::parse_rsc8(&prop_bytes).unwrap();
        assert_eq!(parsed_prop.archetypes.len(), 1);
        let p = &parsed_prop.archetypes[0];
        assert_eq!(p.model_key, rage9_asset_key("am_proofprop"));
        assert_eq!(p.drawable_key, rage9_asset_key("am_proofprop"));
        assert_eq!(p.fragment_key, 0);
        assert_eq!(p.bounds_key, 0);
        assert_eq!(p.physics_dict_hash, 0);
        assert_eq!(p.asset_type, ASSET_TYPE_DRAWABLE);
        assert_eq!(p.bb_min, [-2.0, -4.0, 0.0]);
        assert_eq!(p.bb_max, [2.0, 4.0, 1.5]);
    }

    #[test]
    fn parse_sys_rejects_oob_header_pointers() {
        let veh_bytes = build_synthetic_ztyp(&ZtypCloneSpec::for_prop("am_oob_test")).unwrap();
        let mut sys = Rsc8Container::from_rsc8_bytes(&veh_bytes).unwrap().sys;
        // Inject an OOB virtual pointer at +0x40 (exact truncated banshee failure mode)
        write_u64(&mut sys, 0x40, VIRTUAL_BASE + 0x20000);
        let err = ZtypDocument::parse_sys(&sys).expect_err("OOB +0x40 pointer must fail");
        assert!(
            err.to_string().contains("out of bounds"),
            "unexpected error message: {err}"
        );
    }

    #[test]
    fn stock_ztyp_donor_clone_roundtrips_cleanly() {
        let stock_path = stock_dir().join("stock_prop.ztyp");
        if !stock_path.exists() {
            return;
        }
        let donor = std::fs::read(&stock_path).unwrap();
        let orig = ZtypDocument::parse_rsc8(&donor).unwrap();
        assert!(!orig.archetypes.is_empty());

        let spec = ZtypCloneSpec::for_prop("am_proofprop");
        let cloned = clone_ztyp_from_donor(&donor, &spec).unwrap();
        assert_eq!(&cloned[0..4], b"RSC8");
        let container = Rsc8Container::from_rsc8_bytes(&cloned).unwrap();
        assert_eq!(
            cloned.len(),
            16 + container.sys.len(),
            "cloned loose .ztyp must be uncompressed RSC8 (16 + sys)"
        );
        let reparsed = ZtypDocument::parse_rsc8(&cloned).unwrap();
        assert_eq!(reparsed.archetypes.len(), 1);
        assert_eq!(
            reparsed.archetypes[0].model_key,
            rage9_asset_key("am_proofprop")
        );
        assert_eq!(
            reparsed.archetypes[0].drawable_key,
            rage9_asset_key("am_proofprop")
        );
        assert_eq!(reparsed.archetypes[0].fragment_key, 0);
        assert_eq!(
            reparsed.archetypes[0].bounds_key, 0,
            "standalone prop must zero external +0x10 dictionary key"
        );
        assert_eq!(
            reparsed.archetypes[0].physics_dict_hash, 0,
            "standalone prop must zero external physicsDictionary hash"
        );
        assert_eq!(reparsed.archetypes[0].asset_type, ASSET_TYPE_DRAWABLE);
    }

    #[test]
    fn stock_vehicle_ztyp_donor_clone_roundtrips_cleanly() {
        let stock_dir = stock_dir();
        for (fname, expected_donor) in [
            ("stock_vehicle.ztyp", "dominator"),
            ("stock_vehicle_bmx.ztyp", "BMX"),
        ] {
            let stock_path = stock_dir.join(fname);
            if !stock_path.exists() {
                continue;
            }
            let donor = std::fs::read(&stock_path).unwrap();
            let orig = ZtypDocument::parse_rsc8(&donor).unwrap();
            assert!(orig.is_vehicle_ztyp());
            assert_eq!(orig.vehicle_model_name.as_deref(), Some(expected_donor));

            let spec = ZtypCloneSpec::for_vehicle("am_proofcar");
            let cloned = clone_ztyp_from_donor(&donor, &spec).unwrap();
            assert_eq!(&cloned[0..4], b"RSC8");
            assert_eq!(cloned[4], 0x7A);
            let container = Rsc8Container::from_rsc8_bytes(&cloned).unwrap();
            assert_eq!(
                cloned.len(),
                16 + container.sys.len(),
                "cloned vehicle loose .ztyp ({fname}) must be uncompressed RSC8 (16 + sys)"
            );
            let reparsed = ZtypDocument::parse_rsc8(&cloned).unwrap();
            assert!(reparsed.is_vehicle_ztyp());
            assert_eq!(reparsed.vehicle_model_name.as_deref(), Some("am_proofcar"));
            assert_eq!(reparsed.archetypes.len(), 1);
            assert_eq!(
                reparsed.archetypes[0].model_key,
                rage9_asset_key("am_proofcar")
            );
            assert_eq!(
                reparsed.archetypes[0].fragment_key,
                rage9_asset_key("am_proofcar")
            );
            assert_eq!(reparsed.archetypes[0].asset_type, ASSET_TYPE_FRAGMENT);
            // Verify Series-S `_lo` redirect flag (+0xA8) is cleared and donor handlingId (+0xAC) preserved.
            let vblk = reparsed
                .blocks
                .iter()
                .find(|b| b.struct_hash == HASH_VEHICLE_ARCHETYPE_DEF)
                .unwrap();
            assert_eq!(
                container.sys[vblk.sys_offset + 0xA8],
                0,
                "0xE59AA857 +0xA8 (hasLoAsset) must be 0 so Series-S does not redirect to *_lo.zft"
            );
            assert_eq!(
                read_u32(&container.sys, vblk.sys_offset + 0xAC),
                joaat_lower(expected_donor),
                "0xE59AA857 +0xAC (donor handlingId) must be preserved"
            );
        }
    }
}
