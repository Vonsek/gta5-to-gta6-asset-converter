//! Static high-detail subset of the V4 RSC7 importer, using the inventory reader.
//! A bad pointer, material, declaration or triangle invalidates the whole asset.
use super::fragment::{Binding, Pose};
use crate::codec::joaat::joaat_lower;
use crate::model::{
    drawable::DrawableMeshInput,
    geometry::{DecodedVertices, compute_pos_quantisation},
};
use crate::rsc7::{Resource, Result, bytes, half, pointer, word};
use crate::texture::{DxgiFormat, TextureInput, custom_texture_key};
use crate::textures;
use std::collections::{BTreeMap, BTreeSet};

const ROOT: usize = 0x5000_0000;

pub struct Building {
    pub meshes: Vec<DrawableMeshInput>,
    pub diffuse: Vec<u64>,
    pub textures: BTreeMap<String, TextureInput>,
    pub auxiliary: usize,
}

pub(super) fn load_images(
    pack: &str,
    r: &Resource,
    sources: Vec<textures::Texture>,
    images: &mut BTreeMap<String, TextureInput>,
    bytes_left: &mut usize,
    missing: Option<&BTreeSet<String>>,
) -> Result<()> {
    for tex in sources {
        let obj = r.segment(tex.address, 120)?;
        let name = r.name(pointer(obj, 40)?)?;
        if missing.is_some_and(|names| !names.contains(&name)) {
            continue;
        }
        *bytes_left = bytes_left
            .checked_sub(tex.size)
            .ok_or("building textures exceed 128 MiB")?;
        let format = match tex.format {
            0x31545844 => DxgiFormat::Bc1Unorm,
            0x33545844 => DxgiFormat::Bc2Unorm,
            0x35545844 => DxgiFormat::Bc3Unorm,
            21 => DxgiFormat::B8G8R8A8Unorm,
            0x31495441 => DxgiFormat::Bc4Unorm,
            0x32495441 => DxgiFormat::Bc5Unorm,
            _ => return Err(format!("unsupported building format {:#x}", tex.format)),
        };
        let width = tex.width as u32;
        let height = tex.height as u32;
        let mut pixels = r.segment(pointer(obj, 112)?, tex.size)?;
        let mut mips = Vec::new();
        for level in 0..tex.levels {
            let len = format
                .mip_linear_bytes(width >> level, height >> level)
                .ok_or("bad mip size")?;
            let (mip, tail) = pixels.split_at_checked(len).ok_or("short mip")?;
            mips.push(mip.to_vec());
            pixels = tail;
        }
        if !pixels.is_empty() {
            return Err("unclaimed mip bytes".into());
        }
        let input = TextureInput {
            key: custom_texture_key(pack, &name),
            width,
            height,
            format,
            mips,
            tile_mode: None,
        };
        if images.insert(name.clone(), input).is_some() {
            return Err(format!("ambiguous texture {name}"));
        }
    }
    Ok(())
}

pub(super) fn floats<const N: usize>(data: &[u8], at: usize) -> Result<[f32; N]> {
    let mut result = [0.; N];
    for (i, v) in result.iter_mut().enumerate() {
        *v = f32::from_le_bytes(bytes(data, at + 4 * i)?);
        if !v.is_finite() {
            return Err("non-finite vertex attribute".into());
        }
    }
    Ok(result)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UvPolicy {
    Strict,
    Repair,
}

// Only used for a missing UV. Project onto the plane perpendicular to the
// dominant normal component at one repeat per eight local units.
fn planar_uv([x, y, z]: [f32; 3], normal: [f32; 3]) -> [f32; 2] {
    let [a, b, c] = normal.map(f32::abs);
    let xy = if c >= a && c >= b {
        [x, y]
    } else if a >= b {
        [y, z]
    } else {
        [x, z]
    };
    xy.map(|v| v * 0.125)
}

fn geometry(
    r: &Resource,
    addr: usize,
    shader_index: u16,
    uv_policy: UvPolicy,
    repaired: &mut usize,
    binding: Binding,
) -> Result<DrawableMeshInput> {
    let g = r.segment(addr, 128)?;
    let vb = r.segment(pointer(g, 24)?, 56)?;
    let ib = r.segment(pointer(g, 56)?, 24)?;
    let decl = r.segment(pointer(vb, 48)?, 16)?;
    let stride = half(vb, 8)?;
    // PC declarations store attributes in bit order. Color 1 shifts
    // UV0 by four bytes. A tangent, when present, follows all UV channels.
    let layout = word(decl, 0)?;
    let color_bytes = if layout & 0x20 == 0 { 4 } else { 8 };
    let binding = binding.for_geometry(r, g, layout)?;
    let weighted = matches!(binding, Binding::Weighted(_) | Binding::BlendedAtRest);
    let normal_start = if weighted { 20 } else { 12 };
    let uv_start = normal_start + 12 + color_bytes;
    let has_tangent = layout & 0x4000 != 0;
    let uv_count = ((layout >> 6) & 0xff).count_ones() as usize;
    let expected_stride = uv_start + 8 * uv_count + 16 * usize::from(has_tangent);
    let supported = if weighted {
        matches!(layout, 0x5f | 0x405f | 0x7f | 0x407f | 0xff)
    } else {
        matches!(
            layout,
            0x59 | 0x79 | 0xd9 | 0x1d9 | 0x7d9 | 0xfd9 | 0x4059 | 0x4079 | 0x40d9 | 0x41d9 | 0x4c59
        )
    };
    if !supported || expected_stride != stride
        || u32::from(decl[7]) != layout.count_ones()
        || half(decl, 4)? != stride
        || word(decl, 8)? != 0x55996996
        // The final nibble encodes channel 15. These declarations do not use it.
        || (word(decl, 12)? & 0x0fff_ffff) != 0x0755_5555
    {
        return Err(format!(
            "unsupported vertex declaration {:#x}, stride {stride}",
            word(decl, 0)?
        ));
    }
    let count = word(vb, 24)? as usize;
    let alias = pointer(vb, 16)?;
    let data = pointer(vb, 32)?;
    let cache = pointer(g, 120)?;
    // A system-resident static buffer can carry an old, non-resource
    // process address in the geometry cache. Never follow it. A genuine
    // resource pointer must still agree with the buffer's resident data.
    let cached_address = !weighted
        && alias == 0
        && (ROOT..0x6000_0000).contains(&data)
        && (0x1_0000..ROOT).contains(&cache)
        && cache.is_multiple_of(4)
        && half(g, 112)? == stride;
    if count == 0
        || count != half(g, 96)?
        || data == 0
        || (alias != 0 && alias != data)
        || (cache != data && !cached_address)
    {
        return Err("inconsistent vertex buffer".into());
    }
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut tangents = Vec::new();
    let mut colors = Vec::new();
    let mut uv = Vec::new();
    for row in r.segment(data, count * stride)?.chunks_exact(stride) {
        positions.push(binding.position(row)?);
        normals.push(binding.direction(floats(row, normal_start)?));
        colors.push(bytes(row, normal_start + 12)?);
        let coords = [
            f32::from_le_bytes(bytes(row, uv_start)?),
            f32::from_le_bytes(bytes(row, uv_start + 4)?),
        ];
        if coords.iter().all(|v| v.is_finite()) {
            uv.push(coords);
        } else if uv_policy == UvPolicy::Repair {
            *repaired += 1;
            uv.push(planar_uv(positions[uv.len()], normals[uv.len()]));
        } else {
            return Err("non-finite UV coordinate".into());
        }
        if has_tangent {
            let [x, y, z, sign] = floats(row, stride - 16)?;
            let [x, y, z] = binding.direction([x, y, z]);
            tangents.push([x, y, z, sign]);
        }
    }
    let indices = word(ib, 8)? as usize;
    if indices == 0
        || !indices.is_multiple_of(3)
        || indices != word(g, 88)? as usize
        || indices / 3 != word(g, 92)? as usize
        || indices / 3 > 1_000_000
    {
        return Err("inconsistent or oversized triangle list".into());
    }
    let mut triangles = Vec::new();
    for row in r.segment(pointer(ib, 16)?, indices * 2)?.chunks_exact(6) {
        let t = [half(row, 0)?, half(row, 2)?, half(row, 4)?];
        if t.iter().any(|&v| v >= count) {
            return Err("index outside vertex buffer".into());
        }
        triangles.push(t.map(|v| v as u32));
    }
    let (pos_bias, pos_scale, thin_axis) = compute_pos_quantisation(&positions);
    let vertices = DecodedVertices {
        positions,
        normals,
        tangents,
        uvs: [uv, vec![], vec![], vec![]],
        colors: [colors, vec![], vec![]],
        blend_indices: vec![],
        blend_weights: vec![],
        second_tangents: vec![],
        has_slot33: false,
        pos_bias,
        pos_scale,
        thin_axis,
        uv_scale: 4.,
    };
    Ok(DrawableMeshInput {
        vertices,
        triangles,
        shader_index,
    })
}

fn pointers<'a>(
    r: &'a Resource,
    owner: &[u8],
    field: usize,
) -> Result<std::slice::ChunksExact<'a, u8>> {
    let count = half(owner, field + 8)?;
    if count == 0 || count > 4096 {
        return Err("empty or oversized pointer list".into());
    }
    Ok(r.segment(pointer(owner, field)?, count * 8)?
        .chunks_exact(8))
}

pub struct StaticMaterial {
    /// Hash of the source shader's name, such as `spec` or `emissive`.
    pub name_hash: u32,
    pub diffuse: String,
    pub auxiliary: Vec<(u32, String)>,
}

pub struct StaticDrawable {
    pub repaired_uvs: usize,
    pub materials: Vec<StaticMaterial>,
    pub meshes: Vec<DrawableMeshInput>,
}

/// Read a standalone YDR, or one YDD member by its 32-bit dictionary key.
/// All virtual pointers are still relative to the enclosing RSC7 segments.
pub fn read_static(drawable: &Resource, member: Option<u32>) -> Result<StaticDrawable> {
    read_with_policy(drawable, member, UvPolicy::Strict)
}

pub(super) fn read_with_policy(
    drawable: &Resource,
    member: Option<u32>,
    uv_policy: UvPolicy,
) -> Result<StaticDrawable> {
    let address = match member {
        None => ROOT,
        Some(hash) => textures::member(drawable, hash)?,
    };
    read_primary(drawable, drawable.segment(address, 96)?, None, uv_policy)
}

/// Read the intact high-detail primary drawable from a prop YFT in bind pose.
pub fn read_static_fragment(drawable: &Resource) -> Result<StaticDrawable> {
    fragment_with_policy(drawable, UvPolicy::Strict)
}

pub(super) fn fragment_with_policy(
    drawable: &Resource,
    uv_policy: UvPolicy,
) -> Result<StaticDrawable> {
    let address = pointer(drawable.segment(ROOT, 56)?, 48)?;
    let root = drawable.segment(address, 240)?;
    let pose = Pose::read(drawable, root)?;
    read_primary(drawable, root, Some(&pose), uv_policy)
}

/// The four LOD lists of a standalone YDR by level, high detail first. A level the source
/// lacks is an empty list.
pub struct SourceLods {
    pub materials: Vec<StaticMaterial>,
    pub lods: Vec<Vec<DrawableMeshInput>>,
}

pub fn read_lods(drawable: &Resource) -> Result<SourceLods> {
    let root = drawable.segment(ROOT, 112)?;
    let (slots, materials) = read_shaders(drawable, root)?;
    let mut lods = Vec::new();
    for field in [80, 88, 96, 104] {
        lods.push(if pointer(root, field)? == 0 {
            Vec::new()
        } else {
            read_lod(
                drawable,
                root,
                field,
                &slots,
                None,
                UvPolicy::Strict,
                &mut 0,
            )?
        });
    }
    Ok(SourceLods { materials, lods })
}

/// Each source shader's material slot (`None` for a separate foliage proxy) and the materials.
fn read_shaders(
    drawable: &Resource,
    root: &[u8],
) -> Result<(Vec<Option<u16>>, Vec<StaticMaterial>)> {
    let group = drawable.segment(pointer(root, 16)?, 32)?;
    let mut slots = Vec::new();
    let mut materials = Vec::new();
    for shader in pointers(drawable, group, 16)? {
        let sh = drawable.segment(pointer(shader, 0)?, 24)?;
        let n = usize::from(sh[16]);
        let hash_offset = half(sh, 20)?;
        if hash_offset < 16 * n {
            return Err("bad shader parameter length".into());
        }
        let params = drawable.segment(pointer(sh, 0)?, hash_offset + 4 * n)?;
        let mut diffuse = None;
        let mut auxiliary = Vec::new();
        for i in 0..n {
            if params[16 * i] != 0 {
                continue;
            }
            let object = drawable.segment(pointer(params, 16 * i + 8)?, 48)?;
            let name = drawable.name(pointer(object, 40)?)?;
            let role = word(params, hash_offset + i * 4)?;
            if role == joaat_lower("DiffuseSampler") || role == joaat_lower("TextureSampler_layer0")
            {
                if diffuse.replace(name).is_some() {
                    return Err("multiple diffuse samplers".into());
                }
            } else {
                auxiliary.push((role, name));
            }
        }
        // A separate foliage proxy has no diffuse image. Preserve the
        // original slot numbering until the model's render mask is known.
        if diffuse.is_none() && auxiliary.is_empty() && word(sh, 8)? == 0xe5d7af85 {
            slots.push(None);
            continue;
        }
        slots.push(Some(
            u16::try_from(materials.len()).map_err(|_| "too many shaders")?,
        ));
        materials.push(StaticMaterial {
            name_hash: word(sh, 8)?,
            diffuse: diffuse.ok_or("no diffuse sampler")?,
            auxiliary,
        });
    }
    Ok((slots, materials))
}

fn read_primary(
    drawable: &Resource,
    root: &[u8],
    pose: Option<&Pose>,
    uv_policy: UvPolicy,
) -> Result<StaticDrawable> {
    let mut repaired_uvs = 0;
    let (slots, materials) = read_shaders(drawable, root)?;
    let meshes = read_lod(
        drawable,
        root,
        80,
        &slots,
        pose,
        uv_policy,
        &mut repaired_uvs,
    )?;
    Ok(StaticDrawable {
        materials,
        meshes,
        repaired_uvs,
    })
}

/// The meshes of the LOD list at `field` of the drawable `root`.
fn read_lod(
    drawable: &Resource,
    root: &[u8],
    field: usize,
    slots: &[Option<u16>],
    pose: Option<&Pose>,
    uv_policy: UvPolicy,
    repaired_uvs: &mut usize,
) -> Result<Vec<DrawableMeshInput>> {
    let mut meshes = Vec::new();
    let mut vertices_left = 1_000_000usize;
    let mut triangles_left = 1_000_000usize;
    let lod = drawable.segment(pointer(root, field)?, 16)?;
    let mut visible_foliage = false;
    let mut separate_proxy = false;
    for model in pointers(drawable, lod, 0)? {
        let m = drawable.segment(pointer(model, 0)?, 45)?;
        let binding = match pose {
            Some(p) => p.binding(m)?,
            None => Binding::Drawable {
                skeleton: pointer(root, 24)?,
                skin: m[41],
                bone: m[43],
            },
        };
        let geoms = pointers(drawable, m, 8)?;
        let material_map = drawable.segment(pointer(m, 32)?, 2 * geoms.len())?;
        let mut mapped = Vec::with_capacity(geoms.len());
        for i in 0..geoms.len() {
            let slot = half(material_map, 2 * i)?;
            mapped.push(*slots.get(slot).ok_or("shader index out of range")?);
        }
        if m[44] == 0xe2 && mapped.contains(&None) {
            separate_proxy = true;
            continue;
        }
        visible_foliage |= m[44] == 0xfd && !mapped.is_empty();
        for (geo, slot) in geoms.zip(mapped) {
            let slot = slot.ok_or("no diffuse sampler on visible geometry")?;
            if meshes.len() >= 4096 {
                return Err("too many building geometries".into());
            }
            let mesh = geometry(
                drawable,
                pointer(geo, 0)?,
                slot,
                uv_policy,
                repaired_uvs,
                binding,
            )?;
            triangles_left = triangles_left
                .checked_sub(mesh.triangles.len())
                .ok_or("building triangle budget exceeded")?;
            let start = meshes.len();
            super::partition::append_source(mesh, &mut meshes).map_err(|e| e.to_string())?;
            if meshes.len() > 4096 {
                return Err("too many building geometries after partitioning".into());
            }
            for part in &meshes[start..] {
                vertices_left = vertices_left
                    .checked_sub(part.vertices.positions.len())
                    .ok_or("building vertex budget exceeded")?;
            }
        }
    }
    if slots.contains(&None) && !(separate_proxy && visible_foliage) {
        return Err("unpaired foliage proxy".into());
    }
    Ok(meshes)
}

pub fn import(
    pack: &str,
    drawable: &Resource,
    dictionary: &Resource,
    parents: &[std::path::PathBuf],
) -> Result<Building> {
    let mut textures = BTreeMap::new();
    // Account for aliased pointers too. Small inputs may reference the same buffers many times.
    let mut budget = 128 * 1024 * 1024;
    load_images(
        pack,
        dictionary,
        textures::inspect(dictionary, "ytd")?.textures,
        &mut textures,
        &mut budget,
        None,
    )?;
    load_images(
        pack,
        drawable,
        textures::inspect(drawable, "ydr")?.textures,
        &mut textures,
        &mut budget,
        None,
    )?;
    let StaticDrawable {
        materials, meshes, ..
    } = read_static(drawable, None)?;
    let mut diffuse = Vec::new();
    let mut auxiliary = 0;
    let mut missing = BTreeSet::new();
    for material in materials {
        diffuse.push(custom_texture_key(pack, &material.diffuse));
        if !textures.contains_key(&material.diffuse) {
            missing.insert(material.diffuse);
        }
        for (role, name) in material.auxiliary {
            if role != joaat_lower("BumpSampler") && role != joaat_lower("SpecSampler") {
                return Err(format!("unsupported sampler {role:#x}"));
            }
            auxiliary += 1;
            if !textures.contains_key(&name) {
                missing.insert(name);
            }
        }
    }
    // Resolve only outstanding shader names, nearest ancestor first.
    for path in parents {
        if missing.is_empty() {
            break;
        }
        let parent =
            super::load(path, 13).map_err(|e| format!("parent {}: {e}", path.display()))?;
        load_images(
            pack,
            &parent,
            textures::inspect(&parent, "ytd")?.textures,
            &mut textures,
            &mut budget,
            Some(&missing),
        )?;
        missing.retain(|name| !textures.contains_key(name));
    }
    if !missing.is_empty() {
        return Err(format!(
            "missing texture(s): {}",
            missing.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(Building {
        meshes,
        diffuse,
        textures,
        auxiliary,
    })
}
