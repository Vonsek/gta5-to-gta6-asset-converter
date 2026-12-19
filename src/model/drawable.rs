//! RAGE9 Drawable (272B), LOD, Model (56B), and Geometry (160B) parser & standalone `.zdr` writer.

use std::collections::BTreeMap;

use crate::model::geometry::{
    DecodedVertices, VertexLayout, decode_soa_vertices, encode_diffuse_vertices,
};
use crate::model::material::ShaderGroup;
use crate::model::meshlet::ClusteredIndexBuffer;
use crate::model::skeleton::Skeleton;
use crate::model::{Aabb, ModelError, decode_opt_sys_ptr};
use crate::rsc::block_graph::BlockKind;
use crate::rsc::header::{ResourceKind, Rsc8Container};
use crate::rsc::relinker::SegmentBuilder;
use crate::rsc::{
    decode_gfx_ptr, decode_sys_ptr, read_f32, read_u16, read_u32, read_u64, write_f32, write_u16,
    write_u32, write_u64,
};

#[derive(Debug, Clone)]
pub struct GeometryRecord {
    pub sys_offset: usize,
    pub vb_record_offset: usize,
    pub layout_offset: usize,
    pub index_desc_offset: usize,
    pub ib_record_offset: usize,
    pub shader_index: u16,
    pub bone_count: u32,
    pub geom_hash: u64,
    pub vb_gfx_offset: usize,
    pub vb_byte_len: usize,
    pub ib_gfx_offset: usize,
    pub ib_byte_len: usize,
    pub cluster_count: u16,
    pub tri_count: u16,
    pub bind_flags: u32,
    pub layout: VertexLayout,
}

impl GeometryRecord {
    pub const SIZE: usize = 160;

    /// Decode this geometry's SOA vertex streams from the graphics segment.
    pub fn decode_vertices(&self, gfx: &[u8]) -> Result<DecodedVertices, ModelError> {
        let end = self
            .vb_gfx_offset
            .checked_add(self.vb_byte_len)
            .ok_or(ModelError::Truncated("geometry VB slice in gfx"))?;
        if end > gfx.len() {
            return Err(ModelError::Truncated("geometry VB slice in gfx"));
        }
        decode_soa_vertices(&gfx[self.vb_gfx_offset..end], &self.layout)
    }

    /// Decode this geometry's clustered index buffer from the graphics segment.
    pub fn decode_indices(&self, gfx: &[u8]) -> Result<ClusteredIndexBuffer, ModelError> {
        let end = self
            .ib_gfx_offset
            .checked_add(self.ib_byte_len)
            .ok_or(ModelError::Truncated("geometry IB slice in gfx"))?;
        if end > gfx.len() {
            return Err(ModelError::Truncated("geometry IB slice in gfx"));
        }
        ClusteredIndexBuffer::decode(&gfx[self.ib_gfx_offset..end])
    }
}

#[derive(Debug, Clone)]
pub struct ModelRecord {
    pub sys_offset: usize,
    pub bone_count: u16,
    pub flags: u32,
    pub bounds: Vec<Aabb>,
    pub bone_palette: Vec<u32>,
    pub geometries: Vec<GeometryRecord>,
}

impl ModelRecord {
    pub const SIZE: usize = 56;
}

#[derive(Debug, Clone)]
pub struct LodRecord {
    pub level: usize,
    pub sys_offset: usize,
    pub distance: f32,
    pub models: Vec<ModelRecord>,
}

#[derive(Debug, Clone)]
pub struct Drawable {
    pub sys_offset: usize,
    pub name: String,
    pub bounding_radius: f32,
    pub bounds: Aabb,
    pub render_mask: u32,
    pub shader_group: Option<ShaderGroup>,
    pub skeleton: Option<Skeleton>,
    pub lods: Vec<LodRecord>,
}

impl Drawable {
    pub const SIZE: usize = 272;

    pub fn parse(sys: &[u8], gfx_len: usize, off: usize) -> Result<Self, ModelError> {
        if off + Self::SIZE > sys.len() {
            return Err(ModelError::Truncated("Drawable (272B)"));
        }
        let sg = decode_opt_sys_ptr(
            read_u64(sys, off + 0x10),
            sys.len(),
            "Drawable.shader_group",
        )?
        .map(|sg_off| ShaderGroup::parse(sys, sg_off))
        .transpose()?;
        let skel = decode_opt_sys_ptr(read_u64(sys, off + 0x18), sys.len(), "Drawable.skeleton")?
            .map(|sk_off| Skeleton::parse(sys, sk_off))
            .transpose()?;

        let bounding_radius = read_f32(sys, off + 0x2C);
        let bounds = Aabb {
            min: [
                read_f32(sys, off + 0x30),
                read_f32(sys, off + 0x34),
                read_f32(sys, off + 0x38),
            ],
            max: [
                read_f32(sys, off + 0x40),
                read_f32(sys, off + 0x44),
                read_f32(sys, off + 0x48),
            ],
        };
        let render_mask = read_u32(sys, off + 0x80);
        let name = decode_opt_sys_ptr(read_u64(sys, off + 0xA8), sys.len(), "Drawable.name")?
            .map(|no| {
                let end = sys[no..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| no + p)
                    .unwrap_or(sys.len());
                String::from_utf8_lossy(&sys[no..end]).into_owned()
            })
            .unwrap_or_default();

        let mut lods = Vec::new();
        for level in 0..4 {
            let lod_ptr = read_u64(sys, off + 0x50 + level * 8);
            let Some(lod_off) = decode_opt_sys_ptr(lod_ptr, sys.len(), "Drawable.lod")? else {
                continue;
            };
            if lod_off + 12 > sys.len() {
                return Err(ModelError::Truncated("LOD record"));
            }
            let model_arr_off =
                decode_opt_sys_ptr(read_u64(sys, lod_off), sys.len(), "Lod.models")?;
            let model_count = read_u16(sys, lod_off + 8) as usize;
            let distance = read_f32(sys, off + 0x70 + level * 4);

            let mut models = Vec::new();
            if let Some(ma) = model_arr_off {
                let arr_bytes = model_count
                    .checked_mul(8)
                    .and_then(|n| ma.checked_add(n))
                    .ok_or(ModelError::Truncated("LOD model pointer array"))?;
                if arr_bytes > sys.len() {
                    return Err(ModelError::Truncated("LOD model pointer array"));
                }
                models.reserve(model_count);
                for mi in 0..model_count {
                    let m_off = decode_sys_ptr(read_u64(sys, ma + mi * 8), sys.len())
                        .ok_or_else(|| ModelError::Invalid(format!("null/OOB model ptr {mi}")))?;
                    models.push(parse_model(sys, gfx_len, m_off)?);
                }
            }
            lods.push(LodRecord {
                level,
                sys_offset: lod_off,
                distance,
                models,
            });
        }

        Ok(Self {
            sys_offset: off,
            name,
            bounding_radius,
            bounds,
            render_mask,
            shader_group: sg,
            skeleton: skel,
            lods,
        })
    }

    /// Record typed block hints for R1 block-graph validation.
    pub fn collect_hints(&self, hints: &mut BTreeMap<usize, BlockKind>) {
        hints.insert(self.sys_offset, BlockKind::Drawable);
        if let Some(sg) = &self.shader_group {
            hints.insert(sg.sys_offset, BlockKind::ShaderGroup);
            for sh in &sg.shaders {
                hints.insert(sh.sys_offset, BlockKind::Shader);
            }
        }
        if let Some(sk) = &self.skeleton {
            hints.insert(sk.sys_offset, BlockKind::Skeleton);
        }
        for lod in &self.lods {
            hints.insert(lod.sys_offset, BlockKind::Lod);
            for m in &lod.models {
                hints.insert(m.sys_offset, BlockKind::Model);
                for g in &m.geometries {
                    hints.insert(g.sys_offset, BlockKind::Geometry);
                    hints.insert(g.layout_offset, BlockKind::VertexLayout);
                    hints.insert(g.index_desc_offset, BlockKind::IndexDesc);
                    hints.insert(g.ib_record_offset, BlockKind::IndexBuffer);
                }
            }
        }
    }
}

fn parse_model(sys: &[u8], gfx_len: usize, m_off: usize) -> Result<ModelRecord, ModelError> {
    if m_off + ModelRecord::SIZE > sys.len() {
        return Err(ModelError::Truncated("Model (56B)"));
    }
    let geom_arr_off =
        decode_opt_sys_ptr(read_u64(sys, m_off + 0x08), sys.len(), "Model.geometries")?;
    let geom_count = read_u16(sys, m_off + 0x10) as usize;
    let bone_count = read_u16(sys, m_off + 0x14);
    let bounds_off = decode_opt_sys_ptr(read_u64(sys, m_off + 0x18), sys.len(), "Model.bounds")?;
    let shader_map_off =
        decode_opt_sys_ptr(read_u64(sys, m_off + 0x20), sys.len(), "Model.shader_map")?;
    let palette_off =
        decode_opt_sys_ptr(read_u64(sys, m_off + 0x28), sys.len(), "Model.bone_palette")?;
    let flags = read_u32(sys, m_off + 0x30);

    let mut bounds = Vec::new();
    if let Some(bo) = bounds_off {
        let count = if geom_count > 1 {
            geom_count + 1
        } else {
            geom_count
        };
        for i in 0..count {
            let b = bo + i * 32;
            if b + 32 <= sys.len() {
                bounds.push(Aabb {
                    min: [read_f32(sys, b), read_f32(sys, b + 4), read_f32(sys, b + 8)],
                    max: [
                        read_f32(sys, b + 16),
                        read_f32(sys, b + 20),
                        read_f32(sys, b + 24),
                    ],
                });
            }
        }
    }

    let mut bone_palette = Vec::new();
    if let Some(po) = palette_off {
        for i in 0..bone_count as usize {
            if po + (i + 1) * 4 <= sys.len() {
                bone_palette.push(read_u32(sys, po + i * 4));
            }
        }
    }

    let mut geometries = Vec::new();
    if let Some(ga) = geom_arr_off {
        let arr_end = geom_count
            .checked_mul(8)
            .and_then(|n| ga.checked_add(n))
            .ok_or(ModelError::Truncated("Model geometry pointer array"))?;
        if arr_end > sys.len() {
            return Err(ModelError::Truncated("Model geometry pointer array"));
        }
        geometries.reserve(geom_count);
        for gi in 0..geom_count {
            let g_off = decode_sys_ptr(read_u64(sys, ga + gi * 8), sys.len())
                .ok_or_else(|| ModelError::Invalid(format!("null/OOB geometry ptr {gi}")))?;
            let shader_index = shader_map_off
                .filter(|&so| so + (gi + 1) * 2 <= sys.len())
                .map(|so| read_u16(sys, so + gi * 2))
                .unwrap_or(0);
            geometries.push(parse_geometry(sys, gfx_len, g_off, shader_index)?);
        }
    }

    Ok(ModelRecord {
        sys_offset: m_off,
        bone_count,
        flags,
        bounds,
        bone_palette,
        geometries,
    })
}

fn parse_geometry(
    sys: &[u8],
    gfx_len: usize,
    g_off: usize,
    shader_index: u16,
) -> Result<GeometryRecord, ModelError> {
    if g_off + GeometryRecord::SIZE > sys.len() {
        return Err(ModelError::Truncated("Geometry (160B)"));
    }
    let vb_off = decode_sys_ptr(read_u64(sys, g_off + 0x08), sys.len())
        .ok_or_else(|| ModelError::Invalid("geometry VB record ptr null".into()))?;
    if vb_off + 80 > sys.len() {
        return Err(ModelError::Truncated("VB record (80B)"));
    }
    let vb_count = read_u32(sys, vb_off + 0x08) as usize;
    let vb_stride = read_u16(sys, vb_off + 0x0C) as usize;
    let vb_gfx_offset = decode_gfx_ptr(read_u64(sys, vb_off + 0x18), gfx_len)
        .ok_or_else(|| ModelError::Invalid("geometry VB gfx ptr invalid".into()))?;
    let layout_off = decode_sys_ptr(read_u64(sys, vb_off + 0x40), sys.len())
        .ok_or_else(|| ModelError::Invalid("geometry vertex layout ptr null".into()))?;
    let layout = VertexLayout::parse(&sys[layout_off..])?;

    let bone_count = read_u32(sys, g_off + 0x28);
    let geom_hash = read_u64(sys, g_off + 0x30);
    let desc_off = decode_sys_ptr(read_u64(sys, g_off + 0x40), sys.len())
        .ok_or_else(|| ModelError::Invalid("geometry index descriptor ptr null".into()))?;
    if desc_off + 16 > sys.len() {
        return Err(ModelError::Truncated("Index descriptor (16B)"));
    }
    let ib_off = decode_sys_ptr(read_u64(sys, desc_off), sys.len())
        .ok_or_else(|| ModelError::Invalid("index buffer record ptr null".into()))?;
    if ib_off + 64 > sys.len() {
        return Err(ModelError::Truncated("IB record (64B)"));
    }
    let ib_count = read_u32(sys, ib_off + 0x08) as usize;
    let ib_stride = read_u16(sys, ib_off + 0x0C) as usize;
    let ib_gfx_offset = decode_gfx_ptr(read_u64(sys, ib_off + 0x18), gfx_len)
        .ok_or_else(|| ModelError::Invalid("geometry IB gfx ptr invalid".into()))?;

    let vb_byte_len = vb_count
        .checked_mul(vb_stride)
        .ok_or_else(|| ModelError::Invalid("geometry VB byte length overflow".into()))?;
    let ib_byte_len = ib_count
        .checked_mul(ib_stride)
        .ok_or_else(|| ModelError::Invalid("geometry IB byte length overflow".into()))?;

    Ok(GeometryRecord {
        sys_offset: g_off,
        vb_record_offset: vb_off,
        layout_offset: layout_off,
        index_desc_offset: desc_off,
        ib_record_offset: ib_off,
        shader_index,
        bone_count,
        geom_hash,
        vb_gfx_offset,
        vb_byte_len,
        ib_gfx_offset,
        ib_byte_len,
        cluster_count: read_u16(sys, desc_off + 8),
        tri_count: read_u16(sys, desc_off + 10),
        bind_flags: read_u32(sys, desc_off + 12),
        layout,
    })
}

/// Input mesh geometry for building a standalone `.zdr` prop drawable.
pub struct DrawableMeshInput {
    pub vertices: DecodedVertices,
    pub triangles: Vec<[u32; 3]>,
    pub shader_index: u16,
}

/// Write a standalone RAGE9 Drawable (`.zdr`, version 177) from encoded mesh inputs.
pub fn write_standalone_drawable(
    name: &str,
    meshes: &[DrawableMeshInput],
    texture_keys: &[u64],
) -> Result<Rsc8Container, ModelError> {
    write_drawable_at_distance(name, meshes, texture_keys, 50.)
}

/// Select the last visible distance for a single-LOD static drawable.
pub fn write_drawable_at_distance(
    name: &str,
    meshes: &[DrawableMeshInput],
    texture_keys: &[u64],
    distance: f32,
) -> Result<Rsc8Container, ModelError> {
    write_static_materials(
        name,
        meshes,
        texture_keys,
        distance,
        &std::collections::BTreeSet::new(),
        super::TextureDemand::Measured,
    )
}

pub(crate) fn write_static_materials(
    name: &str,
    meshes: &[DrawableMeshInput],
    texture_keys: &[u64],
    distance: f32,
    cutouts: &std::collections::BTreeSet<u64>,
    demand: super::TextureDemand,
) -> Result<Rsc8Container, ModelError> {
    if !(0.1..=20000.).contains(&distance) {
        return Err(ModelError::Invalid("invalid draw distance".into()));
    }
    let mut b = SegmentBuilder::new();
    let dr_off = b.alloc_sys(Drawable::SIZE);
    // The loader writes a 16-byte header and one address per nonempty
    // chunk. Both system and graphics can have a large chunk and a tail.
    let pm_off = b.alloc_sys(16 + 4 * 8);
    b.write_sys_ptr(dr_off + 0x08, pm_off);

    let name_off = b.push_cstr(&format!("{name}.#dr"));
    b.write_sys_ptr(dr_off + 0xA8, name_off);

    // ShaderGroup (verified standalone prop shader `0xB5D47C70` from stock `.zdr` files:
    // 1 texture, 1 param `0xC8E8C282`, 40 B param/texture buffer `sz3a=0x28`, `bucket=0`, `mask=0xFF01`).
    // Never use vehicle-only `0x4AA38282` on a prop — it triggers `CCustomShaderEffectVehicle` and crashes at `title+0x49542e4`.
    let sg_off = b.alloc_sys(64);
    let shader_count = meshes
        .iter()
        .map(|m| m.shader_index as usize + 1)
        .max()
        .unwrap_or(1)
        .max(1);
    let sh_ptr_arr = b.alloc_sys(shader_count * 8);
    b.write_sys_ptr(sg_off + 0x10, sh_ptr_arr);
    write_u16(&mut b.sys, sg_off + 0x18, shader_count as u16);
    write_u16(&mut b.sys, sg_off + 0x1A, shader_count as u16);
    let mut draw_mask = 0xff00u16;
    for si in 0..shader_count {
        let sh_off = b.alloc_sys(64);
        write_u32(
            &mut b.sys,
            sh_off,
            crate::model::material::SHADER_EFFECT_PROP_STANDARD,
        );
        b.sys[sh_off + 4..sh_off + 8].copy_from_slice(b"atem");
        let bucket = if texture_keys.get(si).is_some_and(|k| cutouts.contains(k)) {
            3
        } else {
            0
        };
        let mask = 0xff00u16 | (1 << bucket);
        draw_mask |= mask;
        b.sys[sh_off + 0x39] = bucket;
        write_u16(&mut b.sys, sh_off + 0x3A, 0x0028); // 40 B param buffer
        write_u16(&mut b.sys, sh_off + 0x3C, mask);

        // Exact stock 1-texture / 1-param info layout verified on `anm_car_wash.#dr`.
        let info_off = b.alloc_sys(16);
        b.sys[info_off + 1] = 1; // texture count
        b.sys[info_off + 4] = 1; // param count
        b.sys[info_off + 7] = 8; // stock flags/header stride
        write_u32(
            &mut b.sys,
            info_off + 8,
            crate::model::material::PARAM_HASH_PROP_DIFFUSE,
        );
        write_u32(&mut b.sys, info_off + 12, 0);

        let tex_key = texture_keys
            .get(si)
            .copied()
            .filter(|&k| k != 0)
            .unwrap_or(crate::model::material::FALLBACK_PROP_TEXTURE_KEY);
        let param_buf = b.alloc_sys(0x28);
        let tex_obj = b.alloc_sys(0x50);
        let desc_block = b.alloc_sys(32); // desc-16 .. desc+16
        let desc_off = desc_block + 16;
        // Descriptors form a tagged chain. Tag 5 selects the 64-bit pool
        // key in the next word. An untagged pointer is a string reference.
        write_u64(&mut b.sys, desc_block, 6);
        write_u32(&mut b.sys, desc_block + 8, tex_key as u32);
        b.write_sys_ptr(desc_off, desc_block | 5);
        write_u64(&mut b.sys, desc_off + 8, tex_key);

        write_u64(&mut b.sys, tex_obj + 0x10, 0x0980);
        b.write_sys_ptr(tex_obj + 0x30, desc_off);
        write_u64(&mut b.sys, tex_obj + 0x38, 0x0001_0001_0000_0000);
        write_u64(&mut b.sys, tex_obj + 0x40, 0x0001_0000_0001_00FF);

        b.write_sys_ptr(param_buf, tex_obj);
        b.write_sys_ptr(sh_off + 0x08, param_buf);
        b.write_sys_ptr(sh_off + 0x10, param_buf);
        b.write_sys_ptr(sh_off + 0x20, info_off);
        b.write_sys_ptr(sh_ptr_arr + si * 8, sh_off);
    }
    b.write_sys_ptr(dr_off + 0x10, sg_off);

    // LOD0 -> 1 Model -> N Geometries
    let mut total_aabb = Aabb::empty();
    let mut geom_aabbs = Vec::with_capacity(meshes.len());
    let mut geom_offs = Vec::with_capacity(meshes.len());

    for mesh in meshes {
        let mut gaabb = Aabb::empty();
        for &p in &mesh.vertices.positions {
            gaabb.expand(p);
        }
        total_aabb.merge(gaabb);
        geom_aabbs.push(gaabb);

        let (vb_bytes, layout) = encode_diffuse_vertices(&mesh.vertices);
        geom_offs.push(write_geometry(&mut b, &vb_bytes, &layout, mesh)?);
    }

    let m_off = b.alloc_sys(ModelRecord::SIZE);
    write_u16(&mut b.sys, m_off + 0x16, 1);
    write_u32(&mut b.sys, m_off + 0x30, 0x2400);
    write_u16(&mut b.sys, m_off + 0x34, 0x02FF);
    let shaders: Vec<u16> = meshes.iter().map(|m| m.shader_index).collect();
    link_geometries(&mut b, m_off, &geom_offs, &geom_aabbs, &shaders);

    let lod_off = b.alloc_sys(16);
    link_model(&mut b, lod_off, m_off);
    b.write_sys_ptr(dr_off + 0x50, lod_off);

    // Drawable bounds & LOD distances
    write_drawable_bounds(&mut b.sys, dr_off, total_aabb);
    write_f32(&mut b.sys, dr_off + 0x70, distance);
    write_f32(&mut b.sys, dr_off + 0x74, 9998.0);
    write_f32(&mut b.sys, dr_off + 0x78, 9998.0);
    write_f32(&mut b.sys, dr_off + 0x7C, 9998.0);
    write_u32(&mut b.sys, dr_off + 0x80, u32::from(draw_mask));

    super::streaming::write_streaming(&mut b, dr_off, &[(meshes, &geom_aabbs)], demand)?;
    let (sys, gfx) = b.finish();
    Ok(Rsc8Container::from_segments(
        ResourceKind::Drawable.version(),
        sys,
        gfx,
    )?)
}

/// Write one geometry record with its vertex and index buffers and return its offset.
pub(crate) fn write_geometry(
    b: &mut SegmentBuilder,
    vb_bytes: &[u8],
    layout: &VertexLayout,
    mesh: &DrawableMeshInput,
) -> Result<usize, ModelError> {
    let vb_gfx_off = b.push_gfx(vb_bytes);

    let (ib_struct, ib_bytes) =
        ClusteredIndexBuffer::build_greedy(&mesh.triangles, &mesh.vertices.positions, false)?;
    let ib_gfx_off = b.push_gfx(&ib_bytes);

    let g_off = b.alloc_sys(GeometryRecord::SIZE);
    let vb_off = g_off + 0x50; // embedded 80B VB record
    b.write_sys_ptr(g_off + 0x08, vb_off);
    write_u32(&mut b.sys, vb_off + 0x08, (vb_bytes.len() / 4) as u32);
    write_u16(&mut b.sys, vb_off + 0x0C, 4);
    write_u16(&mut b.sys, vb_off + 0x0E, 0x0009);
    write_u64(&mut b.sys, vb_off + 0x10, 0x0000_1601);
    b.write_gfx_ptr(vb_off + 0x18, vb_gfx_off);
    // 32-byte sgaBufferResourceView descriptor (required by GPU draw pass `sub_144EE0570` @ +0x28).
    let vb_srv_off = b.alloc_sys(32);
    write_u64(&mut b.sys, vb_srv_off + 0x10, 0xFFFF_FFFF_FFFF_0214);
    b.write_sys_ptr(vb_off + 0x28, vb_srv_off);

    let layout_off = b.push_sys(&layout.to_bytes());
    b.write_sys_ptr(vb_off + 0x40, layout_off);

    let desc_off = b.alloc_sys(16);
    let ib_off = b.alloc_sys(64);
    write_u32(&mut b.sys, ib_off + 0x08, (ib_bytes.len() / 4) as u32);
    write_u16(&mut b.sys, ib_off + 0x0C, 4);
    write_u16(&mut b.sys, ib_off + 0x0E, 0x0008);
    write_u64(&mut b.sys, ib_off + 0x10, 0x0000_1380);
    b.write_gfx_ptr(ib_off + 0x18, ib_gfx_off);
    let ib_srv_off = b.alloc_sys(32);
    write_u64(&mut b.sys, ib_srv_off + 0x10, 0xFFFF_FFFF_FFFF_0214);
    b.write_sys_ptr(ib_off + 0x28, ib_srv_off);

    b.write_sys_ptr(desc_off, ib_off);
    write_u16(&mut b.sys, desc_off + 8, ib_struct.clusters.len() as u16);
    write_u16(&mut b.sys, desc_off + 10, ib_struct.triangles.len() as u16);
    let bind_flags = 0x80u32 | ((ib_struct.refs.len() as u32) << 8);
    write_u32(&mut b.sys, desc_off + 12, bind_flags);

    b.write_sys_ptr(g_off + 0x40, desc_off);
    Ok(g_off)
}

/// Point the model at `m_off` to its geometries, their bounds and their shader indices.
pub(crate) fn link_geometries(
    b: &mut SegmentBuilder,
    m_off: usize,
    geom_offs: &[usize],
    geom_aabbs: &[Aabb],
    shaders: &[u16],
) {
    let ga_off = b.alloc_sys(geom_offs.len() * 8);
    for (i, &go) in geom_offs.iter().enumerate() {
        b.write_sys_ptr(ga_off + i * 8, go);
    }
    b.write_sys_ptr(m_off + 0x08, ga_off);
    write_u16(&mut b.sys, m_off + 0x10, geom_offs.len() as u16);
    write_u16(&mut b.sys, m_off + 0x12, geom_offs.len() as u16);
    write_u16(&mut b.sys, m_off + 0x36, geom_offs.len() as u16);

    let mut total_aabb = Aabb::empty();
    for &ga in geom_aabbs {
        total_aabb.merge(ga);
    }
    let bounds_count = if geom_aabbs.len() > 1 {
        geom_aabbs.len() + 1
    } else {
        geom_aabbs.len().max(1)
    };
    let bounds_off = b.alloc_sys(bounds_count * 32);
    let write_aabb = |sys: &mut [u8], off: usize, a: Aabb| {
        for k in 0..3 {
            write_f32(sys, off + k * 4, a.min[k]);
            write_f32(sys, off + 16 + k * 4, a.max[k]);
        }
    };
    if geom_aabbs.len() > 1 {
        write_aabb(&mut b.sys, bounds_off, total_aabb);
        for (i, &ga) in geom_aabbs.iter().enumerate() {
            write_aabb(&mut b.sys, bounds_off + (i + 1) * 32, ga);
        }
    } else if let Some(&ga) = geom_aabbs.first() {
        write_aabb(&mut b.sys, bounds_off, ga);
    }
    b.write_sys_ptr(m_off + 0x18, bounds_off);

    let sm_off = b.alloc_sys((shaders.len().max(1)) * 2);
    for (i, &shader) in shaders.iter().enumerate() {
        write_u16(&mut b.sys, sm_off + i * 2, shader);
    }
    b.write_sys_ptr(m_off + 0x20, sm_off);
}

/// Point the LOD record at `lod_off` to its one model.
pub(crate) fn link_model(b: &mut SegmentBuilder, lod_off: usize, m_off: usize) {
    let ma_off = b.alloc_sys(8);
    b.write_sys_ptr(ma_off, m_off);
    b.write_sys_ptr(lod_off, ma_off);
    write_u16(&mut b.sys, lod_off + 8, 1);
    write_u16(&mut b.sys, lod_off + 10, 1);
}

/// Write the drawable's centre, radius and box. An empty box leaves them untouched.
pub(crate) fn write_drawable_bounds(sys: &mut [u8], dr_off: usize, aabb: Aabb) {
    if aabb.is_valid() {
        write_f32(sys, dr_off + 0x2C, aabb.radius());
        for (k, center) in aabb.center().into_iter().enumerate() {
            write_f32(sys, dr_off + 0x20 + k * 4, center);
            write_f32(sys, dr_off + 0x30 + k * 4, aabb.min[k]);
            write_f32(sys, dr_off + 0x40 + k * 4, aabb.max[k]);
        }
    }
}
