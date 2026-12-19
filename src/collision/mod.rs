//! Static collision import. Keep source material records separate from the
//! target material table: their identifiers belong to different engines.
mod pack;
mod write;
use crate::rsc7::{Resource, Result, bytes, decode, half, pointer, word};
pub use pack::{pack_bounds, pack_grouped_bounds};
pub use write::{TargetSurface, write_static_bounds, write_static_composite};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primitive {
    Triangle([u16; 3]),
    Box([u16; 4]),
}

impl Primitive {
    pub fn indices(&self) -> &[u16] {
        match self {
            Self::Triangle(ids) => ids,
            Self::Box(ids) => ids,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Face {
    pub shape: Primitive,
    pub material: u64,
}

#[derive(Debug, Clone)]
pub struct Chunk {
    pub positions: Vec<[f32; 3]>,
    pub faces: Vec<Face>,
    pub filter: [u32; 2],
}

fn vector(row: &[u8], at: usize) -> Result<[f32; 3]> {
    let mut xyz = [0.; 3];
    for (i, v) in xyz.iter_mut().enumerate() {
        *v = f32::from_le_bytes(bytes(row, at + 4 * i)?);
        if !v.is_finite() {
            return Err("non-finite bound coordinate".into());
        }
    }
    Ok(xyz)
}

fn bounded_count(n: u32) -> Result<usize> {
    if n == 0 || n > u32::from(u16::MAX) {
        return Err(format!("invalid collision element count {n}"));
    }
    Ok(n as usize)
}

fn mesh(
    source: &Resource,
    child: &[u8],
    matrix: &[u8],
    filter: &[u8],
    budget: &mut usize,
) -> Result<Chunk> {
    if child[16] != 8 {
        return Err(format!("unsupported YBN child {}", child[16]));
    }
    let n = bounded_count(word(child, 208)?)?;
    let count = bounded_count(word(child, 212)?)?;
    if word(child, 132)? != word(child, 208)? {
        return Err("inconsistent collision vertex counts".into());
    }
    *budget = budget
        .checked_sub(n + count)
        .ok_or("collision input exceeds element limit")?;
    let scale = vector(child, 144)?;
    if scale.iter().any(|&v| v <= 0.) {
        return Err("non-positive collision step".into());
    }
    let center = vector(child, 160)?;
    let axes = [vector(matrix, 0)?, vector(matrix, 16)?, vector(matrix, 32)?];
    let origin = vector(matrix, 48)?;
    let encoded = source.segment(pointer(child, 176)?, 6 * n)?;
    let mut positions = Vec::with_capacity(n);
    for v in encoded.chunks_exact(6) {
        let mut p = origin;
        for i in 0..3 {
            let code = i16::from_le_bytes(bytes(v, 2 * i)?);
            let coord = scale[i].mul_add(f32::from(code), center[i]);
            for (dst, axis) in p.iter_mut().zip(axes[i]) {
                *dst = coord.mul_add(axis, *dst);
            }
        }
        if !p.iter().all(|v| v.is_finite()) {
            return Err("invalid transformed collision point".into());
        }
        positions.push(p);
    }
    let materials = source.segment(pointer(child, 240)?, 8 * usize::from(child[288]))?;
    let slots = source.segment(pointer(child, 280)?, count)?;
    let polys = source.segment(pointer(child, 136)?, 16 * count)?;
    let mut faces = Vec::with_capacity(count);
    for (poly, &slot) in polys.chunks_exact(16).zip(slots) {
        let index = |offset| bytes(poly, offset).map(u16::from_le_bytes);
        let ids = [index(4)?, index(6)?, index(8)?];
        let shape = match poly[0] & 7 {
            0 => {
                for off in [10, 12, 14] {
                    let other = index(off)?;
                    if other != u16::MAX && usize::from(other) >= count {
                        return Err("invalid YBN triangle neighbor".into());
                    }
                }
                Primitive::Triangle(ids)
            }
            3 => Primitive::Box([ids[0], ids[1], ids[2], index(10)?]),
            tag => return Err(format!("unsupported YBN polygon {tag}")),
        };
        if shape.indices().iter().any(|&id| usize::from(id) >= n) {
            return Err("YBN polygon references missing vertex".into());
        }
        let material = u64::from_le_bytes(bytes(materials, 8 * usize::from(slot))?);
        faces.push(Face { shape, material });
    }
    Ok(Chunk {
        positions,
        faces,
        filter: [word(filter, 0)?, word(filter, 4)?],
    })
}

/// Read the placed static geometry of an RSC7 v43 composite. Each child
/// matrix has four padded rows. Only the XYZ lanes participate in transforms.
pub fn read_ybn(file: &[u8]) -> Result<Vec<Chunk>> {
    let source = decode(file, 43)?;
    let root = source.segment(0x50000000, 164)?;
    if root[16] != 10 {
        return Err("expected a YBN composite".into());
    }
    let n = half(root, 160)?;
    if n == 0 || n > half(root, 162)? {
        return Err("invalid composite capacity".into());
    }
    let children = source.segment(pointer(root, 112)?, 8 * n)?;
    let matrices = source.segment(pointer(root, 120)?, 64 * n)?;
    let masks = source.segment(pointer(root, 144)?, 8 * n)?;
    // Reject pathological pointer aliasing before repeated allocations.
    let mut budget = 8_000_000;
    let mut result = Vec::with_capacity(n);
    for i in 0..n {
        let child = source.segment(pointer(children, 8 * i)?, 290)?;
        result.push(mesh(
            &source,
            child,
            &matrices[i * 64..],
            &masks[i * 8..],
            &mut budget,
        )?);
    }
    Ok(result)
}
