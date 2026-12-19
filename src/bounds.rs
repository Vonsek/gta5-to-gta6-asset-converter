//! Collision probes: the root `phBound` of a `.ybn` (RSC7 v43) and the optional bound a `.ydr`
//! drawable carries at `+0xC8`. Only the shared bound header is read (type and AABB); the shapes
//! themselves are never decoded or converted.
use crate::rsc7::{Resource, Result, bytes, pointer};

pub const YBN_VERSION: u32 = 43;
const ROOT: usize = 0x5000_0000;
const DRAWABLE_BOUND: usize = 0xC8;

#[derive(Clone, Debug, PartialEq)]
pub struct BoundInfo {
    pub kind: u8,
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl BoundInfo {
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            0 => "sphere",
            1 => "capsule",
            3 => "box",
            4 => "geometry",
            8 => "bvh",
            10 => "composite",
            12 => "disc",
            13 => "cylinder",
            _ => "unknown",
        }
    }

    /// `ok`, or why the header cannot describe a usable collision volume.
    pub fn status(&self) -> &'static str {
        if self.kind_name() == "unknown" {
            "unknown_type"
        } else if self.min.iter().chain(&self.max).any(|v| !v.is_finite()) {
            "non_finite"
        } else if (0..3).any(|k| self.min[k] > self.max[k]) {
            "inverted"
        } else {
            "ok"
        }
    }

    pub fn overlaps(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        (0..3).all(|k| self.min[k] <= max[k] && min[k] <= self.max[k])
    }
}

fn vec3(data: &[u8], at: usize) -> Result<[f32; 3]> {
    let mut v = [0.; 3];
    for (i, out) in v.iter_mut().enumerate() {
        *out = f32::from_le_bytes(bytes(data, at + 4 * i)?);
    }
    Ok(v)
}

/// Bound header at `address`: type at `+0x10`, AABB max at `+0x20` and min at `+0x30`.
pub fn header(r: &Resource, address: usize) -> Result<BoundInfo> {
    let b = r.segment(address, 0x40)?;
    Ok(BoundInfo {
        kind: b[0x10],
        max: vec3(b, 0x20)?,
        min: vec3(b, 0x30)?,
    })
}

/// Root bound of a decoded `.ybn`.
pub fn ybn(r: &Resource) -> Result<BoundInfo> {
    header(r, ROOT)
}

/// Bound embedded in a decoded `.ydr`, if the drawable carries one.
pub fn drawable(r: &Resource) -> Result<Option<BoundInfo>> {
    match pointer(r.segment(ROOT, DRAWABLE_BOUND + 8)?, DRAWABLE_BOUND)? {
        0 => Ok(None),
        address => header(r, address).map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::BoundInfo;

    #[test]
    fn classifies_bound_headers() {
        let mut b = BoundInfo {
            kind: 10,
            min: [-1., -2., 0.],
            max: [1., 2., 3.],
        };
        assert_eq!((b.kind_name(), b.status()), ("composite", "ok"));
        assert!(b.overlaps([0.5, 0., 2.], [4., 4., 4.]));
        assert!(!b.overlaps([1.5, 0., 0.], [4., 4., 4.]));
        b.min[2] = 4.;
        assert_eq!(b.status(), "inverted");
        b.max[0] = f32::NAN;
        assert_eq!(b.status(), "non_finite");
        b.kind = 2;
        assert_eq!(b.status(), "unknown_type");
    }
}
