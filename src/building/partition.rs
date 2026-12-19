//! Bound the 16-bit position lane without cutting or resampling faces.
use super::Result;
use crate::model::{
    Aabb, TextureDemand, distant_area,
    drawable::DrawableMeshInput,
    geometry::{DecodedVertices, compute_pos_quantisation},
};
use std::collections::HashMap;

// The source list has a 32-bit count. Destination meshlets have 16-bit
// starting offsets and can use three distinct references per triangle.
const MAX_FACES: usize = u16::MAX as usize / 3;

fn fits(bounds: Aabb) -> bool {
    // At 120 m a half step in the 16-bit lane is under 0.92 mm.
    (0..3).any(|axis| bounds.max[axis] - bounds.min[axis] <= 120.0)
}

fn select<T: Copy>(src: &[T], indices: &[usize]) -> Vec<T> {
    if src.is_empty() {
        return Vec::new();
    }
    indices.iter().map(|&i| src[i]).collect()
}

fn extract(mesh: &DrawableMeshInput, faces: &[[u32; 3]]) -> Result<DrawableMeshInput> {
    let v = &mesh.vertices;
    let mut ids = Vec::new();
    let mut local = HashMap::new();
    let mut triangles = Vec::with_capacity(faces.len());
    for face in faces {
        let mut tri = [0; 3];
        for (i, &id) in face.iter().enumerate() {
            let next = u32::try_from(ids.len())?;
            tri[i] = *local.entry(id).or_insert_with(|| {
                ids.push(id as usize);
                next
            });
        }
        triangles.push(tri);
    }
    let positions = select(&v.positions, &ids);
    let (pos_bias, pos_scale, thin_axis) = compute_pos_quantisation(&positions);
    let vertices = DecodedVertices {
        positions,
        pos_bias,
        pos_scale,
        thin_axis,
        normals: select(&v.normals, &ids),
        tangents: select(&v.tangents, &ids),
        uvs: std::array::from_fn(|i| select(&v.uvs[i], &ids)),
        colors: std::array::from_fn(|i| select(&v.colors[i], &ids)),
        blend_weights: select(&v.blend_weights, &ids),
        blend_indices: select(&v.blend_indices, &ids),
        second_tangents: select(&v.second_tangents, &ids),
        has_slot33: v.has_slot33,
        uv_scale: v.uv_scale,
    };
    Ok(DrawableMeshInput {
        vertices,
        triangles,
        shader_index: mesh.shader_index,
    })
}

/// Keep ordinary source meshes whole until the world transform is applied.
/// Split large index lists before either the tile or standalone writer sees them.
pub(super) fn append_source(
    mesh: DrawableMeshInput,
    out: &mut Vec<DrawableMeshInput>,
) -> Result<()> {
    if mesh.triangles.len() > MAX_FACES {
        append(mesh, out)?;
    } else {
        out.push(mesh);
    }
    Ok(())
}

/// Called only on validated static geometry. Preserve triangle order, including
/// transparent faces, and remap all attributes with the same vertex indices.
pub(super) fn append(mesh: DrawableMeshInput, out: &mut Vec<DrawableMeshInput>) -> Result<()> {
    if mesh.triangles.len() <= MAX_FACES && mesh.vertices.pos_scale[2] * 65535. <= 120. {
        out.push(mesh);
        return Ok(());
    }
    let mut bounds = Aabb::empty();
    let mut start = 0;
    for (i, tri) in mesh.triangles.iter().enumerate() {
        let mut face = Aabb::empty();
        for &idx in tri {
            face.expand(mesh.vertices.positions[idx as usize]);
        }
        bounds.merge(face);
        if i - start >= MAX_FACES || (i > start && !fits(bounds)) {
            out.push(extract(&mesh, &mesh.triangles[start..i])?);
            start = i;
            bounds = face;
        }
    }
    out.push(extract(&mesh, &mesh.triangles[start..])?);
    Ok(())
}

/// Coalesce only validated, transformed static geometry. Each input has
/// position, normal, color 0, UV 0 and optionally one tangent, as decoded
/// by legacy::geometry. Preserve face order within each material.
pub(super) fn merge_static(
    meshes: &mut Vec<DrawableMeshInput>,
    distant: bool,
) -> Result<TextureDemand> {
    let mut floors = distant.then(Vec::<f32>::new);
    let mut last = HashMap::<(u16, bool), (usize, Aabb)>::new();
    let mut packed = Vec::<DrawableMeshInput>::new();
    for mesh in std::mem::take(meshes) {
        let v = &mesh.vertices;
        let mut bounds = Aabb::empty();
        for &p in &v.positions {
            bounds.expand(p);
        }
        let key = (mesh.shader_index, !v.tangents.is_empty());
        if let Some((index, previous)) = last.get_mut(&key) {
            let dst = &mut packed[*index];
            let mut combined = *previous;
            combined.merge(bounds);
            // Even three distinct cluster references per triangle fit u16.
            if fits(combined)
                && dst.triangles.len() + mesh.triangles.len() <= MAX_FACES
                && dst.vertices.positions.len() + v.positions.len() <= usize::from(u16::MAX)
                && dst.vertices.uv_scale == v.uv_scale
                && dst.vertices.has_slot33 == v.has_slot33
            {
                let out = &mut dst.vertices;
                let offset = u32::try_from(out.positions.len())?;
                let mut src = mesh.vertices;
                out.positions.append(&mut src.positions);
                out.normals.append(&mut src.normals);
                out.tangents.append(&mut src.tangents);
                out.colors[0].append(&mut src.colors[0]);
                out.uvs[0].append(&mut src.uvs[0]);
                dst.triangles
                    .extend(mesh.triangles.into_iter().map(|t| t.map(|i| i + offset)));
                if let Some(floors) = &mut floors {
                    floors[*index] = floors[*index].max(distant_area(&bounds));
                }
                *previous = combined;
                continue;
            }
        }
        if let Some(floors) = &mut floors {
            floors.push(distant_area(&bounds));
        }
        last.insert(key, (packed.len(), bounds));
        packed.push(mesh);
    }
    for mesh in &mut packed {
        let v = &mut mesh.vertices;
        (v.pos_bias, v.pos_scale, v.thin_axis) = compute_pos_quantisation(&v.positions);
    }
    *meshes = packed;
    Ok(floors.map_or(TextureDemand::Measured, TextureDemand::Merged))
}
