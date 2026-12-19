//! Loose GTA V metadata (0DRP v121). Follow root arrays, never scan dead records.
//! Struct kinds are the case-sensitive JOAAT of the struct name (`CMloRoomDef` and so on).
use crate::rsc7::{Resource, Result, bytes, half, pointer, word};

const ENTITY: u32 = 0xce501483; // CEntityDef
const MLO_INSTANCE: u32 = 0x09cc28be; // CMloInstanceDef
const MLO_ARCHETYPE: u32 = 0x10506455; // CMloArchetypeDef
const ROOM: u32 = 0x0b1811f1; // CMloRoomDef, 112 bytes
const PORTAL: u32 = 0x995072ca; // CMloPortalDef, 64 bytes
const ENTITY_SET: u32 = 0xd6a799f9; // CMloEntitySet, 48 bytes
const POINTERS: u32 = 7;
// Hash or uint element arrays (`Array_uint`).
const HASH_ARRAYS: [u32; 2] = [0x4a, 0x15];

#[derive(Default)]
pub struct Definition {
    pub hash: u32,
    pub kind: u32,
    pub asset: u32,
    pub dict: u32,
    pub physics: u32,
}

/// One `CMloArchetypeDef`. Child positions are local to the interior.
#[derive(Default)]
pub struct Mlo {
    pub hash: u32,
    pub rooms: usize,
    pub portals: usize,
    pub entity_sets: usize,
    pub children: Vec<u32>,
    pub set_children: Vec<u32>,
    /// Largest distance of a room corner (room 0 excluded when more exist) or child origin from
    /// the interior origin. Rotation-invariant, so it bounds every placement without the quaternion.
    pub radius: f32,
    pub issues: Vec<String>,
}

#[derive(Default)]
pub struct Map {
    pub entities: Vec<(u32, [f32; 3])>,
    pub interiors: usize,
    /// `CMloInstanceDef` archetype, world origin and largest scale component.
    pub mlo_instances: Vec<(u32, [f32; 3], f32)>,
    pub grass: Vec<(u32, usize, [f32; 3], [f32; 3])>,
    pub generators: Vec<(u32, [f32; 3])>,
    pub time_flags: Vec<(u32, u32)>,
    pub definitions: Vec<Definition>,
    pub mlos: Vec<Mlo>,
    /// `CMapData.physicsDictionaries` names.
    pub physics: Vec<u32>,
    /// Problems in optional tables that do not invalidate the placements.
    pub notes: Vec<String>,
}

struct Blocks<'a>(Vec<(u32, &'a [u8])>);

impl<'a> Blocks<'a> {
    fn resolve(&self, id: usize) -> Result<(u32, &'a [u8])> {
        // Low twelve bits select a 1-based block. Upper bits give a byte offset.
        let index = (id & 4095).checked_sub(1).ok_or("null metadata block")?;
        let (kind, block) = self.0.get(index).ok_or("bad metadata index")?;
        Ok((*kind, block.get(id >> 12..).ok_or("bad metadata offset")?))
    }

    fn array(
        &self,
        owner: &[u8],
        at: usize,
        kind: u32,
        stride: usize,
    ) -> Result<std::slice::ChunksExact<'a, u8>> {
        self.array_of(owner, at, &[kind], stride)
    }

    fn array_of(
        &self,
        owner: &[u8],
        at: usize,
        kinds: &[u32],
        stride: usize,
    ) -> Result<std::slice::ChunksExact<'a, u8>> {
        let n = half(owner, at + 8)?;
        if n == 0 {
            return Ok([].chunks_exact(stride));
        }
        let (actual, block) = self.resolve(pointer(owner, at)?)?;
        if !kinds.contains(&actual) {
            return Err(format!("expected array {:#x}, found {actual:#x}", kinds[0]));
        }
        Ok(block
            .get(..n * stride)
            .ok_or("short metadata array")?
            .chunks_exact(stride))
    }

    /// Like [`Self::array`], also requiring the whole block to hold records of this size.
    fn records(
        &self,
        owner: &[u8],
        at: usize,
        kind: u32,
        stride: usize,
    ) -> Result<std::slice::ChunksExact<'a, u8>> {
        if half(owner, at + 8)? != 0 {
            let index = (pointer(owner, at)? & 4095).saturating_sub(1);
            if self.0.get(index).is_some_and(|b| b.1.len() % stride != 0) {
                return Err(format!(
                    "block {kind:#x} is not made of {stride}-byte records"
                ));
            }
        }
        self.array(owner, at, kind, stride)
    }

    /// Archetype hashes of the `CEntityDef` pointer array at `at`, and their local origins.
    fn entities(&self, owner: &[u8], at: usize) -> Result<Vec<(u32, [f32; 3])>> {
        let mut out = Vec::new();
        for entry in self.array(owner, at, POINTERS, 8)? {
            let (class, row) = self.resolve(pointer(entry, 0)?)?;
            if class != ENTITY {
                return Err(format!("unexpected interior entity class {class:#x}"));
            }
            out.push((word(row, 8)?, xyz(row, 32)?));
        }
        Ok(out)
    }
}

fn xyz(row: &[u8], at: usize) -> Result<[f32; 3]> {
    let mut point = [0.; 3];
    for (i, v) in point.iter_mut().enumerate() {
        *v = f32::from_le_bytes(bytes(row, at + i * 4)?);
        if !v.is_finite() {
            return Err("non-finite coordinate".into());
        }
    }
    Ok(point)
}

fn length(p: [f32; 3]) -> f32 {
    (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt()
}

fn mlo_detail(blocks: &Blocks, row: &[u8], mlo: &mut Mlo) -> Result<()> {
    for (hash, origin) in blocks.entities(row, 152)? {
        mlo.children.push(hash);
        mlo.radius = mlo.radius.max(length(origin));
    }
    let rooms: Vec<_> = blocks.records(row, 168, ROOM, 112)?.collect();
    mlo.rooms = rooms.len();
    for (i, room) in rooms.iter().enumerate() {
        let (lo, hi) = (xyz(room, 32)?, xyz(room, 48)?);
        if (0..3).any(|k| lo[k] > hi[k]) {
            mlo.issues.push(format!("room {i} has inverted bounds"));
        } else if i > 0 || rooms.len() == 1 {
            for corner in 0..8 {
                let pick = |k: usize| if corner >> k & 1 == 1 { hi[k] } else { lo[k] };
                mlo.radius = mlo.radius.max(length([pick(0), pick(1), pick(2)]));
            }
        }
    }
    for (i, portal) in blocks.records(row, 184, PORTAL, 64)?.enumerate() {
        mlo.portals += 1;
        let (from, to) = (word(portal, 8)? as usize, word(portal, 12)? as usize);
        if from >= rooms.len() || to >= rooms.len() {
            mlo.issues.push(format!(
                "portal {i} links rooms {from}->{to} of {}",
                rooms.len()
            ));
        }
        let corners = half(portal, 40)?;
        if corners != 4 {
            mlo.issues.push(format!("portal {i} has {corners} corners"));
        }
    }
    for set in blocks.records(row, 200, ENTITY_SET, 48)? {
        mlo.entity_sets += 1;
        for (hash, origin) in blocks.entities(set, 32)? {
            mlo.set_children.push(hash);
            mlo.radius = mlo.radius.max(length(origin));
        }
    }
    Ok(())
}

pub fn parse(resource: &Resource, types: bool) -> Result<Map> {
    let header = resource.segment(0x50000000, 80)?;
    if word(header, 16)? != 0x50524430 || half(header, 20)? != 121 {
        return Err("expected 0DRP v121".into());
    }
    let table = resource.segment(pointer(header, 48)?, 16 * half(header, 76)?)?;
    let mut blocks = Blocks(Vec::new());
    for block in table.chunks_exact(16) {
        blocks.0.push((
            word(block, 0)?,
            resource.segment(pointer(block, 8)?, word(block, 4)? as usize)?,
        ));
    }
    let (kind, root) = blocks.resolve(word(header, 28)? as usize)?;
    if kind != if types { 0xd98bb561 } else { 0xd3593fa6 } {
        return Err("wrong metadata root".into());
    }
    let mut map = Map::default();
    for entry in blocks.array(root, if types { 24 } else { 96 }, POINTERS, 8)? {
        let (class, row) = blocks.resolve(pointer(entry, 0)?)?;
        match (types, class) {
            (true, 0x82d6fc83 | 0x76b0c56c | MLO_ARCHETYPE) => {
                let hash = word(row, 88)?;
                if class == 0x76b0c56c {
                    map.time_flags.push((hash, word(row, 144)?));
                }
                map.definitions.push(Definition {
                    hash,
                    kind: word(row, 108)?,
                    asset: word(row, 112)?,
                    dict: word(row, 100)?,
                    physics: word(row, 104)?,
                });
                if class == MLO_ARCHETYPE {
                    let mut mlo = Mlo {
                        hash,
                        ..Mlo::default()
                    };
                    if let Err(e) = mlo_detail(&blocks, row, &mut mlo) {
                        mlo.issues.push(format!("unparsed: {e}"));
                    }
                    map.mlos.push(mlo);
                }
            }
            (false, ENTITY | MLO_INSTANCE) => {
                let (hash, origin) = (word(row, 8)?, xyz(row, 32)?);
                map.entities.push((hash, origin));
                if class == MLO_INSTANCE {
                    map.interiors += 1;
                    let scale = [64, 68]
                        .map(|at| bytes(row, at).map(f32::from_le_bytes))
                        .into_iter()
                        .collect::<Result<Vec<_>>>()?
                        .into_iter()
                        .map(f32::abs)
                        .filter(|s| s.is_finite())
                        .fold(1f32, f32::max);
                    map.mlo_instances.push((hash, origin, scale));
                }
            }
            _ => return Err(format!("unknown metadata class {class:#x}")),
        }
    }
    if !types {
        for batch in blocks.array(root, 0xd0, 0x7c475b5d, 96)? {
            let instances = blocks.array(batch, 72, 0xed86f522, 16)?;
            map.grass.push((
                word(batch, 48)?,
                instances.len(),
                xyz(batch, 0)?,
                xyz(batch, 16)?,
            ));
        }
        for generator in blocks.array(root, 0xf0, 0x6ee83bdf, 80)? {
            map.generators
                .push((word(generator, 44)?, xyz(generator, 16)?));
        }
        match blocks.array_of(root, 160, &HASH_ARRAYS, 4) {
            Ok(names) => {
                for name in names {
                    map.physics.push(word(name, 0)?);
                }
            }
            Err(e) => map.notes.push(format!("physicsDictionaries unparsed: {e}")),
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use crate::codec::joaat::joaat_exact;

    #[test]
    fn struct_kinds_are_exact_joaat_of_their_names() {
        for (name, kind) in [
            ("CEntityDef", super::ENTITY),
            ("CMloInstanceDef", super::MLO_INSTANCE),
            ("CMloArchetypeDef", super::MLO_ARCHETYPE),
            ("CMloRoomDef", super::ROOM),
            ("CMloPortalDef", super::PORTAL),
            ("CMloEntitySet", super::ENTITY_SET),
        ] {
            assert_eq!(joaat_exact(name), kind, "{name}");
        }
    }
}
