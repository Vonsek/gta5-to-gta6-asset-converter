//! `vehicle textures`, `vehicle add` and `vehicle skin` on a small made-up vehicle.

use americasm_assetconv::codec::joaat::joaat_lower;
use americasm_assetconv::model::drawable::{
    Drawable, DrawableMeshInput, write_standalone_drawable,
};
use americasm_assetconv::model::geometry::DecodedVertices;
use americasm_assetconv::model::ztyp::{
    HASH_STRING_BLOCK, HASH_VEHICLE_ARCHETYPE_DEF, ZtypDocument, encode_odrp_ptr,
};
use americasm_assetconv::rsc::header::{ResourceKind, Rsc8Container};
use americasm_assetconv::rsc::{read_u32, write_u64};
use americasm_assetconv::texture::mips::parse_dds_texture;
use americasm_assetconv::texture::{TtpfPool, custom_texture_key};
use americasm_assetconv::vehicle::{Listing, add_vehicle};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PAINT: u64 = 0x1234_5678_9abc_def0;
const BASE: u64 = 0x5000_0000;

fn mesh() -> DrawableMeshInput {
    DrawableMeshInput {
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
    }
}

/// A fragment whose drawable samples [`PAINT`]: the drawable's record moves behind the rest, so
/// that the start can point at it from `+0x18` as a fragment does.
fn model() -> Vec<u8> {
    let plain = write_standalone_drawable("stockcar", &[mesh()], &[PAINT]).unwrap();
    let mut sys = plain.sys.clone();
    let at = sys.len().next_multiple_of(16);
    sys.resize(at, 0);
    sys.extend_from_slice(&plain.sys[..Drawable::SIZE]);
    write_u64(&mut sys, 0x18, BASE + at as u64);
    Rsc8Container::from_segments(ResourceKind::Fragment.version(), sys, plain.gfx)
        .unwrap()
        .to_rsc8_bytes()
        .unwrap()
}

const DEF: usize = 0x100;

/// A vehicle archetype named `stockcar` with its handling id.
fn archetype() -> Vec<u8> {
    let (text, blocks) = (0x600usize, 0x700usize);
    let mut sys = vec![0u8; 0x800];
    let put32 =
        |sys: &mut [u8], at: usize, v: u32| sys[at..at + 4].copy_from_slice(&v.to_le_bytes());
    write_u64(&mut sys, 0x08, BASE + 0x780);
    sys[0x10..0x14].copy_from_slice(b"0DRP");
    put32(&mut sys, 0x14, 0x7A);
    put32(&mut sys, 0x20, 1);
    write_u64(&mut sys, 0x28, BASE + 0x740);
    write_u64(&mut sys, 0x38, BASE + blocks as u64);
    sys[0x4C] = 2;
    write_u64(&mut sys, DEF + 0x08, encode_odrp_ptr(2, 0));
    write_u64(&mut sys, DEF + 0x28, encode_odrp_ptr(2, 9));
    sys[DEF + 0xA8] = 1;
    put32(&mut sys, DEF + 0xAC, joaat_lower("stockcar"));
    sys[text..text + 8].copy_from_slice(b"stockcar");
    for (i, (hash, size, at)) in [
        (HASH_VEHICLE_ARCHETYPE_DEF, 0x480, DEF),
        (HASH_STRING_BLOCK, 10, text),
    ]
    .into_iter()
    .enumerate()
    {
        put32(&mut sys, blocks + i * 16, hash);
        put32(&mut sys, blocks + i * 16 + 4, size);
        write_u64(&mut sys, blocks + i * 16 + 8, BASE + at as u64);
    }
    Rsc8Container::from_segments(ResourceKind::MapTypes.version(), sys, vec![])
        .unwrap()
        .to_rsc8_bytes_uncompressed()
        .unwrap()
}

fn dds(colour: u8) -> Vec<u8> {
    use americasm_assetconv::texture::DxgiFormat;
    use americasm_assetconv::texture::mips::write_dds_texture;
    write_dds_texture(
        16,
        16,
        DxgiFormat::R8G8B8A8Unorm,
        &[vec![colour; 16 * 16 * 4]],
    )
    .unwrap()
}

struct Files {
    root: PathBuf,
    model: PathBuf,
    archetype: PathBuf,
    pictures: PathBuf,
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn files(test: &str) -> Files {
    let root = std::env::temp_dir().join(format!("assetconv-{test}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let pictures = root.join("pictures");
    fs::create_dir_all(&pictures).unwrap();
    let f = Files {
        model: root.join("stockcar.zft"),
        archetype: root.join("stockcar.ztyp"),
        pictures,
        root,
    };
    fs::write(&f.model, model()).unwrap();
    fs::write(&f.archetype, archetype()).unwrap();
    f
}

fn run(args: &[&dyn AsRef<std::ffi::OsStr>]) -> (bool, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .args(args.iter().map(|a| a.as_ref()))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&stdout).into_owned() + &String::from_utf8_lossy(&stderr);
    (status.success(), text)
}

fn stream(out: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(out.join("stream"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_vehicle_gets_a_new_name_and_textures_of_its_own() {
    let f = files("add-car");
    let (ok, text) = run(&[&"vehicle", &"textures", &f.model]);
    assert!(ok && text.contains("0x123456789abcdef0"), "{text}");

    fs::write(f.pictures.join("123456789ABCDEF0_paint.dds"), dds(90)).unwrap();
    let out = f.root.join("mycar_3_2");
    let (ok, text) = run(&[
        &"vehicle",
        &"add",
        &"mycar_3_2",
        &f.model,
        &f.archetype,
        &out,
        &"--textures",
        &f.pictures,
        &"--label",
        &"My Car",
        &"--seats",
        &"2",
    ]);
    assert!(ok && text.contains("textures_exchanged=1"), "{text}");
    assert_eq!(
        stream(&out),
        ["mycar_3_2.zft", "mycar_3_2.ztyp", "mycar_3_2_textures.ttpf"]
    );

    // The model: only the key of the exchanged texture differs, and the file is uncompressed.
    let ours = custom_texture_key("mycar_3_2", "123456789abcdef0");
    let bytes = fs::read(out.join("stream/mycar_3_2.zft")).unwrap();
    let made = Rsc8Container::from_rsc8_bytes(&bytes).unwrap();
    assert_eq!(bytes.len(), 16 + made.sys.len() + made.gfx.len());
    let before = Rsc8Container::from_rsc8_bytes(&model()).unwrap();
    assert_eq!(made.gfx, before.gfx);
    let differ: Vec<(u64, u64)> = made
        .sys
        .chunks(8)
        .zip(before.sys.chunks(8))
        .filter(|(a, b)| a != b)
        .map(|(a, b)| {
            let word = |w: &[u8]| u64::from_le_bytes(w.try_into().unwrap());
            (word(b), word(a))
        })
        .collect();
    assert!(!differ.is_empty() && differ.iter().all(|d| *d == (PAINT, ours)));
    let pool = TtpfPool::open(out.join("stream/mycar_3_2_textures.ttpf")).unwrap();
    assert_eq!(pool.keys, [ours]);
    assert_eq!(pool.decode_by_key(ours).unwrap().mips[0], vec![90; 1024]);

    // The new car's own pictures come out again as they went in.
    let saved = f.root.join("saved");
    let pool_file = out.join("stream/mycar_3_2_textures.ttpf");
    let (ok, text) = run(&[
        &"vehicle",
        &"pictures",
        &out.join("stream/mycar_3_2.zft"),
        &saved,
        &pool_file,
    ]);
    assert!(ok && text.contains("1 picture(s)"), "{text}");
    let picture = fs::read(saved.join(format!("{ours:016x}.dds"))).unwrap();
    assert_eq!(parse_dds_texture(&picture).unwrap().mips[0], vec![90; 1024]);
    let none = f.root.join("none");
    let (ok, text) = run(&[&"vehicle", &"pictures", &f.model, &none, &pool_file]);
    assert!(!ok && text.contains("hold none"), "{text}");
    assert!(!none.exists());

    // The archetype: the new name, no *_lo model, the donor's handling.
    let ztyp = fs::read(out.join("stream/mycar_3_2.ztyp")).unwrap();
    let doc = ZtypDocument::parse_rsc8(&ztyp).unwrap();
    assert_eq!(doc.vehicle_model_name.as_deref(), Some("mycar_3_2"));
    let sys = Rsc8Container::from_rsc8_bytes(&ztyp).unwrap().sys;
    assert_eq!(sys[DEF + 0xA8], 0);
    assert_eq!(read_u32(&sys, DEF + 0xAC), joaat_lower("stockcar"));

    let script = fs::read_to_string(out.join("server.lua")).unwrap();
    assert!(
        script
            .contains(r#"{ model = "mycar_3_2", label = "My Car", seats = 2, class = "custom" }"#),
        "{script}"
    );
}

#[test]
fn a_police_car_registers_for_its_job() {
    let f = files("police");
    let mut listing = Listing {
        job: Some("police".to_owned()),
        ..Listing::default()
    };
    let out = f.root.join("citypd");
    add_vehicle("citypd", &f.model, &f.archetype, &out, None, &listing).unwrap();
    let script = fs::read_to_string(out.join("server.lua")).unwrap();
    assert!(
        script.contains(r#"class = "custom", job = "police" }"#),
        "{script}"
    );

    // The detail levels next to the model come along under the new name.
    fs::write(f.root.join("stockcar_hi.zft"), model()).unwrap();
    let levels = f.root.join("levels");
    add_vehicle("levels", &f.model, &f.archetype, &levels, None, &listing).unwrap();
    assert_eq!(
        stream(&levels),
        ["levels.zft", "levels.ztyp", "levels_hi.zft"]
    );

    listing.price = Some(5);
    let both = f.root.join("both");
    assert!(add_vehicle("both", &f.model, &f.archetype, &both, None, &listing).is_err());
    assert!(!both.exists());
}

#[test]
fn a_skin_names_the_games_texture_and_its_own() {
    let f = files("skin");
    fs::write(f.pictures.join("123456789abcdef0.dds"), dds(40)).unwrap();
    let out = f.root.join("race_skin");
    let (ok, text) = run(&[&"vehicle", &"skin", &"race_skin", &f.pictures, &out]);
    assert!(ok, "{text}");
    assert_eq!(stream(&out), ["race_skin_textures.ttpf"]);
    let ours = custom_texture_key("race_skin", "123456789abcdef0");
    let script = fs::read_to_string(out.join("client.lua")).unwrap();
    assert!(
        script.contains(&format!("[\"0x123456789abcdef0\"] = \"0x{ours:016x}\"")),
        "{script}"
    );
    let (ok, text) = run(&[&"vehicle", &"skin", &"race_skin", &f.pictures, &out]);
    assert!(!ok && text.contains("exists already"), "{text}");
}

#[test]
fn wrong_input_is_refused_and_leaves_no_folder() {
    let f = files("refuse");
    let out = f.root.join("out");
    let refused = |args: &[&dyn AsRef<std::ffi::OsStr>], why: &str| {
        let (ok, text) = run(args);
        assert!(!ok && text.contains(why), "expected '{why}': {text}");
        assert!(!out.exists());
    };
    refused(
        &[&"vehicle", &"add", &"../car", &f.model, &f.archetype, &out],
        "no usable name",
    );
    refused(
        &[&"vehicle", &"add", &"nul", &f.model, &f.archetype, &out],
        "no usable name",
    );
    refused(
        &[
            &"vehicle",
            &"add",
            &"stockcar",
            &f.model,
            &f.archetype,
            &out,
        ],
        "another name",
    );
    refused(
        &[
            &"vehicle",
            &"add",
            &"mycar",
            &f.archetype,
            &f.archetype,
            &out,
        ],
        "no usable .zft",
    );
    refused(
        &[&"vehicle", &"add", &"mycar", &f.model, &f.model, &out],
        "no usable .ztyp",
    );
    refused(
        &[
            &"vehicle",
            &"add",
            &"mycar",
            &f.model,
            &f.archetype,
            &out,
            &"--label",
            &"a\"b",
        ],
        "the label",
    );
    refused(
        &[
            &"vehicle",
            &"add",
            &"mycar",
            &f.model,
            &f.archetype,
            &out,
            &"--seats",
            &"0",
        ],
        "seats must be",
    );
    fs::write(f.root.join("old.yft"), b"RSC7\xa2\0\0\0").unwrap();
    refused(
        &[
            &"vehicle",
            &"add",
            &"mycar",
            &f.root.join("old.yft"),
            &f.archetype,
            &out,
        ],
        "is a GTA V file",
    );

    refused(
        &[&"vehicle", &"skin", &"myskin", &f.pictures, &out],
        "holds no .dds",
    );
    fs::write(f.pictures.join("hood.dds"), dds(1)).unwrap();
    refused(
        &[&"vehicle", &"skin", &"myskin", &f.pictures, &out],
        "name the file by the texture",
    );
    fs::remove_file(f.pictures.join("hood.dds")).unwrap();
    fs::write(f.pictures.join("00000000000000aa.dds"), dds(1)).unwrap();
    refused(
        &[
            &"vehicle",
            &"add",
            &"mycar",
            &f.model,
            &f.archetype,
            &out,
            &"--textures",
            &f.pictures,
        ],
        "uses no texture 00000000000000aa",
    );
    fs::write(f.pictures.join("00000000000000aa.dds"), b"no picture").unwrap();
    refused(
        &[&"vehicle", &"skin", &"myskin", &f.pictures, &out],
        "cannot be used",
    );
}
