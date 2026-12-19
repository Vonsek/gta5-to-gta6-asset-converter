//! RAGE9 Skeleton & Bone records + inverse bind matrix computation (spec §4).

use crate::model::{ModelError, decode_opt_sys_ptr};
use crate::rsc::{decode_sys_ptr, read_f32, read_u16, read_u32, read_u64};

#[derive(Debug, Clone, PartialEq)]
pub struct Bone {
    pub name: String,
    pub name_hash: u32,
    pub index: u16,
    pub parent: u16,        // 0xFFFF = root
    pub rotation: [f32; 4], // xyzw quaternion
    pub translation: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skeleton {
    pub sys_offset: usize,
    pub bones: Vec<Bone>,
    pub inverse_bind_matrices: Vec<[f32; 16]>,
}

fn read_cstr(sys: &[u8], off: usize) -> String {
    let end = sys[off..]
        .iter()
        .position(|&b| b == 0)
        .map(|p| off + p)
        .unwrap_or(sys.len());
    String::from_utf8_lossy(&sys[off..end]).into_owned()
}

impl Skeleton {
    pub fn parse(sys: &[u8], skel_off: usize) -> Result<Self, ModelError> {
        if skel_off + 0x70 > sys.len() {
            return Err(ModelError::Truncated("Skeleton header"));
        }
        let bone_count = read_u16(sys, skel_off + 0x6C) as usize;
        let bones_off = decode_sys_ptr(read_u64(sys, skel_off + 0x28), sys.len())
            .ok_or_else(|| ModelError::Invalid("skeleton bones ptr null/OOB".into()))?;
        let ibm_off =
            decode_opt_sys_ptr(read_u64(sys, skel_off + 0x30), sys.len(), "Skeleton.ibm")?;
        let bones_end = bone_count
            .checked_mul(0x50)
            .and_then(|n| bones_off.checked_add(n))
            .ok_or(ModelError::Truncated("Bone record"))?;
        if bones_end > sys.len() {
            return Err(ModelError::Truncated("Bone record"));
        }

        let mut bones = Vec::with_capacity(bone_count);
        for i in 0..bone_count {
            let b = bones_off + i * 0x50;
            if b + 0x50 > sys.len() {
                return Err(ModelError::Truncated("Bone record"));
            }
            let rotation = [
                read_f32(sys, b),
                read_f32(sys, b + 4),
                read_f32(sys, b + 8),
                read_f32(sys, b + 12),
            ];
            let translation = [
                read_f32(sys, b + 0x10),
                read_f32(sys, b + 0x14),
                read_f32(sys, b + 0x18),
            ];
            let name_hash = read_u32(sys, b + 0x1C);
            let scale = [
                read_f32(sys, b + 0x20),
                read_f32(sys, b + 0x24),
                read_f32(sys, b + 0x28),
            ];
            let name = decode_sys_ptr(read_u64(sys, b + 0x30), sys.len())
                .map(|no| read_cstr(sys, no))
                .unwrap_or_default();
            let parent = read_u16(sys, b + 0x46);
            let index = read_u16(sys, b + 0x48);
            bones.push(Bone {
                name,
                name_hash,
                index,
                parent,
                rotation,
                translation,
                scale,
            });
        }

        let mut inverse_bind_matrices = Vec::with_capacity(bone_count);
        if let Some(io) = ibm_off {
            for i in 0..bone_count {
                let m = io + i * 64;
                if m + 64 <= sys.len() {
                    let mut mat = [0.0f32; 16];
                    for k in 0..16 {
                        mat[k] = read_f32(sys, m + k * 4);
                    }
                    inverse_bind_matrices.push(mat);
                }
            }
        }

        Ok(Self {
            sys_offset: skel_off,
            bones,
            inverse_bind_matrices,
        })
    }
}
