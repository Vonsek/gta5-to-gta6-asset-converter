//! Write static CMapData placements from a local v122 schema. Only structure
//! and enum definitions are carried over. Instance blocks and auxiliary
//! indexes refer to the old scene and must never be copied.
use super::{
    Aabb, ModelError,
    odrp::{ODRP_MAGIC, ODRP_VERSION, OdrpLayout, encode_odrp_ptr},
};
use crate::{
    building::valid_name,
    codec::{joaat::joaat_lower, murmur3::rage9_asset_key},
    rsc::{
        decode_sys_ptr,
        header::{ResourceKind, Rsc8Container},
        read_u16, read_u32, read_u64,
        relinker::SegmentBuilder,
        write_f32, write_u16, write_u32, write_u64,
    },
};
use std::collections::BTreeSet;

const ROOT: u32 = 0xd359_3fa6;
const ENTITY: u32 = 0xce50_1483;
const ROOT_SIZE: usize = 1120;
const ENTITY_SIZE: usize = 144;
type Result<T> = std::result::Result<T, ModelError>;
fn bad(message: &str) -> ModelError {
    ModelError::Invalid(message.to_owned())
}

/// An external map plus the length of its referenced entity array.
#[derive(Clone, Copy, Debug)]
pub struct MapParent<'a> {
    pub name: &'a str,
    pub count: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct MapEntity<'a> {
    pub archetype: &'a str,
    pub position: [f32; 3],
    /// The inverse of the local-to-world rotation in XYZW order.
    pub rotation: [f32; 4],
    pub scale_xy: f32,
    pub scale_z: f32,
    pub flags: u32,
    /// -1 for no parent, otherwise an index in the selected entity array.
    pub parent: i16,
    /// -1 selects the same map. Other indices refer to StaticMap.parents.
    pub parent_map: i16,
    pub distance: f32,
    pub child_distance: f32,
    pub children: u32,
    pub level: u8,
    pub priority: u8,
}
impl<'a> MapEntity<'a> {
    /// Independent high-detail instance with no LOD parent.
    pub fn orphan(archetype: &'a str, position: [f32; 3], distance: f32) -> Self {
        Self {
            archetype,
            position,
            rotation: [0., 0., 0., 1.],
            scale_xy: 1.,
            scale_z: 1.,
            flags: 0x0018_0094,
            parent: -1,
            parent_map: -1,
            distance,
            child_distance: 0.,
            children: 0,
            level: 5,
            priority: 0,
        }
    }
}
/// All positions and extents use the input coordinate system. The same
/// translation is applied once to the three sets of coordinates.
#[derive(Debug)]
pub struct StaticMap<'a> {
    pub name: &'a str,
    pub parents: Vec<MapParent<'a>>,
    pub entities: Vec<MapEntity<'a>>,
    pub offset: [f32; 3],
    pub bounds: Aabb,
    pub streaming: Aabb,
    pub flags: u32,
    pub content_flags: u32,
}

fn schema(b: &mut SegmentBuilder, sys: &[u8]) -> Result<()> {
    if sys.len() < 96 || read_u16(sys, 72) > 256 || read_u16(sys, 74) > 256 {
        return Err(bad("unsupported map metadata table sizes"));
    }
    let layout = OdrpLayout::parse(sys)?;
    let root = layout
        .root_block_1based
        .checked_sub(1)
        .and_then(|i| layout.blocks.get(i as usize));
    if root.is_none_or(|v| v.struct_hash != ROOT || v.byte_size != ROOT_SIZE as u32) {
        return Err(bad("expected one CMapData root"));
    }
    for (kind, sig, stride, count, key, offset, tag) in [
        (ROOT, 0x35ce_69c9, ROOT_SIZE, 60, 0xccab_9307, 208, 0x52),
        (ENTITY, 0x0ddc_55aa, ENTITY_SIZE, 29, 0x0116_6164, 56, 0x32),
    ] {
        let Some(st) = layout.structs.iter().find(|t| t.name_hash == kind) else {
            return Err(bad("map structure absent"));
        };
        if st.signature != sig
            || st.byte_size as usize != stride
            || st.member_count != count
            || !st
                .members
                .iter()
                .any(|m| m.name_hash == key && m.byte_offset == offset && m.field_type == tag)
        {
            return Err(bad("unsupported map structure layout"));
        }
    }
    let mut declared = BTreeSet::new();
    let table = b.alloc_sys(32 * layout.structs.len());
    b.write_sys_ptr(40, table);
    write_u16(&mut b.sys, 72, read_u16(sys, 72));
    for (i, st) in layout.structs.iter().enumerate() {
        if !declared.insert(st.name_hash) || st.member_count == 0 || st.member_count > 1024 {
            return Err(bad("invalid map structure"));
        }
        let at = table + 32 * i;
        write_u32(&mut b.sys, at, st.name_hash);
        write_u32(&mut b.sys, at + 4, st.signature);
        write_u32(&mut b.sys, at + 8, st.flags);
        write_u32(&mut b.sys, at + 24, st.byte_size);
        write_u16(&mut b.sys, at + 30, st.member_count);
        let members = b.push_sys(&sys[st.member_offset..st.member_offset + 16 * st.members.len()]);
        b.write_sys_ptr(at + 16, members);
    }
    let n = read_u16(sys, 74);
    let source =
        decode_sys_ptr(read_u64(sys, 48), sys.len()).ok_or_else(|| bad("missing enum table"))?;
    let enums = b.alloc_sys(24 * usize::from(n));
    b.write_sys_ptr(48, enums);
    write_u16(&mut b.sys, 74, n);
    for j in 0..usize::from(n) {
        let from = source + 24 * j;
        let at = enums + 24 * j;
        let kind = read_u32(sys, from);
        let size = read_u32(sys, from + 16);
        if !declared.insert(kind) || !(1..=4096).contains(&size) {
            return Err(bad("invalid map enum"));
        }
        let p = decode_sys_ptr(read_u64(sys, from + 8), sys.len())
            .ok_or_else(|| bad("bad enum values pointer"))?;
        let data = sys
            .get(p..p + 16 * size as usize)
            .ok_or(ModelError::Truncated("enum values"))?;
        let dst = b.push_sys(data);
        b.write_sys_ptr(at + 8, dst);
        write_u32(&mut b.sys, at, kind);
        write_u32(&mut b.sys, at + 4, read_u32(sys, from + 4));
        write_u32(&mut b.sys, at + 16, size);
    }
    if !declared.contains(&0x0701_af5f) || !declared.contains(&0x4b5a_cc2f) {
        return Err(bad("missing placement enums"));
    }
    Ok(())
}

fn validate(m: &StaticMap<'_>) -> Result<()> {
    if !valid_name(m.name)
        || m.entities.is_empty()
        || m.entities.len() > u16::MAX as usize
        || m.parents.len() > i16::MAX as usize
    {
        return Err(bad("invalid map name or count"));
    }
    let mut names = BTreeSet::from([m.name]);
    for parent in &m.parents {
        if !valid_name(parent.name) || parent.count == 0 || !names.insert(parent.name) {
            return Err(bad("invalid or duplicate parent map"));
        }
    }
    for k in 0..3 {
        let xs = [
            m.streaming.min[k],
            m.bounds.min[k],
            m.bounds.max[k],
            m.streaming.max[k],
        ];
        if !xs.is_sorted() || xs.iter().any(|x| !(x + m.offset[k]).is_finite()) {
            return Err(bad("invalid map extents"));
        }
    }
    let mut children = vec![0u32; m.entities.len()];
    for e in &m.entities {
        if !valid_name(e.archetype)
            || e.level > 6
            || e.priority > 3
            || !(0.0001..=1000.).contains(&e.scale_xy)
            || !(0.0001..=1000.).contains(&e.scale_z)
            || !(0.999..=1.001).contains(&e.rotation.iter().map(|x| x * x).sum::<f32>())
            || !e.distance.is_finite()
            || !(e.distance == -1. || e.distance > 0.)
            || !e.child_distance.is_finite()
            || e.child_distance < 0.
            || e.position
                .iter()
                .zip(m.offset)
                .any(|(x, dx)| !(x + dx).is_finite())
        {
            return Err(bad("invalid map placement"));
        }
        match (e.parent_map, e.parent) {
            (-1, -1) => {}
            (-1, j) if j >= 0 => {
                let i = j as usize;
                let parent = m
                    .entities
                    .get(i)
                    .ok_or_else(|| bad("local parent out of bounds"))?;
                if parent.level <= e.level || parent.level == 5 {
                    return Err(bad("invalid LOD hierarchy"));
                }
                children[i] += 1;
            }
            (i, j)
                if i >= 0
                    && j >= 0
                    && m.parents
                        .get(i as usize)
                        .is_some_and(|p| (j as u16) < p.count) => {}
            _ => return Err(bad("invalid external map reference")),
        }
    }
    for (e, n) in m.entities.iter().zip(children) {
        if n > e.children {
            return Err(bad("too few children declared"));
        }
    }
    Ok(())
}

fn block(b: &mut SegmentBuilder, table: usize, id: u32, kind: u32, n: usize) -> usize {
    let desc = table + (id as usize - 1) * 16;
    let p = b.alloc_sys(n);
    write_u32(&mut b.sys, desc, kind);
    write_u32(&mut b.sys, desc + 4, n as u32);
    b.write_sys_ptr(desc + 8, p);
    p
}

fn vector(s: &mut [u8], p: usize, v: &[f32]) {
    for (i, &c) in v.iter().enumerate() {
        write_f32(s, p + 4 * i, c)
    }
}

/// Build a loose static .zmap. The caller supplies the system segment of
/// a v122 map with the expected CMapData and CEntityDef schema.
pub fn write_static_map(schema_sys: &[u8], map: &StaticMap<'_>) -> Result<Rsc8Container> {
    validate(map)?;
    let mut b = SegmentBuilder::new();
    b.alloc_sys(96);
    let page = b.alloc_sys(48);
    b.write_sys_ptr(8, page);
    b.sys[16..20].copy_from_slice(&ODRP_MAGIC);
    write_u32(&mut b.sys, 20, ODRP_VERSION);
    write_u32(&mut b.sys, 32, 1);
    schema(&mut b, schema_sys)?;
    let n = map.entities.len();
    let nb = if map.parents.is_empty() { 3 } else { 5 };
    let table = b.alloc_sys(16 * nb);
    b.write_sys_ptr(56, table);
    write_u16(&mut b.sys, 76, nb as u16);
    let root = block(&mut b, table, 1, ROOT, ROOT_SIZE);
    let entities = block(&mut b, table, 2, ENTITY, ENTITY_SIZE * n);
    let refs = block(&mut b, table, 3, 7, 8 * n);
    write_u32(&mut b.sys, root + 8, joaat_lower(map.name));
    write_u64(&mut b.sys, root + 16, rage9_asset_key(map.name));
    if let Some(first) = map.parents.first() {
        let len = map.parents.len();
        let keys = block(&mut b, table, 4, 0x4f, len * 8);
        let hashes = block(&mut b, table, 5, 0x4a, len * 4);
        for (i, p) in map.parents.iter().enumerate() {
            write_u64(&mut b.sys, keys + 8 * i, rage9_asset_key(p.name));
            write_u32(&mut b.sys, hashes + 4 * i, joaat_lower(p.name));
        }
        for at in [24, 28] {
            write_u32(&mut b.sys, root + at, len as u32)
        }
        write_u64(&mut b.sys, root + 32, encode_odrp_ptr(4, 0));
        write_u64(&mut b.sys, root + 40, rage9_asset_key(first.name));
        write_u64(&mut b.sys, root + 88, encode_odrp_ptr(5, 0));
        for at in [96, 98] {
            write_u16(&mut b.sys, root + at, len as u16)
        }
        write_u32(&mut b.sys, root + 104, joaat_lower(first.name));
    }
    write_u32(&mut b.sys, root + 128, map.flags);
    write_u32(&mut b.sys, root + 132, map.content_flags);
    let world = |p: [f32; 3]| -> [f32; 3] { std::array::from_fn(|k| p[k] + map.offset[k]) };
    for (i, v) in [
        map.streaming.min,
        map.streaming.max,
        map.bounds.min,
        map.bounds.max,
    ]
    .into_iter()
    .enumerate()
    {
        let p = root + 144 + 16 * i;
        let [x, y, z] = world(v);
        vector(&mut b.sys, p, &[x, y, z, x]);
    }
    write_u64(&mut b.sys, root + 208, encode_odrp_ptr(3, 0));
    for at in [216, 218] {
        write_u16(&mut b.sys, root + at, n as u16)
    }
    for (i, e) in map.entities.iter().enumerate() {
        let delta = i * ENTITY_SIZE;
        let p = entities + delta;
        write_u64(&mut b.sys, refs + 8 * i, encode_odrp_ptr(2, delta as u64));
        write_u64(
            &mut b.sys,
            p + 8,
            rage9_asset_key(&format!("{}/{}", map.name, i)),
        );
        vector(&mut b.sys, p + 16, &e.rotation);
        write_u64(&mut b.sys, p + 32, rage9_asset_key(e.archetype));
        vector(&mut b.sys, p + 56, &world(e.position));
        write_u32(&mut b.sys, p + 68, joaat_lower(e.archetype));
        write_u32(&mut b.sys, p + 72, e.flags);
        write_f32(&mut b.sys, p + 84, e.scale_xy);
        write_f32(&mut b.sys, p + 88, e.scale_z);
        b.sys[p + 92..p + 94].copy_from_slice(&e.parent.to_le_bytes());
        b.sys[p + 94..p + 96].copy_from_slice(&e.parent_map.to_le_bytes());
        write_f32(&mut b.sys, p + 96, e.distance);
        write_f32(&mut b.sys, p + 100, e.child_distance);
        write_u32(&mut b.sys, p + 104, e.children);
        b.sys[p + 124] = e.priority;
        b.sys[p + 126] = e.level;
        b.sys[p + 127..p + 130].fill(0xff);
    }
    let (sys, gfx) = b.finish();
    Ok(Rsc8Container::from_segments(
        ResourceKind::MapData.version(),
        sys,
        gfx,
    )?)
}
