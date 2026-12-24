//! Convert a single high-detail static building. Verify all generated files before emission
//! and again after reading them back from disk.
mod bundle;
mod fragment;
mod legacy;
mod lighting;
mod pack;
mod partition;
mod replace;
mod resource_folder;
mod shared;
pub use bundle::bundle;
pub use replace::replace;
pub(crate) use resource_folder::reserved;

use crate::bounds::{self, BoundInfo};
use crate::codec::murmur3::rage9_asset_key;
use crate::model::{
    Aabb,
    drawable::{Drawable, write_standalone_drawable},
    ztyp::{ASSET_TYPE_DRAWABLE, ZtypCloneSpec, ZtypDocument, build_synthetic_ztyp},
};
use crate::rsc::header::Rsc8Container;
use crate::rsc7::decode;
use crate::texture::{ChunkCodec, TtpfPool, TtpfPoolBuilder, TtpfWriteOptions};
use legacy::Building;
pub use legacy::{StaticDrawable, StaticMaterial, UvPolicy, read_static, read_static_fragment};
pub use pack::{PackOptions, pack, pack_linked, pack_materials, pack_scene, pack_with_options};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The RSC7 version of a GTA 5 drawable (YDR).
const YDR_VERSION: u32 = 165;
/// The RSC7 version of a GTA 5 texture dictionary (YTD).
const YTD_VERSION: u32 = 13;

fn load(path: &Path, version: u32) -> Result<crate::rsc7::Resource> {
    Ok(decode(&read_input(path)?, version)?)
}

/// Read an input file of at most 256 MiB.
fn read_input(path: &Path) -> Result<Vec<u8>> {
    let mut file = Vec::new();
    const LIMIT: u64 = 256 * 1024 * 1024;
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut file)?;
    if file.len() as u64 > LIMIT {
        return Err("oversized building input".into());
    }
    Ok(file)
}

fn pool(
    textures: &std::collections::BTreeMap<String, crate::texture::TextureInput>,
) -> Result<Vec<u8>> {
    let mut builder = TtpfPoolBuilder::new();
    for texture in textures.values() {
        builder.add_texture(texture.clone())?;
    }
    let bytes = builder.build(TtpfWriteOptions {
        codec: ChunkCodec::Raw,
        ..Default::default()
    })?;
    verify_pool(textures, bytes)
}

fn check_pool(source: &Building, bytes: &[u8]) -> Result<()> {
    verify_pool(&source.textures, bytes.to_vec()).map(drop)
}

fn verify_pool(
    textures: &std::collections::BTreeMap<String, crate::texture::TextureInput>,
    bytes: Vec<u8>,
) -> Result<Vec<u8>> {
    let parsed = TtpfPool::parse(bytes)?;
    if parsed.len() != textures.len() {
        return Err("pool texture count changed".into());
    }
    for original in textures.values() {
        let got = parsed.decode_by_key(original.key)?;
        if got.width != original.width
            || got.height != original.height
            || got.format != original.format
            || got.mips != original.mips
        {
            return Err(format!("pool readback mismatch for key {:#x}", original.key).into());
        }
    }
    Ok(parsed.into_bytes())
}

fn max_error<const N: usize>(a: &[[f32; N]], b: &[[f32; N]]) -> Result<f32> {
    if a.len() != b.len() {
        return Err("vertex stream length changed".into());
    }
    let mut error = 0f32;
    for (x, y) in a.iter().flatten().zip(b.iter().flatten()) {
        if !y.is_finite() {
            return Err("non-finite output".into());
        }
        error = error.max((x - y).abs());
    }
    Ok(error)
}

#[derive(Default)]
struct Measurement {
    vertices: usize,
    triangles: usize,
    position: f32,
    uv: f32,
}

fn check_drawable(source: &Building, bytes: &[u8], bounds: Aabb) -> Result<Measurement> {
    let container = Rsc8Container::from_rsc8_bytes(bytes)?;
    let dr = Drawable::parse(&container.sys, container.gfx.len(), 0)?;
    if dr.bounds != bounds || dr.bounding_radius != bounds.radius() {
        return Err("drawable bounds changed".into());
    }
    let shaders = dr.shader_group.ok_or("no shader group")?.shaders;
    let geometries: Vec<_> = dr
        .lods
        .iter()
        .flat_map(|l| &l.models)
        .flat_map(|m| &m.geometries)
        .collect();
    if geometries.len() != source.meshes.len() {
        return Err("lost geometry".into());
    }
    let mut stats = Measurement::default();
    for (geom, mesh) in geometries.iter().zip(&source.meshes) {
        let slot = usize::from(mesh.shader_index);
        let texture = shaders
            .get(slot)
            .and_then(|s| s.textures.first())
            .and_then(Option::as_ref);
        if geom.shader_index != mesh.shader_index
            || texture.map(|t| t.asset_key) != Some(source.diffuse[slot])
        {
            return Err("material or diffuse binding changed".into());
        }
        let vertices = geom.decode_vertices(&container.gfx)?;
        if geom.decode_indices(&container.gfx)?.triangles != mesh.triangles
            || vertices.colors != mesh.vertices.colors
        {
            return Err("topology or vertex color mismatch".into());
        }
        stats.vertices += vertices.positions.len();
        stats.triangles += mesh.triangles.len();
        stats.position = stats
            .position
            .max(max_error(&mesh.vertices.positions, &vertices.positions)?);
        stats.uv = stats
            .uv
            .max(max_error(&mesh.vertices.uvs[0], &vertices.uvs[0])?);
    }
    if stats.position > 0.001 || stats.uv > 0.0001 {
        return Err(format!(
            "position or UV error too large: {}, {}",
            stats.position, stats.uv
        )
        .into());
    }
    Ok(stats)
}

fn check_ztyp(name: &str, bytes: &[u8], bounds: Aabb) -> Result<()> {
    let doc = ZtypDocument::parse_rsc8(bytes)?;
    let [arch] = doc.archetypes.as_slice() else {
        return Err("expected one archetype".into());
    };
    if arch.bb_min != bounds.min
        || arch.bb_max != bounds.max
        || arch.bs_centre != bounds.center()
        || arch.bs_radius != bounds.radius()
        || arch.model_key != rage9_asset_key(name)
        || arch.drawable_key != arch.model_key
        || arch.fragment_key != 0
        || arch.bounds_key != 0
        || arch.physics_dict_hash != 0
        || arch.asset_type != ASSET_TYPE_DRAWABLE
    {
        return Err("archetype identity or bounds mismatch".into());
    }
    Ok(())
}

/// Verified in-memory output of one static building conversion.
pub struct Artifacts {
    pub name: String,
    pub zdr: Vec<u8>,
    pub ztyp: Vec<u8>,
    pub ttpf: Vec<u8>,
    pub bounds: Aabb,
    /// Header of the bound the source drawable carries. Collision is not converted.
    pub collision: Option<std::result::Result<BoundInfo, String>>,
    source: Building,
    stats: Measurement,
}

impl Artifacts {
    /// `(extension, bytes)` in the order they are written.
    pub fn files(&self) -> [(&'static str, &[u8]); 3] {
        [
            ("ttpf", &self.ttpf),
            ("zdr", &self.zdr),
            ("ztyp", &self.ztyp),
        ]
    }

    /// Check bytes read back from disk: identical to the verified output, and every decoder
    /// check passes again on them.
    pub fn verify(&self, zdr: &[u8], ztyp: &[u8], ttpf: &[u8]) -> Result<()> {
        if zdr != self.zdr || ztyp != self.ztyp || ttpf != self.ttpf {
            return Err("readback differs from the verified output".into());
        }
        check_drawable(&self.source, zdr, self.bounds)?;
        check_ztyp(&self.name, ztyp, self.bounds)?;
        check_pool(&self.source, ttpf)
    }

    /// Read `dir/NAME.{zdr,ztyp,ttpf}` back and [`Self::verify`] them.
    pub fn verify_dir(&self, dir: &Path) -> Result<()> {
        let read = |ext: &str| fs::read(dir.join(format!("{}.{ext}", self.name)));
        self.verify(&read("zdr")?, &read("ztyp")?, &read("ttpf")?)
    }

    pub fn report(&self) -> String {
        let source = &self.source;
        let collision = match &self.collision {
            None => "none".to_owned(),
            Some(Ok(b)) => format!("{}({})_{}", b.kind_name(), b.kind, b.status()),
            Some(Err(e)) => format!("unreadable({e})"),
        };
        format!(
            "meshes={} vertices={} triangles={} materials={} textures={} mips={} max_position_error={} max_uv_error={} auxiliary_samplers_unbound={} source_collision={collision} bounds={:?}",
            source.meshes.len(),
            self.stats.vertices,
            self.stats.triangles,
            source.diffuse.len(),
            source.textures.len(),
            source
                .textures
                .values()
                .map(|t| t.mips.len())
                .sum::<usize>(),
            self.stats.position,
            self.stats.uv,
            source.auxiliary,
            self.bounds
        )
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub fn build(name: &str, ydr: &Path, ytd: &Path) -> Result<Artifacts> {
    build_with_parents(name, ydr, ytd, &[])
}
fn build_with_parents(
    name: &str,
    ydr: &Path,
    ytd: &Path,
    parents: &[std::path::PathBuf],
) -> Result<Artifacts> {
    if !valid_name(name) {
        return Err(
            "use a lowercase ASCII asset stem of 1-63 letters, digits or underscores".into(),
        );
    }
    let drawable = load(ydr, YDR_VERSION)?;
    let collision = bounds::drawable(&drawable).transpose();
    let source = legacy::import(name, &drawable, &load(ytd, 13)?, parents)?;
    let mut bounds = Aabb::empty();
    for mesh in &source.meshes {
        for &p in &mesh.vertices.positions {
            bounds.expand(p);
        }
    }
    if !(0..3).all(|k| bounds.min[k].is_finite() && bounds.min[k] <= bounds.max[k])
        || bounds.radius() <= 0.0
    {
        return Err("building bounds are empty or degenerate".into());
    }
    let ttpf = pool(&source.textures)?;
    let zdr = write_standalone_drawable(name, &source.meshes, &source.diffuse)?
        .to_rsc8_bytes_uncompressed()?;
    let mut spec = ZtypCloneSpec::for_prop(name);
    spec.bounds = Some(bounds);
    let ztyp = build_synthetic_ztyp(&spec)?;
    let stats = check_drawable(&source, &zdr, bounds)?;
    check_ztyp(name, &ztyp, bounds)?;
    Ok(Artifacts {
        name: name.to_owned(),
        zdr,
        ztyp,
        ttpf,
        bounds,
        collision,
        source,
        stats,
    })
}

/// Write each file as a new file in an existing directory.
fn emit(dir: &Path, artifacts: &Artifacts) -> Result<()> {
    for (ext, bytes) in artifacts.files() {
        fs::File::create_new(dir.join(format!("{}.{ext}", artifacts.name)))?.write_all(bytes)?;
    }
    Ok(())
}

pub fn convert(name: &str, ydr: &Path, ytd: &Path, out: &Path) -> Result<String> {
    convert_with_parents(name, ydr, ytd, out, &[])
}
pub fn convert_with_parents(
    name: &str,
    ydr: &Path,
    ytd: &Path,
    out: &Path,
    parents: &[std::path::PathBuf],
) -> Result<String> {
    if out.try_exists()? {
        return Err("choose a new output directory".into());
    }
    let artifacts = build_with_parents(name, ydr, ytd, parents)?;
    fs::create_dir(out)?;
    if let Err(e) = emit(out, &artifacts).and_then(|()| artifacts.verify_dir(out)) {
        // The directory is ours: it did not exist before this run.
        let _ = fs::remove_dir_all(out);
        return Err(e);
    }
    Ok(artifacts.report())
}
