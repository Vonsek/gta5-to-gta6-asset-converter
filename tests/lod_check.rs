use americasm_assetconv::model::drawable::{DrawableMeshInput, write_standalone_drawable};
use americasm_assetconv::model::geometry::DecodedVertices;
use americasm_assetconv::rsc::header::Rsc8Container;
use americasm_assetconv::rsc::{decode_sys_ptr, read_u64, write_u64};
use americasm_assetconv::texture::{ChunkCodec, TtpfPoolBuilder, TtpfWriteOptions};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const FACE: u64 = 0x1234_5678_9abc_def0;

fn drawable() -> Rsc8Container {
    let mesh = DrawableMeshInput {
        shader_index: 0,
        triangles: vec![[0, 1, 2]],
        vertices: DecodedVertices {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            normals: vec![[0., 0., 1.]; 3],
            tangents: vec![[1., 0., 0., 1.]; 3],
            uvs: [vec![[0., 0.], [1., 0.], [0., 1.]], vec![], vec![], vec![]],
            colors: [vec![[255; 4]; 3], vec![], vec![]],
            blend_weights: vec![],
            blend_indices: vec![],
            second_tangents: vec![],
            has_slot33: false,
            pos_bias: [0.; 3],
            pos_scale: [1.; 3],
            thin_axis: 2,
            uv_scale: 1.,
        },
    };
    write_standalone_drawable("ped_face", &[mesh], &[FACE]).unwrap()
}

fn pool() -> Vec<u8> {
    let mut pool = TtpfPoolBuilder::new();
    pool.add_rgba8(FACE, 4, 4, &[128; 64]).unwrap();
    pool.build(TtpfWriteOptions {
        codec: ChunkCodec::Raw,
        ..Default::default()
    })
    .unwrap()
}

fn run(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .arg("lod-check")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn lod_check_passes_a_clean_model_and_warns_about_an_empty_texture_slot() {
    let root = std::env::temp_dir().join(format!("lod-check-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let (model, broken, textures) = (
        root.join("ped_face.zdr"),
        root.join("ped_broken.zdr"),
        root.join("ped_face.ttpf"),
    );
    let mut rsc = drawable();
    fs::write(&model, rsc.to_rsc8_bytes_uncompressed().unwrap()).unwrap();
    fs::write(&textures, pool()).unwrap();

    let ok = run(&[&model, &textures]);
    let out = String::from_utf8_lossy(&ok.stdout);
    assert!(ok.status.success(), "{out}");
    assert!(
        out.contains("1 LOD(s), 1 geometries, 0 error(s), 0 warning(s)"),
        "{out}"
    );

    assert!(
        out.contains("texture 0x123456789abcdef0: LOD0, 4x4 with ") && !out.contains("warning:"),
        "{out}"
    );

    // Change the texture's detail-level read data (the last word of its record).
    let mut damaged = pool();
    let entries = u32::from_le_bytes(damaged[4..8].try_into().unwrap()) as usize;
    let record = (0x18 + (entries - 1) * 8).next_multiple_of(0x100) + 16;
    damaged[record + 12] ^= 1;
    let damaged_textures = root.join("ped_face_damaged.ttpf");
    fs::write(&damaged_textures, damaged).unwrap();
    let warned = run(&[&model, &damaged_textures]);
    let out = String::from_utf8_lossy(&warned.stdout);
    assert!(warned.status.success(), "{out}");
    assert!(out.contains("warning: its streaming data"), "{out}");

    // Drop the face shader's only texture.
    let sys = &mut rsc.sys;
    let shaders = decode_sys_ptr(read_u64(sys, 0x10), sys.len()).unwrap();
    let list = decode_sys_ptr(read_u64(sys, shaders + 0x10), sys.len()).unwrap();
    let face = decode_sys_ptr(read_u64(sys, list), sys.len()).unwrap();
    let slots = decode_sys_ptr(read_u64(sys, face + 0x10), sys.len()).unwrap();
    write_u64(sys, slots, 0);
    fs::write(&broken, rsc.to_rsc8_bytes_uncompressed().unwrap()).unwrap();

    let bad = run(&[&broken]);
    let out = String::from_utf8_lossy(&bad.stdout);
    assert!(bad.status.success(), "{out}");
    assert!(
        out.contains("warning: LOD0 model 0 geometry 0: shader 0 texture slot 0 is empty"),
        "{out}"
    );

    let missing = run(&[&root.join("nope.zdr")]);
    assert!(!missing.status.success());
    let _ = fs::remove_dir_all(&root);
}
