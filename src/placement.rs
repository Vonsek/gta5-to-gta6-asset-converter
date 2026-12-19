//! One placement convention for visible geometry and collision.
use crate::model::{drawable::DrawableMeshInput, geometry::compute_pos_quantisation};

pub(crate) struct Transform {
    offset: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
}

pub(crate) fn cross([a, b, c]: [f32; 3], [x, y, z]: [f32; 3]) -> [f32; 3] {
    [b * z - c * y, c * x - a * z, a * y - b * x]
}

pub(crate) fn unit(v: [f32; 3]) -> [f32; 3] {
    let len = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if len == 0. { v } else { v.map(|x| x / len) }
}

impl Transform {
    pub(crate) fn parse(fields: &[&str]) -> Result<Self, Box<dyn std::error::Error>> {
        let mut v = [0.; 9];
        if fields.len() != v.len() {
            return Err("expected XYZ, rotation XYZW, scale XY and Z".into());
        }
        for (x, s) in v.iter_mut().zip(fields) {
            *x = s.parse::<f32>()?;
            if !x.is_finite() {
                return Err("non-finite transform".into());
            }
        }
        let [x, y, z, a, b, c, d, xy, height] = v;
        let length = (a * a + b * b + c * c + d * d).sqrt();
        if !(0.98..=1.02).contains(&length)
            || !(0.0001..=1000.).contains(&xy)
            || !(0.0001..=1000.).contains(&height)
        {
            return Err("invalid transform".into());
        }
        // YMAP stores the inverse of the local-to-world rotation.
        Ok(Self {
            offset: [x, y, z],
            rotation: [-a / length, -b / length, -c / length, d / length],
            scale: [xy, xy, height],
        })
    }

    fn rotate(&self, p: [f32; 3]) -> [f32; 3] {
        let [x, y, z, w] = self.rotation;
        let axis = [x, y, z];
        let first = cross(axis, p);
        let second = cross(axis, first);
        std::array::from_fn(|k| p[k] + 2. * (w * first[k] + second[k]))
    }

    pub(crate) fn apply_positions(&self, positions: &mut [[f32; 3]]) {
        for p in positions {
            let rotated = self.rotate(std::array::from_fn(|i| p[i] * self.scale[i]));
            *p = std::array::from_fn(|i| rotated[i] + self.offset[i]);
        }
    }

    pub(crate) fn apply(&self, mesh: &mut DrawableMeshInput) {
        let v = &mut mesh.vertices;
        self.apply_positions(&mut v.positions);
        for n in &mut v.normals {
            *n = unit(self.rotate(std::array::from_fn(|i| n[i] / self.scale[i])));
        }
        for t in &mut v.tangents {
            let dir = unit(self.rotate(std::array::from_fn(|i| t[i] * self.scale[i])));
            t[..3].copy_from_slice(&dir);
        }
        (v.pos_bias, v.pos_scale, v.thin_axis) = compute_pos_quantisation(&v.positions);
    }
}
