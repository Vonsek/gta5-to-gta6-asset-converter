//! Static collision composites with depth-first polygon and child trees.
//! Positions are in the frame used by the target archetype or world bound.
use super::{Chunk, Primitive};
use crate::{
    model::Aabb,
    rsc::{
        header::{ResourceKind, Rsc8Container},
        relinker::SegmentBuilder,
        write_f32, write_u16, write_u32, write_u64,
    },
    rsc7::Result,
};
use std::collections::HashMap;

const MARGIN: f32 = 0.005;

/// Explicit target surface. Mapping all polygons to one material is useful
/// for validating shape and placement before translating material libraries.
#[derive(Clone, Copy, Debug)]
pub struct TargetSurface {
    pub material: u64,
    pub filter: [u32; 4],
}

struct Element<T> {
    shape: T,
    bounds: Aabb,
}

fn bounds_for(shape: Primitive, points: &[[f32; 3]]) -> Result<Aabb> {
    let mut bounds = Aabb::empty();
    let mut twice_center = [0.; 3];
    for &id in shape.indices() {
        let p = *points
            .get(usize::from(id))
            .ok_or("collision vertex index out of range")?;
        bounds.expand(p);
        if matches!(shape, Primitive::Box(_)) {
            for i in 0..3 {
                twice_center[i] += p[i] * 0.5;
            }
        }
    }
    // A box supplies alternating corners. Include their reflections as well.
    if let Primitive::Box(ids) = shape {
        for id in ids {
            let p = points[usize::from(id)];
            bounds.expand(std::array::from_fn(|i| twice_center[i] - p[i]));
        }
    }
    Ok(bounds)
}

struct Node {
    bounds: Aabb,
    index: u16,
    count: u16,
}

fn partition<T>(
    polys: &mut [Element<T>],
    first: usize,
    nodes: &mut Vec<Node>,
    leaf_size: usize,
) -> Result<()> {
    let mut bounds = Aabb::empty();
    let mut centers = Aabb::empty();
    for p in polys.iter() {
        bounds.merge(p.bounds);
        centers.expand(p.bounds.center());
    }
    let here = nodes.len();
    let narrow = |n: usize| u16::try_from(n).map_err(|_| "tree index overflow");
    if polys.len() <= leaf_size {
        nodes.push(Node {
            bounds,
            index: narrow(first)?,
            count: narrow(polys.len())?,
        });
        return Ok(());
    }
    nodes.push(Node {
        bounds,
        index: 0,
        count: 0,
    });
    let span = |i: usize| centers.max[i] - centers.min[i];
    let axis = (0..3)
        .max_by(|&a, &b| span(a).total_cmp(&span(b)))
        .unwrap_or(0);
    let mid = polys.len() / 2;
    polys.select_nth_unstable_by(mid, |a, b| {
        a.bounds.center()[axis].total_cmp(&b.bounds.center()[axis])
    });
    let (a, b) = polys.split_at_mut(mid);
    partition(a, first, nodes, leaf_size)?;
    partition(b, first + mid, nodes, leaf_size)?;
    // An internal node skips its whole subtree on a miss, including itself.
    nodes[here].index = narrow(nodes.len() - here)?;
    Ok(())
}

fn write_faces(b: &mut SegmentBuilder, polys: &[Element<Primitive>]) -> Result<usize> {
    let start = b.alloc_sys(16 * polys.len());
    let mut edges = HashMap::new();
    for (i, p) in polys.iter().enumerate() {
        let at = start + 16 * i;
        b.sys[at + 10..at + 16].fill(0xff);
        for (k, &v) in p.shape.indices().iter().enumerate() {
            write_u16(&mut b.sys, at + 4 + 2 * k, v);
        }
        let Primitive::Triangle(ids) = p.shape else {
            b.sys[at + 3] = 3;
            continue;
        };
        // Build adjacency after the BVH permutation. The loader computes
        // edge codes when the child does not have the 0x40 flag.
        let face = u16::try_from(i).map_err(|_| "polygon index overflow")?;
        for j in 0..3 {
            let (a, c) = (ids[j], ids[(j + 1) % 3]);
            if a == c {
                continue;
            }
            let field = at + 10 + 2 * j;
            if let Some((other, other_field)) = edges.remove(&(c, a)) {
                if other != face {
                    write_u16(&mut b.sys, field, other);
                    write_u16(&mut b.sys, other_field, face);
                }
            } else {
                edges.entry((a, c)).or_insert((face, field));
            }
        }
    }
    Ok(start)
}

fn vec4(s: &mut [u8], at: usize, xyz: [f32; 3], w: f32) {
    for (i, v) in xyz.into_iter().chain([w]).enumerate() {
        write_f32(s, at + 4 * i, v);
    }
}

fn common(s: &mut [u8], at: usize, kind: u8, bounds: Aabb) {
    s[at + 16] = kind;
    s[at + 17] = 1;
    write_f32(s, at + 20, bounds.radius());
    vec4(s, at + 32, bounds.max, MARGIN);
    vec4(s, at + 48, bounds.min, f32::from_bits(1));
    for field in [64, 80] {
        vec4(s, at + field, bounds.center(), 0.);
    }
    vec4(s, at + 96, [1.; 3], 1.);
}

fn put_short(s: &mut [u8], at: usize, value: f32) {
    let q = value.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
    s[at..at + 2].copy_from_slice(&q.to_le_bytes());
}

struct Frame {
    bounds: Aabb,
    step: [f32; 3],
    center: [f32; 3],
}
impl Frame {
    fn new(mut bounds: Aabb, has_boxes: bool) -> Result<Self> {
        for i in 0..3 {
            let lo = bounds.min[i];
            let hi = bounds.max[i];
            // A reflected corner combines four independently rounded coordinates
            // with weights +/-0.5. Reserve two steps for that error and rounding
            // the padded frame. At large offsets even 5 mm may disappear in f32.
            let padding = if has_boxes {
                MARGIN.max((hi - lo) / 32767.)
            } else {
                MARGIN
            };
            bounds.min[i] = (lo - padding).min(lo.next_down());
            bounds.max[i] = (hi + padding).max(hi.next_up());
        }
        Self::from_padded(bounds)
    }

    fn from_padded(bounds: Aabb) -> Result<Self> {
        let step = std::array::from_fn(|i| (bounds.max[i] - bounds.min[i]) / 65534.);
        if !bounds.radius().is_finite() || step.iter().any(|&v| !v.is_finite() || v <= 0.) {
            return Err("unrepresentable static bound".into());
        }
        Ok(Self {
            bounds,
            center: bounds.center(),
            step,
        })
    }

    fn write_tree(&self, b: &mut SegmentBuilder, nodes: &[Node], spare: usize) -> Result<usize> {
        let tree = b.alloc_sys(112);
        let capacity = nodes.len() + spare;
        let start = b.alloc_sys(capacity * 16);
        let n = u32::try_from(nodes.len()).map_err(|_| "tree too large")?;
        vec4(&mut b.sys, tree, self.bounds.min, f32::from_bits(1));
        vec4(&mut b.sys, tree + 16, self.bounds.max, MARGIN);
        vec4(&mut b.sys, tree + 32, self.center, MARGIN * 0.5);
        vec4(
            &mut b.sys,
            tree + 48,
            self.step.map(f32::recip),
            65534. / MARGIN,
        );
        vec4(&mut b.sys, tree + 64, self.step, MARGIN / 65534.);
        b.write_sys_ptr(tree + 80, start);
        write_u32(&mut b.sys, tree + 88, n);
        write_u32(
            &mut b.sys,
            tree + 92,
            u32::try_from(capacity).map_err(|_| "tree capacity overflow")?,
        );
        for (i, node) in nodes.iter().enumerate() {
            let at = start + 16 * i;
            for k in 0..3 {
                let quant = |v: f32| (v - self.center[k]) / self.step[k];
                // Round outwards, including the vertex rounding error.
                put_short(
                    &mut b.sys,
                    at + 2 * k,
                    quant(node.bounds.min[k] - MARGIN).floor() - 1.,
                );
                put_short(
                    &mut b.sys,
                    at + 6 + 2 * k,
                    quant(node.bounds.max[k] + MARGIN).ceil() + 1.,
                );
            }
            write_u16(&mut b.sys, at + 12, node.index);
            write_u16(&mut b.sys, at + 14, node.count);
        }
        Ok(tree)
    }
}

fn write_child(
    b: &mut SegmentBuilder,
    child: usize,
    input: &Chunk,
    surface: TargetSurface,
) -> Result<Aabb> {
    let count = |n: usize| {
        u16::try_from(n)
            .ok()
            .filter(|&v| v > 0)
            .map(u32::from)
            .ok_or("invalid static bound count")
    };
    let nv = count(input.positions.len())?;
    let nf = count(input.faces.len())?;
    if input.positions.iter().flatten().any(|v| !v.is_finite()) {
        return Err("non-finite static bound vertex".into());
    }
    // Preserve the source indices but use only referenced vertices for the
    // frame. An unused outlier otherwise coarsens every road triangle.
    let mut bounds = Aabb::empty();
    let mut has_boxes = false;
    let mut polys = Vec::with_capacity(input.faces.len());
    for face in &input.faces {
        has_boxes |= matches!(face.shape, Primitive::Box(_));
        let local = bounds_for(face.shape, &input.positions)?;
        bounds.merge(local);
        polys.push(Element {
            shape: face.shape,
            bounds: local,
        });
    }
    let frame = Frame::new(bounds, has_boxes)?;
    let mut nodes = Vec::new();
    partition(&mut polys, 0, &mut nodes, 4)?;
    common(&mut b.sys, child, 5, frame.bounds);
    let polygons = write_faces(b, &polys)?;
    b.write_sys_ptr(child + 136, polygons);
    vec4(&mut b.sys, child + 144, frame.step, MARGIN / 65534.);
    vec4(&mut b.sys, child + 160, frame.center, MARGIN * 0.5);
    // Allow a vector load at the final 6-byte position.
    let verts = b.alloc_sys(input.positions.len() * 6 + 16);
    for (i, p) in input.positions.iter().enumerate() {
        for (k, &coord) in p.iter().enumerate() {
            let code = ((coord - frame.center[k]) / frame.step[k]).round();
            put_short(&mut b.sys, verts + 6 * i + 2 * k, code.max(-32767.));
        }
    }
    b.write_sys_ptr(child + 176, verts);
    for field in [132, 208] {
        write_u32(&mut b.sys, child + field, nv);
    }
    write_u32(&mut b.sys, child + 212, nf);
    write_u32(&mut b.sys, child + 216, 0x10000);
    let mat = b.alloc_sys(32);
    write_u64(&mut b.sys, mat, surface.material);
    b.write_sys_ptr(child + 240, mat);
    let indices = b.alloc_sys(polys.len());
    b.write_sys_ptr(child + 280, indices);
    b.sys[child + 288] = 1;
    let tree = frame.write_tree(b, &nodes, 0)?;
    b.write_sys_ptr(child + 304, tree);
    Ok(frame.bounds)
}

/// Write one unscaled static chunk with an identity child transform. The
/// caller supplies the target filter and the material shared by all faces.
pub fn write_static_bounds(input: &Chunk, surface: TargetSurface) -> Result<Rsc8Container> {
    write_static_composite(&[(input, surface)])
}

/// Each child retains its own quantization, polygon tree, filter and material.
/// Group nearby children to reduce the number of open streaming resources.
pub fn write_static_composite(parts: &[(&Chunk, TargetSurface)]) -> Result<Rsc8Container> {
    let count = parts.len();
    if !(1..=16).contains(&count) {
        return Err("expected 1 to 16 static children".into());
    }
    let mut b = SegmentBuilder::new();
    let root = b.alloc_sys(176);
    let page = b.alloc_sys(48);
    b.write_sys_ptr(root + 8, page);
    let children = b.alloc_sys(336 * count);
    let refs = b.alloc_sys(8 * count);
    let transforms = b.alloc_sys(64 * count);
    let filters = b.alloc_sys(16 * count);
    b.write_sys_ptr(root + 112, refs);
    for field in [120, 128] {
        b.write_sys_ptr(root + field, transforms);
    }
    b.write_sys_ptr(root + 136, filters);
    let n = u16::try_from(count).map_err(|_| "child count overflow")?;
    write_u16(&mut b.sys, root + 152, n);
    write_u16(&mut b.sys, root + 154, n);
    write_u32(&mut b.sys, root + 156, 5);
    let mut bounds = Aabb::empty();
    let mut boxes = Vec::with_capacity(count);
    for (i, &(chunk, surface)) in parts.iter().enumerate() {
        let child = children + i * 336;
        b.write_sys_ptr(refs + 8 * i, child);
        for axis in 0..3 {
            write_f32(&mut b.sys, transforms + 64 * i + axis * 20, 1.);
        }
        for (j, w) in surface.filter.into_iter().enumerate() {
            write_u32(&mut b.sys, filters + i * 16 + j * 4, w);
        }
        let local = write_child(&mut b, child, chunk, surface)?;
        bounds.merge(local);
        boxes.push(Element {
            shape: u16::try_from(i).map_err(|_| "child index overflow")?,
            bounds: local,
        });
    }
    let frame = Frame::from_padded(bounds)?;
    common(&mut b.sys, root, 6, bounds);
    // Small composites have no root BVH. Larger ones index the original
    // child array, with a single child per leaf and two spare node slots.
    if count > 5 {
        let mut nodes = Vec::new();
        partition(&mut boxes, 0, &mut nodes, 1)?;
        for node in &mut nodes {
            if node.count == 1 {
                node.index = boxes[usize::from(node.index)].shape;
            }
        }
        let tree = frame.write_tree(&mut b, &nodes, 2)?;
        b.write_sys_ptr(root + 160, tree);
    }
    let (sys, gfx) = b.finish();
    Rsc8Container::from_segments(ResourceKind::StaticBounds.version(), sys, gfx)
        .map_err(|why| why.to_string())
}
