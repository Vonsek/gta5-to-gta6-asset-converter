//! RAGE9 ShaderGroup, Shader, Parameter Info, and 64-bit TextureKey references (spec §5).

use crate::model::{ModelError, decode_opt_sys_ptr};
use crate::rsc::{decode_sys_ptr, read_u16, read_u32, read_u64};

/// Standard RAGE9 vehicle paint/body shader effect hash (`bmx`, `banshee`: `standard_vehicle_2lyr_clearcoat`).
/// WARNING: vehicle-only shader! Assigning this to a non-vehicle prop (`CBaseModelInfo` type != 5)
/// causes `CCustomShaderEffectVehicle` (`sub_14319BB30`) to return `0` -> NULL effect crash at `title+0x49542e4`.
pub const SHADER_EFFECT_VEHICLE_BODY: u32 = 0x4AA3_8282;
/// Verified standalone RAGE9 prop shader effect hash (`anm_car_wash`, `amb_lights`, `core`,
/// `ent_core`, `exp_core`, `veh_core`, `weap_core` `.zdr` in `data.rpf`): 1 texture, 1 param, 40 B buffer.
pub const SHADER_EFFECT_PROP_STANDARD: u32 = 0xB5D4_7C70;
/// Diffuse texture parameter hash for `SHADER_EFFECT_PROP_STANDARD` (`0xB5D47C70`).
pub const PARAM_HASH_PROP_DIFFUSE: u32 = 0xC8E8_C282;
/// Always-resident stock texture key from `anm_car_wash.#dr` used when a standalone prop has no custom `.ttpf`.
pub const FALLBACK_PROP_TEXTURE_KEY: u64 = 0x5D7A_3A87_CC19_967D;
/// The texture key a material slot holds when it samples no texture (`docs/FORMAT.txt`, Models).
pub const NO_TEXTURE_KEY: u64 = 0x5D7A_3A87_CC19_967D;
/// Known parameter name hashes for texture slots (spec §5).
pub const PARAM_HASH_BUMP_NORMAL: u32 = 0x1E77_BF4C;
pub const PARAM_HASH_SPECULAR: u32 = 0xC6F4_6E79;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderParamEntry {
    pub name_hash: u32,
    pub data: u32,
}

impl ShaderParamEntry {
    pub fn is_texture_slot(&self) -> bool {
        (self.data & 0x3) == 0
    }

    pub fn texture_slot_index(&self) -> usize {
        ((self.data >> 2) & 0xFF) as usize
    }

    pub fn value_byte_offset(&self) -> usize {
        ((self.data >> 8) & 0xFFFF) as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextureRef {
    pub sys_offset: usize,
    pub desc_offset: usize,
    pub asset_key: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shader {
    pub sys_offset: usize,
    pub effect_hash: u32,
    pub tag: [u8; 4],
    pub render_bucket: u8,
    pub bucket_mask: u16,
    pub texture_count: u8,
    pub param_count: u8,
    pub params: Vec<ShaderParamEntry>,
    pub textures: Vec<Option<TextureRef>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderGroup {
    pub sys_offset: usize,
    pub embedded_texdict_off: Option<usize>,
    pub shaders: Vec<Shader>,
}

impl ShaderGroup {
    pub fn parse(sys: &[u8], sg_off: usize) -> Result<Self, ModelError> {
        if sg_off + 0x20 > sys.len() {
            return Err(ModelError::Truncated("ShaderGroup"));
        }
        let embedded_texdict_off = decode_opt_sys_ptr(
            read_u64(sys, sg_off + 0x08),
            sys.len(),
            "ShaderGroup.embedded_texdict",
        )?;
        let shaders_arr_off = decode_opt_sys_ptr(
            read_u64(sys, sg_off + 0x10),
            sys.len(),
            "ShaderGroup.shaders",
        )?;
        let count = read_u16(sys, sg_off + 0x18) as usize;

        let mut shaders = Vec::new();
        if let Some(arr) = shaders_arr_off {
            let arr_end = count
                .checked_mul(8)
                .and_then(|n| arr.checked_add(n))
                .ok_or(ModelError::Truncated("ShaderGroup pointer array"))?;
            if arr_end > sys.len() {
                return Err(ModelError::Truncated("ShaderGroup pointer array"));
            }
            shaders.reserve(count);
            for i in 0..count {
                let sh_off =
                    decode_sys_ptr(read_u64(sys, arr + i * 8), sys.len()).ok_or_else(|| {
                        ModelError::Invalid(format!("null/OOB shader ptr at index {i}"))
                    })?;
                shaders.push(parse_shader(sys, sh_off)?);
            }
        }

        Ok(Self {
            sys_offset: sg_off,
            embedded_texdict_off,
            shaders,
        })
    }
}

fn parse_shader(sys: &[u8], sh_off: usize) -> Result<Shader, ModelError> {
    if sh_off + 64 > sys.len() {
        return Err(ModelError::Truncated("Shader (64B)"));
    }
    let effect_hash = read_u32(sys, sh_off);
    let tag = [
        sys[sh_off + 4],
        sys[sh_off + 5],
        sys[sh_off + 6],
        sys[sh_off + 7],
    ];
    let tex_arr_off =
        decode_opt_sys_ptr(read_u64(sys, sh_off + 0x10), sys.len(), "Shader.textures")?;
    let info_off = decode_opt_sys_ptr(read_u64(sys, sh_off + 0x20), sys.len(), "Shader.info")?;
    let render_bucket = sys[sh_off + 0x39];
    let bucket_mask = read_u16(sys, sh_off + 0x3C);

    let mut texture_count = 0u8;
    let mut param_count = 0u8;
    let mut params = Vec::new();
    if let Some(io) = info_off
        && io + 8 <= sys.len()
    {
        texture_count = sys[io + 1];
        param_count = sys[io + 4];
        for k in 0..param_count as usize {
            let entry_off = io + 8 + k * 8;
            if entry_off + 8 <= sys.len() {
                params.push(ShaderParamEntry {
                    name_hash: read_u32(sys, entry_off),
                    data: read_u32(sys, entry_off + 4),
                });
            }
        }
    }

    let mut textures = Vec::with_capacity(texture_count as usize);
    if let Some(ta) = tex_arr_off {
        for i in 0..texture_count as usize {
            if ta + (i + 1) * 8 > sys.len() {
                break;
            }
            if let Some(tex_off) = decode_sys_ptr(read_u64(sys, ta + i * 8), sys.len())
                && tex_off + 0x38 <= sys.len()
                && let Some(desc_off) = decode_sys_ptr(read_u64(sys, tex_off + 0x30), sys.len())
                && desc_off + 16 <= sys.len()
                && read_u64(sys, desc_off) & 7 == 5
            {
                let asset_key = read_u64(sys, desc_off + 8);
                textures.push(Some(TextureRef {
                    sys_offset: tex_off,
                    desc_offset: desc_off,
                    asset_key,
                }));
                continue;
            }
            textures.push(None);
        }
    }

    Ok(Shader {
        sys_offset: sh_off,
        effect_hash,
        tag,
        render_bucket,
        bucket_mask,
        texture_count,
        param_count,
        params,
        textures,
    })
}
