//! Splicing source geometry into stock templates, through the library seam.
use americasm_assetconv::model::{
    drawable::{Drawable, DrawableMeshInput, write_standalone_drawable},
    geometry::{DecodedVertices, compute_pos_quantisation},
    splice::{splice, verify},
    template::Template,
};
use americasm_assetconv::rsc::header::{ResourceKind, Rsc8Container};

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
    splice(template, lods).unwrap_err().to_string()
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
    let output = splice(&template, &lods).unwrap();
    verify(&template, &output, &lods).unwrap();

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
    let output = splice(&template, &lods).unwrap();
    let check = verify(&template, &output, &lods).unwrap();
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
    let output = splice(&template, &lods).unwrap();
    let check = verify(&template, &output, &lods).unwrap();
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
    let output = splice(&template, &lods).unwrap();
    verify(&template, &output, &lods).unwrap();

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
    let mut output = splice(&template, &lods).unwrap();
    let dr = Drawable::parse(&output.sys, output.gfx.len(), 0).unwrap();
    let shader = dr.shader_group.unwrap().shaders[1].sys_offset;
    output.sys[shader + 0x39] ^= 1;
    assert!(verify(&template, &output, &lods).is_err());
}

#[test]
fn verifier_refuses_a_texture_streaming_box_that_does_not_fit_the_new_geometry() {
    use americasm_assetconv::rsc::{read_f32, read_u64, write_f32};
    let template = template(drawable_template());
    let lods = vec![vec![quad(0., 1)]];
    let mut output = splice(&template, &lods).unwrap();
    let table = read_u64(&output.sys, 0xb0) as usize - 0x5000_0000;
    let boxes = read_u64(&output.sys, table + 64) as usize - 0x5000_0000;
    // The first box's maximum z: the quad lies at z = 0.
    assert_eq!(read_f32(&output.sys, boxes + 24), 0.);
    write_f32(&mut output.sys, boxes + 24, 5.);
    let error = verify(&template, &output, &lods).unwrap_err().to_string();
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
