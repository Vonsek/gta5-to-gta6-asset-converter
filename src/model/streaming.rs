//! Streaming metadata for a drawable's LODs, one model each.

use super::{Aabb, ModelError, drawable::DrawableMeshInput};
use crate::rsc::{relinker::SegmentBuilder, write_f32, write_u16, write_u32};

fn sub<const N: usize>(a: [f32; N], b: [f32; N]) -> [f64; N] {
    std::array::from_fn(|i| f64::from(a[i]) - f64::from(b[i]))
}

/// Estimate square metres per unit UV area from the triangles sharing a
/// material. Opposite winding on a mirrored UV island must not cancel area.
fn texture_areas(mesh: &DrawableMeshInput) -> Result<[f32; 4], ModelError> {
    let v = &mesh.vertices;
    if v.uvs
        .iter()
        .any(|uv| !uv.is_empty() && uv.len() != v.positions.len())
    {
        return Err(ModelError::Invalid("incomplete texture coordinates".into()));
    }
    let mut surface = 0.;
    let mut mapped = [0.; 4];
    for tri in &mesh.triangles {
        let [a, b, c] = tri.map(|x| x as usize);
        if a.max(b).max(c) >= v.positions.len() {
            return Err(ModelError::Invalid("invalid texture triangle".into()));
        }
        let [x, y, z] = sub(v.positions[b], v.positions[a]);
        let [u, w, t] = sub(v.positions[c], v.positions[a]);
        let area =
            ((y * t - z * w).powi(2) + (z * u - x * t).powi(2) + (x * w - y * u).powi(2)).sqrt();
        if area == 0. {
            continue;
        }
        surface += area;
        for (sum, uv) in mapped.iter_mut().zip(&v.uvs) {
            if uv.is_empty() {
                continue;
            }
            let [du, dv] = sub(uv[b], uv[a]);
            let [eu, ev] = sub(uv[c], uv[a]);
            *sum += (du * ev - dv * eu).abs();
        }
    }
    let mut result = [0.; 4];
    for (out, area) in result.iter_mut().zip(mapped) {
        if area != 0. {
            *out = (surface / area) as f32;
            if !out.is_finite() {
                return Err(ModelError::Invalid("non-finite texture area".into()));
            }
        }
    }
    Ok(result)
}

pub(crate) enum TextureDemand {
    Measured,
    Distant,
    /// Highest per-source floor for each merged geometry, in output order.
    Merged(Vec<f32>),
}

/// Empirical lower bounds for the primary UV channel, in square metres per
/// unit UV area. A repeating detail texture can otherwise have a tiny ratio
/// across a whole building. Use transformed bounds before batching so empty
/// space between distant copies of a small prop does not increase its tier.
pub(crate) fn distant_area(bb: &Aabb) -> f32 {
    let [x, y, z]: [f32; 3] = std::array::from_fn(|i| bb.max[i] - bb.min[i]);
    let longest = x.max(y).max(z);
    if z > 35. || longest > 85. {
        23500.
    } else if longest > 22. {
        6400.
    } else if longest > 5. {
        1600.
    } else {
        256.
    }
}

fn array(b: &mut SegmentBuilder, at: usize, count: u16, stride: usize) -> usize {
    let start = b.alloc_sys(usize::from(count) * stride);
    b.write_sys_ptr(at, start);
    write_u16(&mut b.sys, at + 8, count);
    write_u16(&mut b.sys, at + 10, count);
    start
}

/// Write the streaming table for `lods`, each one model of meshes with their bounds.
pub(super) fn write_streaming(
    b: &mut SegmentBuilder,
    drawable: usize,
    lods: &[(&[DrawableMeshInput], &[Aabb])],
    demand: TextureDemand,
) -> Result<(), ModelError> {
    let meshes: Vec<&DrawableMeshInput> = lods.iter().flat_map(|(m, _)| m.iter()).collect();
    let bounds: Vec<&Aabb> = lods.iter().flat_map(|(_, b)| b.iter()).collect();
    let count = u16::try_from(meshes.len())
        .ok()
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| ModelError::Invalid("too many texture areas".into()))?;
    let levels = u16::try_from(lods.len())
        .map_err(|_| ModelError::Invalid("too many texture LODs".into()))?;
    if lods.iter().any(|(m, b)| m.is_empty() || b.len() != m.len()) || lods.is_empty() {
        return Err(ModelError::Invalid("missing texture bounds".into()));
    }
    if let TextureDemand::Merged(floors) = &demand
        && floors.len() != meshes.len()
    {
        return Err(ModelError::Invalid("missing texture demand tiers".into()));
    }
    let root = b.alloc_sys(0x70);
    b.write_sys_ptr(drawable + 0xb0, root);
    write_u32(&mut b.sys, drawable + 0xb8, 0x103);

    // LOD -> model -> geometry -> oriented boxes. Ranges are half open.
    let areas = array(b, root, count, 4);
    let lod = array(b, root + 16, levels, 4);
    let model = array(b, root + 32, levels, 4);
    let ranges = array(b, root + 48, count / 4, 4);
    let boxes = array(b, root + 64, count / 4, 80);
    let mut first = 0u16;
    for (level, (lod_meshes, _)) in (0..levels).zip(lods) {
        // One model per LOD. Counts fit: their sum fits `count`.
        let last = first + lod_meshes.len() as u16;
        let at = usize::from(level) * 4;
        write_u16(&mut b.sys, lod + at, level);
        write_u16(&mut b.sys, lod + at + 2, level + 1);
        write_u16(&mut b.sys, model + at, first);
        write_u16(&mut b.sys, model + at + 2, last);
        first = last;
    }
    for (index, (mesh, bb)) in (0..count / 4).zip(meshes.into_iter().zip(bounds)) {
        let i = usize::from(index);
        let mut ratios = texture_areas(mesh)?;
        if !mesh.vertices.uvs[0].is_empty() {
            let floor = match &demand {
                TextureDemand::Measured => 0.,
                TextureDemand::Distant => distant_area(bb),
                TextureDemand::Merged(floors) => floors[i],
            };
            ratios[0] = ratios[0].max(floor);
        }
        for (channel, ratio) in ratios.into_iter().enumerate() {
            write_f32(&mut b.sys, areas + i * 16 + channel * 4, ratio);
        }
        write_u16(&mut b.sys, ranges + i * 4, index);
        write_u16(&mut b.sys, ranges + i * 4 + 2, index + 1);
        // One axis-aligned box per geometry in the drawable's local space.
        let start = boxes + i * 80;
        for k in 0..3 {
            write_f32(&mut b.sys, start + k * 4, bb.min[k]);
            write_f32(&mut b.sys, start + 16 + k * 4, bb.max[k]);
            write_f32(&mut b.sys, start + 32 + k * 20, 1.);
        }
    }
    Ok(())
}
