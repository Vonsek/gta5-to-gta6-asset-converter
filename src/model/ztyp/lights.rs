//! Unbound, local-space lighting for static drawable archetypes.
use super::{
    ASSET_TYPE_DRAWABLE, Aabb, HASH_PTR_BLOCK, ModelError, VIRTUAL_BASE, ZtypCloneSpec,
    build_synthetic_ztyp, encode_odrp_ptr, write_f32, write_u16, write_u32, write_u64, write_vec3,
};
use crate::rsc::{
    ALIGN, BIG_CHUNK_UNIT, align_up,
    header::{ResourceKind, Rsc8Container},
    read_u64,
};

mod layout;

const EFFECT: u32 = 0x2792_2c43;
const ATTR: u32 = 0xf54b_227b;
const STRIDE: usize = 672;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Point,
    /// Segment centered at the light position, with a perpendicular local tangent.
    Capsule {
        direction: [f32; 3],
        tangent: [f32; 3],
        length: f32,
    },
    Spot {
        direction: [f32; 3],
        inner_degrees: f32,
        outer_degrees: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StaticLight {
    pub position: [f32; 3],
    pub color: [u8; 3],
    pub intensity: f32,
    pub radius: f32,
    pub hour_mask: u32,
    pub shape: Shape,
}

/// Attach one light effect to a generated static drawable. Positions and directions
/// are relative to the drawable. An empty list produces the ordinary unlit resource.
pub fn build_lit_ztyp(spec: &ZtypCloneSpec, lights: &[StaticLight]) -> Result<Vec<u8>, ModelError> {
    if lights.is_empty() {
        return build_synthetic_ztyp(spec);
    }
    if spec.asset_type != ASSET_TYPE_DRAWABLE {
        return Err(ModelError::Invalid(
            "a static light group requires a drawable".into(),
        ));
    }
    if lights.len() > StaticLight::MAX_PER_BLOCK {
        return Err(ModelError::Invalid(format!(
            "split static lighting into groups of at most {} lights per drawable",
            StaticLight::MAX_PER_BLOCK
        )));
    }
    let bounds = spec
        .bounds
        .ok_or_else(|| ModelError::Invalid("missing bounds for light group".into()))?;
    for light in lights {
        light.validate(bounds)?;
    }
    let mut def = spec.clone();
    def.flags = Some(def.flags.unwrap_or_default() | 0x0100_0000);
    let base = build_synthetic_ztyp(&def)?;
    let mut sys = Rsc8Container::from_rsc8_bytes(&base)?.sys;
    let members = sys_offset(&sys, 40);
    let old_blocks = sys_offset(&sys, 56);
    let archetype = sys_offset(&sys, old_blocks + 2 * 16 + 8);
    // Append four schema descriptors after the two base descriptors. Preserve
    // all existing virtual addresses, relocating only the enlarged block table.
    if members + 64 != sys.len() {
        return Err(ModelError::Invalid(
            "unexpected end of synthetic type table".into(),
        ));
    }
    append_schemas(&mut sys, members + 64);
    let blocks = sys.len();
    sys.extend_from_within(old_blocks..old_blocks + 48);
    sys[old_blocks..old_blocks + 48].fill(0);
    sys.resize(blocks + 6 * 16, 0);
    write_u64(&mut sys, 56, VIRTUAL_BASE + blocks as u64);
    write_u16(&mut sys, 76, 6);
    let list = block(&mut sys, blocks + 48, HASH_PTR_BLOCK, 8);
    let ext = block(&mut sys, blocks + 64, EFFECT, 80);
    let instances = block(&mut sys, blocks + 80, ATTR, STRIDE * lights.len());
    if sys.len() > BIG_CHUNK_UNIT {
        return Err(ModelError::Invalid(
            "static light array crosses the first system page".into(),
        ));
    }
    write_u32(&mut sys, archetype + 108, 16);
    array(&mut sys, archetype + 144, 4, 1);
    write_u64(&mut sys, list, encode_odrp_ptr(5, 0));
    array(&mut sys, ext + 32, 6, lights.len() as u16);
    for (i, lamp) in lights.iter().enumerate() {
        let start = instances + STRIDE * i;
        lamp.write(&mut sys[start..start + STRIDE], i as u32 + 1);
    }
    Ok(
        Rsc8Container::from_segments(ResourceKind::MapTypes.version(), sys, Vec::new())?
            .to_rsc8_bytes_uncompressed()?,
    )
}

fn sys_offset(sys: &[u8], field: usize) -> usize {
    (read_u64(sys, field) - VIRTUAL_BASE) as usize
}

fn block(sys: &mut Vec<u8>, at: usize, tag: u32, size: usize) -> usize {
    let pos = sys.len();
    write_u32(sys, at, tag);
    write_u32(sys, at + 4, size as u32);
    write_u64(sys, at + 8, VIRTUAL_BASE + pos as u64);
    sys.resize(pos + align_up(size, ALIGN), 0);
    pos
}

fn array(sys: &mut [u8], at: usize, block: u32, count: u16) {
    write_u64(sys, at, encode_odrp_ptr(block, 0));
    write_u16(sys, at + 8, count);
    write_u16(sys, at + 10, count);
}

fn append_schemas(sys: &mut Vec<u8>, start: usize) {
    write_u16(sys, 72, 2 + layout::LAYOUT.len() as u16);
    sys.resize(start + 32 * layout::LAYOUT.len(), 0);
    for (i, schema) in layout::LAYOUT.iter().enumerate() {
        let at = start + 32 * i;
        let pos = sys.len();
        write_u32(sys, at, schema.tag);
        write_u32(sys, at + 4, schema.signature);
        write_u32(sys, at + 8, schema.flags);
        write_u64(sys, at + 16, VIRTUAL_BASE + pos as u64);
        write_u32(sys, at + 24, schema.size);
        write_u16(sys, at + 30, schema.members.len() as u16);
        for &(name, offset, kind, sub, reference, extra) in schema.members {
            sys.extend(name.to_le_bytes());
            sys.extend(offset.to_le_bytes());
            sys.extend([kind, sub]);
            sys.extend(reference.to_le_bytes());
            sys.extend(extra.to_le_bytes());
        }
    }
}

fn magnitude(v: [f32; 3]) -> f32 {
    v.iter().map(|n| n * n).sum::<f32>().sqrt()
}

impl StaticLight {
    /// Keep the entire array in the first system page. The current single-prop
    /// layout uses 3,360 bytes for the headers, schemas and light extension.
    pub const MAX_PER_BLOCK: usize = (BIG_CHUNK_UNIT - 3_360) / STRIDE;

    fn validate(self, bounds: Aabb) -> Result<(), ModelError> {
        let inside = (0..3).all(|i| {
            bounds.min[i].is_finite()
                && bounds.max[i].is_finite()
                && (bounds.min[i]..=bounds.max[i]).contains(&self.position[i])
        });
        let shape = match self.shape {
            Shape::Point => true,
            Shape::Capsule {
                direction,
                tangent,
                length,
            } => {
                let d = magnitude(direction);
                let t = magnitude(tangent);
                let dot: f32 = direction
                    .into_iter()
                    .zip(tangent)
                    .map(|(x, y)| (x / d) * (y / t))
                    .sum();
                length.is_finite()
                    && length > 0.
                    && d.is_finite()
                    && d > 1e-5
                    && t.is_finite()
                    && t > 1e-5
                    && dot.abs() <= 1e-5
            }
            Shape::Spot {
                direction,
                inner_degrees,
                outer_degrees,
            } => {
                let length = direction.iter().map(|n| n * n).sum::<f32>();
                length.is_finite()
                    && length > 1e-10
                    && outer_degrees > 0.
                    && (0.0..=90.0).contains(&outer_degrees)
                    && (0.0..=outer_degrees).contains(&inner_degrees)
            }
        };
        if !inside
            || !shape
            || !self.radius.is_finite()
            || self.radius <= 0.
            || !self.intensity.is_finite()
            || self.intensity <= 0.
            || self.hour_mask > 0xff_ffff
        {
            return Err(ModelError::Invalid(
                "invalid static light position, range, cone, intensity or hours".into(),
            ));
        }
        Ok(())
    }

    fn write(self, row: &mut [u8], id: u32) {
        let (kind, axis, inner, outer) = match self.shape {
            Shape::Point => (1, [0., 0., -1.], 0., 90.),
            Shape::Capsule { direction, .. } => (4, direction, 10., 25.),
            Shape::Spot {
                direction,
                inner_degrees,
                outer_degrees,
            } => (2, direction, inner_degrees, outer_degrees),
        };
        let norm = magnitude(axis);
        let dir = axis.map(|x| x / norm);
        // Rotate the canonical down direction and its local -X tangent together.
        let [x, y, z] = dir;
        let q = [y, -x, 0., 1. - z];
        let m = q.iter().map(|x| x * x).sum::<f32>().sqrt();
        let [a, b, c, w] = if m > 1e-6 {
            q.map(|x| x / m)
        } else {
            [1., 0., 0., 0.]
        };
        write_vec3(row, 0, [a, b, c]);
        write_f32(row, 12, w);
        write_vec3(row, 416, dir);
        let tangent = match self.shape {
            Shape::Capsule { tangent, .. } => {
                let t = magnitude(tangent);
                tangent.map(|x| x / t)
            }
            _ => [2. * b * b - 1., -2. * a * b, 2. * w * b],
        };
        write_vec3(row, 428, tangent);
        write_f32(row, 440, inner);
        write_f32(row, 444, outer);
        // With no bone binding the local origin and attachment offset coincide.
        write_vec3(row, 288, self.position);
        write_vec3(row, 300, self.position);
        write_f32(row, 312, self.intensity);
        write_u32(row, 324, self.hour_mask);
        write_f32(row, 328, self.radius);
        write_f32(row, 332, 8.);
        // Neutral multipliers for an unprojected static lamp. Leave clip planes,
        // projector identifiers, shadow flags and animation offsets unbound.
        for at in [
            340, 344, 364, 372, 392, 396, 400, 408, 456, 488, 524, 540, 548, 552, 592, 620,
        ] {
            write_f32(row, at, 1.);
        }
        let extent = match self.shape {
            Shape::Capsule { length, .. } => length,
            _ => 1.,
        };
        write_f32(row, 476, extent);
        write_f32(row, 368, 0.01);
        write_f32(row, 376, 0.1);
        write_f32(row, 460, 90.);
        write_f32(row, 464, 90.);
        write_u32(row, 500, 0x200);
        write_f32(row, 544, -1.);
        write_f32(row, 560, 1_000_000.);
        write_f32(row, 568, 100_000.);
        // Binary16 time multiplier 1, phase -1, steady preset 1.
        for at in [576, 624, 626, 632, 634, 636, 638] {
            write_u16(row, at, 0x3c00);
        }
        write_u16(row, 580, 0xbc00);
        write_u16(row, 582, 1);
        write_f32(row, 584, 20.);
        write_u32(row, 588, id);
        row[642..648].fill(255);
        row[648..651].copy_from_slice(&self.color);
        row[654] = 20;
        row[657] = kind;
        row[660] = 255;
        row[661] = (id % 255) as u8;
        row[664] = 1;
    }
}

#[cfg(test)]
mod tests;
