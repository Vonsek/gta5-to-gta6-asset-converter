//! LOD texture check for streamed drawables.
//!
//! A custom model can look fine up close and lose parts (a face, a shirt) at normal camera
//! distance when one of its lower LODs points at a shader with an empty texture slot, at a
//! shader that does not exist, or at a texture that is not shipped with the model. Stock models
//! never do this, so it only shows up on custom models and only at some distances.
//!
//! This walks every LOD, model and geometry and reports those cases before the model ships.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::model::drawable::Drawable;
use crate::rsc::read_u64;
use crate::texture::ttpf::TtpfPool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LodIssueKind {
    /// The geometry's shader index is past the end of the drawable's shader list.
    MissingShader { shader: u16, shader_count: usize },
    /// The shader has a texture slot with no texture behind it. `in_lod0`: the closest LOD draws
    /// with the same shader, so the slot is no difference between the LODs. Game models have
    /// optional slots like that, and they draw fine.
    EmptyTextureSlot {
        shader: u16,
        slot: usize,
        in_lod0: bool,
    },
    /// A texture only lower LODs use is not in any of the given texture pools.
    TextureNotShipped { shader: u16, key: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LodIssue {
    pub level: usize,
    pub model: usize,
    pub geometry: usize,
    pub kind: LodIssueKind,
}

impl LodIssue {
    /// Errors render wrong at a distance. A texture missing from the pools may still be a stock
    /// texture, and a slot the closest LOD leaves empty too may be an optional one.
    pub fn is_error(&self) -> bool {
        !matches!(
            self.kind,
            LodIssueKind::TextureNotShipped { .. }
                | LodIssueKind::EmptyTextureSlot { in_lod0: true, .. }
        )
    }
}

impl fmt::Display for LodIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = format!(
            "LOD{} model {} geometry {}",
            self.level, self.model, self.geometry
        );
        match self.kind {
            LodIssueKind::MissingShader {
                shader,
                shader_count,
            } => write!(
                f,
                "error: {at}: uses shader {shader}, but the drawable has {shader_count} shader(s)"
            ),
            LodIssueKind::EmptyTextureSlot {
                shader,
                slot,
                in_lod0: true,
            } => write!(
                f,
                "warning: {at}: shader {shader} texture slot {slot} is empty, also in LOD0 (fine if the slot is optional)"
            ),
            LodIssueKind::EmptyTextureSlot { shader, slot, .. } => write!(
                f,
                "error: {at}: shader {shader} texture slot {slot} is empty, this part renders without a texture"
            ),
            LodIssueKind::TextureNotShipped { shader, key } => write!(
                f,
                "warning: {at}: shader {shader} uses texture {key:#018x}, which only lower LODs use and none of the given texture pools has (fine only if it is a stock game texture)"
            ),
        }
    }
}

/// Summary of a LOD texture check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LodCheckReport {
    pub lods: usize,
    pub geometries: usize,
    pub issues: Vec<LodIssue>,
}

impl LodCheckReport {
    pub fn errors(&self) -> usize {
        self.issues.iter().filter(|i| i.is_error()).count()
    }

    pub fn warnings(&self) -> usize {
        self.issues.len() - self.errors()
    }
}

impl fmt::Display for LodCheckReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for issue in &self.issues {
            writeln!(f, "{issue}")?;
        }
        write!(
            f,
            "lod-check: {} LOD(s), {} geometries, {} error(s), {} warning(s)",
            self.lods,
            self.geometries,
            self.errors(),
            self.warnings()
        )
    }
}

/// Check every LOD of `drawable` (parsed from `sys`).
///
/// `has_texture` answers whether a texture key is shipped (for example, found in one of the
/// model's `.ttpf` pools). Pass `None` to skip that check.
pub fn check_lod_textures(
    sys: &[u8],
    drawable: &Drawable,
    has_texture: Option<&dyn Fn(u64) -> bool>,
) -> LodCheckReport {
    let shaders = drawable
        .shader_group
        .as_ref()
        .map(|g| g.shaders.as_slice())
        .unwrap_or_default();

    // Textures the closest LOD draws with: the player sees those up close, so a missing one
    // would be obvious. Only textures lower LODs add are suspicious.
    let lod0_keys: BTreeSet<u64> = drawable
        .lods
        .iter()
        .filter(|l| l.level == 0)
        .flat_map(|l| &l.models)
        .flat_map(|m| &m.geometries)
        .filter_map(|g| shaders.get(usize::from(g.shader_index)))
        .flat_map(|s| s.textures.iter().flatten())
        .map(|t| t.asset_key)
        .collect();

    let lod0_shaders: BTreeSet<u16> = drawable
        .lods
        .iter()
        .filter(|l| l.level == 0)
        .flat_map(|l| &l.models)
        .flat_map(|m| &m.geometries)
        .map(|g| g.shader_index)
        .collect();

    let mut report = LodCheckReport {
        lods: drawable.lods.len(),
        ..LodCheckReport::default()
    };
    for lod in &drawable.lods {
        for (mi, model) in lod.models.iter().enumerate() {
            for (gi, geom) in model.geometries.iter().enumerate() {
                report.geometries += 1;
                let mut push = |kind| {
                    report.issues.push(LodIssue {
                        level: lod.level,
                        model: mi,
                        geometry: gi,
                        kind,
                    })
                };
                let shader = geom.shader_index;
                let Some(sh) = shaders.get(usize::from(shader)) else {
                    push(LodIssueKind::MissingShader {
                        shader,
                        shader_count: shaders.len(),
                    });
                    continue;
                };
                for slot in empty_texture_slots(sys, sh.sys_offset, sh.texture_count) {
                    push(LodIssueKind::EmptyTextureSlot {
                        shader,
                        slot,
                        in_lod0: lod0_shaders.contains(&shader),
                    });
                }
                let Some(has_texture) = has_texture else {
                    continue;
                };
                if lod.level == 0 {
                    continue;
                }
                for tex in sh.textures.iter().flatten() {
                    if !lod0_keys.contains(&tex.asset_key) && !has_texture(tex.asset_key) {
                        push(LodIssueKind::TextureNotShipped {
                            shader,
                            key: tex.asset_key,
                        });
                    }
                }
            }
        }
    }
    report
}

/// Where the drawable of a `.zdr` (`fragment` false) or a `.zft` (`fragment` true) starts in its
/// system segment. A fragment points at its drawable from `+0x18`.
pub fn drawable_offset(sys: &[u8], fragment: bool) -> Option<usize> {
    if !fragment {
        return Some(0);
    }
    if sys.len() < 0x20 {
        return None;
    }
    crate::rsc::decode_sys_ptr(read_u64(sys, 0x18), sys.len())
}

/// One line per texture the drawable uses: its key, the LODs that draw with it and how the first
/// of `pools` that has it stores it. The keys are the ones the client's custom content trace logs.
pub fn texture_lines(drawable: &Drawable, pools: &[TtpfPool]) -> Vec<String> {
    let shaders = drawable
        .shader_group
        .as_ref()
        .map(|g| g.shaders.as_slice())
        .unwrap_or_default();
    let mut used: BTreeMap<u64, BTreeSet<usize>> = BTreeMap::new();
    for lod in &drawable.lods {
        for geom in lod.models.iter().flat_map(|m| &m.geometries) {
            let Some(shader) = shaders.get(usize::from(geom.shader_index)) else {
                continue;
            };
            for tex in shader.textures.iter().flatten() {
                used.entry(tex.asset_key).or_default().insert(lod.level);
            }
        }
    }
    used.into_iter()
        .map(|(key, levels)| {
            let levels: Vec<String> = levels.iter().map(|l| format!("LOD{l}")).collect();
            let found = pools
                .iter()
                .find_map(|p| p.find_by_key(key).map(|index| (p, index)));
            let stored = match found {
                None if pools.is_empty() => String::new(),
                None => ", not in the given texture pools".to_owned(),
                Some((pool, index)) => {
                    let rec = pool.records[index];
                    let size = format!(
                        ", {}x{} with {} detail level(s)",
                        rec.width,
                        rec.height,
                        rec.total_mips()
                    );
                    match pool.has_known_streaming_data(index) {
                        Ok(true) => size,
                        Ok(false) => format!(
                            "{size}, warning: its streaming data is not what this converter writes for that size, so the game may fail to load some detail levels"
                        ),
                        Err(e) => format!("{size}, streaming data not checked: {e}"),
                    }
                }
            };
            format!("texture {key:#018x}: {}{stored}", levels.join(" "))
        })
        .collect()
}

/// Texture slots whose pointer is null. Slots holding a texture by name rather than by pool key
/// are not empty and are not reported.
fn empty_texture_slots(sys: &[u8], shader_off: usize, count: u8) -> Vec<usize> {
    let count = usize::from(count);
    if count == 0 || shader_off + 0x18 > sys.len() {
        return Vec::new();
    }
    let array = read_u64(sys, shader_off + 0x10);
    let Some(array) = crate::rsc::decode_sys_ptr(array, sys.len()) else {
        return (0..count).collect();
    };
    (0..count)
        .filter(|i| {
            let at = array + i * 8;
            at + 8 > sys.len() || read_u64(sys, at) == 0
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::drawable::{DrawableMeshInput, write_standalone_drawable};
    use crate::model::geometry::{DecodedVertices, compute_pos_quantisation};
    use crate::rsc::{SYS_BASE, decode_sys_ptr, write_u16, write_u64};

    const FACE: u64 = 0x1111_2222_3333_4444;
    const SHIRT: u64 = 0x5555_6666_7777_8888;
    const FACE_LOW: u64 = 0x9999_aaaa_bbbb_cccc;

    fn mesh(shader_index: u16) -> DrawableMeshInput {
        let positions = vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]];
        let (pos_bias, pos_scale, thin_axis) = compute_pos_quantisation(&positions);
        DrawableMeshInput {
            vertices: DecodedVertices {
                positions,
                normals: vec![[0., 0., 1.]; 3],
                tangents: Vec::new(),
                uvs: [vec![[0., 0.], [1., 0.], [0., 1.]], vec![], vec![], vec![]],
                colors: [vec![[255; 4]; 3], vec![], vec![]],
                blend_weights: Vec::new(),
                blend_indices: Vec::new(),
                second_tangents: Vec::new(),
                has_slot33: false,
                pos_bias,
                pos_scale,
                thin_axis,
                uv_scale: 1.,
            },
            triangles: vec![[0, 1, 2]],
            shader_index,
        }
    }

    fn ptr(sys: &[u8], at: usize) -> usize {
        decode_sys_ptr(read_u64(sys, at), sys.len()).unwrap()
    }

    /// One shader per key. LOD0 draws the face (shader 0) and the shirt (shader 1); a lower LOD
    /// draws the face again with shader `lod1_shader`.
    fn two_lod_drawable(keys: &[u64], lod1_shader: u16) -> (Vec<u8>, usize) {
        let meshes: Vec<_> = (0..keys.len() as u16).map(mesh).collect();
        let rsc = write_standalone_drawable("ped_test", &meshes, keys).unwrap();
        let mut sys = rsc.sys;
        let model0 = ptr(&sys, ptr(&sys, ptr(&sys, 0x50)));
        write_u16(&mut sys, model0 + 0x10, 2);

        let base = sys.len();
        sys.resize(base + 96, 0);
        let (model1, shader_map, model_array, lod1) = (base, base + 56, base + 64, base + 80);
        sys.copy_within(model0..model0 + 56, model1);
        write_u16(&mut sys, model1 + 0x10, 1);
        write_u16(&mut sys, shader_map, lod1_shader);
        write_u64(&mut sys, model1 + 0x20, SYS_BASE + shader_map as u64);
        write_u64(&mut sys, model_array, SYS_BASE + model1 as u64);
        write_u64(&mut sys, lod1, SYS_BASE + model_array as u64);
        write_u16(&mut sys, lod1 + 8, 1);
        write_u64(&mut sys, 0x58, SYS_BASE + lod1 as u64);
        (sys, rsc.gfx.len())
    }

    fn check(sys: &[u8], gfx_len: usize, pool: Option<&[u64]>) -> LodCheckReport {
        let drawable = Drawable::parse(sys, gfx_len, 0).unwrap();
        let has = pool.map(|keys| move |k: u64| keys.contains(&k));
        let has = has.as_ref().map(|f| f as &dyn Fn(u64) -> bool);
        check_lod_textures(sys, &drawable, has)
    }

    #[test]
    fn clean_two_lod_model_passes() {
        let (sys, gfx) = two_lod_drawable(&[FACE, SHIRT], 0);
        let report = check(&sys, gfx, Some(&[FACE, SHIRT]));
        assert_eq!((report.lods, report.geometries), (2, 3));
        assert!(report.issues.is_empty(), "{report}");
    }

    #[test]
    fn lower_lod_shader_past_the_end_is_an_error() {
        let (sys, gfx) = two_lod_drawable(&[FACE, SHIRT], 7);
        let report = check(&sys, gfx, None);
        assert_eq!(
            report.issues,
            vec![LodIssue {
                level: 1,
                model: 0,
                geometry: 0,
                kind: LodIssueKind::MissingShader {
                    shader: 7,
                    shader_count: 2
                },
            }]
        );
        assert_eq!((report.errors(), report.warnings()), (1, 0));
    }

    #[test]
    fn empty_texture_slot_is_reported_on_every_lod_that_uses_it() {
        let (mut sys, gfx) = two_lod_drawable(&[FACE, SHIRT], 0);
        let drawable = Drawable::parse(&sys, gfx, 0).unwrap();
        let face = drawable.shader_group.unwrap().shaders[0].sys_offset;
        let array = ptr(&sys, face + 0x10);
        write_u64(&mut sys, array, 0);
        let report = check(&sys, gfx, None);
        let at: Vec<_> = report
            .issues
            .iter()
            .map(|i| (i.level, i.geometry))
            .collect();
        assert_eq!(at, vec![(0, 0), (1, 0)]);
        assert!(report.issues.iter().all(|i| matches!(
            i.kind,
            LodIssueKind::EmptyTextureSlot {
                shader: 0,
                slot: 0,
                in_lod0: true
            }
        )));
        assert!(report.to_string().contains("texture slot 0 is empty"));
        // The closest LOD has the same slot empty: no LOD fault.
        assert_eq!((report.errors(), report.warnings()), (0, 2));
    }

    #[test]
    fn empty_texture_slot_only_a_lower_lod_uses_is_an_error() {
        let (mut sys, gfx) = two_lod_drawable(&[FACE, SHIRT, FACE_LOW], 2);
        // LOD0 draws with shaders 0 and 1 only.
        let model0 = ptr(&sys, ptr(&sys, ptr(&sys, 0x50)));
        write_u16(&mut sys, model0 + 0x10, 2);
        let drawable = Drawable::parse(&sys, gfx, 0).unwrap();
        let low = drawable.shader_group.unwrap().shaders[2].sys_offset;
        let array = ptr(&sys, low + 0x10);
        write_u64(&mut sys, array, 0);
        let report = check(&sys, gfx, None);
        assert_eq!((report.errors(), report.warnings()), (1, 0), "{report}");
        assert_eq!(report.issues[0].level, 1);
    }

    #[test]
    fn a_fragment_names_its_drawable_and_a_drawable_starts_at_zero() {
        let mut sys = vec![0u8; 0x200];
        write_u64(&mut sys, 0x18, SYS_BASE + 0x100);
        assert_eq!(drawable_offset(&sys, true), Some(0x100));
        assert_eq!(drawable_offset(&sys, false), Some(0));
        assert_eq!(drawable_offset(&sys[..8], true), None);
    }

    #[test]
    fn texture_only_lower_lods_use_must_be_shipped() {
        let keys = [FACE, SHIRT, FACE_LOW];
        let (sys, gfx) = two_lod_drawable(&keys, 2);
        let report = check(&sys, gfx, Some(&[FACE, SHIRT]));
        let warned: Vec<_> = report
            .issues
            .iter()
            .filter_map(|i| match i.kind {
                LodIssueKind::TextureNotShipped { key, .. } => Some((i.level, key)),
                _ => None,
            })
            .collect();
        assert_eq!(warned, vec![(1, FACE_LOW)]);
        assert_eq!((report.errors(), report.warnings()), (0, 1));

        // Shipped in the pool: clean. No pool given: the shipping check is skipped.
        assert!(check(&sys, gfx, Some(&keys)).issues.is_empty());
        assert!(check(&sys, gfx, None).issues.is_empty());
        // LOD0 textures are never flagged, even when the pool lacks them (stock textures).
        assert!(check(&sys, gfx, Some(&[FACE_LOW])).issues.is_empty());
    }
}
