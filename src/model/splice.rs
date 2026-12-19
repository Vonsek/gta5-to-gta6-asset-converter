//! Replace a template drawable's geometry and keep every other block.
//!
//! The source LODs fill the template's LOD lists in order; template LODs the source does not
//! fill are emptied, and the LOD switch distances stay. Each new model copies its template
//! model's header. Each new geometry carries the vertex streams of a template geometry on its
//! shader, so the template's shaders read what they expect. Blocks no longer reachable are
//! dropped; kept blocks are copied in runs that keep their offsets modulo 16, so tagged
//! pointers and data shared between neighbouring blocks survive the relink.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::model::drawable::{
    Drawable, DrawableMeshInput, GeometryRecord, ModelRecord, link_geometries, link_model,
    write_drawable_bounds, write_geometry,
};
use crate::model::geometry::{
    DecodedVertices, compute_pos_quantisation, encode_packed_normal, encode_soa_vertices,
    ortho_basis,
};
use crate::model::streaming::write_streaming;
use crate::model::template::{Template, blocks, drawable_offset};
use crate::model::{Aabb, ModelError, TextureDemand, decode_opt_sys_ptr};
use crate::rsc::block_graph::{BlockGraph, PtrFixup};
use crate::rsc::header::Rsc8Container;
use crate::rsc::relinker::SegmentBuilder;
use crate::rsc::{read_u16, read_u32, read_u64, write_u32, write_u64};

/// Drawable fields that point into its geometry: the four LOD lists and the streaming table.
const LOD_FIELDS: [usize; 4] = [0x50, 0x58, 0x60, 0x68];
const STREAMING_FIELD: usize = 0xb0;
/// Model fields the splice rewrites: geometries, their bounds and their shader indices.
const MODEL_LINKS: [usize; 3] = [0x08, 0x18, 0x20];
/// Drawable fields recomputed from the new geometry: centre, radius, minimum and maximum.
const DRAWABLE_BOUNDS: [(usize, usize); 2] = [(0x20, 0x3C), (0x40, 0x4C)];

const MAX_POSITION_ERROR: f32 = 0.001;
const MAX_UV_ERROR: f32 = 0.0001;

fn invalid(message: impl Into<String>) -> ModelError {
    ModelError::Invalid(message.into())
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
    fn of(geometry: &GeometryRecord, gfx: &[u8]) -> Result<Self, ModelError> {
        let l = &geometry.layout;
        if l.sizes[16] != 0 || l.sizes[20] != 0 {
            return Err(invalid("skinned templates are not supported yet"));
        }
        let v = geometry.decode_vertices(gfx)?;
        let color = |set: usize| (l.sizes[24 + set] == 4).then(|| most_common(&v.colors[set]));
        Ok(Self {
            normal: l.sizes[4] == 4,
            tangent: l.sizes[4] == 4 && l.formats[4] == 41,
            second_tangent: l.sizes[9] == 4,
            uvs: std::array::from_fn(|i| l.sizes[28 + i] != 0),
            color0: l.sizes[24] == 4,
            colors: [color(1), color(2)],
            slot33: l.sizes[33] == 8,
        })
    }
}

/// What a replacement writes, checked against the template before any output.
struct Plan {
    streams: BTreeMap<u16, Streams>,
}

impl Plan {
    fn new(template: &Template, lods: &[Vec<DrawableMeshInput>]) -> Result<Self, ModelError> {
        if lods.is_empty() || lods.iter().any(Vec::is_empty) {
            return Err(invalid("every source LOD needs geometry"));
        }
        if template.drawable.lods.iter().any(|l| l.models.len() > 1) {
            return Err(invalid("a template LOD has more than one model"));
        }
        let available = template.lods().count();
        if lods.len() > available {
            return Err(invalid(format!(
                "the source has {} LODs, the template {available}",
                lods.len()
            )));
        }
        let geometries: Vec<&GeometryRecord> = template
            .lods()
            .flat_map(|l| &l.models)
            .flat_map(|m| &m.geometries)
            .collect();
        let gfx = &template.container.gfx;
        for geometry in &geometries {
            Streams::of(geometry, gfx)?;
        }
        let shaders = template
            .drawable
            .shader_group
            .as_ref()
            .map_or(0, |g| g.shaders.len());
        let mut streams = BTreeMap::new();
        for mesh in lods.iter().flatten() {
            let index = mesh.shader_index;
            if usize::from(index) >= shaders {
                return Err(invalid(format!(
                    "template shader {index} does not exist (the template has {shaders})"
                )));
            }
            if streams.contains_key(&index) {
                continue;
            }
            // A geometry on the same shader, else any: the template's shaders read these streams.
            let geometry = geometries
                .iter()
                .find(|g| g.shader_index == index)
                .or(geometries.first())
                .ok_or_else(|| invalid("the template has no geometry"))?;
            streams.insert(index, Streams::of(geometry, gfx)?);
        }
        Ok(Self { streams })
    }

    fn conform(&self, mesh: &DrawableMeshInput) -> Result<DrawableMeshInput, ModelError> {
        conform(mesh, &self.streams[&mesh.shader_index])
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
/// and the first colour set come from the source; further UV sets repeat the first.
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
        blend_weights: Vec::new(),
        blend_indices: Vec::new(),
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

fn block_at(graph: &BlockGraph, offset: usize) -> Result<usize, ModelError> {
    graph
        .blocks
        .iter()
        .position(|b| b.original_offset == offset)
        .ok_or_else(|| invalid(format!("no block starts at {offset:#x}")))
}

/// Whether `field` of `block` is one of the drawable's links into its geometry.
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
        let (PtrFixup::Sys { field_offset, .. } | PtrFixup::Gfx { field_offset, .. }) = **f;
        field_offset < ModelRecord::SIZE && !MODEL_LINKS.contains(&field_offset)
    })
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
        let mut at = BTreeMap::new();
        let mut i = 0;
        while i < self.starts.len() {
            if !kept.contains(&self.starts[i]) {
                i += 1;
                continue;
            }
            let first = self.starts[i];
            let mut j = i;
            while j + 1 < self.starts.len() && kept.contains(&self.starts[j + 1]) {
                j += 1;
            }
            let end = self.end(self.starts[j]);
            let run = b.place_gfx(&gfx[first..end], first);
            for &s in &self.starts[i..=j] {
                at.insert(s, run + s - first);
            }
            i = j + 1;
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
    let mut at = BTreeMap::new();
    let ids: Vec<usize> = kept.iter().copied().collect();
    let mut i = 0;
    while i < ids.len() {
        let mut j = i;
        while j + 1 < ids.len() && ids[j + 1] == ids[j] + 1 {
            j += 1;
        }
        let first = graph.blocks[ids[i]].original_offset;
        let bytes: Vec<u8> = ids[i..=j]
            .iter()
            .flat_map(|&id| graph.blocks[id].data.iter().copied())
            .collect();
        let run = b.place_sys(&bytes, first);
        for &id in &ids[i..=j] {
            at.insert(id, run + graph.blocks[id].original_offset - first);
        }
        i = j + 1;
    }
    at
}

fn lookup(map: &BTreeMap<usize, usize>, key: usize) -> Result<usize, ModelError> {
    map.get(&key)
        .copied()
        .ok_or_else(|| invalid(format!("link to a dropped block {key:#x}")))
}

/// Replace `template`'s drawable geometry with `lods`, the source LODs in order. Each mesh's
/// shader index names a template shader.
pub fn splice(
    template: &Template,
    lods: &[Vec<DrawableMeshInput>],
) -> Result<Rsc8Container, ModelError> {
    let plan = Plan::new(template, lods)?;
    let graph = &template.graph;
    let sys = &template.container.sys;
    let dr = template.drawable.sys_offset;
    let cut = geometry_link(graph, dr)?;
    let filled: Vec<_> = template.lods().take(lods.len()).collect();
    let models = filled
        .iter()
        .map(|lod| block_at(graph, lod.models[0].sys_offset))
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
            let (PtrFixup::Sys { field_offset, .. } | PtrFixup::Gfx { field_offset, .. }) = *fix;
            if cut(id, field_offset) {
                write_u64(&mut b.sys, base + field_offset, 0);
            } else {
                relink(&mut b, base, fix)?;
            }
        }
    }
    let dr_block = block_at(graph, dr)?;
    let dr_new = sys_at[&dr_block] + dr - graph.blocks[dr_block].original_offset;

    let mut total = Aabb::empty();
    let mut written = Vec::with_capacity(lods.len());
    for ((lod, &model), meshes) in filled.iter().zip(&models).zip(lods) {
        let meshes = meshes
            .iter()
            .map(|m| plan.conform(m))
            .collect::<Result<Vec<_>, _>>()?;
        let mut offsets = Vec::with_capacity(meshes.len());
        let mut aabbs = Vec::with_capacity(meshes.len());
        for mesh in &meshes {
            let mut aabb = Aabb::empty();
            for &p in &mesh.vertices.positions {
                aabb.expand(p);
            }
            total.merge(aabb);
            aabbs.push(aabb);
            let (vb, layout) = encode_soa_vertices(&mesh.vertices);
            offsets.push(write_geometry(&mut b, &vb, &layout, mesh)?);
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
    // The word after the streaming pointer stays the template's.
    write_u32(&mut b.sys, dr_new + 0xb8, read_u32(sys, dr + 0xb8));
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
    pub vertices: usize,
    pub triangles: usize,
}

/// What [`verify`] measured.
#[derive(Debug, Clone, PartialEq)]
pub struct SpliceCheck {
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

fn present(layout: &crate::model::geometry::VertexLayout) -> [bool; 52] {
    layout.sizes.map(|s| s != 0)
}

/// Check `output` is `template` with its drawable geometry replaced by `lods`: per LOD the
/// source geometry within 1 mm and 0.0001 UV on its shader with the template's streams, the
/// template's LOD distances, bounds and streaming metadata from the new geometry, and every
/// block outside the geometry identical to the template's but for its relinked pointers.
pub fn verify(
    template: &Template,
    output: &Rsc8Container,
    lods: &[Vec<DrawableMeshInput>],
) -> Result<SpliceCheck, ModelError> {
    let plan = Plan::new(template, lods)?;
    if output.header.version != template.container.header.version {
        return Err(invalid("resource version changed"));
    }
    let dr = drawable_offset(template.kind)?;
    let drawable = Drawable::parse(&output.sys, output.gfx.len(), dr)?;
    if output.sys[dr + 0x70..dr + 0x80] != template.container.sys[dr + 0x70..dr + 0x80] {
        return Err(invalid("LOD distances changed"));
    }
    let filled: Vec<usize> = template.lods().take(lods.len()).map(|l| l.level).collect();
    if drawable.lods.iter().map(|l| l.level).collect::<Vec<_>>() != filled {
        return Err(invalid("LOD lists do not hold the source LODs"));
    }
    let mut check = SpliceCheck {
        lods: Vec::new(),
        position_error: 0.,
        uv_error: 0.,
        bounds: Aabb::empty(),
    };
    for (lod, meshes) in drawable.lods.iter().zip(lods) {
        let [model] = lod.models.as_slice() else {
            return Err(invalid("expected one model per LOD"));
        };
        if model.geometries.len() != meshes.len() {
            return Err(invalid("geometry count changed"));
        }
        let mut counts = LodCounts::default();
        for (geometry, mesh) in model.geometries.iter().zip(meshes) {
            if geometry.shader_index != mesh.shader_index {
                return Err(invalid("geometry on the wrong template shader"));
            }
            let expected = plan.conform(mesh)?;
            if present(&geometry.layout) != present(&encode_soa_vertices(&expected.vertices).1) {
                return Err(invalid("vertex streams differ from the template's"));
            }
            let vertices = geometry.decode_vertices(&output.gfx)?;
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
    check_streaming(&output.sys, dr, &check.lods, lods)?;
    check_kept(template, output, &blocks(output, &drawable)?, dr)?;
    Ok(check)
}

fn check_streaming(
    sys: &[u8],
    dr: usize,
    counts: &[LodCounts],
    lods: &[Vec<DrawableMeshInput>],
) -> Result<(), ModelError> {
    let root = decode_opt_sys_ptr(read_u64(sys, dr + STREAMING_FIELD), sys.len(), "streaming")?
        .filter(|&r| r + 0x70 <= sys.len())
        .ok_or_else(|| invalid("no texture streaming table"))?;
    let geometries: usize = lods.iter().map(Vec::len).sum();
    if usize::from(read_u16(sys, root + 8)) != 4 * geometries
        || usize::from(read_u16(sys, root + 24)) != counts.len()
    {
        return Err(invalid(
            "texture streaming table does not describe the new geometry",
        ));
    }
    Ok(())
}

/// Every block outside the drawable's geometry, compared with the template's in block order.
fn check_kept(
    template: &Template,
    output: &Rsc8Container,
    graph: &BlockGraph,
    dr: usize,
) -> Result<(), ModelError> {
    let ours = &template.graph;
    let ours_cut = geometry_link(ours, template.drawable.sys_offset)?;
    let theirs_cut = geometry_link(graph, dr)?;
    let a: Vec<usize> = reachable(ours, &[0], &ours_cut).into_iter().collect();
    let b: Vec<usize> = reachable(graph, &[0], &theirs_cut).into_iter().collect();
    let changed = || invalid("a block outside the drawable's geometry changed");
    if a.len() != b.len() {
        return Err(changed());
    }
    let index = |ids: &[usize]| -> BTreeMap<usize, usize> {
        ids.iter().enumerate().map(|(i, &id)| (id, i)).collect()
    };
    let (a_index, b_index) = (index(&a), index(&b));
    let ranges = GfxRanges::new(ours, template.container.gfx.len());
    let dr_block = block_at(ours, template.drawable.sys_offset)?;
    for (&x, &y) in a.iter().zip(&b) {
        let (old, new) = (&ours.blocks[x], &graph.blocks[y]);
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
        for fix in &old.fixups {
            let (PtrFixup::Sys { field_offset, .. } | PtrFixup::Gfx { field_offset, .. }) = *fix;
            mark(field_offset, field_offset + 8);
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
        let field = |f: &PtrFixup| {
            let (PtrFixup::Sys { field_offset, .. } | PtrFixup::Gfx { field_offset, .. }) = *f;
            field_offset
        };
        let old_links: Vec<&PtrFixup> = old
            .fixups
            .iter()
            .filter(|f| !ours_cut(x, field(f)))
            .collect();
        let new_links: Vec<&PtrFixup> = new
            .fixups
            .iter()
            .filter(|f| field(f) < len && !theirs_cut(y, field(f)))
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
                    f == g && d == e && a_index.get(&t).is_some_and(|i| b_index.get(&u) == Some(i))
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
