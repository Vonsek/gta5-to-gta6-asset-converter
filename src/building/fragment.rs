//! Freeze only the intact primary drawable of a prop fragment in its bind pose.
//! The fragment's physics children and damaged variants are separate assets.
use super::legacy::floats;
use crate::{
    placement::{cross, unit},
    rsc7::{Resource, Result, half, pointer},
};

type Vector = [f32; 3];

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Bone {
    axes: [Vector; 3],
    origin: Vector,
}

impl Bone {
    const IDENTITY: Self = Self {
        axes: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        origin: [0.; 3],
    };

    fn read(m: &[u8]) -> Result<Self> {
        Ok(Self {
            axes: [floats(m, 0)?, floats(m, 16)?, floats(m, 32)?],
            origin: floats(m, 48)?,
        })
    }

    fn rotate(&self, [x, y, z]: Vector) -> Vector {
        let [a, b, c] = self.axes;
        std::array::from_fn(|i| x * a[i] + y * b[i] + z * c[i])
    }

    fn point(&self, v: Vector) -> Result<Vector> {
        let rotated = self.rotate(v);
        let point: Vector = std::array::from_fn(|i| self.origin[i] + rotated[i]);
        if !point.iter().all(|v| v.is_finite()) {
            return Err("invalid fragment position".into());
        }
        Ok(point)
    }

    fn compose(self, local: Self) -> Result<Self> {
        let axes = local.axes.map(|v| self.rotate(v));
        if !axes.iter().flatten().all(|x| x.is_finite()) {
            return Err("invalid fragment basis".into());
        }
        Ok(Self {
            axes,
            origin: self.point(local.origin)?,
        })
    }

    fn rigid(&self) -> bool {
        let [a, b, c] = self.axes;
        let dot = |v: Vector, w: Vector| v.iter().zip(w).map(|(x, y)| x * y).sum::<f32>();
        self.axes.iter().all(|&v| (dot(v, v) - 1.).abs() < 0.0002)
            && dot(a, b).abs() < 0.0002
            && dot(a, c).abs() < 0.0002
            && dot(b, c).abs() < 0.0002
            && dot(cross(a, b), c) > 0.
    }
}

pub(super) struct Pose(Vec<Bone>);

impl Pose {
    pub(super) fn read(source: &Resource, root: &[u8]) -> Result<Self> {
        if Bone::read(&root[176..])? != Bone::IDENTITY {
            return Err("unsupported fragment drawable transform".into());
        }
        let sk = source.segment(pointer(root, 24)?, 96)?;
        let count = half(sk, 94)?;
        if !(1..=256).contains(&count) {
            return Err("invalid fragment bone count".into());
        }
        let parents = source.segment(pointer(sk, 56)?, count * 2)?;
        let matrices = source.segment(pointer(sk, 48)?, count * 64)?;
        let mut bones: Vec<Bone> = Vec::with_capacity(count);
        for (i, m) in matrices.chunks_exact(64).enumerate() {
            let parent = half(parents, i * 2)?;
            let local = Bone::read(m)?;
            let bone = match (i, parent) {
                (0, 0xffff) => local,
                (_, p) if p < i => bones[p].compose(local)?,
                _ => return Err("invalid fragment bone hierarchy".into()),
            };
            bones.push(bone);
        }
        Ok(Self(bones))
    }

    pub(super) fn binding(&self, model: &[u8]) -> Result<Binding> {
        let bone = self
            .0
            .get(usize::from(model[43]))
            .ok_or("invalid fragment model bone")?;
        match model[41] {
            0 if bone.rigid() => Ok(Binding::Rigid(*bone)),
            1 if model[43] == 0 => Ok(Binding::Weighted(self.0.len())),
            _ => Err("unsupported fragment binding".into()),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Binding {
    Drawable { skeleton: usize, skin: u8, bone: u8 },
    BlendedAtRest,
    Rigid(Bone),
    Weighted(usize),
}

impl Binding {
    /// A weighted declaration on a standalone prop can be either an
    /// unrigged deformation stream or an explicitly bound skeleton.
    /// Both store positions in drawable space at rest.
    pub(super) fn for_geometry(self, source: &Resource, g: &[u8], layout: u32) -> Result<Self> {
        let Self::Drawable {
            skeleton,
            skin,
            bone,
        } = self
        else {
            return Ok(self);
        };
        if !matches!(layout, 0x5f | 0x405f) {
            return Ok(self);
        }
        let palette = pointer(g, 104)?;
        let count = half(g, 114)?;
        match (skin, bone, skeleton, palette, count) {
            (0, 0, 0, 0, 0) => Ok(Self::BlendedAtRest),
            (1, 0, _, _, 1..=256) if skeleton != 0 && palette != 0 => {
                let sk = source.segment(skeleton, 96)?;
                if half(sk, 94)? != count {
                    return Err("bone count disagrees with palette".into());
                }
                let ids = source.segment(palette, count * 2)?;
                for i in 0..count {
                    if half(ids, i * 2)? != i {
                        return Err("unsupported drawable bone palette".into());
                    }
                }
                Ok(Self::Weighted(count))
            }
            _ => Err("unsupported weighted drawable binding".into()),
        }
    }

    pub(super) fn position(self, row: &[u8]) -> Result<Vector> {
        let point = floats(row, 0)?;
        match self {
            Self::Rigid(bone) => bone.point(point),
            Self::Weighted(count) => {
                // Stored in drawable space. Never apply the local frame twice.
                let weights = &row[12..16];
                let lane = weights
                    .iter()
                    .position(|&w| w == 255)
                    .ok_or("expected single bone weight")?;
                if weights.iter().filter(|&&w| w != 0).count() != 1
                    || usize::from(row[16 + lane]) >= count
                {
                    return Err("invalid fragment vertex binding".into());
                }
                Ok(point)
            }
            Self::BlendedAtRest => {
                if row[12..16].iter().map(|&w| u16::from(w)).sum::<u16>() != 255 {
                    return Err("invalid deformation weights".into());
                }
                Ok(point)
            }
            Self::Drawable { .. } => Ok(point),
        }
    }

    pub(super) fn direction(self, v: Vector) -> Vector {
        match self {
            Self::Rigid(bone) => unit(bone.rotate(v)),
            _ => v,
        }
    }
}
