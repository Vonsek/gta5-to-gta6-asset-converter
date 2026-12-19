use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(input: &Path, out: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .arg("inventory")
        .arg(input)
        .arg(out)
        .output()
        .unwrap()
}

fn word(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

// One stored DEFLATE block, with no external fixtures.
fn resource(version: u32, mut sys: Vec<u8>, gfx: bool) -> Vec<u8> {
    sys.resize(if gfx { 1536 } else { 1024 }, 0);
    let mut bytes = b"RSC7".to_vec();
    for field in [version, 1 << 26, if gfx { 1 << 27 } else { 0 }] {
        bytes.extend(field.to_le_bytes());
    }
    let len = u16::try_from(sys.len()).unwrap();
    bytes.push(1);
    bytes.extend(len.to_le_bytes());
    bytes.extend((!len).to_le_bytes());
    bytes.extend(sys);
    bytes
}

#[test]
fn inventories_nested_resources_and_rejects_bad_references() {
    let dir = std::env::temp_dir().join(format!("assetconv-{}", std::process::id()));
    let root = dir.join("source");
    let stream = root.join("pack/stream");
    let report = dir.join("report");
    fs::create_dir_all(&stream).unwrap();
    let mut map = vec![0; 1024];
    for (at, value) in [
        (16, 0x50524430),
        (20, 121),
        (28, 1),
        (48, 0x50000060),
        (76, 3),
        (96, 0xd3593fa6),
        (100, 512),
        (104, 0x500000a0),
        (112, 7),
        (116, 8),
        (120, 0x500002a0),
        (128, 0xce501483),
        (132, 128),
        (136, 0x500002b0),
        (0x100, 2),
        (0x108, 0x10001),
        (0x2a0, 3),
        (0x2b8, 0xca2e9442),
        (0x2d0, (-12f32).to_bits()),
        (0x2d4, 7f32.to_bits()),
        (0x2d8, 1f32.to_bits()),
    ] {
        word(&mut map, at, value);
    }
    let mut tex = vec![0; 1024];
    for (at, value) in [
        (32, 0x50000080),
        (40, 0x10001),
        (48, 0x50000090),
        (56, 0x10001),
        (0x90, 0x50000100),
        (0x128, 0x50000200),
        (0x150, 0x40004),
        (0x154, 0x20001),
        (0x158, 0x31545844),
        (0x15c, 0x100),
        (0x170, 0x60000000),
        (0x200, 97),
    ] {
        word(&mut tex, at, value);
    }
    fs::write(stream.join("demo.YTD"), resource(13, tex, true)).unwrap();
    let path = stream.join("test.ymap");
    fs::write(&path, resource(2, map.clone(), false)).unwrap();
    let result = run(&root, &report);
    assert!(result.status.success(), "{:?}", result.stderr);
    let summary = fs::read_to_string(report.join("summary.txt")).unwrap();
    assert!(summary.contains("entities=1") && summary.contains("min=[-12.0, 7.0, 1.0]"));
    assert!(summary.contains("textures=1") && summary.contains("mip_bytes=8"));
    assert!(
        fs::read_to_string(report.join("missing.tsv"))
            .unwrap()
            .contains("ca2e9442")
    );
    // Asset "a" must be a member of its declared dictionary. +96 is unrelated.
    let mut defs = map.clone();
    for (at, value) in [
        (96, 0xd98bb561),
        (100, 80),
        (128, 0x82d6fc83),
        (132, 144),
        (0xb8, 2),
        (0xc0, 0x10001),
        (0x308, 0xca2e9442),
        (0x310, 99),
        (0x314, 0xca2e9442),
        (0x31c, 3),
        (0x320, 0xca2e9442),
    ] {
        word(&mut defs, at, value);
    }
    fs::write(stream.join("types.ytyp"), resource(2, defs.clone(), false)).unwrap();
    let mut dict = vec![0; 1024];
    for (at, value) in [
        (32, 0x50000080),
        (40, 0x10001),
        (48, 0x50000090),
        (56, 0x10001),
        (0x80, 0xca2e9442),
        (0x90, 0x50000100),
    ] {
        word(&mut dict, at, value);
    }
    let ydd = stream.join("a.ydd");
    fs::write(&ydd, resource(165, dict.clone(), false)).unwrap();
    let resolved = dir.join("resolved");
    assert!(run(&root, &resolved).status.success());
    assert_eq!(
        fs::read_to_string(resolved.join("missing.tsv"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let header = "hash\ttime_flags\thours\n";
    assert_eq!(
        fs::read_to_string(resolved.join("times.tsv")).unwrap(),
        header
    );
    let mut timed = defs.clone();
    word(&mut timed, 128, 0x76b0c56c);
    word(&mut timed, 132, 160);
    word(&mut timed, 0x340, 0x81800011);
    let file = stream.join("types.ytyp");
    fs::write(&file, resource(2, timed.clone(), false)).unwrap();
    let hours = dir.join("hours");
    assert!(run(&root, &hours).status.success());
    assert_eq!(
        fs::read_to_string(hours.join("times.tsv")).unwrap(),
        format!("{header}ca2e9442\t81800011\t0,4,23\n")
    );
    word(&mut timed, 132, 144);
    fs::write(&file, resource(2, timed, false)).unwrap();
    assert!(!run(&root, &dir.join("short-time")).status.success());
    fs::write(&file, resource(2, defs, false)).unwrap();
    word(&mut dict, 0x80, 17);
    fs::write(&ydd, resource(165, dict, false)).unwrap();
    let absent = dir.join("absent");
    assert!(run(&root, &absent).status.success());
    assert!(
        fs::read_to_string(absent.join("missing.tsv"))
            .unwrap()
            .contains("no_local_asset")
    );
    let forbidden = root.join("forbidden");
    assert!(!run(&root, &forbidden).status.success());
    assert!(!forbidden.exists());
    word(&mut map, 0x2a0, 4);
    fs::write(&path, resource(2, map, false)).unwrap();
    let bad = dir.join("bad");
    let result = run(&root, &bad);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("test.ymap"));
    assert!(!bad.join("summary.txt").exists());
    fs::remove_dir_all(dir).unwrap();
}
