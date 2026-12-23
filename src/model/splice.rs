//! Replace a template drawable's geometry and keep every other block.
//!
//! The source LODs fill the template's LOD lists level by level: source high detail fills the
//! template's high detail list, source medium its medium, and so on. Template LODs the source
//! does not fill are emptied, and the LOD switch distances stay. Each new model copies its
//! template model's header, and each new geometry repeats its bone count. Each new geometry
//! carries the vertex streams of a template geometry on its shader, so the template's shaders
//! read what they expect. When the template's geometry on the mapped shaders is skinned, every
//! vertex of it must follow one bone with full weight, and every new vertex follows that bone;
//! geometry on other shaders does not reach the output, whichever bones it uses. Blocks no longer
//! reachable are dropped; kept blocks are copied in runs that keep their offsets modulo 16, so
//! tagged pointers and data shared between neighbouring blocks survive the relink.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::model::drawable::{
    Drawable, DrawableMeshInput, GeometryRecord, LodRecord, ModelRecord, link_geometries,
    link_model, write_drawable_bounds, write_geometry,
};
use crate::model::geometry::{
    DecodedVertices, VertexLayout, compute_pos_quantisation, encode_packed_normal,
    encode_soa_vertices, ortho_basis,
};
use crate::model::material::{NO_TEXTURE_KEY, PARAM_HASH_PROP_DIFFUSE};
use crate::model::streaming::{
    STREAMING_FIELD, STREAMING_FLAGS, expected_streaming, read_streaming, write_streaming,
};
use crate::model::template::{Template, blocks, drawable_offset};
use crate::model::{Aabb, ModelError, TextureDemand};
use crate::rsc::block_graph::{BlockGraph, PtrFixup};
use crate::rsc::header::{Rsc8Container, read_page_map_counts};
use crate::rsc::relinker::SegmentBuilder;
use crate::rsc::{read_u32, write_u32, write_u64};

/// Drawable fields that point into its geometry: the four LOD lists, in level order.
const LOD_FIELDS: [usize; 4] = [0x50, 0x58, 0x60, 0x68];
/// Drawable field holding the four LOD switch distances.
const LOD_DISTANCES: usize = 0x70;
/// Model fields the splice rewrites: geometries, their bounds and their shader indices.
const MODEL_LINKS: [usize; 3] = [0x08, 0x18, 0x20];
/// Drawable fields recomputed from the new geometry: centre, radius, minimum and maximum.
const DRAWABLE_BOUNDS: [(usize, usize); 2] = [(0x20, 0x3C), (0x40, 0x4C)];

/// Geometry field repeating its model's bone count.
const GEOMETRY_BONES: usize = 0x2C;

/// Page map fields counting the system and graphics chunks, one byte each.
const PAGE_MAP_COUNTS: usize = 0x08;
/// Page map bytes before the chunk addresses the loader writes.
const PAGE_MAP_HEADER: usize = 16;

/// Texture descriptor field holding its 64-bit key.
const TEXTURE_KEY: usize = 0x08;

const MAX_POSITION_ERROR: f32 = 0.001;
const MAX_UV_ERROR: f32 = 0.0001;

fn invalid(message: impl Into<String>) -> ModelError {
    ModelError::Invalid(message.into())
}

fn level_name(level: usize) -> String {
    ["high", "medium", "low", "very low"]
        .get(level)
        .map_or_else(|| format!("level {level}"), |name| format!("{name} detail"))
}

/// The vertex streams of a template geometry.
#[derive(Debug, Clone, Copy)]
struct Streams {
    normal: bool,
    tangent: bool,
    second_tangent: bool,
    uvs: [bool; 4],
    color0: bool,
    /// Colour sets 1 and 2, each filled with the template geometry's most common value.
    colors: [Option<[u8; 4]>; 2],
    slot33: bool,
    /// For a skinned template geometry: the bone number every new vertex follows with full
    /// weight, in four blend weights and four bone numbers per vertex.
    bone: Option<u8>,
}

fn most_common(values: &[[u8; 4]]) -> [u8; 4] {
    let mut counts = BTreeMap::new();
    for &v in values {
        *counts.entry(v).or_insert(0usize) += 1;
    }
    counts
        .into_iter()
        .max_by_key(|&(_, n)| n)
        .map_or([255; 4], |(v, _)| v)
}

impl Streams {
    /// The streams of a template `geometry`, skinned to the template's `bone` if it is skinned.
    fn of(geometry: &GeometryRecord, gfx: &[u8], bone: Option<u8>) -> Result<Self, ModelError> {
        type L = VertexLayout;
        let l = &geometry.layout;
        let bone = match (is_skinned(l)?, bone) {
            (false, _) => None,
            (true, Some(bone)) => Some(bone),
            (true, None) => return Err(invalid("the template's skinned geometry has no vertices")),
        };
        let v = geometry.decode_vertices(gfx)?;
        let color =
            |set: usize| (l.sizes[L::COLORS + set] == 4).then(|| most_common(&v.colors[set]));
        Ok(Self {
            normal: l.sizes[L::NORMAL] == 4,
            tangent: l.sizes[L::NORMAL] == 4 && l.formats[L::NORMAL] == L::NORMAL_TANGENT,
            second_tangent: l.sizes[L::SECOND_TANGENT] == 4,
            uvs: std::array::from_fn(|i| l.sizes[L::UVS + i] != 0),
            color0: l.sizes[L::COLORS] == 4,
            colors: [color(1), color(2)],
            slot33: l.sizes[L::SLOT33] == 8,
            bone,
        })
    }
}

/// Whether `layout` is skinned, with four blend weights and four bone numbers per vertex, the
/// one skin layout a replacement writes.
fn is_skinned(layout: &VertexLayout) -> Result<bool, ModelError> {
    type L = VertexLayout;
    let slots = [
        L::BLEND_WEIGHTS,
        L::BLEND_WEIGHTS + 1,
        L::BLEND_INDICES,
        L::BLEND_INDICES + 1,
    ]
    .map(|slot| (layout.sizes[slot], layout.formats[slot]));
    match slots {
        [(0, _), (0, _), (0, _), (0, _)] => Ok(false),
        [(4, WEIGHTS), (0, _), (4, BONES), (0, _)] => Ok(true),
        _ => Err(invalid(
            "a template geometry is skinned other than with four weights and four bone numbers \
             per vertex",
        )),
    }
}

/// Format of four blend weights, one byte each (R8G8B8A8_UNORM).
const WEIGHTS: u8 = 0x1C;
/// Format of four bone numbers, one byte each (R8G8B8A8_UINT).
const BONES: u8 = 0x1E;

/// The one bone every vertex of the template's skinned `geometries` follows with full weight,
/// or `None` when no geometry is skinned. Only geometry on mapped template shaders is given:
/// the rest lends no streams, so its bones do not matter.
fn template_bone(geometries: &[&GeometryRecord], gfx: &[u8]) -> Result<Option<u8>, ModelError> {
    let mut bones = BTreeSet::new();
    for geometry in geometries {
        if !is_skinned(&geometry.layout)? {
            continue;
        }
        let v = geometry.decode_vertices(gfx)?;
        for (weights, indices) in v.blend_weights.iter().zip(&v.blend_indices) {
            let mut lanes = (0..4).filter(|&i| weights[i] != 0);
            match (lanes.next(), lanes.next()) {
                (Some(lane), None) if weights[lane] == 255 => bones.insert(indices[lane]),
                _ => {
                    return Err(invalid(
                        "a template vertex does not follow one bone with full weight",
                    ));
                }
            };
        }
    }
    let mut found = bones.iter();
    match (found.next(), found.next()) {
        (bone, None) => Ok(bone.copied()),
        _ => {
            let all: Vec<String> = bones.iter().map(u8::to_string).collect();
            Err(invalid(format!(
                "the template's geometry uses more than one bone ({})",
                all.join(", ")
            )))
        }
    }
}

/// Texture rebinds: per template shader, the key its diffuse slot (DiffuseTex) gets. Its other
/// texture slots get the no-texture key. Shaders not named keep their textures.
pub type TextureRebinds = BTreeMap<u16, u64>;

/// The texture keys a replacement leaves in the template's shaders.
struct Keys {
    /// Per template shader, per texture slot: its key, or `None` for a slot without one.
    slots: Vec<Vec<Option<u64>>>,
    /// Per template texture descriptor (system offset) whose key changes: its new key.
    changed: BTreeMap<usize, u64>,
}

impl Keys {
    fn new(template: &Template, rebinds: &TextureRebinds) -> Result<Self, ModelError> {
        let shaders = template
            .drawable
            .shader_group
            .as_ref()
            .map_or(&[][..], |g| g.shaders.as_slice());
        if let Some(index) = rebinds.keys().find(|&&i| usize::from(i) >= shaders.len()) {
            return Err(invalid(format!(
                "template shader {index} does not exist (the template has {})",
                shaders.len()
            )));
        }
        let mut slots = Vec::with_capacity(shaders.len());
        let mut descriptors: BTreeMap<usize, (u64, u64)> = BTreeMap::new();
        for (index, shader) in (0u16..).zip(shaders) {
            let diffuse = match rebinds.get(&index) {
                None => None,
                Some(&key) => {
                    let slot = shader
                        .params
                        .iter()
                        .find(|p| p.name_hash == PARAM_HASH_PROP_DIFFUSE && p.is_texture_slot())
                        .map(|p| p.texture_slot_index())
                        .filter(|&s| matches!(shader.textures.get(s), Some(Some(_))))
                        .ok_or_else(|| {
                            invalid(format!("template shader {index} has no DiffuseTex key"))
                        })?;
                    Some((slot, key))
                }
            };
            let mut keys = Vec::with_capacity(shader.textures.len());
            for (slot, texture) in shader.textures.iter().enumerate() {
                let Some(texture) = texture else {
                    keys.push(None);
                    continue;
                };
                let key = match diffuse {
                    None => texture.asset_key,
                    Some((s, key)) if s == slot => key,
                    Some(_) => NO_TEXTURE_KEY,
                };
                let entry = descriptors
                    .entry(texture.desc_offset)
                    .or_insert((texture.asset_key, key));
                if entry.1 != key {
                    return Err(invalid(format!(
                        "template shader {index} shares a texture key with a slot that needs \
                         another key"
                    )));
                }
                keys.push(Some(key));
            }
            slots.push(keys);
        }
        let changed = descriptors
            .into_iter()
            .filter(|(_, (old, new))| old != new)
            .map(|(desc, (_, new))| (desc, new))
            .collect();
        Ok(Self { slots, changed })
    }
}

/// What a replacement writes, checked against the template before any output.
struct Plan<'a> {
    /// Each template LOD list a source LOD fills, with that LOD's meshes, in level order.
    filled: Vec<(&'a LodRecord, &'a [DrawableMeshInput])>,
    /// Per template shader: the streams its new geometry carries, and the stream slots of the
    /// template geometry they come from.
    streams: BTreeMap<u16, (Streams, [bool; 52])>,
    keys: Keys,
}

impl<'a> Plan<'a> {
    /// `lods` holds the source's LOD lists by level; an empty list is a level the source lacks.
    fn new(
        template: &'a Template,
        lods: &'a [Vec<DrawableMeshInput>],
        rebinds: &TextureRebinds,
    ) -> Result<Self, ModelError> {
        if lods.iter().all(Vec::is_empty) {
            return Err(invalid("the source has no geometry"));
        }
        if template.drawable.lods.iter().any(|l| l.models.len() > 1) {
            return Err(invalid("a template LOD has more than one model"));
        }
        let mut filled = Vec::new();
        for (level, meshes) in lods.iter().enumerate().filter(|(_, m)| !m.is_empty()) {
            let lod = template.lod(level).ok_or_else(|| {
                invalid(format!(
                    "the source has a {} LOD, but the template has no model at that level",
                    level_name(level)
                ))
            })?;
            filled.push((lod, meshes.as_slice()));
        }
        let geometries: Vec<&GeometryRecord> = template
            .drawable
            .lods
            .iter()
            .flat_map(|l| &l.models)
            .flat_map(|m| &m.geometries)
            .collect();
        let gfx = &template.container.gfx;
        let shaders = template
            .drawable
            .shader_group
            .as_ref()
            .map_or(0, |g| g.shaders.len());
        let mut mapped = BTreeSet::new();
        for mesh in lods.iter().flatten() {
            let index = mesh.shader_index;
            if usize::from(index) >= shaders {
                return Err(invalid(format!(
                    "template shader {index} does not exist (the template has {shaders})"
                )));
            }
            mapped.insert(index);
        }
        // Only geometry on mapped shaders lends its streams; the rest does not reach the output.
        let lending: Vec<&GeometryRecord> = geometries
            .iter()
            .copied()
            .filter(|g| mapped.contains(&g.shader_index))
            .collect();
        let bone = template_bone(&lending, gfx)?;
        let mut streams = BTreeMap::new();
        for index in mapped {
            // The template's shaders read the streams of their own geometry.
            let geometry = lending
                .iter()
                .find(|g| g.shader_index == index)
                .ok_or_else(|| {
                    invalid(format!(
                        "template shader {index} is used by no template geometry, \
                         so the vertex streams it reads are unknown"
                    ))
                })?;
            let slots = geometry.layout.present();
            streams.insert(index, (Streams::of(geometry, gfx, bone)?, slots));
        }
        Ok(Self {
            filled,
            streams,
            keys: Keys::new(template, rebinds)?,
        })
    }

    /// `mesh` with the streams of its template shader.
    fn conform(&self, mesh: &DrawableMeshInput) -> Result<DrawableMeshInput, ModelError> {
        conform(mesh, &self.streams[&mesh.shader_index].0)
    }
}

type Vec3 = [f32; 3];

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: Vec3, s: f32) -> Vec3 {
    a.map(|x| x * s)
}
fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: Vec3) -> Option<Vec3> {
    let len = dot(a, a).sqrt();
    (len > 1e-12).then(|| scale(a, 1. / len))
}

/// Tangents along increasing U, from the triangles' texture gradients.
fn derive_tangents(v: &DecodedVertices, triangles: &[[u32; 3]]) -> Vec<[f32; 4]> {
    let n = v.positions.len();
    let (p, uv) = (&v.positions, &v.uvs[0]);
    let mut along_u = vec![[0f32; 3]; n];
    let mut along_v = vec![[0f32; 3]; n];
    for tri in triangles {
        let [a, b, c] = tri.map(|i| i as usize);
        let (e1, e2) = (sub(p[b], p[a]), sub(p[c], p[a]));
        let (du1, dv1) = (uv[b][0] - uv[a][0], uv[b][1] - uv[a][1]);
        let (du2, dv2) = (uv[c][0] - uv[a][0], uv[c][1] - uv[a][1]);
        let det = du1 * dv2 - du2 * dv1;
        if det.abs() < 1e-12 {
            continue;
        }
        let u_dir = scale(sub(scale(e1, dv2), scale(e2, dv1)), 1. / det);
        let v_dir = scale(sub(scale(e2, du1), scale(e1, du2)), 1. / det);
        for i in [a, b, c] {
            for k in 0..3 {
                along_u[i][k] += u_dir[k];
                along_v[i][k] += v_dir[k];
            }
        }
    }
    (0..n)
        .map(|i| {
            let normal = v.normals[i];
            let tangent = unit(sub(along_u[i], scale(normal, dot(normal, along_u[i]))))
                .or_else(|| unit(ortho_basis(normal).0))
                .unwrap_or([1., 0., 0.]);
            let sign = if dot(cross(normal, tangent), along_v[i]) < 0. {
                -1.
            } else {
                1.
            };
            [tangent[0], tangent[1], tangent[2], sign]
        })
        .collect()
}

/// Give a source mesh exactly the streams of `streams`. Positions, normals, the first UV set
/// and the first colour set come from the source; further UV sets repeat the first. Skinned
/// streams bind every vertex with full weight to their bone.
fn conform(mesh: &DrawableMeshInput, streams: &Streams) -> Result<DrawableMeshInput, ModelError> {
    let v = &mesh.vertices;
    let n = v.positions.len();
    if n == 0 || v.normals.len() != n || v.uvs[0].len() != n {
        return Err(invalid(
            "source geometry needs vertices, normals and texture coordinates",
        ));
    }
    if mesh.triangles.iter().flatten().any(|&i| i as usize >= n) {
        return Err(invalid("source triangle outside its vertices"));
    }
    let tangents = if !(streams.tangent || streams.second_tangent) {
        Vec::new()
    } else if v.tangents.len() == n {
        v.tangents.clone()
    } else {
        derive_tangents(v, &mesh.triangles)
    };
    let second_tangents = if streams.second_tangent {
        tangents
            .iter()
            .zip(&v.normals)
            .map(|(t, &normal)| {
                encode_packed_normal(scale(cross(normal, [t[0], t[1], t[2]]), t[3]))
            })
            .collect()
    } else {
        Vec::new()
    };
    // Quantise over the positions as given: they are copied unchanged.
    let (pos_bias, pos_scale, thin_axis) = compute_pos_quantisation(&v.positions);
    let fill = |color: Option<[u8; 4]>| color.map_or_else(Vec::new, |c| vec![c; n]);
    let color0 = match (streams.color0, v.colors[0].len() == n) {
        (false, _) => Vec::new(),
        (true, true) => v.colors[0].clone(),
        (true, false) => vec![[255; 4]; n],
    };
    let (blend_weights, blend_indices) = match streams.bone {
        None => (Vec::new(), Vec::new()),
        Some(bone) => (vec![[255, 0, 0, 0]; n], vec![[bone, 0, 0, 0]; n]),
    };
    let vertices = DecodedVertices {
        positions: v.positions.clone(),
        normals: if streams.normal {
            v.normals.clone()
        } else {
            Vec::new()
        },
        tangents: if streams.tangent {
            tangents
        } else {
            Vec::new()
        },
        uvs: std::array::from_fn(|i| {
            if i == 0 || streams.uvs[i] {
                v.uvs[0].clone()
            } else {
                Vec::new()
            }
        }),
        colors: [color0, fill(streams.colors[0]), fill(streams.colors[1])],
        blend_weights,
        blend_indices,
        second_tangents,
        has_slot33: streams.slot33,
        pos_bias,
        pos_scale,
        thin_axis,
        uv_scale: v.uv_scale,
    };
    Ok(DrawableMeshInput {
        vertices,
        triangles: mesh.triangles.clone(),
        shader_index: mesh.shader_index,
    })
}

/// The block whose bytes hold `offset`.
fn block_holding(graph: &BlockGraph, offset: usize) -> Result<usize, ModelError> {
    graph
        .blocks
        .iter()
        .position(|b| (b.original_offset..b.original_offset + b.data.len()).contains(&offset))
        .ok_or_else(|| invalid(format!("no block holds {offset:#x}")))
}

fn block_at(graph: &BlockGraph, offset: usize) -> Result<usize, ModelError> {
    graph
        .blocks
        .iter()
        .position(|b| b.original_offset == offset)
        .ok_or_else(|| invalid(format!("no block starts at {offset:#x}")))
}

/// Whether `field` of `block` is one of the drawable's links into its geometry: its LOD lists
/// and its streaming table.
fn geometry_link(
    graph: &BlockGraph,
    drawable: usize,
) -> Result<impl Fn(usize, usize) -> bool, ModelError> {
    let block = block_at(graph, drawable)?;
    let start = graph.blocks[block].original_offset;
    Ok(move |id: usize, field: usize| {
        id == block
            && (field + start)
                .checked_sub(drawable)
                .is_some_and(|f| LOD_FIELDS.contains(&f) || f == STREAMING_FIELD)
    })
}

/// Blocks reachable from `seeds` without following a cut link, in block order.
fn reachable(
    graph: &BlockGraph,
    seeds: &[usize],
    cut: &impl Fn(usize, usize) -> bool,
) -> BTreeSet<usize> {
    let mut seen = BTreeSet::new();
    let mut queue: VecDeque<usize> = seeds.iter().copied().collect();
    while let Some(id) = queue.pop_front() {
        if !seen.insert(id) {
            continue;
        }
        for fix in &graph.blocks[id].fixups {
            if let PtrFixup::Sys {
                field_offset,
                target_block,
                ..
            } = *fix
                && !cut(id, field_offset)
            {
                queue.push_back(target_block);
            }
        }
    }
    seen
}

/// The template model fixups a new model keeps, such as its bone palette.
fn model_fixups(graph: &BlockGraph, model: usize) -> impl Iterator<Item = &PtrFixup> {
    graph.blocks[model].fixups.iter().filter(|f| {
        f.field_offset() < ModelRecord::SIZE && !MODEL_LINKS.contains(&f.field_offset())
    })
}

/// Runs of consecutive indices in ascending `indices`.
fn runs(indices: &[usize]) -> impl Iterator<Item = &[usize]> {
    indices.chunk_by(|a, b| *b == a + 1)
}

/// The template's graphics segment cut at every graphics pointer.
struct GfxRanges {
    starts: Vec<usize>,
    len: usize,
}

impl GfxRanges {
    fn new(graph: &BlockGraph, len: usize) -> Self {
        let starts: BTreeSet<usize> = graph
            .blocks
            .iter()
            .flat_map(|b| &b.fixups)
            .filter_map(|f| match *f {
                PtrFixup::Gfx { gfx_offset, .. } => Some(gfx_offset),
                PtrFixup::Sys { .. } => None,
            })
            .collect();
        Self {
            starts: starts.into_iter().collect(),
            len,
        }
    }

    fn end(&self, start: usize) -> usize {
        let next = self.starts.partition_point(|&s| s <= start);
        self.starts.get(next).copied().unwrap_or(self.len)
    }

    /// Copy the ranges starting at `kept` in runs and map each start to its new offset.
    fn place(
        &self,
        b: &mut SegmentBuilder,
        gfx: &[u8],
        kept: &BTreeSet<usize>,
    ) -> BTreeMap<usize, usize> {
        let indices: Vec<usize> = (0..self.starts.len())
            .filter(|&i| kept.contains(&self.starts[i]))
            .collect();
        let mut at = BTreeMap::new();
        for run in runs(&indices) {
            let starts = &self.starts[run[0]..=run[run.len() - 1]];
            let first = starts[0];
            let end = self.end(starts[starts.len() - 1]);
            let placed = b.place_gfx(&gfx[first..end], first);
            for &s in starts {
                at.insert(s, placed + s - first);
            }
        }
        at
    }
}

/// Copy the kept blocks in runs of neighbours and map each block to its new offset.
fn place_blocks(
    b: &mut SegmentBuilder,
    graph: &BlockGraph,
    kept: &BTreeSet<usize>,
) -> BTreeMap<usize, usize> {
    let ids: Vec<usize> = kept.iter().copied().collect();
    let mut at = BTreeMap::new();
    for run in runs(&ids) {
        let first = graph.blocks[run[0]].original_offset;
        let bytes: Vec<u8> = run
            .iter()
            .flat_map(|&id| graph.blocks[id].data.iter().copied())
            .collect();
        let placed = b.place_sys(&bytes, first);
        for &id in run {
            at.insert(id, placed + graph.blocks[id].original_offset - first);
        }
    }
    at
}

fn lookup(map: &BTreeMap<usize, usize>, key: usize) -> Result<usize, ModelError> {
    map.get(&key)
        .copied()
        .ok_or_else(|| invalid(format!("link to a dropped block {key:#x}")))
}

/// The bounds of each mesh.
fn mesh_bounds(meshes: &[DrawableMeshInput]) -> Vec<Aabb> {
    meshes
        .iter()
        .map(|mesh| {
            let mut aabb = Aabb::empty();
            for &p in &mesh.vertices.positions {
                aabb.expand(p);
            }
            aabb
        })
        .collect()
}

/// Replace `template`'s drawable geometry with `lods`, the source's LOD lists by level, where an
/// empty list is a level the source lacks. Each mesh's shader index names a template shader.
/// `rebinds` rebinds the textures of the template shaders it names in place.
pub fn splice(
    template: &Template,
    lods: &[Vec<DrawableMeshInput>],
    rebinds: &TextureRebinds,
) -> Result<Rsc8Container, ModelError> {
    let plan = Plan::new(template, lods, rebinds)?;
    let graph = &template.graph;
    let sys = &template.container.sys;
    let dr = template.drawable.sys_offset;
    let cut = geometry_link(graph, dr)?;
    let models = plan
        .filled
        .iter()
        .map(|(lod, _)| block_at(graph, lod.models[0].sys_offset))
        .collect::<Result<Vec<_>, _>>()?;

    let mut seeds = vec![0];
    let mut gfx_seeds = BTreeSet::new();
    for &model in &models {
        for fix in model_fixups(graph, model) {
            match *fix {
                PtrFixup::Sys { target_block, .. } => seeds.push(target_block),
                PtrFixup::Gfx { gfx_offset, .. } => {
                    gfx_seeds.insert(gfx_offset);
                }
            }
        }
    }
    let kept = reachable(graph, &seeds, &cut);
    for &id in &kept {
        for fix in &graph.blocks[id].fixups {
            if let PtrFixup::Gfx { gfx_offset, .. } = *fix {
                gfx_seeds.insert(gfx_offset);
            }
        }
    }

    let mut b = SegmentBuilder::new();
    let sys_at = place_blocks(&mut b, graph, &kept);
    let ranges = GfxRanges::new(graph, template.container.gfx.len());
    let gfx_at = ranges.place(&mut b, &template.container.gfx, &gfx_seeds);
    let relink = |b: &mut SegmentBuilder, base: usize, fix: &PtrFixup| -> Result<(), ModelError> {
        match *fix {
            PtrFixup::Sys {
                field_offset,
                target_block,
                addend,
            } => b.write_sys_ptr(base + field_offset, lookup(&sys_at, target_block)? + addend),
            PtrFixup::Gfx {
                field_offset,
                gfx_offset,
            } => b.write_gfx_ptr(base + field_offset, lookup(&gfx_at, gfx_offset)?),
        }
        Ok(())
    };
    for &id in &kept {
        let base = sys_at[&id];
        for fix in &graph.blocks[id].fixups {
            if cut(id, fix.field_offset()) {
                write_u64(&mut b.sys, base + fix.field_offset(), 0);
            } else {
                relink(&mut b, base, fix)?;
            }
        }
    }
    let dr_block = block_at(graph, dr)?;
    let dr_new = sys_at[&dr_block] + dr - graph.blocks[dr_block].original_offset;
    for (&desc, &key) in &plan.keys.changed {
        let id = block_holding(graph, desc)?;
        let at = lookup(&sys_at, id)? + desc - graph.blocks[id].original_offset;
        write_u64(&mut b.sys, at + TEXTURE_KEY, key);
    }

    let mut total = Aabb::empty();
    let mut written = Vec::with_capacity(plan.filled.len());
    for (&(lod, meshes), &model) in plan.filled.iter().zip(&models) {
        let meshes = meshes
            .iter()
            .map(|m| plan.conform(m))
            .collect::<Result<Vec<_>, _>>()?;
        let aabbs = mesh_bounds(&meshes);
        let bones = u32::from(lod.models[0].bone_count);
        let mut offsets = Vec::with_capacity(meshes.len());
        for (mesh, &aabb) in meshes.iter().zip(&aabbs) {
            total.merge(aabb);
            let (vb, layout) = encode_soa_vertices(&mesh.vertices);
            let g_off = write_geometry(&mut b, &vb, &layout, mesh)?;
            write_u32(&mut b.sys, g_off + GEOMETRY_BONES, bones);
            offsets.push(g_off);
        }
        let m_off = b.alloc_sys(ModelRecord::SIZE);
        let header = &sys[lod.models[0].sys_offset..][..ModelRecord::SIZE];
        b.sys[m_off..m_off + ModelRecord::SIZE].copy_from_slice(header);
        for fix in model_fixups(graph, model) {
            relink(&mut b, m_off, fix)?;
        }
        let shaders: Vec<u16> = meshes.iter().map(|m| m.shader_index).collect();
        link_geometries(&mut b, m_off, &offsets, &aabbs, &shaders);
        let lod_off = b.alloc_sys(16);
        b.sys[lod_off..lod_off + 16].copy_from_slice(&sys[lod.sys_offset..][..16]);
        link_model(&mut b, lod_off, m_off);
        b.write_sys_ptr(dr_new + LOD_FIELDS[lod.level], lod_off);
        written.push((meshes, aabbs));
    }
    let tables: Vec<(&[DrawableMeshInput], &[Aabb])> = written
        .iter()
        .map(|(m, a)| (m.as_slice(), a.as_slice()))
        .collect();
    write_streaming(&mut b, dr_new, &tables, TextureDemand::Measured)?;
    // The writer stamps its own streaming flags; the template keeps its own.
    write_u32(
        &mut b.sys,
        dr_new + STREAMING_FLAGS,
        read_u32(sys, dr + STREAMING_FLAGS),
    );
    write_drawable_bounds(&mut b.sys, dr_new, total);
    let (sys, gfx) = b.finish();
    Ok(Rsc8Container::from_segments(
        template.container.header.version,
        sys,
        gfx,
    )?)
}

/// Counts of one written LOD.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LodCounts {
    pub level: usize,
    pub vertices: usize,
    pub triangles: usize,
}

/// What [`verify`] measured.
#[derive(Debug, Clone, PartialEq)]
pub struct SpliceCheck {
    /// The written LODs, in level order.
    pub lods: Vec<LodCounts>,
    pub position_error: f32,
    pub uv_error: f32,
    pub bounds: Aabb,
}

fn max_error<const N: usize>(a: &[[f32; N]], b: &[[f32; N]]) -> Result<f32, ModelError> {
    if a.len() != b.len() {
        return Err(invalid("vertex stream length changed"));
    }
    let mut error = 0f32;
    for (x, y) in a.iter().flatten().zip(b.iter().flatten()) {
        if !y.is_finite() {
            return Err(invalid("non-finite output"));
        }
        error = error.max((x - y).abs());
    }
    Ok(error)
}

/// Check `output` is `template` with its drawable geometry replaced by `lods`: per LOD the
/// source geometry within 1 mm and 0.0001 UV on its shader with the stream slots of the
/// template's geometry on that shader, the template's LOD distances, bounds and the whole
/// streaming table from the new geometry, every texture key as `rebinds` leaves it with each
/// rebound key in `pool`, and every block outside the geometry identical to the template's but
/// for its relinked pointers and rebound keys.
pub fn verify(
    template: &Template,
    output: &Rsc8Container,
    lods: &[Vec<DrawableMeshInput>],
    rebinds: &TextureRebinds,
    pool: &BTreeSet<u64>,
) -> Result<SpliceCheck, ModelError> {
    let plan = Plan::new(template, lods, rebinds)?;
    if output.header.version != template.container.header.version {
        return Err(invalid("resource version changed"));
    }
    if let Some(key) = rebinds.values().find(|k| !pool.contains(k)) {
        return Err(invalid(format!(
            "texture key {key:#018x} is not in the texture pool"
        )));
    }
    let dr = drawable_offset(template.kind, &output.sys)?;
    let drawable = Drawable::parse(&output.sys, output.gfx.len(), dr)?;
    let keys: Vec<Vec<Option<u64>>> = drawable
        .shader_group
        .as_ref()
        .map_or(&[][..], |g| g.shaders.as_slice())
        .iter()
        .map(|s| {
            s.textures
                .iter()
                .map(|t| t.as_ref().map(|t| t.asset_key))
                .collect()
        })
        .collect();
    if keys != plan.keys.slots {
        return Err(invalid("texture keys differ from the rebinds"));
    }
    let distances = |sys: &[u8], dr: usize| sys[dr + LOD_DISTANCES..][..16].to_vec();
    if distances(&output.sys, dr)
        != distances(&template.container.sys, template.drawable.sys_offset)
    {
        return Err(invalid("LOD distances changed"));
    }
    let filled: Vec<usize> = plan.filled.iter().map(|(l, _)| l.level).collect();
    if drawable.lods.iter().map(|l| l.level).collect::<Vec<_>>() != filled {
        return Err(invalid(
            "LOD lists do not hold the source LODs at their levels",
        ));
    }
    let mut check = SpliceCheck {
        lods: Vec::new(),
        position_error: 0.,
        uv_error: 0.,
        bounds: Aabb::empty(),
    };
    let mut written = Vec::with_capacity(plan.filled.len());
    for (lod, &(template_lod, meshes)) in drawable.lods.iter().zip(&plan.filled) {
        let [model] = lod.models.as_slice() else {
            return Err(invalid("expected one model per LOD"));
        };
        if model.geometries.len() != meshes.len() {
            return Err(invalid("geometry count changed"));
        }
        let mut counts = LodCounts {
            level: lod.level,
            ..LodCounts::default()
        };
        let conformed = meshes
            .iter()
            .map(|m| plan.conform(m))
            .collect::<Result<Vec<_>, _>>()?;
        let bones = u32::from(template_lod.models[0].bone_count);
        for ((geometry, mesh), want) in model.geometries.iter().zip(meshes).zip(&conformed) {
            if geometry.shader_index != mesh.shader_index {
                return Err(invalid("geometry on the wrong template shader"));
            }
            if geometry.layout.present() != plan.streams[&mesh.shader_index].1 {
                return Err(invalid("vertex streams differ from the template's"));
            }
            if read_u32(&output.sys, geometry.sys_offset + GEOMETRY_BONES) != bones {
                return Err(invalid(
                    "geometry does not repeat its template model's bone count",
                ));
            }
            let vertices = geometry.decode_vertices(&output.gfx)?;
            if (&vertices.blend_weights, &vertices.blend_indices)
                != (&want.vertices.blend_weights, &want.vertices.blend_indices)
            {
                return Err(invalid(
                    "vertices do not follow the template's bone with full weight",
                ));
            }
            if geometry.decode_indices(&output.gfx)?.triangles != mesh.triangles {
                return Err(invalid("triangles changed"));
            }
            check.position_error = check
                .position_error
                .max(max_error(&mesh.vertices.positions, &vertices.positions)?);
            check.uv_error = check
                .uv_error
                .max(max_error(&mesh.vertices.uvs[0], &vertices.uvs[0])?);
            for &p in &mesh.vertices.positions {
                check.bounds.expand(p);
            }
            counts.vertices += vertices.positions.len();
            counts.triangles += mesh.triangles.len();
        }
        check.lods.push(counts);
        let aabbs = mesh_bounds(&conformed);
        written.push((conformed, aabbs));
    }
    if check.position_error > MAX_POSITION_ERROR || check.uv_error > MAX_UV_ERROR {
        return Err(invalid(format!(
            "position or UV error too large: {}, {}",
            check.position_error, check.uv_error
        )));
    }
    if drawable.bounds != check.bounds || drawable.bounding_radius != check.bounds.radius() {
        return Err(invalid("drawable bounds differ from the new geometry"));
    }
    let tables: Vec<(&[DrawableMeshInput], &[Aabb])> = written
        .iter()
        .map(|(m, a)| (m.as_slice(), a.as_slice()))
        .collect();
    if read_streaming(&output.sys, dr)? != expected_streaming(&tables, TextureDemand::Measured)? {
        return Err(invalid(
            "texture streaming table does not describe the new geometry",
        ));
    }
    let output_graph = blocks(output, &drawable)?;
    check_page_map(output, &output_graph)?;
    check_kept(template, output, &output_graph, dr, &plan.keys.changed)?;
    Ok(check)
}

/// The page map at root +0x08, if the output has one, counts the output's segment chunks and
/// has room for the address the loader writes for each.
fn check_page_map(output: &Rsc8Container, graph: &BlockGraph) -> Result<(), ModelError> {
    let Some((at, sys_chunks, gfx_chunks)) = read_page_map_counts(&output.sys) else {
        return Ok(());
    };
    let header = &output.header;
    if (sys_chunks, gfx_chunks) != (header.sys_chunk_count(), header.gfx_chunk_count()) {
        return Err(invalid("the page map does not count the output's chunks"));
    }
    let block = &graph.blocks[block_holding(graph, at)?];
    let room = block.original_offset + block.data.len() - at;
    if room < PAGE_MAP_HEADER + 8 * usize::from(sys_chunks + gfx_chunks) {
        return Err(invalid("the page map has no room for the output's chunks"));
    }
    Ok(())
}

/// Every block outside the drawable's geometry, compared with the template's in block order;
/// the keys of the `rebound` texture descriptors are checked with the shaders.
fn check_kept(
    template: &Template,
    output: &Rsc8Container,
    output_graph: &BlockGraph,
    dr: usize,
    rebound: &BTreeMap<usize, u64>,
) -> Result<(), ModelError> {
    let template_graph = &template.graph;
    let template_cut = geometry_link(template_graph, template.drawable.sys_offset)?;
    let output_cut = geometry_link(output_graph, dr)?;
    let template_ids: Vec<usize> = reachable(template_graph, &[0], &template_cut)
        .into_iter()
        .collect();
    let output_ids: Vec<usize> = reachable(output_graph, &[0], &output_cut)
        .into_iter()
        .collect();
    let changed = || invalid("a block outside the drawable's geometry changed");
    if template_ids.len() != output_ids.len() {
        return Err(changed());
    }
    let order = |ids: &[usize]| -> BTreeMap<usize, usize> {
        ids.iter().enumerate().map(|(i, &id)| (id, i)).collect()
    };
    let (template_order, output_order) = (order(&template_ids), order(&output_ids));
    let ranges = GfxRanges::new(template_graph, template.container.gfx.len());
    let dr_block = block_at(template_graph, template.drawable.sys_offset)?;
    let page_map = read_page_map_counts(&template.container.sys).map(|(at, _, _)| at);
    for (&x, &y) in template_ids.iter().zip(&output_ids) {
        let (old, new) = (&template_graph.blocks[x], &output_graph.blocks[y]);
        let len = old.data.len();
        if new.data.len() < len || new.data[len..].iter().any(|&v| v != 0) {
            return Err(changed());
        }
        let mut skip = vec![false; len];
        let mut mark = |from: usize, to: usize| {
            for s in &mut skip[from.min(len)..to.min(len)] {
                *s = true;
            }
        };
        let start = old.original_offset;
        for desc in rebound.range(start..start + len).map(|(&d, _)| d - start) {
            mark(desc + TEXTURE_KEY, desc + TEXTURE_KEY + 8);
        }
        for fix in &old.fixups {
            mark(fix.field_offset(), fix.field_offset() + 8);
        }
        // The page map's chunk counts follow the segments; they are checked with the page map.
        if let Some(at) = page_map.and_then(|p| p.checked_sub(start)) {
            mark(at + PAGE_MAP_COUNTS, at + PAGE_MAP_COUNTS + 2);
        }
        if x == dr_block {
            let at = template.drawable.sys_offset - old.original_offset;
            for (from, to) in DRAWABLE_BOUNDS {
                mark(at + from, at + to);
            }
            mark(at + LOD_FIELDS[0], at + LOD_FIELDS[3] + 8);
            mark(at + STREAMING_FIELD, at + STREAMING_FIELD + 8);
        }
        if (0..len).any(|i| !skip[i] && old.data[i] != new.data[i]) {
            return Err(changed());
        }
        let old_links: Vec<&PtrFixup> = old
            .fixups
            .iter()
            .filter(|f| !template_cut(x, f.field_offset()))
            .collect();
        let new_links: Vec<&PtrFixup> = new
            .fixups
            .iter()
            .filter(|f| f.field_offset() < len && !output_cut(y, f.field_offset()))
            .collect();
        if old_links.len() != new_links.len() {
            return Err(changed());
        }
        for (p, q) in old_links.into_iter().zip(new_links) {
            let same = match (*p, *q) {
                (
                    PtrFixup::Sys {
                        field_offset: f,
                        target_block: t,
                        addend: d,
                    },
                    PtrFixup::Sys {
                        field_offset: g,
                        target_block: u,
                        addend: e,
                    },
                ) => {
                    f == g
                        && d == e
                        && template_order
                            .get(&t)
                            .is_some_and(|i| output_order.get(&u) == Some(i))
                }
                (
                    PtrFixup::Gfx {
                        field_offset: f,
                        gfx_offset: s,
                    },
                    PtrFixup::Gfx {
                        field_offset: g,
                        gfx_offset: t,
                    },
                ) => {
                    let bytes = &template.container.gfx[s..ranges.end(s)];
                    f == g && output.gfx.get(t..t + bytes.len()) == Some(bytes)
                }
                _ => false,
            };
            if !same {
                return Err(changed());
            }
        }
    }
    Ok(())
}
