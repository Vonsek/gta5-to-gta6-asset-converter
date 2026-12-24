//! Splicing source geometry into stock templates, through the library seam.
mod common;

use americasm_assetconv::model::{
    drawable::{Drawable, DrawableMeshInput, write_standalone_drawable},
    geometry::{DecodedVertices, compute_pos_quantisation},
    splice::{splice, verify},
    template::Template,
};
use americasm_assetconv::rsc::header::{ResourceKind, Rsc8Container};
use std::collections::{BTreeMap, BTreeSet};

/// No texture rebinds: the template keeps its textures.
const NO_REBINDS: BTreeMap<u16, u64> = BTreeMap::new();
/// No texture pool.
const NO_POOL: BTreeSet<u64> = BTreeSet::new();
/// The key of a texture slot that samples no texture.
const NO_TEXTURE: u64 = 0x5D7A_3A87_CC19_967D;
const DIFFUSE_TEX: u32 = 0xC8E8_C282;
const BUMP_TEX: u32 = 0x1E77_BF4C;
const SPECULAR_TEX: u32 = 0xC6F4_6E79;

/// A unit quad at height `z`, two triangles, on `shader`.
fn quad(z: f32, shader: u16) -> DrawableMeshInput {
    let positions = vec![[0., 0., z], [1., 0., z], [1., 1., z], [0., 1., z]];
    let (pos_bias, pos_scale, thin_axis) = compute_pos_quantisation(&positions);
    DrawableMeshInput {
        vertices: DecodedVertices {
            positions,
            normals: vec![[0., 0., 1.]; 4],
            tangents: vec![],
            uvs: [
                vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
                vec![],
                vec![],
                vec![],
            ],
            colors: [vec![[255, 0, 0, 255]; 4], vec![], vec![]],
            blend_weights: vec![],
            blend_indices: vec![],
            second_tangents: vec![],
            has_slot33: false,
            pos_bias,
            pos_scale,
            thin_axis,
            uv_scale: 4.,
        },
        triangles: vec![[0, 1, 2], [0, 2, 3]],
        shader_index: shader,
    }
}

const KEYS: [u64; 3] = [0x1111, 0x2222, 0x3333];

/// A drawable template written by the existing writer: three shaders, one LOD with a geometry
/// on each shader.
fn drawable_template() -> Rsc8Container {
    let meshes = [quad(5., 0), quad(5., 1), quad(5., 2)];
    write_standalone_drawable("glow_template", &meshes, &KEYS).unwrap()
}

/// `container` read back as a template, as the replace command reads its RSC8 files.
fn template(container: Rsc8Container) -> Template {
    let bytes = container.to_rsc8_bytes_uncompressed().unwrap();
    Template::read(&bytes, ResourceKind::Drawable).unwrap()
}

fn refusal(template: &Template, lods: &[Vec<DrawableMeshInput>]) -> String {
    splice(template, lods, &NO_REBINDS).unwrap_err().to_string()
}

fn texture_keys(container: &Rsc8Container) -> Vec<u64> {
    let dr = Drawable::parse(&container.sys, container.gfx.len(), 0).unwrap();
    dr.shader_group
        .unwrap()
        .shaders
        .iter()
        .map(|s| s.textures[0].as_ref().unwrap().asset_key)
        .collect()
}

#[test]
fn splices_source_geometry_into_a_drawable_template_and_keeps_its_textures() {
    let template = template(drawable_template());
    let mut source = quad(0.25, 1);
    source.vertices.positions[2] = [2., 3., 0.25];
    let lods = vec![vec![source]];
    let output = splice(&template, &lods, &NO_REBINDS).unwrap();
    verify(&template, &output, &lods, &NO_REBINDS, &NO_POOL).unwrap();

    let dr = Drawable::parse(&output.sys, output.gfx.len(), 0).unwrap();
    assert_eq!(dr.lods.len(), 1);
    let geometry = &dr.lods[0].models[0].geometries[0];
    assert_eq!(geometry.shader_index, 1);
    let vertices = geometry.decode_vertices(&output.gfx).unwrap();
    for (got, want) in vertices.positions.iter().zip([
        [0., 0., 0.25],
        [1., 0., 0.25],
        [2., 3., 0.25],
        [0., 1., 0.25],
    ]) {
        for k in 0..3 {
            assert!((got[k] - want[k]).abs() <= 0.001, "{got:?} != {want:?}");
        }
    }
    assert_eq!(dr.bounds.min, [0., 0., 0.25]);
    assert_eq!(dr.bounds.max, [2., 3., 0.25]);
    assert_eq!(texture_keys(&output), KEYS);
}

/// The writer's template with its one LOD list shared by three levels at 4, 8 and 9998 m.
fn three_lod_template() -> Rsc8Container {
    use americasm_assetconv::rsc::{read_u64, write_f32, write_u64};
    let mut container = drawable_template();
    let lod = read_u64(&container.sys, 0x50);
    for (level, distance) in [4., 8., 9998.].into_iter().enumerate() {
        write_u64(&mut container.sys, 0x50 + 8 * level, lod);
        write_f32(&mut container.sys, 0x70 + 4 * level, distance);
    }
    container
}

#[test]
fn source_lods_fill_template_lods_at_their_levels_and_the_rest_are_emptied() {
    let template = template(three_lod_template());
    let lods = vec![vec![quad(0., 0), quad(1., 2)], vec![quad(0., 0)]];
    let output = splice(&template, &lods, &NO_REBINDS).unwrap();
    let check = verify(&template, &output, &lods, &NO_REBINDS, &NO_POOL).unwrap();
    assert_eq!(check.lods.len(), 2);
    assert_eq!((check.lods[0].vertices, check.lods[0].triangles), (8, 4));
    assert_eq!((check.lods[1].vertices, check.lods[1].triangles), (4, 2));

    let dr = Drawable::parse(&output.sys, output.gfx.len(), 0).unwrap();
    let levels: Vec<_> = dr.lods.iter().map(|l| (l.level, l.distance)).collect();
    assert_eq!(levels, [(0, 4.), (1, 8.)]);
    let distance = |level: usize| americasm_assetconv::rsc::read_f32(&output.sys, 0x70 + 4 * level);
    assert_eq!(distance(2), 9998.);
    let shaders: Vec<_> = dr.lods[0].models[0]
        .geometries
        .iter()
        .map(|g| g.shader_index)
        .collect();
    assert_eq!(shaders, [0, 2]);
    assert_eq!(texture_keys(&output), KEYS);
}

#[test]
fn a_source_without_a_medium_lod_leaves_the_templates_medium_lod_empty() {
    let template = template(three_lod_template());
    let lods = vec![vec![quad(0., 0)], vec![], vec![quad(1., 2)]];
    let output = splice(&template, &lods, &NO_REBINDS).unwrap();
    let check = verify(&template, &output, &lods, &NO_REBINDS, &NO_POOL).unwrap();
    let levels: Vec<_> = check.lods.iter().map(|l| l.level).collect();
    assert_eq!(levels, [0, 2]);

    let dr = Drawable::parse(&output.sys, output.gfx.len(), 0).unwrap();
    let levels: Vec<_> = dr.lods.iter().map(|l| (l.level, l.distance)).collect();
    assert_eq!(levels, [(0, 4.), (2, 9998.)]);
    let z = dr.lods[1].models[0].geometries[0]
        .decode_vertices(&output.gfx)
        .unwrap()
        .positions[0][2];
    assert!((z - 1.).abs() <= 0.001, "{z}");
}

/// The writer's template with its geometry re-encoded with a tangent, a second UV set and a
/// second colour set holding `[9, 8, 7, 6]`.
fn rich_stream_template() -> Rsc8Container {
    use americasm_assetconv::model::geometry::encode_soa_vertices;
    use americasm_assetconv::rsc::{write_u32, write_u64};
    let container = drawable_template();
    let dr = Drawable::parse(&container.sys, container.gfx.len(), 0).unwrap();
    let geometry = dr.lods[0].models[0]
        .geometries
        .iter()
        .find(|g| g.shader_index == 2)
        .unwrap();
    let mut mesh = quad(5., 2);
    mesh.vertices.tangents = vec![[1., 0., 0., 1.]; 4];
    mesh.vertices.uvs[1] = mesh.vertices.uvs[0].clone();
    mesh.vertices.colors[1] = vec![[9, 8, 7, 6]; 4];
    let (vb, layout) = encode_soa_vertices(&mesh.vertices);
    let (mut sys, mut gfx) = (container.sys, container.gfx);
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
    Rsc8Container::from_segments(ResourceKind::Drawable.version(), sys, gfx).unwrap()
}

#[test]
fn spliced_geometry_carries_the_vertex_streams_of_its_template_shader() {
    let template = template(rich_stream_template());
    let lods = vec![vec![quad(0., 2)]];
    let output = splice(&template, &lods, &NO_REBINDS).unwrap();
    verify(&template, &output, &lods, &NO_REBINDS, &NO_POOL).unwrap();

    let dr = Drawable::parse(&output.sys, output.gfx.len(), 0).unwrap();
    let vertices = dr.lods[0].models[0].geometries[0]
        .decode_vertices(&output.gfx)
        .unwrap();
    assert_eq!(vertices.tangents.len(), 4);
    assert!(vertices.tangents.iter().all(|t| (t[0] - 1.).abs() < 0.01));
    assert_eq!(vertices.uvs[1], vertices.uvs[0]);
    assert_eq!(vertices.colors[0], vec![[255, 0, 0, 255]; 4]);
    assert_eq!(vertices.colors[1], vec![[9, 8, 7, 6]; 4]);
}

#[test]
fn verifier_refuses_a_changed_block_outside_the_geometry() {
    let template = template(drawable_template());
    let lods = vec![vec![quad(0., 1)]];
    let mut output = splice(&template, &lods, &NO_REBINDS).unwrap();
    let dr = Drawable::parse(&output.sys, output.gfx.len(), 0).unwrap();
    let shader = dr.shader_group.unwrap().shaders[1].sys_offset;
    output.sys[shader + 0x39] ^= 1;
    assert!(verify(&template, &output, &lods, &NO_REBINDS, &NO_POOL).is_err());
}

#[test]
fn verifier_refuses_a_texture_streaming_box_that_does_not_fit_the_new_geometry() {
    use americasm_assetconv::rsc::{read_f32, read_u64, write_f32};
    let template = template(drawable_template());
    let lods = vec![vec![quad(0., 1)]];
    let mut output = splice(&template, &lods, &NO_REBINDS).unwrap();
    let table = read_u64(&output.sys, 0xb0) as usize - 0x5000_0000;
    let boxes = read_u64(&output.sys, table + 64) as usize - 0x5000_0000;
    // The first box's maximum z: the quad lies at z = 0.
    assert_eq!(read_f32(&output.sys, boxes + 24), 0.);
    write_f32(&mut output.sys, boxes + 24, 5.);
    let error = verify(&template, &output, &lods, &NO_REBINDS, &NO_POOL)
        .unwrap_err()
        .to_string();
    assert!(error.contains("texture streaming table"), "{error}");
}

#[test]
fn refuses_what_the_template_cannot_hold() {
    let template = template(drawable_template());
    let medium = vec![vec![quad(0., 0)], vec![quad(0., 0)]];
    assert!(refusal(&template, &medium).contains("has a medium detail LOD"));
    assert!(refusal(&template, &[vec![quad(0., 3)]]).contains("shader 3 does not exist"));
    assert!(refusal(&template, &[vec![], vec![]]).contains("no geometry"));

    let only_shader_2 = write_standalone_drawable("glow_template", &[quad(5., 2)], &KEYS).unwrap();
    let only_shader_2 = self::template(only_shader_2);
    assert!(refusal(&only_shader_2, &[vec![quad(0., 1)]]).contains("used by no template geometry"));

    use americasm_assetconv::rsc::{read_u64, write_u16, write_u64};
    let mut container = drawable_template();
    let lod = read_u64(&container.sys, 0x50) as usize - 0x5000_0000;
    let models = read_u64(&container.sys, lod) as usize - 0x5000_0000;
    let model = read_u64(&container.sys, models);
    // Two models: the array's second slot points at the first model again.
    let mut sys = container.sys.clone();
    sys.extend([0; 16]);
    let array = container.sys.len();
    write_u64(&mut sys, array, model);
    write_u64(&mut sys, array + 8, model);
    write_u64(&mut sys, lod, 0x5000_0000 + array as u64);
    write_u16(&mut sys, lod + 8, 2);
    container =
        Rsc8Container::from_segments(ResourceKind::Drawable.version(), sys, container.gfx).unwrap();
    let two_models = self::template(container);
    assert!(refusal(&two_models, &[vec![quad(0., 0)]]).contains("more than one model"));
}

/// Splicing copies all 16 bytes of a LOD record, so a record cut short must not be read.
#[test]
fn refuses_a_lod_record_cut_short_by_the_end_of_the_segment() {
    use americasm_assetconv::rsc::write_u64;
    let container = drawable_template();
    let lod = sys_at(americasm_assetconv::rsc::read_u64(&container.sys, 0x50));
    let record = container.sys[lod..lod + 16].to_vec();
    for kept in [12, 15, 16] {
        let mut sys = container.sys.clone();
        write_u64(&mut sys, 0x50, sys_ptr(container.sys.len()));
        sys.extend(&record[..kept]);
        let parsed = Drawable::parse(&sys, container.gfx.len(), 0);
        if kept == 16 {
            parsed.unwrap();
        } else {
            let error = parsed.unwrap_err().to_string();
            assert!(error.contains("LOD record"), "{kept}: {error}");
        }
    }
}

fn sys_ptr(offset: usize) -> u64 {
    0x5000_0000 + offset as u64
}

fn sys_at(pointer: u64) -> usize {
    (pointer - 0x5000_0000) as usize
}

/// `container` with a second texture slot on `shader`: its first slot keeps its texture under
/// the name BumpTex, and a new slot named `second` holds `key`.
fn with_second_slot(
    container: Rsc8Container,
    shader: usize,
    second: u32,
    key: u64,
) -> Rsc8Container {
    use americasm_assetconv::rsc::{read_u64, write_u32, write_u64};
    let mut sys = container.sys;
    let shaders = sys_at(read_u64(&sys, sys_at(read_u64(&sys, 0x10)) + 0x10));
    let sh = sys_at(read_u64(&sys, shaders + 8 * shader));
    let textures = sys_at(read_u64(&sys, sh + 0x10));
    let first = sys_at(read_u64(&sys, textures));
    let info = sys.len().next_multiple_of(16);
    let (object, chain) = (info + 0x20, info + 0x70);
    sys.resize(chain + 0x20, 0);
    sys[info + 1] = 2;
    sys[info + 4] = 2;
    sys[info + 7] = 8;
    write_u32(&mut sys, info + 8, BUMP_TEX);
    write_u32(&mut sys, info + 16, second);
    write_u32(&mut sys, info + 20, 1 << 2);
    write_u64(&mut sys, sh + 0x20, sys_ptr(info));
    // A texture object as the writer makes one: a tagged descriptor after its chain head.
    sys.copy_within(first..first + 0x50, object);
    write_u64(&mut sys, chain, 6);
    write_u32(&mut sys, chain + 8, key as u32);
    write_u64(&mut sys, chain + 16, sys_ptr(chain) | 5);
    write_u64(&mut sys, chain + 24, key);
    write_u64(&mut sys, object + 0x30, sys_ptr(chain + 16));
    write_u64(&mut sys, textures + 8, sys_ptr(object));
    Rsc8Container::from_segments(ResourceKind::Drawable.version(), sys, container.gfx).unwrap()
}

/// Every texture slot's key, per shader.
fn slot_keys(container: &Rsc8Container) -> Vec<Vec<u64>> {
    let dr = Drawable::parse(&container.sys, container.gfx.len(), 0).unwrap();
    dr.shader_group
        .unwrap()
        .shaders
        .iter()
        .map(|s| {
            s.textures
                .iter()
                .map(|t| t.as_ref().unwrap().asset_key)
                .collect()
        })
        .collect()
}

#[test]
fn rebinds_mapped_shaders_diffuse_to_the_source_key_and_other_slots_to_no_texture() {
    let template = template(with_second_slot(
        drawable_template(),
        1,
        DIFFUSE_TEX,
        0x2B2B,
    ));
    assert_eq!(
        slot_keys(&template.container),
        [vec![0x1111], vec![0x2222, 0x2B2B], vec![0x3333]]
    );
    let lods = vec![vec![quad(0., 1), quad(1., 2)]];
    let rebinds = BTreeMap::from([(1, 0xD1FF), (2, 0xE1FF)]);
    let output = splice(&template, &lods, &rebinds).unwrap();
    verify(
        &template,
        &output,
        &lods,
        &rebinds,
        &BTreeSet::from([0xD1FF, 0xE1FF]),
    )
    .unwrap();
    assert_eq!(
        slot_keys(&output),
        [vec![0x1111], vec![NO_TEXTURE, 0xD1FF], vec![0xE1FF]]
    );
}

/// The system offset of the descriptor behind `shader`'s texture `slot` in `container`.
fn descriptor(container: &Rsc8Container, shader: usize, slot: usize) -> usize {
    let dr = Drawable::parse(&container.sys, container.gfx.len(), 0).unwrap();
    dr.shader_group.unwrap().shaders[shader].textures[slot]
        .as_ref()
        .unwrap()
        .desc_offset
}

#[test]
fn verifier_refuses_rebound_keys_outside_the_pool_and_keys_changed_after_the_rebind() {
    let template = template(with_second_slot(
        drawable_template(),
        1,
        DIFFUSE_TEX,
        0x2B2B,
    ));
    let lods = vec![vec![quad(0., 1)]];
    let rebinds = BTreeMap::from([(1, 0xD1FF)]);
    let output = splice(&template, &lods, &rebinds).unwrap();
    let error = verify(
        &template,
        &output,
        &lods,
        &rebinds,
        &BTreeSet::from([0xE1FF]),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("not in the texture pool"), "{error}");

    let pool = BTreeSet::from([0xD1FF]);
    for (shader, slot) in [(0, 0), (1, 0), (1, 1)] {
        let mut changed = output.clone();
        let at = descriptor(&changed, shader, slot) + 8;
        changed.sys[at] ^= 1;
        let error = verify(&template, &changed, &lods, &rebinds, &pool)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("texture keys differ"),
            "{shader}/{slot}: {error}"
        );
    }
}

#[test]
fn refuses_rebinds_the_template_shaders_cannot_hold() {
    let lods = vec![vec![quad(0., 1)]];
    let refusal = |container: Rsc8Container, rebinds: &BTreeMap<u16, u64>| {
        splice(&template(container), &lods, rebinds)
            .unwrap_err()
            .to_string()
    };
    let error = refusal(drawable_template(), &BTreeMap::from([(1, 1), (3, 1)]));
    assert!(
        error.contains("template shader 3 does not exist"),
        "{error}"
    );

    // A shader whose slots are BumpTex and SpecularTex samples no diffuse texture.
    let no_diffuse = with_second_slot(drawable_template(), 1, SPECULAR_TEX, 0x2B2B);
    let error = refusal(no_diffuse, &BTreeMap::from([(1, 1)]));
    assert!(
        error.contains("template shader 1 has no DiffuseTex key"),
        "{error}"
    );

    // Shader 0's texture object shares shader 1's descriptor; shader 0 keeps its texture.
    use americasm_assetconv::rsc::{read_u64, write_u64};
    let shared = drawable_template();
    let (mut sys, gfx) = (shared.sys.clone(), shared.gfx.clone());
    let objects: Vec<usize> = [0, 1]
        .map(|s| descriptor(&shared, s, 0))
        .iter()
        .map(|&desc| {
            (0..sys.len() - 8)
                .step_by(8)
                .find(|&o| read_u64(&sys, o) == sys_ptr(desc))
                .unwrap()
        })
        .collect();
    let target = read_u64(&sys, objects[1]);
    write_u64(&mut sys, objects[0], target);
    let shared = Rsc8Container::from_segments(ResourceKind::Drawable.version(), sys, gfx).unwrap();
    let error = refusal(shared, &BTreeMap::from([(1, 1)]));
    assert!(error.contains("shares a texture key"), "{error}");
}

/// The writer's drawable with three LODs at 4, 8 and 9998 m, as a fragment whose geometries
/// are bound with full weight to bone 3 of a skeleton of five bones.
fn skinned_fragment_template() -> Rsc8Container {
    common::skinned_fragment(three_lod_template(), 5, |_, _| {
        ([255, 0, 0, 0], [3, 0, 0, 0])
    })
}

fn fragment_template(container: Rsc8Container) -> Template {
    let bytes = container.to_rsc8_bytes_uncompressed().unwrap();
    Template::read(&bytes, ResourceKind::Fragment).unwrap()
}

#[test]
fn splices_source_lods_into_a_skinned_fragment_and_binds_every_vertex_to_its_bone() {
    let template = fragment_template(skinned_fragment_template());
    let lods = vec![
        vec![quad(0., 0), quad(1., 2)],
        vec![quad(0., 1)],
        vec![quad(2., 2)],
    ];
    let output = splice(&template, &lods, &NO_REBINDS).unwrap();
    let check = verify(&template, &output, &lods, &NO_REBINDS, &NO_POOL).unwrap();
    assert_eq!(check.lods.len(), 3);

    let dr = Drawable::parse(
        &output.sys,
        output.gfx.len(),
        common::fragment_drawable(&output),
    )
    .unwrap();
    let levels: Vec<_> = dr.lods.iter().map(|l| (l.level, l.distance)).collect();
    assert_eq!(levels, [(0, 4.), (1, 8.), (2, 9998.)]);
    assert_eq!(dr.skeleton.unwrap().bones.len(), 5);
    for geometry in dr.lods.iter().flat_map(|l| &l.models[0].geometries) {
        let vertices = geometry.decode_vertices(&output.gfx).unwrap();
        assert_eq!(vertices.blend_weights, vec![[255, 0, 0, 0]; 4]);
        assert_eq!(vertices.blend_indices, vec![[3, 0, 0, 0]; 4]);
        let bones = americasm_assetconv::rsc::read_u32(&output.sys, geometry.sys_offset + 0x2C);
        assert_eq!(bones, 5);
    }
}

#[test]
fn verifier_refuses_vertices_off_the_templates_bone_and_a_lost_bone_count() {
    use americasm_assetconv::rsc::write_u32;
    let template = fragment_template(skinned_fragment_template());
    let lods = vec![vec![quad(0., 1)]];
    let output = splice(&template, &lods, &NO_REBINDS).unwrap();
    let dr = Drawable::parse(
        &output.sys,
        output.gfx.len(),
        common::fragment_drawable(&output),
    )
    .unwrap();
    let geometry = &dr.lods[0].models[0].geometries[0];

    let mut moved = output.clone();
    let bones = geometry.vb_gfx_offset + geometry.layout.offsets[20] as usize;
    assert_eq!(moved.gfx[bones + 4], 3);
    moved.gfx[bones + 4] = 1;
    let error = verify(&template, &moved, &lods, &NO_REBINDS, &NO_POOL)
        .unwrap_err()
        .to_string();
    assert!(error.contains("bone"), "{error}");

    let mut lost = output.clone();
    write_u32(&mut lost.sys, geometry.sys_offset + 0x2C, 0);
    let error = verify(&template, &lost, &lods, &NO_REBINDS, &NO_POOL)
        .unwrap_err()
        .to_string();
    assert!(error.contains("bone count"), "{error}");
}

#[test]
fn refuses_a_skinned_template_that_does_not_follow_one_bone_with_full_weight() {
    let lods = vec![vec![quad(0., 0), quad(0., 1)]];
    let refusal = |skin: &dyn Fn(usize, usize) -> ([u8; 4], [u8; 4])| {
        let container = common::skinned_fragment(three_lod_template(), 5, skin);
        splice(&fragment_template(container), &lods, &NO_REBINDS)
            .unwrap_err()
            .to_string()
    };
    // Shader 0's geometry follows bone 1, the others bone 3.
    let error = refusal(&|i, _| ([255, 0, 0, 0], [if i == 0 { 1 } else { 3 }, 0, 0, 0]));
    assert!(error.contains("more than one bone (1, 3)"), "{error}");
    let error = refusal(&|_, _| ([128, 127, 0, 0], [3, 3, 0, 0]));
    assert!(error.contains("one bone with full weight"), "{error}");
}

/// The writer's three LOD template as a fragment shaped like the stock 06a phone: its geometry
/// follows bone 1 of five, except two vertices of shader 1's geometry, which follow bone 0.
fn two_bone_fragment_template() -> Template {
    fragment_template(common::skinned_fragment(three_lod_template(), 5, |i, v| {
        let bone = if i == 1 && v < 2 { 0 } else { 1 };
        ([255, 0, 0, 0], [bone, 0, 0, 0])
    }))
}

#[test]
fn a_second_bone_on_an_unmapped_template_shader_does_not_count() {
    let template = two_bone_fragment_template();
    let lods = vec![vec![quad(0., 0), quad(1., 2)], vec![quad(0., 2)]];
    let output = splice(&template, &lods, &NO_REBINDS).unwrap();
    // The verifier also holds every block outside the drawable's geometry to the template's.
    verify(&template, &output, &lods, &NO_REBINDS, &NO_POOL).unwrap();
    let dr = Drawable::parse(
        &output.sys,
        output.gfx.len(),
        common::fragment_drawable(&output),
    )
    .unwrap();
    let geometries: Vec<_> = dr
        .lods
        .iter()
        .flat_map(|l| &l.models[0].geometries)
        .collect();
    assert_eq!(geometries.len(), 3);
    for geometry in geometries {
        let vertices = geometry.decode_vertices(&output.gfx).unwrap();
        assert_eq!(vertices.blend_weights, vec![[255, 0, 0, 0]; 4]);
        assert_eq!(vertices.blend_indices, vec![[1, 0, 0, 0]; 4]);
    }
}

#[test]
fn a_second_bone_on_a_mapped_template_shader_is_refused() {
    let template = two_bone_fragment_template();
    let error = refusal(&template, &[vec![quad(0., 0), quad(1., 1)]]);
    assert!(error.contains("more than one bone (0, 1)"), "{error}");
}

#[test]
fn the_page_map_counts_the_chunks_of_the_spliced_segments() {
    use americasm_assetconv::rsc::header::read_page_map_counts;
    // 64 KiB of graphics bytes no pointer reaches: the template's graphics take two chunks.
    let padded = skinned_fragment_template();
    let mut gfx = padded.gfx.clone();
    gfx.resize(gfx.len() + 0x10000, 0);
    let padded =
        Rsc8Container::from_segments(ResourceKind::Fragment.version(), padded.sys, gfx).unwrap();
    assert_eq!(read_page_map_counts(&padded.sys).unwrap().2, 2);

    let template = fragment_template(padded);
    let lods = vec![vec![quad(0., 1)]];
    let output = splice(&template, &lods, &NO_REBINDS).unwrap();
    verify(&template, &output, &lods, &NO_REBINDS, &NO_POOL).unwrap();
    let (_, sys_chunks, gfx_chunks) = read_page_map_counts(&output.sys).unwrap();
    assert_eq!((sys_chunks, gfx_chunks), (1, 1));

    let mut miscounted = output.clone();
    let page_map = read_page_map_counts(&output.sys).unwrap().0;
    miscounted.sys[page_map + 9] = 2;
    let error = verify(&template, &miscounted, &lods, &NO_REBINDS, &NO_POOL)
        .unwrap_err()
        .to_string();
    assert!(error.contains("page map"), "{error}");
}
