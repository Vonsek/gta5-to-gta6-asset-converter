use americasm_assetconv::{
    collision::{Primitive, read_ybn},
    rsc::{SYS_BASE, write_f32, write_u16, write_u32, write_u64},
};

fn file(mut sys: Vec<u8>) -> Vec<u8> {
    sys.resize(2048, 0);
    let mut out = b"RSC7".to_vec();
    for x in [43u32, 1 << 25, 0] {
        out.extend(x.to_le_bytes());
    }
    let len = u16::try_from(sys.len()).unwrap();
    out.push(1);
    out.extend(len.to_le_bytes());
    out.extend((!len).to_le_bytes());
    out.extend(sys);
    out
}

fn fixture() -> Vec<u8> {
    let mut d = vec![0; 2048];
    d[16] = 10;
    for (p, value) in [
        (112, 176),
        (120, 192),
        (144, 256),
        (176, 320),
        (320 + 136, 704),
        (320 + 176, 752),
        (320 + 240, 784),
        (320 + 280, 800),
    ] {
        write_u64(&mut d, p, SYS_BASE + value);
    }
    write_u32(&mut d, 160, 0x10001);
    // Rotate about Z and translate. The final column is padding.
    for (i, v) in [
        0.,
        1.,
        0.,
        f32::NAN,
        -1.,
        0.,
        0.,
        0.,
        0.,
        0.,
        1.,
        0.,
        10.,
        -5.,
        20.,
        0.,
    ]
    .into_iter()
    .enumerate()
    {
        write_f32(&mut d, 192 + i * 4, v);
    }
    write_u32(&mut d, 256, 12);
    write_u32(&mut d, 260, 32);
    d[336] = 8;
    for pos in [132, 208] {
        write_u32(&mut d, 320 + pos, 4);
    }
    write_u32(&mut d, 320 + 212, 2);
    for (i, v) in [0.25, 0.5, 2., 0., 2., 3., 1.].into_iter().enumerate() {
        write_f32(&mut d, 320 + 144 + i * 4, v);
    }
    for (i, v) in [-8i16, -6, 0, 4, -6, 0, 4, 0, 0, 4, 0, 1]
        .into_iter()
        .enumerate()
    {
        d[752 + i * 2..754 + i * 2].copy_from_slice(&v.to_le_bytes());
    }
    write_f32(&mut d, 704, 4.5);
    for (i, v) in [0, 1, 2, 65535, 65535, 65535].into_iter().enumerate() {
        write_u16(&mut d, 708 + i * 2, v);
    }
    write_u32(&mut d, 720, 3);
    for (i, v) in [0, 1, 2, 3].into_iter().enumerate() {
        write_u16(&mut d, 724 + i * 2, v);
    }
    d[608] = 2;
    write_u64(&mut d, 784, 63);
    write_u64(&mut d, 792, 707);
    d[801] = 1;
    d
}

#[test]
fn reads_composite_coordinates_and_primitive_tags() {
    let chunks = read_ybn(&file(fixture())).unwrap();
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    assert_eq!(chunk.filter, [12, 32]);
    assert_eq!(
        chunk.positions,
        [
            [10., -5., 21.],
            [10., -2., 21.],
            [7., -2., 21.],
            [7., -2., 23.]
        ]
    );
    assert_eq!(chunk.faces[0].shape, Primitive::Triangle([0, 1, 2]));
    assert_eq!(chunk.faces[1].shape, Primitive::Box([0, 1, 2, 3]));
    assert_eq!(chunk.faces[0].material, 63);
    assert_eq!(chunk.faces[1].material, 707);
}

#[test]
fn invalid_collision_references_fail_before_emission() {
    for (index, value) in [
        (16, 6),
        (176, 0),
        (336, 3),
        (320 + 132, 5),
        (320 + 212, u32::MAX),
        (704, 6),
        (708, 7),
        (716, 2),
        (730, 70),
        (192, f32::NAN.to_bits()),
        (320 + 144, 0),
        (320 + 164, f32::INFINITY.to_bits()),
        (800, 2),
    ] {
        let mut d = fixture();
        write_u32(&mut d, index, value);
        assert!(read_ybn(&file(d)).is_err(), "accepted {index}: {value}");
    }
}

#[test]
fn cli_bounds_bakes_the_same_placement_as_the_tile_and_reports_only_local_names() {
    use americasm_assetconv::rsc::{
        decode_sys_ptr, header::Rsc8Container, read_f32, read_u16, read_u32, read_u64,
    };
    use std::{fs, process::Command};

    let root = std::env::temp_dir().join(format!("bounds-pack-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let source = file(fixture());
    fs::write(root.join("basis.ybn"), &source).unwrap();
    let run = |plan: &str| {
        fs::write(root.join("local.tsv"), plan).unwrap();
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&root)
            .args(["bounds", "local.tsv", "out"])
            .output()
            .unwrap()
    };
    let a = "west\tbasis.ybn\t0\t0x1020304050607080\t0x21\t0x0\t0xab\t0x3\t-100\t200\t3\t0\t0\t0\t1\t1\t1";
    let b = "east\tbasis.ybn\t0\t0x77\t0x21\t0x0\t0xab\t0x3\t10\t20\t-9\t0\t0\t-0.70710677\t0.70710677\t2\t0.5";
    let out = root.join("out");
    for row in [
        "malformed".to_owned(),
        b.replace("east", "../west"),
        b.replace("east", "west"),
        b.replace("0x77", "0x10000000000000000"),
        b.replace("0x21", "0x100000000"),
        b.replace("0.5", "NaN"),
        b.replace("basis.ybn\t0", "basis.ybn\t1"),
        b.replace("basis.ybn", "missing.ybn"),
        b.replace("0.70710677", "0"),
    ] {
        let result = run(&format!("{a}\r\n{row}\r\n"));
        assert!(!result.status.success(), "accepted {row}");
        assert!(!out.exists());
    }
    let valid = format!("{a}\r\n{b}\r\n");
    let result = run(&valid);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(
        report.contains("bounds=2") && report.contains("triangles=2") && report.contains("boxes=2"),
        "{report}"
    );
    assert!(!report.contains("basis"));
    for (name, expected, material) in [
        ("west", [-90.0, 195., 24.], 0x1020304050607080),
        ("east", [20., 40., 1.5], 0x77),
    ] {
        let bytes = fs::read(out.join(format!("{name}.zbn"))).unwrap();
        let s = Rsc8Container::from_rsc8_bytes(&bytes).unwrap().sys;
        let ptr = |at| decode_sys_ptr(read_u64(&s, at), s.len()).unwrap();
        let child = ptr(ptr(112));
        assert_eq!(read_u32(&s, child + 212), 2);
        assert_eq!(read_u64(&s, ptr(child + 240)), material);
        assert_eq!(read_u32(&s, ptr(136) + 8), 0xab);
        for (k, v) in expected.iter().enumerate() {
            let raw = read_u16(&s, ptr(child + 176) + 2 * k);
            let code = i16::from_le_bytes(raw.to_le_bytes());
            let got = read_f32(&s, child + 160 + 4 * k)
                + f32::from(code) * read_f32(&s, child + 144 + 4 * k);
            assert!((got - v).abs() < 0.001, "{name} position {k} = {got}");
        }
    }
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2);
    let prior = fs::read(out.join("west.zbn")).unwrap();
    assert!(!run(&valid).status.success());
    assert_eq!(fs::read(out.join("west.zbn")).unwrap(), prior);
    assert_eq!(fs::read(root.join("basis.ybn")).unwrap(), source);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn groups_neighboring_bounds_with_independent_materials_and_searchable_children() {
    use americasm_assetconv::rsc::{
        decode_sys_ptr, header::Rsc8Container, read_f32, read_u16, read_u32, read_u64,
    };
    use std::{fs, process::Command};

    let dir = std::env::temp_dir().join(format!("bounds-group-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("tile.ybn"), file(fixture())).unwrap();
    let run = |plan: &str, option: &str| {
        fs::write(dir.join("tiles.tsv"), plan).unwrap();
        Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
            .current_dir(&dir)
            .args(["bounds", "tiles.tsv", "out", option])
            .output()
            .unwrap()
    };
    let row = |name: &str, x: i32| {
        format!(
            "{name}\ttile.ybn\t0\t0x{x:x}\t0x21\t0x{x:x}\t0xab\t0x3\t{x}\t4\t3\t0\t0\t0\t1\t1\t1\n"
        )
    };
    let out = dir.join("out");
    let xs = [
        70, 10, 90, 50, 40, 100, 30, 20, 80, 60, 110, 150, 140, 160, 130, 120,
    ];
    let group = |name: &str, n: usize| xs[..n].iter().map(|&x| row(name, x)).collect::<String>();
    let small = group("minor", 5);
    let large = group("main", 16);
    for failure in [
        format!("{small}{large}{}", row("minor", 200)),
        format!("{large}{}", row("main", 190)),
        format!(
            "{small}{}",
            row("minor", 170).replace("tile.ybn", "absent.ybn")
        ),
    ] {
        assert!(!run(&failure, "--group").status.success());
        assert!(!out.exists());
    }
    let plan = format!("{small}{large}");
    assert!(!run(&plan, "--invalid").status.success());
    assert!(!out.exists());
    let result = run(&plan, "--group");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(
        report.contains("bounds=2 triangles=21 boxes=21"),
        "{report}"
    );
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2);
    for (name, count) in [("minor", 5usize), ("main", 16)] {
        let bytes = fs::read(out.join(format!("{name}.zbn"))).unwrap();
        let sys = Rsc8Container::from_rsc8_bytes(&bytes).unwrap().sys;
        let ptr = |at| decode_sys_ptr(read_u64(&sys, at), sys.len()).unwrap();
        for field in [152, 154] {
            assert_eq!(usize::from(read_u16(&sys, field)), count);
        }
        let mut children = Vec::new();
        for (i, &x) in xs[..count].iter().enumerate() {
            let at = ptr(ptr(112) + 8 * i);
            assert_eq!(sys[at + 16], 5);
            assert_eq!(read_u64(&sys, ptr(at + 240)), u64::try_from(x).unwrap());
            assert_eq!(
                read_u32(&sys, ptr(136) + 16 * i + 4),
                u32::try_from(x).unwrap()
            );
            assert_eq!(read_f32(&sys, ptr(120) + 64 * i + 40), 1.);
            assert_eq!(read_u32(&sys, at + 212), 2);
            assert!(read_u32(&sys, ptr(at + 304) + 88) > 0);
            let low = read_f32(&sys, at + 48);
            let high = read_f32(&sys, at + 32);
            assert!(low > x as f32 + 5. && low < x as f32 + 8.);
            assert!(read_f32(&sys, 48) <= low && read_f32(&sys, 32) >= high);
            children.push((low, high));
        }
        if count <= 5 {
            assert_eq!(read_u64(&sys, 160), 0);
            continue;
        }
        let tree = ptr(160);
        let used = usize::try_from(read_u32(&sys, tree + 88)).unwrap();
        let capacity = usize::try_from(read_u32(&sys, tree + 92)).unwrap();
        assert_eq!((used, capacity), (count * 2 - 1, count * 2 + 1));
        let nodes = ptr(tree + 80);
        assert!(nodes + 16 * capacity <= sys.len());
        let mut seen = Vec::new();
        for i in 0..used {
            let at = nodes + 16 * i;
            let index = usize::from(read_u16(&sys, at + 12));
            if read_u16(&sys, at + 14) == 0 {
                assert!(index >= 3 && i + index <= used);
            } else {
                assert_eq!(read_u16(&sys, at + 14), 1);
                let decode = |field| {
                    read_f32(&sys, tree + 32)
                        + read_f32(&sys, tree + 64)
                            * f32::from(i16::from_le_bytes(read_u16(&sys, field).to_le_bytes()))
                };
                assert!(decode(at) <= children[index].0 + 0.001);
                assert!(decode(at + 6) >= children[index].1 - 0.001);
                seen.push(index);
            }
        }
        seen.sort_unstable();
        assert_eq!(seen, (0..count).collect::<Vec<_>>());
    }
    fs::remove_dir_all(&dir).unwrap();
}
