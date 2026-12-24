mod common;

use americasm_assetconv::codec::joaat::joaat_lower;
use std::{fs, path::Path, process::Command};

#[test]
fn pack_lights_respects_tile_scope_and_rejects_bad_rows_before_output() {
    use americasm_assetconv::{
        model::ztyp::ZtypDocument,
        rsc::{header::Rsc8Container, read_f32, read_u32},
    };
    let dir = std::env::temp_dir().join(format!("assetconv-lights-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut surface = vec![0; 4096];
    dictionary(&mut surface, 0, "wall");
    fs::write(dir.join("surface.ytd"), resource(13, surface)).unwrap();
    fs::write(dir.join("shape.ydr"), resource(165, triangle())).unwrap();
    let row = "\t2500\tshape.ydr\t-\tsurface.ytd\t3\t5\t7\t0\t0\t0\t1\t1\t1\n";
    fs::write(dir.join("tiles.tsv"), format!("west{row}east{row}")).unwrap();
    let run = |out: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&dir)
            .args(["pack", "sky", "tiles.tsv", out])
            .args(args)
            .output()
            .unwrap()
    };
    let lights = "west\t3\t5\t7\t230\t114\t42\t8\t12\t0xFFFFFF\t";
    let options = [
        "--lights",
        "lights.tsv",
        "--merge-static",
        "--distant-textures",
    ];
    fs::write(dir.join("lights.tsv"),format!(
        "# tile-local emitters\n{lights}point\n{lights}spot\t0\t0\t-1\t20\t40\n{lights}capsule\t1\t0\t0\t0\t-1\t0\t2\n"
    )).unwrap();
    let result = run("lit", &options);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("lights=3"));
    let plain = run("plain", &options[2..]);
    assert!(plain.status.success());
    for name in ["west.zdr", "east.zdr", "east.ztyp", "sky.ttpf"] {
        assert_eq!(
            fs::read(dir.join("lit").join(name)).unwrap(),
            fs::read(dir.join("plain").join(name)).unwrap()
        );
    }
    let raw = fs::read(dir.join("lit/west.ztyp")).unwrap();
    let doc = ZtypDocument::parse_rsc8(&raw).unwrap();
    let block = doc
        .blocks
        .iter()
        .find(|b| b.struct_hash == 0xf54b_227b)
        .unwrap();
    assert_eq!(block.byte_size, 672 * 3);
    let s = Rsc8Container::from_rsc8_bytes(&raw).unwrap().sys;
    let a = block.sys_offset;
    assert_eq!(read_f32(&s, a + 288), 3.);
    assert_eq!(read_u32(&s, a + 324), 0xffffff);
    assert_eq!(&s[a + 648..a + 651], &[230, 114, 42]);
    assert_eq!(
        [s[a + 657], s[a + 672 + 657], s[a + 2 * 672 + 657]],
        [1, 2, 4]
    );
    fs::write(
        dir.join("lights.tsv"),
        format!("{lights}point\n").repeat(96),
    )
    .unwrap();
    let over = run("overflow", &options);
    assert!(!over.status.success());
    let reason = String::from_utf8_lossy(&over.stderr);
    assert!(reason.contains("west") && reason.contains("92"), "{reason}");
    assert!(!dir.join("overflow").exists());
    for bad in [
        "# empty".to_owned(),
        format!("{lights}point\textra"),
        format!("{lights}spot"),
        format!("{lights}capsule\t0\t0\t1\t0\t0\t1\t5"),
        format!("{lights}point").replace("west", "unknown"),
        format!("{lights}point").replace("230", "256"),
        format!("{lights}point").replace("0xFFFFFF", "0x1000000"),
        format!("{lights}point").replace("\t7\t", "\t20\t"),
        format!("{lights}point").replace("\t8\t", "\tNaN\t"),
    ] {
        fs::write(dir.join("lights.tsv"), &bad).unwrap();
        assert!(!run("bad", &options).status.success(), "{bad}");
        assert!(!dir.join("bad").exists());
    }
    fs::remove_dir_all(dir).unwrap();
}

fn set(data: &mut [u8], off: usize, value: u32) {
    data[off..off + 4].copy_from_slice(&value.to_le_bytes());
}
fn sys(data: &mut [u8], off: usize, value: usize) {
    set(data, off, 0x50000000 + u32::try_from(value).unwrap());
}

fn resource(version: u32, mut data: Vec<u8>) -> Vec<u8> {
    data.resize(4096, 0);
    data.extend([21u8; 8]);
    data.extend([22u8; 8]);
    data.extend([23u8; 8]);
    data.resize(4608, 0);
    let mut out = b"RSC7".to_vec();
    for field in [version, 1 << 24, 1 << 27] {
        out.extend(field.to_le_bytes())
    }
    let len = u16::try_from(data.len()).unwrap();
    out.push(1);
    out.extend(len.to_le_bytes());
    out.extend((!len).to_le_bytes());
    out.extend(data);
    out
}

fn dictionary(data: &mut [u8], at: usize, name: &str) {
    sys(data, at + 32, at + 64);
    sys(data, at + 48, at + 80);
    for off in [40, 56] {
        set(data, at + off, 0x10001)
    }
    set(data, at + 64, joaat_lower(name));
    let tex = at + 96;
    sys(data, at + 80, tex);
    sys(data, tex + 40, tex + 128);
    data[tex + 128..tex + 128 + name.len()].copy_from_slice(name.as_bytes());
    set(data, tex + 80, 0x40010);
    set(data, tex + 84, 0x80001);
    set(data, tex + 88, 0x31545844);
    set(data, tex + 92, 0x200);
    set(data, tex + 112, 0x60000000);
}

fn triangle() -> Vec<u8> {
    let mut d = vec![0; 4096];
    for (field, target) in [
        (16, 256),
        (80, 320),
        (264, 3008),
        (272, 352),
        (320, 368),
        (368, 400),
        (408, 464),
        (432, 480),
        (464, 512),
        (536, 656),
        (568, 736),
        (632, 800),
        (672, 800),
        (688, 800),
        (704, 768),
        (752, 960),
        (352, 1024),
        (360, 1088),
        (1024, 1152),
        (1088, 1216),
        (1160, 1280),
        (1224, 1360),
        (1320, 1504),
        (1400, 1520),
    ] {
        sys(&mut d, field, target);
    }
    for (at, value) in [
        (280, 0x20002),
        (328, 0x10001),
        (416, 0x10001),
        (480, 1),
        (600, 3),
        (604, 1),
        (608, 0x30003),
        (664, 36),
        (680, 3),
        (744, 3),
        (768, 0x59),
        (772, 0x4000024),
        (776, 0x55996996),
        (780, 0x67555555),
        (960, 0x10000),
        (964, 2),
        (1040, 1),
        (1044, 16),
        (1104, 1),
        (1108, 16),
        (1168, joaat_lower("diffusesampler")),
        (1232, joaat_lower("diffusesampler")),
    ] {
        set(&mut d, at, value);
    }
    d[1504..1508].copy_from_slice(b"roof");
    d[1520..1524].copy_from_slice(b"WALL");
    dictionary(&mut d, 3008, "roof");
    for i in 0..3 {
        let at = 800 + 36 * i;
        set(&mut d, at, if i == 1 { 1f32.to_bits() } else { 0 });
        set(&mut d, at + 4, if i == 2 { 1f32.to_bits() } else { 0 });
        set(&mut d, at + 20, 1f32.to_bits());
        set(&mut d, at + 24, 0xff55aa33);
        set(&mut d, at + 28, (-5.25f32).to_bits());
        set(&mut d, at + 32, 0.75f32.to_bits());
    }
    d
}

fn run(dir: &Path, output: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .current_dir(dir)
        .args(["building", "test_prop", "shape.ydr", "surface.ytd", output])
        .output()
        .unwrap()
}

#[test]
fn converts_real_layout_with_embedded_and_external_mips() {
    let dir = std::env::temp_dir().join(format!("assetconv-building-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut tex = vec![0; 4096];
    dictionary(&mut tex, 0, "wall");
    fs::write(dir.join("surface.ytd"), resource(13, tex)).unwrap();
    let mut mesh = triangle();
    fs::write(dir.join("shape.ydr"), resource(165, mesh.clone())).unwrap();
    let result = run(&dir, "out");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for extension in ["zdr", "ztyp", "ttpf"] {
        assert!(
            dir.join(format!("out/test_prop.{extension}"))
                .metadata()
                .unwrap()
                .len()
                > 16
        );
    }
    let bytes = fs::read(dir.join("out/test_prop.zdr")).unwrap();
    let container =
        americasm_assetconv::rsc::header::Rsc8Container::from_rsc8_bytes(&bytes).unwrap();
    let draw = americasm_assetconv::model::drawable::Drawable::parse(
        &container.sys,
        container.gfx.len(),
        0,
    )
    .unwrap();
    let geom = &draw.lods[0].models[0].geometries[0];
    let cluster = &container.gfx[geom.ib_gfx_offset + 12..][..16];
    // Unit right triangle. A zero radius silently removes the entire mesh on screen.
    let radius = u16::from_le_bytes(cluster[2..4].try_into().unwrap());
    assert!(
        (0x39a9..=0x3a00).contains(&radius),
        "bad visibility radius {radius:#x}"
    );
    let center_xy = u32::from_le_bytes(cluster[8..12].try_into().unwrap());
    let center_z = u32::from_le_bytes(cluster[12..16].try_into().unwrap());
    assert_eq!(center_xy & 0x00ff_ffff, 0x0080_8808);
    assert_eq!(center_z & 0xfff, 0x800);
    let textures = &draw.shader_group.as_ref().unwrap().shaders;
    assert_eq!(textures.len(), 2);
    for (shader, texture_name) in textures.iter().zip(["roof", "wall"]) {
        let tex = shader.textures[0].as_ref().unwrap();
        let sys = &container.sys;
        let link = americasm_assetconv::rsc::read_u64(sys, tex.desc_offset);
        assert_eq!(link & 7, 5, "texture needs a pool key, not a string");
        let next = americasm_assetconv::rsc::decode_sys_ptr(link & !7, sys.len()).unwrap();
        assert_eq!(americasm_assetconv::rsc::read_u64(sys, next), 6);
        let key = americasm_assetconv::texture::custom_texture_key("test_prop", texture_name);
        assert_eq!(
            americasm_assetconv::rsc::read_u64(sys, tex.desc_offset + 8),
            key
        );
    }
    let tex = textures[1].textures[0].as_ref().unwrap();
    let mut broken = container.sys.clone();
    broken[tex.desc_offset] &= !7;
    // A name reference with a numeric payload must never pass diffuse-key verification.
    let parsed =
        americasm_assetconv::model::drawable::Drawable::parse(&broken, container.gfx.len(), 0)
            .unwrap();
    assert!(parsed.shader_group.unwrap().shaders[1].textures[0].is_none());
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(
        report.contains("meshes=1 vertices=3 triangles=1"),
        "{report}"
    );
    assert!(report.contains("textures=2 mips=4"), "{report}");
    assert!(!run(&dir, "out").status.success());
    for (at, bad) in [
        (1232, joaat_lower("BumpSampler")),
        (680, 4),
        (964, 3),
        (768, 0x5b),
        (480, 2),
        (1520, 1),
        (828, f32::NAN.to_bits()),
    ] {
        let original = mesh[at..at + 4].to_vec();
        set(&mut mesh, at, bad);
        fs::write(dir.join("shape.ydr"), resource(165, mesh.clone())).unwrap();
        let result = run(&dir, "bad");
        assert!(!result.status.success(), "accepted bad field {at}");
        assert!(!dir.join("bad").exists());
        mesh[at..at + 4].copy_from_slice(&original);
    }
    for i in (0..3).rev() {
        mesh.copy_within(800 + i * 36..836 + i * 36, 800 + i * 52);
        let start = 836 + i * 52;
        mesh[start..start + 16].fill(0);
        set(&mut mesh, start, 1f32.to_bits());
        set(&mut mesh, start + 12, 1f32.to_bits());
    }
    for (at, v) in [(664, 52), (768, 0x4059), (772, 0x5000034)] {
        set(&mut mesh, at, v);
    }
    fs::write(dir.join("shape.ydr"), resource(165, mesh)).unwrap();
    let result = run(&dir, "tangent");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = fs::read(dir.join("tangent/test_prop.zdr")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    let dr = americasm_assetconv::rsc::header::Rsc8Container::from_rsc8_bytes(&output).unwrap();
    for (i, expected) in [0.5, 0.5, 0.0].into_iter().enumerate() {
        let start = 32 + 4 * i;
        assert_eq!(
            f32::from_le_bytes(dr.sys[start..start + 4].try_into().unwrap()),
            expected
        );
    }
}

#[test]
fn loads_only_missing_images_from_parent_dictionary() {
    let dir = std::env::temp_dir().join(format!("assetconv-parent-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut parent = vec![0; 4096];
    dictionary(&mut parent, 0, "wall");
    fs::write(dir.join("parent.ytd"), resource(13, parent)).unwrap();
    let mut child = vec![0; 4096];
    dictionary(&mut child, 0, "other");
    fs::write(dir.join("surface.ytd"), resource(13, child)).unwrap();
    fs::write(dir.join("shape.ydr"), resource(165, triangle())).unwrap();
    assert!(!run(&dir, "out").status.success());
    assert!(!dir.join("out").exists());
    let result = Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .current_dir(&dir)
        .args([
            "building",
            "test_prop",
            "shape.ydr",
            "surface.ytd",
            "out",
            "parent.ytd",
        ])
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        String::from_utf8(result.stdout)
            .unwrap()
            .contains("textures=3 mips=6")
    );
}

#[test]
fn emits_texture_streaming_areas_and_bounds_for_each_mesh() {
    use americasm_assetconv::rsc::{decode_sys_ptr, read_f32, read_u16, read_u32, read_u64};
    let dir = std::env::temp_dir().join(format!("assetconv-streaming-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut tex = vec![0; 4096];
    dictionary(&mut tex, 0, "wall");
    fs::write(dir.join("surface.ytd"), resource(13, tex)).unwrap();
    let mut mesh = triangle();
    // Increasing U by 0.5 and V by 0.25 gives 1/8 the area of the world triangle.
    set(&mut mesh, 800 + 36 + 28, (-4.75_f32).to_bits());
    set(&mut mesh, 800 + 72 + 32, 1.0_f32.to_bits());
    fs::write(dir.join("shape.ydr"), resource(165, mesh)).unwrap();
    let result = run(&dir, "out");
    let bytes = fs::read(dir.join("out/test_prop.zdr")).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let rsc = americasm_assetconv::rsc::header::Rsc8Container::from_rsc8_bytes(&bytes).unwrap();
    let s = &rsc.sys;
    let ptr =
        |at| decode_sys_ptr(read_u64(s, at), s.len()).expect("absent texture streaming table");
    let table = ptr(0xb0);
    assert_eq!(read_u32(s, 0xb8), 0x103);
    for (i, count) in [4, 1, 1, 1, 1].into_iter().enumerate() {
        let header = table + i * 16;
        assert_eq!(read_u16(s, header + 8), count);
        assert_eq!(read_u16(s, header + 10), count);
        let start = ptr(header);
        match i {
            0 => assert_eq!(
                [0, 4, 8, 12].map(|j| read_f32(s, start + j)),
                [8., 0., 0., 0.]
            ),
            1..=3 => assert_eq!(read_u32(s, start), 1 << 16),
            _ => {
                assert_eq!(
                    [0, 4, 8, 16, 20, 24].map(|j| read_f32(s, start + j)),
                    [0., 0., 0., 1., 1., 0.]
                );
                assert_eq!([32, 52, 72].map(|j| read_f32(s, start + j)), [1.; 3]);
            }
        }
    }
}

#[test]
fn selects_a_static_drawable_by_dictionary_hash() {
    use americasm_assetconv::{building::read_static, rsc7::decode};
    let mut d = triangle();
    // Two entries, only the requested one has a drawable. Its offsets are
    // relative to the resource, not to the dictionary member.
    d.copy_within(0..96, 1712);
    d[..96].fill(0);
    sys(&mut d, 32, 144);
    sys(&mut d, 48, 160);
    set(&mut d, 40, 0x20002);
    set(&mut d, 56, 0x20002);
    set(&mut d, 144, 42);
    set(&mut d, 148, 65);
    sys(&mut d, 160, 1872);
    sys(&mut d, 168, 1712);
    let src = decode(&resource(165, d.clone()), 165).unwrap();
    let part = read_static(&src, Some(65)).unwrap();
    assert_eq!(part.meshes.len(), 1);
    assert_eq!(part.meshes[0].triangles, [[0, 1, 2]]);
    assert_eq!(part.materials[1].diffuse, "wall");
    assert!(read_static(&src, Some(42)).is_err());
    assert!(read_static(&src, Some(72)).is_err());
    set(&mut d, 144, 65);
    let bad = decode(&resource(165, d), 165).unwrap();
    assert!(read_static(&bad, Some(65)).is_err());
}

#[test]
fn batches_dictionary_instances_into_one_distant_tile_with_a_shared_pool() {
    use americasm_assetconv::{
        model::{drawable::Drawable, ztyp::ZtypDocument},
        rsc::{header::Rsc8Container, read_f32},
        texture::TtpfPool,
    };
    let dir = std::env::temp_dir().join(format!("assetconv-tiles-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut dict = vec![0; 4096];
    dictionary(&mut dict, 0, "wall");
    dictionary(&mut dict, 512, "roof");
    sys(&mut dict, 88, 608);
    set(&mut dict, 68, joaat_lower("roof"));
    for at in [40, 56] {
        set(&mut dict, at, 0x20002);
    }
    fs::write(dir.join("surface.ytd"), resource(13, dict)).unwrap();
    let mut d = triangle();
    d.copy_within(0..96, 1712);
    d[..96].fill(0);
    sys(&mut d, 32, 144);
    sys(&mut d, 48, 160);
    set(&mut d, 40, 0x10001);
    set(&mut d, 56, 0x10001);
    set(&mut d, 144, 42);
    sys(&mut d, 160, 1712);
    fs::write(dir.join("shape.ydd"), resource(165, d)).unwrap();
    let invoke = |src: &str| {
        fs::write(dir.join("jobs.tsv"), src).unwrap();
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&dir)
            .args(["pack", "sky", "jobs.tsv", "out"])
            .output()
            .unwrap()
    };
    let a = "west\t2500\tshape.ydd\t42\tsurface.ytd\t3\t5\t7\t0\t0\t0\t1\t1\t1\n";
    let b = "west\t2500\tshape.ydd\t42\tsurface.ytd\t10\t0\t0\t0\t0\t-1\t0\t2\t1\n";
    for bad in [
        a.replace("west", "../west"),
        a.replace("2500", "NaN"),
        a.replace("42", "43"),
        a.replace("\t0\t1\t1\t1", "\t0\t0\t1\t1"),
    ] {
        assert!(!invoke(&bad).status.success());
        assert!(!dir.join("out").exists());
    }
    let input = format!("{a}{b}{}", a.replace("west", "east"));
    let result = invoke(&input);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let out = dir.join("out");
    let rsc = Rsc8Container::from_rsc8_bytes(&fs::read(out.join("west.zdr")).unwrap()).unwrap();
    let dr = Drawable::parse(&rsc.sys, rsc.gfx.len(), 0).unwrap();
    assert_eq!(dr.lods[0].models[0].geometries.len(), 2);
    assert_eq!(dr.bounds.min, [3., -2., 0.]);
    assert_eq!(dr.bounds.max, [10., 6., 7.]);
    assert_eq!(read_f32(&rsc.sys, 0x70), 2500.);
    let doc = ZtypDocument::parse_rsc8(&fs::read(out.join("west.ztyp")).unwrap()).unwrap();
    assert_eq!(doc.archetypes[0].lod_dist, 2500.);
    assert_eq!(doc.archetypes[0].bb_max, dr.bounds.max);
    let pool = TtpfPool::open(out.join("sky.ttpf")).unwrap();
    assert_eq!(pool.len(), 1);
    assert!(out.join("east.zdr").exists());
    assert!(!invoke(&input).status.success());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn separates_distant_faces_without_losing_positions_or_materials() {
    use americasm_assetconv::{model::drawable::Drawable, rsc::header::Rsc8Container};
    let mut d = triangle();
    d.copy_within(800..908, 908);
    for (at, value) in [(600, 6), (604, 2), (608, 0x30006), (680, 6), (744, 6)] {
        set(&mut d, at, value);
    }
    sys(&mut d, 752, 2136);
    for i in 0..6 {
        let at = 800 + 36 * i;
        for k in 0..3 {
            let value = if i >= 3 { 500_f32 } else { 0.0 } + if i % 3 == k { 1.0 } else { 0.0 };
            set(&mut d, at + 4 * k, value.to_bits());
        }
        let idx = 2136 + i * 2;
        d[idx..idx + 2].copy_from_slice(&u16::try_from(i).unwrap().to_le_bytes());
    }
    let dir = std::env::temp_dir().join(format!("assetconv-extent-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut dict = vec![0; 4096];
    dictionary(&mut dict, 0, "wall");
    fs::write(dir.join("surface.ytd"), resource(13, dict)).unwrap();
    fs::write(dir.join("shape.ydr"), resource(165, d)).unwrap();
    fs::write(
        dir.join("jobs.tsv"),
        "distant\t5000\tshape.ydr\t-\t-|surface.ytd\t0\t0\t0\t0\t0\t0\t1\t1\t1\n",
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .current_dir(&dir)
        .args(["pack", "sky", "jobs.tsv", "out"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(dir.join("out/distant.zdr")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    let rsc = Rsc8Container::from_rsc8_bytes(&bytes).unwrap();
    let dr = Drawable::parse(&rsc.sys, rsc.gfx.len(), 0).unwrap();
    let geo = &dr.lods[0].models[0].geometries;
    assert_eq!(geo.len(), 2);
    for (i, g) in geo.iter().enumerate() {
        assert_eq!(g.shader_index, 0);
        let verts = g.decode_vertices(&rsc.gfx).unwrap();
        assert_eq!(g.decode_indices(&rsc.gfx).unwrap().triangles, [[0, 1, 2]]);
        assert_eq!(
            verts.positions,
            if i == 0 {
                [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]
            } else {
                [[501., 500., 500.], [500., 501., 500.], [500., 500., 501.]]
            }
        );
        assert_eq!(verts.uvs[0], [[-5.25, 0.75]; 3]);
    }
}

#[test]
fn unused_vertex_channels_do_not_change_active_formats() {
    use americasm_assetconv::{building::read_static, rsc7::decode};
    let mut model = triangle();
    set(&mut model, 780, 0x77555555);
    let decode_model = |d: Vec<u8>| read_static(&decode(&resource(165, d), 165).unwrap(), None);
    let actual = decode_model(model.clone()).unwrap();
    let expected = decode_model(triangle()).unwrap();
    assert_eq!(actual.meshes[0].vertices, expected.meshes[0].vertices);
    // An incompatible UV0 type changes a consumed channel.
    set(&mut model, 776, 0x56996996);
    assert!(decode_model(model).is_err());
}

#[test]
fn repairs_only_broken_uvs_when_requested_in_the_manifest_job() {
    use americasm_assetconv::{model::drawable::Drawable, rsc::header::Rsc8Container};
    let dir = std::env::temp_dir().join(format!("assetconv-uv-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut dict = vec![0; 4096];
    dictionary(&mut dict, 0, "wall");
    fs::write(dir.join("surface.ytd"), resource(13, dict)).unwrap();
    fs::write(
        dir.join("jobs.tsv"),
        "test\t2500\tshape.ydr\t-\tsurface.ytd\t0\t0\t0\t0\t0\t0\t1\t1\t1\n",
    )
    .unwrap();
    let invoke = |d: Vec<u8>, flags: &[&str]| {
        fs::write(dir.join("shape.ydr"), resource(165, d)).unwrap();
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&dir)
            .args(["pack", "sky", "jobs.tsv", "out"])
            .args(flags)
            .output()
            .unwrap()
    };
    let mut d = triangle();
    set(&mut d, 864, f32::NAN.to_bits());
    set(&mut d, 868, f32::INFINITY.to_bits());
    assert!(!invoke(d.clone(), &[]).status.success());
    let mut corrupt = d.clone();
    set(&mut corrupt, 812, f32::NAN.to_bits());
    assert!(!invoke(corrupt, &["--repair-uv"]).status.success());
    assert!(!invoke(d.clone(), &["--unknown"]).status.success());
    assert!(!dir.join("out").exists());
    let result = invoke(d, &["--repair-uv"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        String::from_utf8(result.stdout)
            .unwrap()
            .contains("repaired_uvs=1")
    );
    let bytes = fs::read(dir.join("out/test.zdr")).unwrap();
    fs::remove_dir_all(dir).unwrap();
    let c = Rsc8Container::from_rsc8_bytes(&bytes).unwrap();
    let dr = Drawable::parse(&c.sys, c.gfx.len(), 0).unwrap();
    let v = dr.lods[0].models[0].geometries[0]
        .decode_vertices(&c.gfx)
        .unwrap();
    assert_eq!(v.uvs[0], [[-5.25, 0.75], [0.125, 0.], [-5.25, 0.75]]);
}

#[test]
fn preserves_legacy_explicit_alpha_and_bgra_bytes_in_the_pool() {
    use americasm_assetconv::texture::{TtpfPool, custom_texture_key};
    let dir = std::env::temp_dir().join(format!("assetconv-alpha-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("shape.ydr"), resource(165, triangle())).unwrap();
    for (legacy, dxgi, bytes) in [(0x33545844, 74, 16), (21, 87, 64)] {
        let mut d = vec![0; 4096];
        dictionary(&mut d, 0, "wall");
        set(&mut d, 96 + 80, 0x40004);
        set(&mut d, 96 + 88, legacy);
        set(&mut d, 96 + 92, 0x100);
        let mut source = resource(13, d);
        let begin = source.len() - 512;
        for (i, b) in source[begin..begin + bytes].iter_mut().enumerate() {
            *b = u8::try_from(i).unwrap();
        }
        fs::write(dir.join("surface.ytd"), &source).unwrap();
        let name = format!("out-{dxgi}");
        let result = run(&dir, &name);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let pool = TtpfPool::open(dir.join(name).join("test_prop.ttpf")).unwrap();
        let tex = pool
            .decode_by_key(custom_texture_key("test_prop", "wall"))
            .unwrap();
        assert_eq!(tex.format.to_dxgi(), dxgi);
        assert_eq!(tex.mips, [&source[begin..begin + bytes]]);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn scoped_texture_keys_keep_legacy_names_and_separate_slashes() {
    use americasm_assetconv::{codec::murmur3::murmur3_x64_128_lo, texture::custom_texture_key};
    for name in ["Wall", "wall ", " plaster.dds", "a.b"] {
        let combined = format!("sky/sub/{}", name.to_ascii_lowercase());
        assert_eq!(
            custom_texture_key("Sky/Sub", name),
            murmur3_x64_128_lo(combined.as_bytes(), 0)
        );
    }
    let slash = custom_texture_key("sky", "sub/wall");
    assert_eq!(slash, custom_texture_key("SKY", "Sub/WALL"));
    assert_ne!(slash, custom_texture_key("sky/sub", "wall"));
    assert_ne!(
        custom_texture_key("sky", "/wall"),
        custom_texture_key("sky", "wall")
    );
    assert_ne!(
        custom_texture_key("sky/", "wall"),
        custom_texture_key("sky", "wall")
    );
}

#[test]
fn scoped_texture_pixels_survive_a_dictionary_and_sampler_boundary_collision() {
    use americasm_assetconv::{
        model::drawable::Drawable, rsc::header::Rsc8Container, texture::TtpfPool,
    };
    let dir = std::env::temp_dir().join(format!("assetconv-scope-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    // An embedded member and an external dictionary can both resolve to
    // "sky/shape.ydd#0000002a/deck.ytd/wall" with simple slash concatenation.
    let mut d = triangle();
    d.copy_within(0..96, 1712);
    d[..96].fill(0);
    sys(&mut d, 32, 144);
    sys(&mut d, 48, 160);
    set(&mut d, 40, 0x10001);
    set(&mut d, 56, 0x10001);
    set(&mut d, 144, 42);
    sys(&mut d, 160, 1712);
    let embedded = "deck.ytd/wall";
    d[1520..1520 + embedded.len()].copy_from_slice(embedded.as_bytes());
    dictionary(&mut d, 3008, embedded);
    fs::write(dir.join("shape.ydd"), resource(165, d)).unwrap();
    fs::write(dir.join("shape.ydr"), resource(165, triangle())).unwrap();
    let mut external = vec![0; 4096];
    dictionary(&mut external, 0, "wall");
    let mut ytd = resource(13, external);
    let start = ytd.len() - 512;
    ytd[start..start + 24].fill(97);
    fs::create_dir(dir.join("shape.ydd#0000002a")).unwrap();
    fs::write(dir.join("shape.ydd#0000002a/deck.ytd"), ytd).unwrap();
    let rows = concat!(
        "first\t1500\tshape.ydd\t42\t-\t0\t0\t0\t0\t0\t0\t1\t1\t1\n",
        "second\t1500\tshape.ydr\t-\tshape.ydd#0000002a/deck.ytd\t2\t0\t0\t0\t0\t0\t1\t1\t1\n"
    );
    fs::write(dir.join("tiles.tsv"), rows).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .current_dir(&dir)
        .args(["pack", "sky", "tiles.tsv", "out"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let pool = TtpfPool::open(dir.join("out/sky.ttpf")).unwrap();
    for (tile, pixel) in [("first", 21), ("second", 97)] {
        let bytes = fs::read(dir.join(format!("out/{tile}.zdr"))).unwrap();
        let r = Rsc8Container::from_rsc8_bytes(&bytes).unwrap();
        let draw = Drawable::parse(&r.sys, r.gfx.len(), 0).unwrap();
        let shaders = draw.shader_group.unwrap().shaders;
        let key = shaders[0].textures[0].as_ref().unwrap().asset_key;
        assert_eq!(pool.decode_by_key(key).unwrap().mips[0][0], pixel, "{tile}");
    }
    assert_eq!(pool.len(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn embedded_textures_are_scoped_to_the_selected_dictionary_member() {
    use americasm_assetconv::texture::TtpfPool;
    let mut d = triangle();
    d.copy_within(0..96, 1712);
    d.copy_within(0..96, 1872);
    d.copy_within(256..288, 2016);
    sys(&mut d, 1872 + 16, 2016);
    d[..96].fill(0);
    sys(&mut d, 32, 144);
    sys(&mut d, 48, 160);
    set(&mut d, 40, 0x20002);
    set(&mut d, 56, 0x20002);
    set(&mut d, 144, 42);
    set(&mut d, 148, 65);
    sys(&mut d, 160, 1712);
    sys(&mut d, 168, 1872);
    dictionary(&mut d, 3008, "wall");
    dictionary(&mut d, 3424, "wall");
    sys(&mut d, 2024, 3424);
    set(&mut d, 3424 + 96 + 112, 0x60000020);
    let mut ydd = resource(165, d);
    let start = ydd.len() - 512;
    ydd[start + 32..start + 56].fill(88);
    let dir = std::env::temp_dir().join(format!("assetconv-embedded-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("shape.ydd"), ydd).unwrap();
    let row = "tile\t1200\tshape.ydd\t42\t-\t0\t0\t0\t0\t0\t0\t1\t1\t1\n";
    fs::write(
        dir.join("jobs.tsv"),
        format!("{row}{}", row.replace("42", "65")),
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .current_dir(&dir)
        .args(["pack", "sky", "jobs.tsv", "out"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let pool = TtpfPool::open(dir.join("out/sky.ttpf")).unwrap();
    assert_eq!(pool.len(), 2);
    let mut samples = [0, 1].map(|i| pool.decode_texture(i).unwrap().mips[0][0]);
    samples.sort();
    assert_eq!(samples, [21, 88]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn terrain_base_layer_uses_uv_zero_and_no_fake_tangent() {
    use americasm_assetconv::{building::read_static, rsc7::decode};
    for (flags, stride, channels) in [(0x1d9, 52usize, 6), (0xfd9, 76, 9)] {
        let mut d = triangle();
        sys(&mut d, 752, 2136);
        for at in [632, 672, 688] {
            sys(&mut d, at, 2208);
        }
        d.copy_within(960..966, 2136);
        for i in (0..3).rev() {
            let from = 800 + 36 * i;
            let to = 2208 + stride * i;
            d.copy_within(from..from + 36, to);
            for j in (36..stride).step_by(4) {
                set(&mut d, to + j, 42f32.to_bits());
            }
        }
        let size = u32::try_from(stride).unwrap();
        set(&mut d, 664, size);
        set(&mut d, 768, flags);
        set(&mut d, 772, size | (channels << 24));
        set(&mut d, 1232, joaat_lower("TextureSampler_layer0"));
        let src = decode(&resource(165, d), 165).unwrap();
        let part = read_static(&src, None).unwrap();
        assert_eq!(part.materials[1].diffuse, "wall");
        let v = &part.meshes[0].vertices;
        assert_eq!(v.uvs[0], [[-5.25, 0.75]; 3]);
        assert!(v.tangents.is_empty());
    }
}

#[test]
fn runtime_page_map_entries_cannot_overwrite_the_drawable_or_type_schema() {
    use americasm_assetconv::{
        building::read_static,
        model::{
            drawable::write_standalone_drawable,
            ztyp::{ZtypCloneSpec, build_synthetic_ztyp},
        },
        rsc::{
            decode_sys_ptr,
            header::{Rsc8Container, read_page_map_counts},
            read_u64,
        },
        rsc7::decode,
    };
    let src = decode(&resource(165, triangle()), 165).unwrap();
    let mut group = Vec::new();
    for _ in 0..600 {
        group.extend(read_static(&src, None).unwrap().meshes);
    }
    let dr = write_standalone_drawable("four_parts", &group, &[12, 34]).unwrap();
    assert!(dr.sys.len() > 65536 && dr.gfx.len() > 65536);
    let offset = |sys: &[u8], field| decode_sys_ptr(read_u64(sys, field), sys.len()).unwrap();
    let (page, sys, gfx) = read_page_map_counts(&dr.sys).unwrap();
    let end = page + 16 + 8 * usize::from(sys + gfx);
    let shaders = offset(&dr.sys, 0x10);
    let name = offset(&dr.sys, 0xa8);
    assert!(
        end <= shaders && end <= name,
        "page end {end:#x}, material {shaders:#x}, name {name:#x}"
    );
    let ztyp = build_synthetic_ztyp(&ZtypCloneSpec::for_prop("four_parts")).unwrap();
    let ty = Rsc8Container::from_rsc8_bytes(&ztyp).unwrap();
    let (page, sys, gfx) = read_page_map_counts(&ty.sys).unwrap();
    let members = offset(&ty.sys, offset(&ty.sys, 0x28) + 16);
    assert!(page + 16 + 8 * usize::from(sys + gfx) <= members);
}

#[test]
fn independent_pages_do_not_cut_through_gpu_or_system_allocations() {
    use americasm_assetconv::rsc::{BIG_CHUNK_UNIT as PAGE, relinker::SegmentBuilder};
    let mut b = SegmentBuilder::new();
    b.push_gfx(&vec![1; PAGE - 16]);
    b.alloc_sys(PAGE - 16);
    let at = b.push_gfx(&[9; 64]);
    let meta = b.alloc_sys(64);
    b.push_gfx(&[0; 16]);
    b.alloc_sys(32);
    let (sys, gfx) = b.finish();
    for (buf, off) in [(&sys, meta), (&gfx, at)] {
        let split = buf.len() / PAGE * PAGE;
        assert!(
            split <= off || split >= off + 64,
            "split {split} inside allocation at {off}"
        );
    }
    assert_eq!(gfx[at..at + 64], [9; 64]);
    // A natural boundary permits the tail to stay compact.
    let mut aligned = SegmentBuilder::new();
    aligned.alloc_sys(PAGE);
    aligned.alloc_sys(16);
    aligned.push_gfx(&vec![1; PAGE]);
    aligned.push_gfx(&[2; 16]);
    let (sys, gfx) = aligned.finish();
    assert_eq!((sys.len(), gfx.len()), (PAGE + 16, PAGE + 16));
}

#[test]
fn accepts_static_data_when_optional_vertex_alias_is_null() {
    use americasm_assetconv::{building::read_static, rsc7::decode};
    let mut d = triangle();
    set(&mut d, 672, 0);
    let load = |s: Vec<u8>| read_static(&decode(&resource(165, s), 165).unwrap(), None);
    let part = load(d.clone()).unwrap();
    assert_eq!(part.meshes[0].vertices.positions[1], [1., 0., 0.]);
    let mut missing = d.clone();
    set(&mut missing, 688, 0);
    assert!(load(missing).is_err());
    let mut conflict = d.clone();
    sys(&mut conflict, 632, 820);
    assert!(load(conflict).is_err());
    sys(&mut d, 672, 836);
    assert!(load(d).is_err());
}

#[test]
fn rigid_multichannel_layouts_read_first_uv_and_last_tangent() {
    use americasm_assetconv::{building::read_static, rsc7::decode};
    for (flags, stride) in [
        (0xd9u32, 44usize),
        (0x7d9, 68),
        (0x40d9, 60),
        (0x41d9, 68),
        (0x4c59, 68),
        (0x79, 40),
        (0x4079, 56),
    ] {
        let mut d = triangle();
        for at in [632, 672, 688] {
            sys(&mut d, at, 2208);
        }
        let uv = if flags & 0x20 != 0 { 32 } else { 28 };
        let tangent = [0.25f32, -0.75, 0.125, -1.0];
        for i in 0..3 {
            let from = 800 + 36 * i;
            let to = 2208 + stride * i;
            d.copy_within(from..from + 28, to);
            d[to + 28..to + stride].fill(0xff);
            d.copy_within(from + 28..from + 36, to + uv);
            if flags & 0x4000 != 0 {
                for (j, value) in tangent.iter().enumerate() {
                    set(&mut d, to + stride - 16 + 4 * j, value.to_bits());
                }
            }
        }
        let size = u32::try_from(stride).unwrap();
        set(&mut d, 664, size);
        set(&mut d, 768, flags);
        set(&mut d, 772, size | (flags.count_ones() << 24));
        let src = decode(&resource(165, d.clone()), 165).unwrap();
        let part = read_static(&src, None).unwrap();
        let v = &part.meshes[0].vertices;
        assert_eq!(v.uvs[0], [[-5.25, 0.75]; 3]);
        assert_eq!(v.colors[0], [[0x33, 0xaa, 0x55, 0xff]; 3]);
        if flags & 0x4000 != 0 {
            assert_eq!(v.tangents, [tangent; 3]);
        } else {
            assert!(v.tangents.is_empty());
        }
        set(&mut d, 772, size | ((flags.count_ones() + 1) << 24));
        let bad = decode(&resource(165, d), 165).unwrap();
        assert!(read_static(&bad, None).is_err());
    }
}

#[test]
fn separate_foliage_proxy_does_not_hide_or_replace_the_visible_mesh() {
    use americasm_assetconv::{building::read_static, rsc7::decode};
    let mut d = triangle();
    // Two models in the highest LOD. The first material belongs to the
    // auxiliary model. Reindex the visible one without changing its texture.
    set(&mut d, 328, 0x20002);
    sys(&mut d, 376, 2000);
    d.copy_within(400..448, 2000);
    sys(&mut d, 2032, 2080);
    set(&mut d, 2080, 0);
    set(&mut d, 444, 0xfd);
    set(&mut d, 2044, 0xe2);
    set(&mut d, 1032, 0xe5d7af85);
    set(&mut d, 1152, 1);
    let read = |bytes| read_static(&decode(&resource(165, bytes), 165).unwrap(), None);
    let part = read(d.clone()).unwrap();
    assert_eq!(part.meshes.len(), 1);
    assert_eq!(part.materials.len(), 1);
    assert_eq!(part.meshes[0].shader_index, 0);
    assert_eq!(part.materials[0].diffuse, "wall");

    let mut visible = d.clone();
    set(&mut visible, 2044, 0xfd);
    assert!(read(visible).is_err());
    let mut unknown = d.clone();
    set(&mut unknown, 1032, 123);
    assert!(read(unknown).is_err());
    set(&mut d, 444, 0xe2);
    assert!(read(d).is_err());
}

fn static_fragment(weighted: bool) -> Vec<u8> {
    let mut d = triangle();
    set(&mut d, 480, 0); // Use the primary drawable's embedded image.
    d.copy_within(0..96, 1712);
    d[..96].fill(0);
    sys(&mut d, 48, 1712);
    sys(&mut d, 1712 + 24, 1984);
    sys(&mut d, 1984 + 48, 2176);
    sys(&mut d, 1984 + 56, 2112);
    d[1984 + 94] = 3;
    d[2112..2118].copy_from_slice(&[255, 255, 0, 0, 1, 0]);
    for at in [1712 + 176, 2176, 2240, 2304] {
        for i in [0, 20, 40, 60] {
            set(&mut d, at + i, 1f32.to_bits());
        }
    }
    // Rotate around Z at the root, and around X at the grandchild.
    for (at, v) in [
        (2176, 0f32),
        (2180, 1.),
        (2192, -1.),
        (2196, 0.),
        (2224, 10.),
        (2232, 2.),
        (2288, 1.),
        (2292, 2.),
        (2296, 3.),
        (2324, 0.),
        (2328, 1.),
        (2340, -1.),
        (2344, 0.),
        (2352, -2.),
        (2356, 5.),
        (2360, 4.),
    ] {
        set(&mut d, at, v.to_bits());
    }
    if weighted {
        d[441] = 1;
        for i in (0..3).rev() {
            let from = 800 + i * 36;
            let to = 800 + i * 44;
            d.copy_within(from + 12..from + 36, to + 20);
            d.copy_within(from..from + 12, to);
            d[to + 12..to + 20].copy_from_slice(&[0, 0, 255, 0, 0, 0, 2, 0]);
        }
        for (at, value) in [(664, 44), (768, 0x5f), (772, 0x600002c)] {
            set(&mut d, at, value);
        }
    } else {
        d[443] = 2;
    }
    d
}

#[test]
fn packs_static_fragment_in_bind_pose_before_world_placement() {
    use americasm_assetconv::{model::drawable::Drawable, rsc::header::Rsc8Container};
    let dir = std::env::temp_dir().join(format!("assetconv-fragment-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let row = "west\t2500\tshape.YFT\t-\t-\t3\t5\t7\t0\t0\t0\t1\t1\t1\n";
    let invoke = |d: Vec<u8>, manifest: &str, out: &str| {
        fs::write(dir.join("shape.YFT"), resource(162, d)).unwrap();
        fs::write(dir.join("jobs.tsv"), manifest).unwrap();
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&dir)
            .args(["pack", "sky", "jobs.tsv", out])
            .output()
            .unwrap()
    };
    for (weighted, out) in [(false, "rigid"), (true, "bound")] {
        let result = invoke(static_fragment(weighted), row, out);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let bytes = fs::read(dir.join(out).join("west.zdr")).unwrap();
        let rsc = Rsc8Container::from_rsc8_bytes(&bytes).unwrap();
        let dr = Drawable::parse(&rsc.sys, rsc.gfx.len(), 0).unwrap();
        let v = dr.lods[0].models[0].geometries[0]
            .decode_vertices(&rsc.gfx)
            .unwrap();
        if weighted {
            assert_eq!(v.positions, [[3., 5., 7.], [4., 5., 7.], [3., 6., 7.]]);
            assert!(v.normals.iter().all(|n| n[2] > 0.99));
        } else {
            assert_eq!(v.positions, [[6., 4., 16.], [6., 5., 16.], [6., 4., 17.]]);
            assert!(v.normals.iter().all(|n| n[0] > 0.99));
        }
        assert_eq!(v.uvs[0], [[-5.25, 0.75]; 3]);
        assert_eq!(v.colors[0], [[0x33, 0xaa, 0x55, 0xff]; 3]);
    }
    for (weighted, offset, value) in [
        (false, 2116, 2),
        (false, 443, 3),
        (false, 1984 + 94, 0),
        (false, 1712 + 176 + 48 + 3, 64),
        (false, 441, 1),
        (false, 2176 + 4 + 3, 0),
        (true, 441, 0),
        (true, 818, 3),
        (true, 812, 67),
        (true, 814, 0),
    ] {
        let mut d = static_fragment(weighted);
        d[offset] = value;
        assert!(
            !invoke(d, row, "bad").status.success(),
            "accepted invalid field {offset}"
        );
        assert!(!dir.join("bad").exists());
    }
    assert!(
        !invoke(
            static_fragment(false),
            &row.replace("\t-\t-", "\t1\t-"),
            "bad"
        )
        .status
        .success()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn static_system_buffer_with_non_resource_geometry_cache() {
    use americasm_assetconv::{building::read_static, rsc7::decode};
    let mut d = triangle();
    set(&mut d, 672, 0);
    set(&mut d, 624, 36);
    set(&mut d, 632, 0x1234_5678);
    let load = |s: Vec<u8>| read_static(&decode(&resource(165, s), 165).unwrap(), None);
    let mesh = load(d.clone()).unwrap();
    assert_eq!(mesh.meshes[0].vertices.positions[1], [1., 0., 0.]);
    for (field, value) in [
        (624, 32),
        (688, 0),
        (688, 0x5000_0ff0),
        (632, 0x5000_0350),
        (632, 0x6000_0100),
        (632, 0),
        (672, 0x5000_0320),
        (632, 0x1234_5679),
    ] {
        let mut bad = d.clone();
        set(&mut bad, field, value);
        assert!(load(bad).is_err(), "field {field} = {value:#x}");
    }
}

#[test]
fn streamed_tile_preserves_small_diffuse_levels_and_marks_cutouts() {
    use americasm_assetconv::{
        model::drawable::Drawable,
        rsc::{header::Rsc8Container, read_u32},
        texture::TtpfPool,
    };
    let dir = std::env::temp_dir().join(format!("assetconv-materials-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut surface = vec![0; 4096];
    dictionary(&mut surface, 0, "wall");
    let mut raw = resource(13, surface);
    // One BC1 block in three-colour mode, eight transparent selectors.
    let g = 16 + 5 + 4096;
    raw[g..g + 8].copy_from_slice(&[0, 0, 255, 255, 255, 255, 0, 0]);
    fs::write(dir.join("surface.ytd"), &raw).unwrap();
    fs::write(dir.join("shape.ydr"), resource(165, triangle())).unwrap();
    fs::write(
        dir.join("jobs.tsv"),
        "west\t2500\tshape.ydr\t-\tsurface.ytd\t3\t5\t7\t0\t0\t0\t1\t1\t1\n",
    )
    .unwrap();
    let pack = |out: &str, opts: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&dir)
            .args(["pack", "sky", "jobs.tsv", out])
            .args(opts)
            .output()
            .unwrap()
    };
    let inspect = |out: &str| {
        let p = dir.join(out);
        let pool = TtpfPool::open(p.join("sky.ttpf")).unwrap();
        let c = Rsc8Container::from_rsc8_bytes(&fs::read(p.join("west.zdr")).unwrap()).unwrap();
        let parsed = Drawable::parse(&c.sys, c.gfx.len(), 0).unwrap();
        let shader = &parsed.shader_group.as_ref().unwrap().shaders[0];
        let key = shader.textures[0].as_ref().unwrap().asset_key;
        let img = pool.decode_by_key(key).unwrap();
        assert_eq!(
            img.mips[img.mips.len() - 2..],
            [raw[g..g + 32].to_vec(), raw[g + 32..g + 48].to_vec()]
        );
        (
            pool.records[0].non_tail,
            shader.render_bucket,
            shader.bucket_mask,
            read_u32(&c.sys, 128),
        )
    };
    assert!(pack("literal", &[]).status.success());
    assert_eq!(inspect("literal"), (0, 0, 0xff01, 0xff01));
    let out = pack("stream", &["--stream-materials"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (n, b, m, d) = inspect("stream");
    assert!(n > 0);
    assert_eq!((b, m, d), (3, 0xff08, 0xff08));
    assert!(
        pack("repair", &["--repair-uv", "--stream-materials"])
            .status
            .success()
    );
    assert_eq!(inspect("repair"), inspect("stream"));
    assert!(
        !pack("bad", &["--stream-materials", "--stream-materials"])
            .status
            .success()
    );
    assert!(!dir.join("bad").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn diffuse_props_store_xyz_normals_independent_of_uv_tangents() {
    use americasm_assetconv::{
        building::read_static,
        model::drawable::{Drawable, write_standalone_drawable},
        rsc::read_u32,
        rsc7::decode,
    };
    let src = decode(&resource(165, triangle()), 165).unwrap();
    let mut part = read_static(&src, None).unwrap();
    let mesh = &mut part.meshes[0];
    mesh.shader_index = 0;
    mesh.vertices.normals = vec![[0., 0., 1.]; 3];
    // Opposite UV directions on mirrored lanes must not change the shading normal.
    mesh.vertices.tangents = vec![[0., 1., 0., 1.], [0., -1., 0., -1.], [1., 0., 0., 1.]];
    let raw = write_standalone_drawable("asphalt", &part.meshes, &[1]).unwrap();
    let doc = Drawable::parse(&raw.sys, raw.gfx.len(), 0).unwrap();
    let g = &doc.lods[0].models[0].geometries[0];
    // Independent wire values for the basic one-texture effect on a flat floor.
    assert_eq!(g.layout.formats[4], 24);
    let stream = g.layout.offsets[4] as usize;
    let header = read_u32(&raw.gfx, g.vb_gfx_offset + 8);
    assert_eq!(header & 255, 0x27);
    assert_eq!((header >> 8) * 2, g.layout.offsets[4]);
    for i in 0..3 {
        assert_eq!(
            read_u32(&raw.gfx, g.vb_gfx_offset + stream + 4 * i),
            0x3ff8_0200
        );
    }
    let decoded = g.decode_vertices(&raw.gfx).unwrap();
    assert!(decoded.normals.iter().all(|n| n[2] > 0.999));
    assert!(decoded.tangents.is_empty());
    assert_eq!(decoded.uvs, part.meshes[0].vertices.uvs);
    assert_eq!(decoded.colors, part.meshes[0].vertices.colors);
    let (buffer, layout) = americasm_assetconv::model::geometry::encode_soa_vertices(&decoded);
    assert_eq!(layout.formats[4], g.layout.formats[4]);
    assert_eq!(read_u32(&buffer, stream), 0x3ff8_0200);
    let mut broken = g.clone();
    broken.layout.formats[4] = 41;
    assert!(broken.decode_vertices(&raw.gfx).is_err());
}

#[test]
fn joins_compatible_placements_without_merging_unrelated_surfaces() {
    use americasm_assetconv::{model::drawable::Drawable, rsc::header::Rsc8Container};
    let dir = std::env::temp_dir().join(format!("assetconv-merge-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut surface = vec![0; 4096];
    dictionary(&mut surface, 0, "wall");
    fs::write(dir.join("surface.ytd"), resource(13, surface)).unwrap();
    fs::write(dir.join("wall.ydr"), resource(165, triangle())).unwrap();
    let mut other = triangle();
    set(&mut other, 480, 0);
    fs::write(dir.join("roof.ydr"), resource(165, other)).unwrap();
    let mut rows = String::new();
    for (name, dict, offset) in [
        ("wall", "surface.ytd", 0),
        ("roof", "-", 0),
        ("wall", "surface.ytd", 10),
        ("wall", "surface.ytd", 200),
    ] {
        rows += &format!(
            "tile\t2000\t{name}.ydr\t-\t{dict}\t{offset}\t{offset}\t{offset}\t0\t0\t0\t1\t1\t1\n"
        );
    }
    fs::write(dir.join("jobs.tsv"), rows).unwrap();
    let run_pack = |output: &str, flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&dir)
            .args(["pack", "test", "jobs.tsv", output])
            .args(flags)
            .output()
            .unwrap()
    };
    let before = run_pack("single", &["--stream-materials"]);
    assert!(
        before.status.success(),
        "{}",
        String::from_utf8_lossy(&before.stderr)
    );
    let after = run_pack(
        "batch",
        &["--merge-static", "--stream-materials", "--repair-uv"],
    );
    assert!(
        after.status.success(),
        "{}",
        String::from_utf8_lossy(&after.stderr)
    );
    let decode = |name: &str| {
        let c = Rsc8Container::from_rsc8_bytes(&fs::read(dir.join(name).join("tile.zdr")).unwrap())
            .unwrap();
        let d = Drawable::parse(&c.sys, c.gfx.len(), 0).unwrap();
        let m = &d.lods[0].models[0].geometries;
        let mut faces = Vec::new();
        for g in m {
            let v = g.decode_vertices(&c.gfx).unwrap();
            let key = d.shader_group.as_ref().unwrap().shaders[usize::from(g.shader_index)]
                .textures[0]
                .as_ref()
                .unwrap()
                .asset_key;
            for tri in g.decode_indices(&c.gfx).unwrap().triangles {
                faces.push((
                    key,
                    tri.map(|i| {
                        let i = usize::try_from(i).unwrap();
                        (
                            v.positions[i].map(|p| (p * 1000.).round() as i32),
                            v.normals[i].map(f32::to_bits),
                            v.uvs[0][i].map(f32::to_bits),
                            v.colors[0][i],
                        )
                    }),
                ));
            }
        }
        faces.sort();
        (m.len(), faces, d.bounds)
    };
    let (a, orig, orig_box) = decode("single");
    let (b, merged, merged_box) = decode("batch");
    assert_eq!((a, b), (4, 3));
    assert_eq!(orig, merged);
    assert_eq!(orig_box, merged_box);
    assert!(
        !run_pack("bad", &["--merge-static", "--merge-static"])
            .status
            .success()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn splits_long_index_lists_without_losing_faces() {
    use americasm_assetconv::{building::read_static, rsc7::decode};
    let mut d = triangle();
    let count = 27_180u32;
    set(&mut d, 600, count * 3);
    set(&mut d, 604, count);
    set(&mut d, 744, count * 3);
    sys(&mut d, 752, 4096);
    for face in 0..count {
        for corner in 0..3 {
            d.extend(u16::try_from((face + corner) % 3).unwrap().to_le_bytes());
        }
    }
    let encode = |mut body: Vec<u8>| {
        body.resize(262144 + 512, 0);
        let mut file = b"RSC7".to_vec();
        for field in [165u32, 32 << 17, 1 << 27] {
            file.extend(field.to_le_bytes());
        }
        let mut blocks = body.chunks(65_535).peekable();
        while let Some(block) = blocks.next() {
            let n = u16::try_from(block.len()).unwrap();
            file.push(u8::from(blocks.peek().is_none()));
            file.extend(n.to_le_bytes());
            file.extend((!n).to_le_bytes());
            file.extend(block);
        }
        decode(&file, 165).unwrap()
    };
    let part = read_static(&encode(d.clone()), None).unwrap();
    assert_eq!(part.meshes.len(), 2);
    let mut seen = 0;
    for mesh in part.meshes {
        assert_eq!(mesh.shader_index, 1);
        assert!(mesh.triangles.len() * 3 <= usize::from(u16::MAX));
        for face in mesh.triangles {
            for (corner, idx) in face.into_iter().enumerate() {
                let k = (seen + corner) % 3;
                let p = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]][k];
                assert_eq!(mesh.vertices.positions[idx as usize], p);
                assert_eq!(mesh.vertices.uvs[0][idx as usize], [-5.25, 0.75]);
            }
            seen += 1;
        }
    }
    assert_eq!(seen, count as usize);
    let end = d.len() - 2;
    d[end] = 3;
    assert!(read_static(&encode(d), None).is_err());
}

#[test]
fn freezes_weighted_drawables_only_with_consistent_binding_data() {
    use americasm_assetconv::{building::read_static, rsc7::decode};
    let read = |s: Vec<u8>| read_static(&decode(&resource(165, s), 165).unwrap(), None);
    let mut d = static_fragment(true);
    d.copy_within(1712..1808, 0);
    sys(&mut d, 512 + 104, 2600);
    d[512 + 114] = 3;
    d[2600..2606].copy_from_slice(&[0, 0, 1, 0, 2, 0]);
    let rig = read(d.clone()).unwrap();
    let v = &rig.meshes[0].vertices;
    assert_eq!(v.positions, [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]);
    assert_eq!(v.normals, [[0., 0., 1.]; 3]);
    assert_eq!(v.uvs[0], [[-5.25, 0.75]; 3]);
    for (at, bad) in [(2604, 3), (626, 2), (818, 3), (443, 1), (441, 0)] {
        let mut invalid = d.clone();
        invalid[at] = bad;
        assert!(read(invalid).is_err(), "accepted invalid byte at {at}");
    }
    set(&mut d, 24, 0);
    assert!(read(d.clone()).is_err());
    d[441] = 0;
    set(&mut d, 616, 0);
    d[626] = 0;
    d[812..820].copy_from_slice(&[127, 64, 32, 32, 1, 2, 3, 4]);
    let loose = read(d.clone()).unwrap();
    let surface = &loose.meshes[0].vertices;
    assert_eq!(surface.positions, v.positions);
    assert_eq!(surface.colors[0], v.colors[0]);
    assert_eq!(surface.uvs[0], v.uvs[0]);
    assert!(surface.blend_indices.is_empty() && surface.blend_weights.is_empty());
    d[815] = 31;
    assert!(read(d).is_err());
}

#[test]
fn shared_tiles_resolve_names_per_dictionary_and_reject_missing_links() {
    use americasm_assetconv::{model::drawable::Drawable, rsc::header::Rsc8Container};
    let dir = std::env::temp_dir().join(format!("assetconv-shared-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("arch.ydr"), resource(165, triangle())).unwrap();
    let mut rows = String::new();
    for (name, dictionaries) in [("north", "red|blue"), ("south", "blue|red")] {
        rows += &format!("{name}\t2500\tarch.ydr\t-\t{dictionaries}\t0\t0\t0\t0\t0\t0\t1\t1\t1\n");
    }
    fs::write(dir.join("tiles.tsv"), rows).unwrap();
    let invoke = |table: &str, out: &str| {
        fs::write(dir.join("keys.tsv"), table).unwrap();
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&dir)
            .args([
                "pack",
                "test",
                "tiles.tsv",
                out,
                "--shared-materials",
                "keys.tsv",
                "--merge-static",
            ])
            .output()
            .unwrap()
    };
    let table = "red\twall\t000000000000001a\t1\nblue\twall\t000000000000002b\t0\n";
    let ok = invoke(table, "tile");
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    for (name, key, bucket) in [("north", 0x1a, 3), ("south", 0x2b, 0)] {
        let bytes = fs::read(dir.join(format!("tile/{name}.zdr"))).unwrap();
        let r = Rsc8Container::from_rsc8_bytes(&bytes).unwrap();
        let d = Drawable::parse(&r.sys, r.gfx.len(), 0).unwrap();
        let group = d.shader_group.unwrap();
        assert_eq!(group.shaders.len(), 1);
        let sh = &group.shaders[0];
        assert_eq!(sh.textures[0].as_ref().unwrap().asset_key, key);
        assert_eq!(sh.render_bucket, bucket);
    }
    assert!(!dir.join("tile/test.ttpf").exists());
    for bad in [
        table.replace("wall", "roof"),
        format!("{table}red\twall\t0000000000000001\t0\n"),
        table.replace("2b", "1a"),
        table.replace("1a", "00"),
        table.replace("1a", "xy"),
        table.replace("\t1\n", "\t3\n"),
    ] {
        assert!(!invoke(&bad, "bad").status.success());
        assert!(!dir.join("bad").exists());
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn distant_textures_only_raise_the_first_uv_streaming_area() {
    use americasm_assetconv::rsc::{
        decode_sys_ptr, header::Rsc8Container, read_f32, read_u64, write_f32,
    };
    let dir = std::env::temp_dir().join(format!("assetconv-far-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    // Five flat surfaces, one tall facade, and one with a large measured ratio.
    let mut rows = String::new();
    let cases = [
        ("small", 1., 0., 256.),
        ("post", 6., 0., 1600.),
        ("roof", 23., 0., 6400.),
        ("wall", 1., 36., 23500.),
        ("deck", 86., 0., 23500.),
        ("edge", 5., 0., 256.),
        ("fine", 1., 0., 65536.),
    ];
    for (name, width, height, _) in cases {
        let mut shape = triangle();
        write_f32(&mut shape, 800 + 36, width);
        write_f32(&mut shape, 800 + 72 + 8, height);
        let step = if name == "fine" { 1. / 256. } else { 1. };
        write_f32(&mut shape, 800 + 36 + 28, -5.25 + step);
        write_f32(&mut shape, 800 + 72 + 32, 0.75 + step);
        fs::write(dir.join(format!("{name}.ydr")), resource(165, shape)).unwrap();
        rows += &format!("{name}\t2500\t{name}.ydr\t-\tred\t0\t0\t0\t0\t0\t0\t1\t1\t1\n");
    }
    // Gaps between independent placements must not raise the demand tier.
    // The strongest member still wins in either order.
    for (tile, first, second) in [
        ("spread", "small", "small"),
        ("forward", "small", "roof"),
        ("reverse", "roof", "small"),
    ] {
        for (model, x) in [(first, 0), (second, 86)] {
            rows += &format!("{tile}\t2500\t{model}.ydr\t-\tred\t{x}\t0\t0\t0\t0\t0\t1\t1\t1\n");
        }
    }
    fs::write(dir.join("tiles.tsv"), rows).unwrap();
    fs::write(dir.join("keys.tsv"), "red\twall\t000000000000001a\t1\n").unwrap();
    let run = |out: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&dir)
            .args([
                "pack",
                "test",
                "tiles.tsv",
                out,
                "--shared-materials",
                "keys.tsv",
                "--merge-static",
                "--repair-uv",
            ])
            .args(extra)
            .output()
            .unwrap()
    };
    let baseline = run("baseline", &[]);
    assert!(
        baseline.status.success(),
        "{}",
        String::from_utf8_lossy(&baseline.stderr)
    );
    let distant = run("distant", &["--distant-textures"]);
    assert!(
        distant.status.success(),
        "{}",
        String::from_utf8_lossy(&distant.stderr)
    );
    for (name, _, _, floor) in cases.into_iter().chain([
        ("spread", 0., 0., 256.),
        ("forward", 0., 0., 6400.),
        ("reverse", 0., 0., 6400.),
    ]) {
        let read =
            |folder: &str, ext: &str| fs::read(dir.join(format!("{folder}/{name}.{ext}"))).unwrap();
        let mut before = Rsc8Container::from_rsc8_bytes(&read("baseline", "zdr")).unwrap();
        let after = Rsc8Container::from_rsc8_bytes(&read("distant", "zdr")).unwrap();
        let ptr = |at| decode_sys_ptr(read_u64(&before.sys, at), before.sys.len()).unwrap();
        let area = ptr(ptr(0xb0));
        if name == "small" || name == "spread" {
            assert_eq!(read_f32(&before.sys, area), 1.);
        }
        let count = americasm_assetconv::rsc::read_u16(&before.sys, ptr(0xb0) + 8);
        assert_eq!(count, 4, "{name} should have one geometry");
        assert_eq!(read_f32(&after.sys, area), floor, "{name}");
        write_f32(&mut before.sys, area, floor);
        assert_eq!(before.sys, after.sys);
        assert_eq!(before.gfx, after.gfx);
        assert_eq!(read("baseline", "ztyp"), read("distant", "ztyp"));
    }
    assert!(
        !run("bad", &["--distant-textures", "--distant-textures"])
            .status
            .success()
    );
    assert!(!dir.join("bad").exists());
    fs::remove_dir_all(dir).unwrap();
}

/// Bound header: type at +0x10, AABB max at +0x20 and min at +0x30.
fn bound(data: &mut [u8], at: usize, kind: u8, min: [f32; 3], max: [f32; 3]) {
    data[at + 16] = kind;
    for i in 0..3 {
        set(data, at + 32 + 4 * i, max[i].to_bits());
        set(data, at + 48 + 4 * i, min[i].to_bits());
    }
}

fn bundle(dir: &Path, name: &str, output: &str, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .current_dir(dir)
        .args(["bundle", name, "shape.ydr", "surface.ytd", output])
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn bundles_a_stream_resource_and_checks_collision() {
    use americasm_assetconv::{model::ztyp::ZtypDocument, texture::TtpfPool};
    let dir = std::env::temp_dir().join(format!("assetconv-bundle-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut tex = vec![0; 4096];
    dictionary(&mut tex, 0, "wall");
    fs::write(dir.join("surface.ytd"), resource(13, tex)).unwrap();
    // The drawable carries a box bound at +0xC8 around the triangle.
    let mut mesh = triangle();
    sys(&mut mesh, 200, 3584);
    bound(&mut mesh, 3584, 3, [0., 0., -0.5], [1., 1., 0.5]);
    fs::write(dir.join("shape.ydr"), resource(165, mesh.clone())).unwrap();
    let result = bundle(&dir, "test_prop", "res", &[]);
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(stdout.contains("source_collision=box(3)_ok"), "{stdout}");
    assert!(
        stdout.contains("resource=test_prop stream_assets=3 collision_checked=embedded:box(3) collision_converted=no"),
        "{stdout}"
    );
    let manifest = fs::read_to_string(dir.join("res/resource.toml")).unwrap();
    assert!(manifest.contains("name = \"test_prop\"\nversion = \"1.0.0\""));
    assert!(manifest.contains(
        "assets = [\"stream/test_prop.zdr\", \"stream/test_prop.ztyp\", \"stream/test_prop.ttpf\"]"
    ));
    let mut listed: Vec<_> = fs::read_dir(dir.join("res/stream"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        ["test_prop.ttpf", "test_prop.zdr", "test_prop.ztyp"]
    );
    let ztyp = ZtypDocument::parse_rsc8(&fs::read(dir.join("res/stream/test_prop.ztyp")).unwrap())
        .unwrap();
    assert_eq!(ztyp.archetypes[0].bb_max, [1., 1., 0.]);
    let pool = TtpfPool::open(dir.join("res/stream/test_prop.ttpf")).unwrap();
    assert_eq!(pool.len(), 2);
    assert!(!bundle(&dir, "test_prop", "res", &[]).status.success());
    assert!(!bundle(&dir, "con", "device", &[]).status.success());
    assert!(!dir.join("device").exists());

    let mut ybn = vec![0; 4096];
    bound(&mut ybn, 0, 10, [-1.; 3], [2.; 3]);
    fs::write(dir.join("near.ybn"), resource(43, ybn.clone())).unwrap();
    let result = bundle(&dir, "test_prop", "near", &["near.ybn"]);
    assert!(
        String::from_utf8_lossy(&result.stdout)
            .contains("collision_checked=embedded:box(3) ybn:composite(10)"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    bound(&mut ybn, 0, 10, [10.; 3], [11.; 3]);
    fs::write(dir.join("far.ybn"), resource(43, ybn)).unwrap();
    let result = bundle(&dir, "test_prop", "far", &["far.ybn"]);
    assert!(String::from_utf8_lossy(&result.stderr).contains("does not overlap"));
    assert!(!dir.join("far").exists());

    bound(&mut mesh, 3584, 3, [0., 0., 5.], [1., 1., 0.5]);
    fs::write(dir.join("shape.ydr"), resource(165, mesh)).unwrap();
    let result = bundle(&dir, "test_prop", "inverted", &[]);
    assert!(String::from_utf8_lossy(&result.stderr).contains("embedded bound is inverted"));
    assert!(!dir.join("inverted").exists());
    fs::remove_dir_all(dir).unwrap();
}

/// The triangle source with shaders named `spec` and `emissive`: high and low detail LODs on
/// `emissive`, and with `medium` a medium LOD, a second model of the same geometry on `spec`.
fn lod_source(medium: bool) -> Vec<u8> {
    let mut d = triangle();
    set(&mut d, 1024 + 8, joaat_lower("spec"));
    set(&mut d, 1088 + 8, joaat_lower("emissive"));
    if medium {
        sys(&mut d, 88, 1600);
        sys(&mut d, 1600, 1616);
        set(&mut d, 1608, 0x10001);
        sys(&mut d, 1616, 1632);
        sys(&mut d, 1632 + 8, 464);
        set(&mut d, 1632 + 16, 0x10001);
        sys(&mut d, 1632 + 32, 1680);
    }
    sys(&mut d, 96, 320);
    d
}

/// A drawable template from the existing writer: three shaders with texture keys 0x11, 0x22
/// and 0x33, one model with a geometry on shaders 0 and 2, its LOD list at `levels`, and LOD
/// distances 4, 8 and 9998 m.
fn glow_container(levels: &[usize]) -> americasm_assetconv::rsc::header::Rsc8Container {
    use americasm_assetconv::model::{
        drawable::{DrawableMeshInput, write_standalone_drawable},
        geometry::{DecodedVertices, compute_pos_quantisation},
    };
    use americasm_assetconv::rsc::{read_u64, write_f32, write_u64};
    let positions = vec![[0., 0., 0.], [0.067, 0., 0.], [0., 0., 0.145]];
    let (pos_bias, pos_scale, thin_axis) = compute_pos_quantisation(&positions);
    let mesh = |shader_index: u16| DrawableMeshInput {
        vertices: DecodedVertices {
            positions: positions.clone(),
            normals: vec![[0., 1., 0.]; 3],
            tangents: vec![],
            uvs: [vec![[0., 0.], [1., 0.], [0., 1.]], vec![], vec![], vec![]],
            colors: [vec![[255; 4]; 3], vec![], vec![]],
            blend_weights: vec![],
            blend_indices: vec![],
            second_tangents: vec![],
            has_slot33: false,
            pos_bias,
            pos_scale,
            thin_axis,
            uv_scale: 4.,
        },
        triangles: vec![[0, 1, 2]],
        shader_index,
    };
    let meshes = [mesh(0), mesh(2)];
    let mut container =
        write_standalone_drawable("glow_template", &meshes, &[0x11, 0x22, 0x33]).unwrap();
    let lod = read_u64(&container.sys, 0x50);
    for (level, distance) in [4., 8., 9998.].into_iter().enumerate() {
        let pointer = if levels.contains(&level) { lod } else { 0 };
        write_u64(&mut container.sys, 0x50 + 8 * level, pointer);
        write_f32(&mut container.sys, 0x70 + 4 * level, distance);
    }
    container
}

fn glow_template(levels: &[usize]) -> Vec<u8> {
    glow_container(levels).to_rsc8_bytes().unwrap()
}

/// The glow template with a second model in its LOD list, the first one again.
fn two_model_template() -> Vec<u8> {
    use americasm_assetconv::rsc::{header::Rsc8Container, read_u64, write_u16, write_u64};
    let container = glow_container(&[0]);
    let lod = read_u64(&container.sys, 0x50) as usize - 0x5000_0000;
    let models = read_u64(&container.sys, lod) as usize - 0x5000_0000;
    let model = read_u64(&container.sys, models);
    let (mut sys, array) = (container.sys.clone(), container.sys.len());
    sys.extend([0; 16]);
    write_u64(&mut sys, array, model);
    write_u64(&mut sys, array + 8, model);
    write_u64(&mut sys, lod, 0x5000_0000 + array as u64);
    write_u16(&mut sys, lod + 8, 2);
    Rsc8Container::from_segments(container.header.version, sys, container.gfx)
        .unwrap()
        .to_rsc8_bytes()
        .unwrap()
}

fn replace(dir: &Path, manifest: &str, output: &str) -> std::process::Output {
    fs::write(dir.join("manifest.tsv"), manifest).unwrap();
    Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .current_dir(dir)
        .args(["replace", "bnana_phone", "manifest.tsv", output])
        .output()
        .unwrap()
}

#[test]
fn replaces_a_drawable_templates_geometry_and_keeps_its_textures() {
    use americasm_assetconv::{model::drawable::Drawable, rsc::header::Rsc8Container};
    let dir = std::env::temp_dir().join(format!("assetconv-replace-{}", std::process::id()));
    fs::create_dir_all(dir.join("templates")).unwrap();
    fs::write(dir.join("screen.ydr"), resource(165, lod_source(true))).unwrap();
    fs::write(dir.join("templates/glow.zdr"), glow_template(&[0, 1, 2])).unwrap();
    let row = "templates/glow.zdr\tscreen.ydr\t-\tspec=0,emissive=2\n";
    let result = replace(&dir, &format!("# glow\n\n{row}"), "out");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let toml = fs::read_to_string(dir.join("out/resource.toml")).unwrap();
    let bytes = fs::read(dir.join("out/stream/glow.zdr")).unwrap();
    let mut entries: Vec<_> = fs::read_dir(dir.join("out/stream"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    entries.sort();
    let report = String::from_utf8(result.stdout).unwrap();
    fs::remove_dir_all(&dir).unwrap();

    assert!(toml.contains("assets = [\"stream/glow.zdr\"]"), "{toml}");
    assert_eq!(entries, ["glow.zdr"]);
    let output = Rsc8Container::from_rsc8_bytes(&bytes).unwrap();
    let dr = Drawable::parse(&output.sys, output.gfx.len(), 0).unwrap();
    let lods: Vec<_> = dr
        .lods
        .iter()
        .map(|l| (l.distance, l.models[0].geometries[0].shader_index))
        .collect();
    assert_eq!(lods, [(4., 2), (8., 0), (9998., 2)]);
    let geometry = &dr.lods[1].models[0].geometries[0];
    let vertices = geometry.decode_vertices(&output.gfx).unwrap();
    for (got, want) in vertices
        .positions
        .iter()
        .zip([[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]])
    {
        assert!((0..3).all(|k| (got[k] - want[k]).abs() <= 0.001), "{got:?}");
    }
    assert_eq!(vertices.uvs[0].len(), 3);
    for uv in &vertices.uvs[0] {
        assert!(
            (uv[0] + 5.25).abs() <= 0.0001 && (uv[1] - 0.75).abs() <= 0.0001,
            "{uv:?}"
        );
    }
    let keys: Vec<u64> = dr
        .shader_group
        .unwrap()
        .shaders
        .iter()
        .map(|s| s.textures[0].as_ref().unwrap().asset_key)
        .collect();
    assert_eq!(keys, [0x11, 0x22, 0x33]);
    assert!(
        report.contains("glow.zdr lods=3 lod0_vertices=3 lod0_triangles=1 lod1_vertices=3 lod1_triangles=1 lod2_vertices=3 lod2_triangles=1"),
        "{report}"
    );
    assert!(
        report.contains("source_bounds=[0.0, 0.0, 0.0]..[1.0, 1.0, 0.0]")
            && report.contains("template_bounds=[0.0, 0.0, 0.0]..[0.067, 0.0, 0.145]"),
        "{report}"
    );
}

#[test]
fn replace_fills_template_lods_at_the_source_lods_levels() {
    let dir = std::env::temp_dir().join(format!("assetconv-levels-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("screen.ydr"), resource(165, lod_source(false))).unwrap();
    fs::write(dir.join("glow.zdr"), glow_template(&[0, 1, 2])).unwrap();
    let result = replace(&dir, "glow.zdr\tscreen.ydr\t-\temissive=2\n", "out");
    let report = String::from_utf8_lossy(&result.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    fs::remove_dir_all(&dir).unwrap();
    assert!(result.status.success(), "{stderr}");
    assert!(
        report.contains("glow.zdr lods=2 lod0_vertices=3 lod0_triangles=1 lod2_vertices=3"),
        "{report}"
    );
}

#[test]
fn replace_refuses_bad_rows_before_any_output() {
    let dir = std::env::temp_dir().join(format!("assetconv-refuse-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("screen.ydr"), resource(165, lod_source(true))).unwrap();
    fs::write(dir.join("two_lods.ydr"), resource(165, lod_source(false))).unwrap();
    fs::write(dir.join("glow.zdr"), glow_template(&[0, 1, 2])).unwrap();
    fs::write(dir.join("short.zdr"), glow_template(&[0, 2])).unwrap();
    fs::write(dir.join("doubled.zdr"), two_model_template()).unwrap();
    let row = |template: &str, mapping: &str| format!("{template}\tscreen.ydr\t-\t{mapping}\n");
    for (manifest, reason) in [
        (row("glow.zdr", "spec=0"), "has no mapping"),
        (row("glow.zdr", "spec=0,emissive=3"), "does not exist"),
        (
            row("glow.zdr", "spec=1,emissive=2"),
            "used by no template geometry",
        ),
        (
            row("glow.zdr", "spec=0,emissive=2,glass=1"),
            "glass is not a shader of the source",
        ),
        (
            "glow.zdr\ttwo_lods.ydr\t-\tspec=0,emissive=2\n".to_owned(),
            "spec is used by no geometry",
        ),
        (
            row("short.zdr", "spec=0,emissive=2"),
            "has a medium detail LOD, but the template has no model at that level",
        ),
        (
            row("doubled.zdr", "spec=0,emissive=2"),
            "more than one model",
        ),
        (
            row("glow.zdr", "spec=0,emissive=2") + &row("glow.zdr", "spec=0,emissive=2"),
            "duplicate output name",
        ),
        (
            "glow.zdr\tscreen.ydr\t-\n".to_owned(),
            "4 tab-separated columns",
        ),
        (row("glow.ydr", "spec=0,emissive=2"), ".zdr or .zft"),
        (row("con.zdr", "spec=0,emissive=2"), "Windows device name"),
        (row("lpt1.zft", "spec=0,emissive=2"), "Windows device name"),
        (row("glow.zdr", "spec=0,spec=2"), "mapped twice"),
        (row("glow.zdr", "spec=x"), "invalid template shader index"),
        ("# nothing\n".to_owned(), "names no assets"),
    ] {
        let result = replace(&dir, &manifest, "out");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "accepted {manifest:?}");
        assert!(stderr.contains(reason), "{manifest:?}: {stderr}");
        assert!(!dir.join("out").exists(), "{manifest:?}");
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// A texture dictionary (YTD) holding one texture named `name`.
fn texture_dictionary(name: &str) -> Vec<u8> {
    let mut tex = vec![0; 4096];
    dictionary(&mut tex, 0, name);
    resource(13, tex)
}

#[test]
fn replace_binds_mapped_shaders_to_the_source_textures_in_one_pool() {
    use americasm_assetconv::{
        model::drawable::Drawable,
        rsc::header::Rsc8Container,
        texture::{TtpfPool, custom_texture_key},
    };
    let dir = std::env::temp_dir().join(format!("assetconv-rebind-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("screen.ydr"), resource(165, lod_source(false))).unwrap();
    fs::write(dir.join("yellow.ytd"), texture_dictionary("wall")).unwrap();
    for template in ["glow.zdr", "glow_play.zdr"] {
        fs::write(dir.join(template), glow_template(&[0, 1, 2])).unwrap();
    }
    let row = |template: &str| format!("{template}\tscreen.ydr\tyellow.ytd\temissive=2\n");
    let result = replace(&dir, &(row("glow.zdr") + &row("glow_play.zdr")), "out");
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    let toml = fs::read_to_string(dir.join("out/resource.toml")).unwrap_or_default();
    let pool = TtpfPool::open(dir.join("out/stream/bnana_phone.ttpf"));
    let outputs: Vec<_> = ["glow.zdr", "glow_play.zdr"]
        .map(|t| fs::read(dir.join("out/stream").join(t)))
        .into_iter()
        .collect();
    fs::remove_dir_all(&dir).unwrap();
    assert!(result.status.success(), "{stderr}");

    assert!(
        toml.contains(
            "assets = [\"stream/glow.zdr\", \"stream/glow_play.zdr\", \"stream/bnana_phone.ttpf\"]"
        ),
        "{toml}"
    );
    let wall = custom_texture_key("bnana_phone", "wall");
    assert_eq!(pool.unwrap().keys, [wall]);
    for bytes in outputs {
        let output = Rsc8Container::from_rsc8_bytes(&bytes.unwrap()).unwrap();
        let dr = Drawable::parse(&output.sys, output.gfx.len(), 0).unwrap();
        let keys: Vec<u64> = dr
            .shader_group
            .unwrap()
            .shaders
            .iter()
            .map(|s| s.textures[0].as_ref().unwrap().asset_key)
            .collect();
        assert_eq!(keys, [0x11, 0x22, wall]);
    }
}

#[test]
fn replace_refuses_textures_it_cannot_bind_before_any_output() {
    let dir = std::env::temp_dir().join(format!("assetconv-refuse-tex-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("screen.ydr"), resource(165, lod_source(true))).unwrap();
    fs::write(dir.join("yellow.ytd"), texture_dictionary("wall")).unwrap();
    fs::write(dir.join("glow.zdr"), glow_template(&[0, 1, 2])).unwrap();
    for (mapping, reason) in [
        // `spec` samples `roof`, which only the YDR embeds.
        ("spec=0,emissive=2", "missing texture(s): roof"),
        (
            "spec=2,emissive=2",
            "template shader 2 would get two diffuse textures",
        ),
    ] {
        let manifest = format!("glow.zdr\tscreen.ydr\tyellow.ytd\t{mapping}\n");
        let result = replace(&dir, &manifest, "out");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "accepted {manifest:?}");
        assert!(stderr.contains(reason), "{manifest:?}: {stderr}");
        assert!(!dir.join("out").exists(), "{manifest:?}");
    }

    // Another image named `wall`: its first pixel byte, after the RSC7 header and the stored
    // deflate block header, differs.
    let mut black = texture_dictionary("wall");
    black[16 + 5 + 4096] ^= 0xff;
    fs::write(dir.join("black.ytd"), black).unwrap();
    fs::write(dir.join("emissive.ydr"), resource(165, lod_source(false))).unwrap();
    fs::write(dir.join("glow_play.zdr"), glow_template(&[0, 1, 2])).unwrap();
    let manifest = "glow.zdr\temissive.ydr\tyellow.ytd\temissive=2\n\
                    glow_play.zdr\temissive.ydr\tblack.ytd\temissive=2\n";
    let result = replace(&dir, manifest, "out");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("line 2: texture wall differs from the one an earlier row binds"),
        "{stderr}"
    );
    assert!(!dir.join("out").exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// The triangle source with high, medium and low detail LODs, all on `emissive`.
fn emissive_lod_source() -> Vec<u8> {
    let mut d = lod_source(true);
    // The medium model's shader map points at a u16 1: `emissive`.
    sys(&mut d, 1632 + 32, 1608);
    d
}

/// The glow template's drawable at three LOD levels as a fragment, its geometry bound with
/// full weight to bone 1 of five, or with `second_bone` two vertices of its shader 0 geometry
/// to bone 0, as in the stock 06a phone.
fn phone_template(second_bone: bool) -> Vec<u8> {
    common::skinned_fragment(glow_container(&[0, 1, 2]), 5, |i, v| {
        let bone = if second_bone && i == 0 && v < 2 { 0 } else { 1 };
        ([255, 0, 0, 0], [bone, 0, 0, 0])
    })
    .to_rsc8_bytes()
    .unwrap()
}

#[test]
fn replaces_a_skinned_fragments_drawable_bound_to_its_bone() {
    use americasm_assetconv::{
        model::drawable::Drawable,
        rsc::header::Rsc8Container,
        texture::{TtpfPool, custom_texture_key},
    };
    let dir =
        std::env::temp_dir().join(format!("assetconv-replace-fragment-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("phone.ydr"), resource(165, emissive_lod_source())).unwrap();
    fs::write(dir.join("yellow.ytd"), texture_dictionary("wall")).unwrap();
    fs::write(dir.join("prop_phone.zft"), phone_template(false)).unwrap();
    let result = replace(
        &dir,
        "prop_phone.zft\tphone.ydr\tyellow.ytd\temissive=2\n",
        "out",
    );
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    let report = String::from_utf8_lossy(&result.stdout).into_owned();
    let toml = fs::read_to_string(dir.join("out/resource.toml")).unwrap_or_default();
    let pool = TtpfPool::open(dir.join("out/stream/bnana_phone.ttpf"));
    let bytes = fs::read(dir.join("out/stream/prop_phone.zft"));
    fs::remove_dir_all(&dir).unwrap();
    assert!(result.status.success(), "{stderr}");

    assert!(
        toml.contains("assets = [\"stream/prop_phone.zft\", \"stream/bnana_phone.ttpf\"]"),
        "{toml}"
    );
    assert!(
        report.contains("prop_phone.zft lods=3 lod0_vertices=3 lod0_triangles=1 lod1_vertices=3 lod1_triangles=1 lod2_vertices=3"),
        "{report}"
    );
    let wall = custom_texture_key("bnana_phone", "wall");
    assert_eq!(pool.unwrap().keys, [wall]);
    let output = Rsc8Container::from_rsc8_bytes(&bytes.unwrap()).unwrap();
    let dr = Drawable::parse(
        &output.sys,
        output.gfx.len(),
        common::fragment_drawable(&output),
    )
    .unwrap();
    let lods: Vec<_> = dr.lods.iter().map(|l| (l.level, l.distance)).collect();
    assert_eq!(lods, [(0, 4.), (1, 8.), (2, 9998.)]);
    for geometry in dr.lods.iter().flat_map(|l| &l.models[0].geometries) {
        assert_eq!(geometry.shader_index, 2);
        let vertices = geometry.decode_vertices(&output.gfx).unwrap();
        assert_eq!(vertices.blend_weights, vec![[255, 0, 0, 0]; 3]);
        assert_eq!(vertices.blend_indices, vec![[1, 0, 0, 0]; 3]);
    }
    let keys: Vec<u64> = dr
        .shader_group
        .unwrap()
        .shaders
        .iter()
        .map(|s| s.textures[0].as_ref().unwrap().asset_key)
        .collect();
    assert_eq!(keys, [0x11, 0x22, wall]);
}

#[test]
fn replace_takes_the_bone_from_mapped_shaders_and_refuses_two_before_any_output() {
    use americasm_assetconv::{model::drawable::Drawable, rsc::header::Rsc8Container};
    let dir = std::env::temp_dir().join(format!("assetconv-two-bones-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("phone.ydr"), resource(165, emissive_lod_source())).unwrap();
    fs::write(dir.join("screen.ydr"), resource(165, lod_source(true))).unwrap();
    fs::write(dir.join("prop_phone.zft"), phone_template(true)).unwrap();
    // No mapping names shader 0, so its bone 0 vertices do not count.
    let accepted = replace(
        &dir,
        "prop_phone.zft\tphone.ydr\t-\temissive=2\n",
        "accepted",
    );
    let bytes = fs::read(dir.join("accepted/stream/prop_phone.zft"));
    let refused = replace(
        &dir,
        "prop_phone.zft\tscreen.ydr\t-\tspec=0,emissive=2\n",
        "refused",
    );
    let exists = dir.join("refused").exists();
    fs::remove_dir_all(&dir).unwrap();

    let stderr = String::from_utf8_lossy(&accepted.stderr);
    assert!(accepted.status.success(), "{stderr}");
    let output = Rsc8Container::from_rsc8_bytes(&bytes.unwrap()).unwrap();
    let dr = Drawable::parse(
        &output.sys,
        output.gfx.len(),
        common::fragment_drawable(&output),
    )
    .unwrap();
    for geometry in dr.lods.iter().flat_map(|l| &l.models[0].geometries) {
        let vertices = geometry.decode_vertices(&output.gfx).unwrap();
        assert_eq!(vertices.blend_weights, vec![[255, 0, 0, 0]; 3]);
        assert_eq!(vertices.blend_indices, vec![[1, 0, 0, 0]; 3]);
    }

    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success());
    assert!(
        stderr.contains("the template's geometry uses more than one bone (0, 1)"),
        "{stderr}"
    );
    assert!(!exists);
}
