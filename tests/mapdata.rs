use americasm_assetconv::{
    codec::{joaat::joaat_lower, murmur3::rage9_asset_key},
    model::{
        Aabb,
        mapdata::{MapEntity, MapParent, StaticMap, write_static_map},
    },
    rsc::{
        decode_sys_ptr,
        header::{ResourceKind, Rsc8Container},
        read_f32, read_u16, read_u32, read_u64,
        relinker::SegmentBuilder,
        write_u16, write_u32, write_u64,
    },
};

fn schema() -> Vec<u8> {
    let mut b = SegmentBuilder::new();
    b.alloc_sys(96);
    let page = b.alloc_sys(32);
    b.write_sys_ptr(8, page);
    b.sys[16..20].copy_from_slice(b"0DRP");
    write_u32(&mut b.sys, 20, 122);
    write_u32(&mut b.sys, 32, 1);
    let table = b.alloc_sys(64);
    b.write_sys_ptr(40, table);
    for (i, (kind, sig, size, n)) in [
        (0xd3593fa6, 0x35ce69c9, 1120, 60),
        (0xce501483, 0x0ddc55aa, 144, 29),
    ]
    .into_iter()
    .enumerate()
    {
        let o = table + 32 * i;
        let fields = b.alloc_sys(n * 16);
        b.write_sys_ptr(o + 16, fields);
        write_u32(&mut b.sys, o, kind);
        write_u32(&mut b.sys, o + 4, sig);
        write_u32(&mut b.sys, o + 24, size);
        write_u16(&mut b.sys, o + 30, n as u16);
        let (key, at, tag) = if i == 0 {
            (0xccab9307, 208, 0x52)
        } else {
            (0x01166164, 56, 0x32)
        };
        write_u32(&mut b.sys, fields, key);
        write_u32(&mut b.sys, fields + 4, at);
        b.sys[fields + 8] = tag;
    }
    let enums = b.alloc_sys(48);
    b.write_sys_ptr(48, enums);
    for (i, (name, n)) in [(0x0701af5f, 4), (0x4b5acc2f, 7)].into_iter().enumerate() {
        let a = enums + 24 * i;
        write_u32(&mut b.sys, a, name);
        let v = b.alloc_sys(n * 16);
        b.write_sys_ptr(a + 8, v);
        write_u32(&mut b.sys, a + 16, n as u32);
        for j in 0..n {
            write_u64(&mut b.sys, v + 16 * j, j as u64);
        }
    }
    let blocks = b.alloc_sys(16);
    b.write_sys_ptr(56, blocks);
    let prior = b.push_sys(&[0x97; 1120]);
    b.write_sys_ptr(blocks + 8, prior);
    write_u32(&mut b.sys, blocks, 0xd3593fa6);
    write_u32(&mut b.sys, blocks + 4, 1120);
    write_u16(&mut b.sys, 72, 2);
    write_u16(&mut b.sys, 74, 2);
    write_u16(&mut b.sys, 76, 1);
    let extra = b.push_sys(&[0x5c; 64]);
    b.write_sys_ptr(80, extra);
    b.finish().0
}

fn ptr(s: &[u8], at: usize) -> usize {
    decode_sys_ptr(read_u64(s, at), s.len()).expect("mapped pointer")
}

fn data() -> StaticMap<'static> {
    let mut low = MapEntity::orphan("distant", [0., -13., 4.], 700.);
    low.level = 1;
    low.children = 1;
    low.child_distance = 120.;
    let mut high = MapEntity::orphan("facade", [2., -12., 4.], 120.);
    high.parent = 0;
    high.level = 0;
    high.rotation = [0., 0., 1., 0.];
    high.scale_xy = 1.6;
    let mut remote = MapEntity::orphan("steps", [3., -10., 5.], 40.);
    remote.parent = 4;
    remote.parent_map = 0;
    remote.level = 0;
    StaticMap {
        name: "harbour",
        parents: vec![MapParent {
            name: "city",
            count: 5,
        }],
        entities: vec![low, high, remote],
        offset: [1500., 10., 0.75],
        bounds: Aabb {
            min: [-10., -16., 0.],
            max: [8., 3., 40.],
        },
        streaming: Aabb {
            min: [-1200.; 3],
            max: [1200.; 3],
        },
        flags: 1,
        content_flags: 3,
    }
}

#[test]
fn fresh_placement_blocks_have_one_based_refs_and_no_prior_instances() {
    let out = write_static_map(&schema(), &data())
        .unwrap()
        .to_rsc8_bytes_uncompressed()
        .unwrap();
    assert_eq!(
        ResourceKind::from_extension("zmap"),
        Some(ResourceKind::MapData)
    );
    let payload = Rsc8Container::from_rsc8_bytes(&out).unwrap();
    assert_eq!(payload.header.version, 122);
    assert!(payload.gfx.is_empty());
    let s = &payload.sys;
    assert!(!s.windows(24).any(|p| p == [0x97; 24] || p == [0x5c; 24]));
    assert_eq!(read_u32(s, 32), 1);
    assert_eq!(
        (read_u16(s, 72), read_u16(s, 74), read_u16(s, 76)),
        (2, 2, 5)
    );
    assert_eq!((read_u64(s, 64), read_u64(s, 80)), (0, 0));
    let table = ptr(s, 56);
    let resolve = |field: usize, kind: u32| {
        let k = read_u64(s, field);
        let b = table + (((k & 0xfffff) as usize) - 1) * 16;
        assert_eq!(read_u32(s, b), kind);
        let n = (k >> 20) as usize;
        assert!(n < read_u32(s, b + 4) as usize);
        ptr(s, b + 8) + n
    };
    let root = ptr(s, table + 8);
    assert_eq!(read_u32(s, table), 0xd3593fa6);
    assert_eq!(read_u32(s, root + 8), joaat_lower("harbour"));
    assert_eq!(read_u64(s, root + 16), rage9_asset_key("harbour"));
    assert_eq!(read_u64(s, root + 40), rage9_asset_key("city"));
    assert_eq!(
        read_u64(s, resolve(root + 32, 0x4f)),
        rage9_asset_key("city")
    );
    assert_eq!(read_u32(s, resolve(root + 88, 0x4a)), joaat_lower("city"));
    assert_eq!(read_u32(s, root + 104), joaat_lower("city"));
    assert_eq!(
        (
            read_f32(s, root + 144),
            read_f32(s, root + 176),
            read_f32(s, root + 200)
        ),
        (300., 1490., 40.75)
    );
    assert_eq!(read_u32(s, root + 216), 0x30003);
    let refs = resolve(root + 208, 7);
    let a = resolve(refs, 0xce501483);
    let b = resolve(refs + 8, 0xce501483);
    let c = resolve(refs + 16, 0xce501483);
    assert_eq!(b, a + 144);
    assert_eq!(c, b + 144);
    assert_ne!(read_u64(s, a + 8), read_u64(s, b + 8));
    assert_eq!(read_u32(s, a + 104), 1);
    assert_eq!(read_f32(s, a + 100), 120.);
    assert_eq!((read_u32(s, a + 92), s[a + 126]), (u32::MAX, 1));
    assert_eq!(
        (read_u16(s, b + 92), read_u16(s, b + 94), s[b + 126]),
        (0, 65535, 0)
    );
    assert_eq!((read_u16(s, c + 92), read_u16(s, c + 94)), (4, 0));
    assert_eq!(read_u64(s, b + 32), rage9_asset_key("facade"));
    assert_eq!(read_u32(s, b + 68), joaat_lower("facade"));
    assert_eq!(
        [
            read_f32(s, b + 56),
            read_f32(s, b + 60),
            read_f32(s, b + 64)
        ],
        [1502., -2., 4.75]
    );
    assert_eq!((read_f32(s, b + 84), read_f32(s, b + 24)), (1.6, 1.));
    let en = ptr(s, 48);
    assert_eq!(read_u64(s, ptr(s, en + 32) + 6 * 16), 6);
}

#[test]
fn rejects_broken_schema_and_impossible_parent_links() {
    let raw = schema();
    let map = data();
    for (pos, value) in [
        (ptr(&raw, 40) + 4, 0),
        (ptr(&raw, 48) + 16, 9999),
        (ptr(&raw, 40) + 56, 128),
        (ptr(&raw, ptr(&raw, 40) + 16) + 4, 200),
    ] {
        let mut bad = raw.clone();
        write_u32(&mut bad, pos, value);
        assert!(write_static_map(&bad, &map).is_err());
    }
    for case in 0..10 {
        let mut m = data();
        match case {
            0 => m.entities[0].parent = 1,
            1 => m.entities[1].parent = 4,
            2 => m.entities[2].parent = 5,
            3 => m.entities[2].parent_map = 1,
            4 => m.entities[1].rotation = [0.; 4],
            5 => m.entities[0].position[2] = f32::NAN,
            6 => m.entities[0].scale_xy = 0.,
            7 => m.streaming.max[1] = 0.,
            8 => m.offset[1] = f32::INFINITY,
            _ => m.entities[0].children = 0,
        }
        assert!(write_static_map(&raw, &m).is_err(), "case {case}");
    }
}
#[test]
fn orphan_map_crossing_64k_has_no_dangling_array() {
    let mut m = data();
    m.parents.clear();
    m.entities = vec![MapEntity::orphan("island", [0.; 3], 300.); 480];
    let res = write_static_map(&schema(), &m).unwrap();
    let s = &res.sys;
    let root = ptr(s, ptr(s, 56) + 8);
    assert_eq!(read_u16(s, 76), 3);
    assert_eq!(read_u64(s, root + 32), 0);
    assert_eq!(read_u64(s, root + 88), 0);
    assert_eq!(read_u32(s, root + 216), 480 * 0x10001);
    assert_eq!(s[ptr(s, 8) + 8], res.header.sys_chunk_count());
    for i in 0..3 {
        let b = ptr(s, 56) + 16 * i;
        let start = ptr(s, b + 8);
        let end = start + read_u32(s, b + 4) as usize;
        let boundary = s.len() & !65535;
        assert!(end <= boundary || start >= boundary);
    }
}
