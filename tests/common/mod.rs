//! Synthetic fragment templates shared by the test files.
#![allow(dead_code)]

use americasm_assetconv::model::{drawable::Drawable, geometry::encode_soa_vertices};
use americasm_assetconv::rsc::{
    decode_sys_ptr, header::ResourceKind, header::Rsc8Container, read_u64, write_u16, write_u32,
    write_u64,
};

/// Size of the synthetic fragment root; its pointer to the drawable is at +0x18.
const ROOT: usize = 0x100;

fn sys_ptr(offset: usize) -> u64 {
    0x5000_0000 + offset as u64
}

/// `drawable`, a drawable at system offset 0 such as the writer makes, as the drawable of a
/// minimal fragment: a root whose +0x18 points to it, the drawable after its geometry as in
/// stock fragments, and a skeleton of `bones` bones at the
/// drawable's +0x18. Geometry `i` of each model is skinned with `skin(i)`, its blend weights
/// and blend indices on every vertex; each model and geometry names the skeleton's bone count.
pub fn skinned_fragment(
    drawable: Rsc8Container,
    bones: u16,
    skin: impl Fn(usize) -> ([u8; 4], [u8; 4]),
) -> Rsc8Container {
    let dr = Drawable::parse(&drawable.sys, drawable.gfx.len(), 0).unwrap();
    let (mut sys, mut gfx) = (drawable.sys, drawable.gfx);
    for model in dr.lods.iter().flat_map(|l| &l.models) {
        write_u16(&mut sys, model.sys_offset + 0x14, bones);
        for (i, geometry) in model.geometries.iter().enumerate() {
            let mut vertices = geometry.decode_vertices(&gfx).unwrap();
            let n = vertices.positions.len();
            let (weights, indices) = skin(i);
            vertices.blend_weights = vec![weights; n];
            vertices.blend_indices = vec![indices; n];
            let (vb, layout) = encode_soa_vertices(&vertices);
            sys[geometry.layout_offset..][..320].copy_from_slice(&layout.to_bytes());
            let at = gfx.len();
            gfx.extend(&vb);
            write_u64(
                &mut sys,
                geometry.vb_record_offset + 0x18,
                0x6000_0000 + at as u64,
            );
            write_u32(
                &mut sys,
                geometry.vb_record_offset + 0x08,
                (vb.len() / 4) as u32,
            );
            write_u32(&mut sys, geometry.sys_offset + 0x2C, u32::from(bones));
        }
    }
    // The skeleton: a header, then its bones.
    let skeleton = sys.len().next_multiple_of(16);
    let bone_records = skeleton + 0x70;
    sys.resize(bone_records + usize::from(bones) * 0x50, 0);
    write_u64(&mut sys, skeleton + 0x28, sys_ptr(bone_records));
    write_u16(&mut sys, skeleton + 0x6C, bones);
    for b in 0..usize::from(bones) {
        let bone = bone_records + b * 0x50;
        let parent = if b == 0 { 0xFFFF } else { 0 };
        write_u16(&mut sys, bone + 0x46, parent);
        write_u16(&mut sys, bone + 0x48, b as u16);
    }
    write_u64(&mut sys, 0x18, sys_ptr(skeleton));

    // Move the drawable behind the root: every system pointer moves with it.
    let len = sys.len();
    for at in (0..len).step_by(8) {
        let value = read_u64(&sys, at);
        if decode_sys_ptr(value, len).is_some() {
            write_u64(&mut sys, at, value + ROOT as u64);
        }
    }
    let mut fragment = vec![0; ROOT];
    fragment.extend(sys);
    // The root holds the page map, the one the writer made for the drawable.
    let page_map = read_u64(&fragment, ROOT + 0x08);
    write_u64(&mut fragment, 0x08, page_map);
    // As in stock fragments, the drawable lies after its geometry: move it to the end.
    let drawable = fragment.len().next_multiple_of(16);
    fragment.resize(drawable + Drawable::SIZE, 0);
    fragment.copy_within(ROOT..ROOT + Drawable::SIZE, drawable);
    fragment[ROOT..ROOT + Drawable::SIZE].fill(0);
    write_u64(&mut fragment, 0x18, sys_ptr(drawable));
    Rsc8Container::from_segments(ResourceKind::Fragment.version(), fragment, gfx).unwrap()
}

/// The system offset of a fragment's drawable.
pub fn fragment_drawable(container: &Rsc8Container) -> usize {
    decode_sys_ptr(read_u64(&container.sys, 0x18), container.sys.len()).unwrap()
}
