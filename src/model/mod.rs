//! Typed RAGE9 model structures and geometry/skeleton/material codecs.

pub mod drawable;
pub mod geometry;
pub mod lod_check;
pub mod mapdata;
pub mod material;
mod odrp;
pub mod skeleton;
pub mod splice;
mod streaming;
pub mod template;
pub(crate) use streaming::{TextureDemand, distant_area};
pub mod ztyp;

pub mod meshlet;

use crate::rsc::RscError;

#[derive(Debug)]
pub enum ModelError {
    Rsc(RscError),
    Invalid(String),
    Truncated(&'static str),
}

/// Decode an optional virtual system pointer (`0` => `Ok(None)`, valid in-bounds `0x50xxxxxx` =>
/// `Ok(Some(off))`, any non-zero OOB/malformed pointer => `Err`).
pub fn decode_opt_sys_ptr(
    ptr: u64,
    sys_len: usize,
    field: &'static str,
) -> Result<Option<usize>, ModelError> {
    if ptr == 0 {
        return Ok(None);
    }
    crate::rsc::decode_sys_ptr(ptr, sys_len)
        .map(Some)
        .ok_or_else(|| {
            ModelError::Invalid(format!(
                "{field} pointer {ptr:#x} out of bounds for sys len {sys_len:#x}"
            ))
        })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb {
    pub fn empty() -> Self {
        Self {
            min: [f32::INFINITY; 3],
            max: [f32::NEG_INFINITY; 3],
        }
    }

    pub fn expand(&mut self, p: [f32; 3]) {
        for i in 0..3 {
            if p[i] < self.min[i] {
                self.min[i] = p[i];
            }
            if p[i] > self.max[i] {
                self.max[i] = p[i];
            }
        }
    }

    pub fn merge(&mut self, other: Aabb) {
        if other.is_valid() {
            self.expand(other.min);
            self.expand(other.max);
        }
    }

    pub fn is_valid(&self) -> bool {
        self.min[0].is_finite() && self.max[0].is_finite() && self.min[0] <= self.max[0]
    }

    pub fn center(&self) -> [f32; 3] {
        [
            0.5 * (self.min[0] + self.max[0]),
            0.5 * (self.min[1] + self.max[1]),
            0.5 * (self.min[2] + self.max[2]),
        ]
    }

    pub fn radius(&self) -> f32 {
        if !self.is_valid() {
            return 0.0;
        }
        let dx = 0.5 * (self.max[0] - self.min[0]);
        let dy = 0.5 * (self.max[1] - self.min[1]);
        let dz = 0.5 * (self.max[2] - self.min[2]);
        (dx * dx + dy * dy + dz * dz).sqrt()
    }
}

impl From<RscError> for ModelError {
    fn from(value: RscError) -> Self {
        Self::Rsc(value)
    }
}
impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ModelError {}
