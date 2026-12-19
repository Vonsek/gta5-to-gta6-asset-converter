//! Interior, collision, vehicle and clothing tables from hand-built resources.
use americasm_assetconv::codec::joaat::joaat_lower;
use std::{fs, path::Path, process::Command};

fn put(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn putf(data: &mut [u8], at: usize, values: &[f32]) {
    for (i, v) in values.iter().enumerate() {
        put(data, at + 4 * i, v.to_bits());
    }
}
fn put64(data: &mut [u8], at: usize, value: u64) {
    data[at..at + 8].copy_from_slice(&value.to_le_bytes());
}
/// Metadata pointer: low twelve bits pick the 1-based block, the rest is the byte offset.
fn ptr(block: usize, offset: usize) -> u64 {
    ((offset as u64) << 12) | block as u64
}
/// Array header: pointer, count and capacity.
fn array(data: &mut [u8], at: usize, block: usize, offset: usize, count: u32) {
    put64(data, at, ptr(block, offset));
    put(data, at + 8, count | count << 16);
}

/// 4 KiB system page in one stored DEFLATE block.
fn rsc7(version: u32, mut sys: Vec<u8>) -> Vec<u8> {
    assert!(sys.len() <= 4096);
    sys.resize(4096, 0);
    let mut out = b"RSC7".to_vec();
    for field in [version, 1 << 24, 0] {
        out.extend(field.to_le_bytes());
    }
    let len = 4096u16;
    out.push(1);
    out.extend(len.to_le_bytes());
    out.extend((!len).to_le_bytes());
    out.extend(sys);
    out
}

#[derive(Default)]
struct Meta(Vec<(u32, Vec<u8>)>);

impl Meta {
    fn add(&mut self, kind: u32, len: usize) -> usize {
        self.0.push((kind, vec![0; len]));
        self.0.len()
    }
    fn block(&mut self, id: usize) -> &mut Vec<u8> {
        &mut self.0[id - 1].1
    }
    fn finish(&self, root: usize) -> Vec<u8> {
        let mut sys = vec![0u8; 0x60 + 16 * self.0.len()];
        put(&mut sys, 16, 0x50524430);
        put(&mut sys, 20, 121);
        put(&mut sys, 28, root as u32);
        put64(&mut sys, 48, 0x5000_0060);
        put(&mut sys, 76, self.0.len() as u32);
        for (i, (kind, data)) in self.0.iter().enumerate() {
            let at = sys.len().next_multiple_of(16);
            sys.resize(at, 0);
            put(&mut sys, 0x60 + 16 * i, *kind);
            put(&mut sys, 0x64 + 16 * i, data.len() as u32);
            put64(&mut sys, 0x68 + 16 * i, 0x5000_0000 + at as u64);
            sys.extend(data);
        }
        sys
    }
}

fn types() -> Vec<u8> {
    let mut m = Meta::default();
    let root = m.add(0xd98bb561, 80);
    let list = m.add(7, 16);
    let mlo = m.add(0x10506455, 240);
    let children = m.add(7, 16);
    let entities = m.add(0xce501483, 256);
    let rooms = m.add(0x0b1811f1, 224);
    let portals = m.add(0x995072ca, 64);
    let sets = m.add(0xd6a799f9, 48);
    let chair = m.add(0x82d6fc83, 144);
    array(m.block(root), 24, list, 0, 2);
    put64(m.block(list), 0, ptr(mlo, 0));
    put64(m.block(list), 8, ptr(chair, 0));
    let d = m.block(mlo);
    put(d, 88, joaat_lower("test_mlo"));
    put(d, 108, 4);
    array(d, 152, children, 0, 1);
    array(d, 168, rooms, 0, 2);
    array(d, 184, portals, 0, 1);
    array(d, 200, sets, 0, 1);
    put64(m.block(children), 0, ptr(entities, 0));
    put64(m.block(children), 8, ptr(entities, 128));
    let e = m.block(entities);
    put(e, 8, joaat_lower("chair"));
    putf(e, 32, &[1., 2., 0.5]);
    put(e, 136, joaat_lower("lamp"));
    putf(e, 160, &[0., 0., 6.]);
    // Room 0 is limbo and stays out of the radius. Room 1 reaches sqrt(29).
    let r = m.block(rooms);
    putf(r, 32, &[-100., -100., -100.]);
    putf(r, 48, &[100., 100., 100.]);
    putf(r, 144, &[-2., -3., 0.]);
    putf(r, 160, &[2., 3., 4.]);
    let p = m.block(portals);
    put(p, 8, 1);
    put(p, 12, 5);
    put(p, 40, 3);
    array(m.block(sets), 32, children, 8, 1);
    let c = m.block(chair);
    put(c, 88, joaat_lower("chair"));
    put(c, 104, joaat_lower("absent_col"));
    put(c, 108, 2);
    put(c, 112, joaat_lower("chair"));
    rsc7(2, m.finish(root))
}

fn map() -> Vec<u8> {
    let mut m = Meta::default();
    let root = m.add(0xd3593fa6, 512);
    let list = m.add(7, 16);
    let instances = m.add(0x09cc28be, 320);
    let physics = m.add(0x4a, 8);
    array(m.block(root), 96, list, 0, 2);
    array(m.block(root), 160, physics, 0, 2);
    put64(m.block(list), 0, ptr(instances, 0));
    put64(m.block(list), 8, ptr(instances, 160));
    let i = m.block(instances);
    put(i, 8, joaat_lower("test_mlo"));
    putf(i, 32, &[100., 200., 10.]);
    putf(i, 64, &[1., 1.]);
    put(i, 168, joaat_lower("stock_interior"));
    put(m.block(physics), 0, joaat_lower("hi_col"));
    put(m.block(physics), 4, joaat_lower("absent_col"));
    rsc7(2, m.finish(root))
}

/// Bound header: type at +0x10, AABB max at +0x20 and min at +0x30.
fn bound(sys: &mut [u8], at: usize, kind: u8, min: [f32; 3], max: [f32; 3]) {
    sys[at + 0x10] = kind;
    putf(sys, at + 0x20, &max);
    putf(sys, at + 0x30, &min);
}

#[test]
fn audits_interiors_collision_vehicles_and_clothing() {
    let dir = std::env::temp_dir().join(format!("assetconv-audit-{}", std::process::id()));
    let stream = dir.join("source/pack/stream");
    fs::create_dir_all(&stream).unwrap();
    let write = |name: &str, bytes: &[u8]| fs::write(stream.join(name), bytes).unwrap();
    write("test_mlo.ytyp", &types());
    write("placements.ymap", &map());
    let mut col = vec![0; 256];
    bound(&mut col, 0, 10, [-5.; 3], [5.; 3]);
    write("hi_col.ybn", &rsc7(43, col));
    let mut chair = vec![0; 512];
    put64(&mut chair, 0xC8, 0x5000_0100);
    bound(&mut chair, 0x100, 3, [-0.5, -0.5, 0.], [0.5, 0.5, 1.]);
    write("chair.ydr", &rsc7(165, chair));
    write("mycar.yft", &rsc7(162, Vec::new()));
    write(
        "mp_m_freemode_01_pack^jbib_000_u.ydd",
        &rsc7(165, Vec::new()),
    );
    write("mp_m_freemode_01_pack.ymt", b"binary");
    write(
        "vehicles.meta",
        b"<?xml version=\"1.0\"?>\n<CVehicleModelInfo__InitDataList><Item><modelName>mycar</modelName><handlingId>MYCAR</handlingId></Item></CVehicleModelInfo__InitDataList>",
    );
    write(
        "pack.meta",
        b"<ShopPedApparel><pedName>mp_m_freemode_01</pedName><dlcName>pack</dlcName></ShopPedApparel>",
    );
    write("binary.meta", &[0xff, 0xfe, 0]);
    let names = dir.join("names.txt");
    fs::write(&names, "chair\nlamp\nstock_interior\nabsent_col\n").unwrap();
    let report = dir.join("report");
    let result = Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .arg("inventory")
        .arg(dir.join("source"))
        .arg(&report)
        .arg(&names)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let read = |name: &str| fs::read_to_string(report.join(name)).unwrap();
    let hash = |name: &str| format!("{:08x}", joaat_lower(name));

    let interiors = read("interiors.tsv");
    let local = format!(
        "{}\ttest_mlo\tlocal\t2\t1\t1\t1\t1\t6\t1\t[94.0, 194.0, 4.0]\t[106.0, 206.0, 16.0]\tportal 0 links rooms 1->5 of 2; portal 0 has 3 corners",
        hash("test_mlo")
    );
    assert!(interiors.contains(&local), "{interiors}");
    let absent = format!(
        "{}\tstock_interior\tabsent\t-\t-\t-\t-\t-\t-\t1\t-\t-\tno_local_definition",
        hash("stock_interior")
    );
    assert!(interiors.contains(&absent), "{interiors}");

    let missing = read("missing.tsv");
    assert!(
        missing.contains(&format!(
            "mlo_entity_set\t{}\tlamp\t1\tno_local_match",
            hash("lamp")
        )),
        "{missing}"
    );
    assert!(!missing.contains("mlo_child"), "{missing}");

    let collisions = read("collisions.tsv");
    for row in [
        format!(
            "ybn\t{}\thi_col\tcomposite(10)\t[-5.0, -5.0, -5.0]\t[5.0, 5.0, 5.0]\tok",
            hash("hi_col")
        ),
        format!(
            "ydr_bound\t{}\tchair\tbox(3)\t[-0.5, -0.5, 0.0]\t[0.5, 0.5, 1.0]\tok",
            hash("chair")
        ),
        format!(
            "map_physics_dictionary\t{}\thi_col\tmaps=1\t-\t-\tlocal_ybn",
            hash("hi_col")
        ),
        format!(
            "map_physics_dictionary\t{}\tabsent_col\tmaps=1\t-\t-\tno_local_ybn",
            hash("absent_col")
        ),
        format!(
            "archetype\t{}\tchair\tasset_type=2 physics={}\t-\t-\tydr_embedded_bound",
            hash("chair"),
            hash("absent_col")
        ),
    ] {
        assert!(collisions.contains(&row), "{row}\n{collisions}");
    }

    assert!(
        read("vehicles.tsv")
            .contains("vehicle\tmycar\t\t\t\tmycar\tmycar\tyes\tno\t0\tno\tno\tno\tmissing_txd")
    );
    let clothing = read("clothing.tsv");
    assert!(clothing.contains("drawable\tmp_m_freemode_01_pack\tcomponent\tjbib\t000\tmp_m_freemode_01_pack^jbib_000_u\t0\t0\tno_texture"), "{clothing}");
    assert!(
        clothing.contains("apparel_meta\tmp_m_freemode_01_pack\t-\t-\t-\t-\t-\t-\t-"),
        "{clothing}"
    );

    let summary = read("summary.txt");
    for part in [
        "entities=2 including_mlo=2",
        "missing_rows no_local_match=2",
        "interior_definitions=1 interior_instances_without_local_definition=1 interior_children=1 interior_entity_set_children=1 interior_issues=2",
        "collision_headers_with_problems=0 archetypes_without_collision=0 map_physics_dictionaries_without_local_ybn=1",
        "vehicles=1 vehicles_without_local_yft=0",
        "clothing_drawables=1 clothing_drawables_without_texture=1",
        "notes=0",
    ] {
        assert!(summary.contains(part), "{part}\n{summary}");
    }

    // A truncated portal table is reported on the interior; the placements still count.
    let mut broken = types();
    let at = 21 + 0x60 + 16 * 6 + 4;
    put(&mut broken, at, 60);
    fs::write(stream.join("test_mlo.ytyp"), broken).unwrap();
    let again = dir.join("again");
    let result = Command::new(env!("CARGO_BIN_EXE_americasm-assetconv"))
        .arg("inventory")
        .arg(dir.join("source"))
        .arg(&again)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let interiors = fs::read_to_string(again.join("interiors.tsv")).unwrap();
    assert!(
        interiors.contains("unparsed: block 0x995072ca is not made of 64-byte records"),
        "{interiors}"
    );
    fs::remove_dir_all(&dir).unwrap();
    assert!(!Path::new(&dir).exists());
}
