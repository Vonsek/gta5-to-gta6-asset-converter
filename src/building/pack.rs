//! Bake static instances into independently streamable local tiles. Paths and
//! coordinates are supplied by the caller so no map or server is built in.
use super::shared::SharedMaterials;
use super::{Building, Result, check_drawable, legacy, load, pool, valid_name};
use crate::{
    model::{
        Aabb, TextureDemand,
        drawable::write_static_materials,
        ztyp::{ZtypCloneSpec, ZtypDocument, lights::build_lit_ztyp},
    },
    placement::Transform,
    rsc7::Resource,
    texture::{TextureInput, texture_identity},
    textures,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

struct Row<'a> {
    name: &'a str,
    distance: f32,
    model: &'a str,
    member: Option<u32>,
    dictionaries: &'a str,
    transform: Transform,
}

impl<'a> Row<'a> {
    fn parse(line: &'a str) -> Result<Self> {
        let fields: Vec<_> = line.split('\t').collect();
        let [name, dist, model, member, dictionaries, transform @ ..] = fields.as_slice() else {
            return Err("short placement row".into());
        };
        let distance = dist.parse::<f32>()?;
        if !valid_name(name) || !(0.1..=20000.).contains(&distance) {
            return Err("invalid tile name or draw distance".into());
        }
        let member = if *member == "-" {
            None
        } else {
            Some(member.parse::<u32>()?)
        };
        Ok(Self {
            name,
            distance,
            model,
            member,
            dictionaries,
            transform: Transform::parse(transform)?,
        })
    }
}

#[derive(Default)]
struct LastResource(Option<(PathBuf, Resource)>);
impl LastResource {
    fn get(&mut self, path: &Path, version: u32) -> Result<&Resource> {
        if self.0.as_ref().is_none_or(|(last, _)| last != path) {
            self.0 = Some((
                path.to_owned(),
                load(path, version).map_err(|e| format!("{}: {e}", path.display()))?,
            ));
        }
        Ok(&self.0.as_ref().ok_or("missing input")?.1)
    }
}

struct Catalog<'a> {
    shared: Option<&'a SharedMaterials>,
    root: &'a Path,
    pack: &'a str,
    last_model: LastResource,
    last_dict: LastResource,
    images: BTreeMap<String, TextureInput>,
    bytes_left: usize,
    uv_policy: legacy::UvPolicy,
    repaired_uvs: usize,
    stream_materials: bool,
    cutouts: BTreeSet<u64>,
}

impl Catalog<'_> {
    fn append(&mut self, row: &Row<'_>, tile: &mut Building) -> Result<()> {
        let path = self.root.join(row.model);
        let fragment = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yft"));
        let model = self
            .last_model
            .get(&path, if fragment { 162 } else { 165 })?;
        let part = if fragment {
            if row.member.is_some() {
                return Err("a fragment cannot select a dictionary member".into());
            }
            legacy::fragment_with_policy(model, self.uv_policy)?
        } else {
            legacy::read_with_policy(model, row.member, self.uv_policy)?
        };
        self.repaired_uvs += part.repaired_uvs;
        if tile.meshes.len() + part.meshes.len() > 4096 {
            return Err("too many tile geometries".into());
        }
        let mut needed = BTreeSet::new();
        for mesh in &part.meshes {
            needed.insert(
                part.materials[usize::from(mesh.shader_index)]
                    .diffuse
                    .clone(),
            );
        }
        let mut resolved = BTreeMap::new();
        for dict in row.dictionaries.split('|') {
            if needed.is_empty() {
                break;
            }
            if let Some(shared) = self.shared {
                shared.link(dict, &mut needed, &mut resolved, &mut self.cutouts)?;
                continue;
            }
            let key_prefix = match (dict, row.member) {
                ("-", Some(hash)) => format!("{}/{}#{hash:08x}", self.pack, row.model),
                ("-", None) => format!("{}/{}", self.pack, row.model),
                _ => format!("{}/{dict}", self.pack),
            };
            for name in &needed {
                if let Some(tex) = self.images.get(&texture_identity(&key_prefix, name)) {
                    resolved.insert(name.clone(), tex.key);
                }
            }
            needed.retain(|name| !resolved.contains_key(name));
            if needed.is_empty() {
                break;
            }
            let mut selected = BTreeMap::new();
            let (src, sources) = match (dict, row.member) {
                ("-", Some(hash)) => (model, textures::member_textures(model, hash)?),
                ("-", None) => (
                    model,
                    textures::inspect(model, if fragment { "yft" } else { "ydr" })?.textures,
                ),
                _ => {
                    let r = self.last_dict.get(&self.root.join(dict), 13)?;
                    (r, textures::inspect(r, "ytd")?.textures)
                }
            };
            let namespace = key_prefix;
            legacy::load_images(
                &namespace,
                src,
                sources,
                &mut selected,
                &mut self.bytes_left,
                Some(&needed),
            )?;
            for (name, tex) in selected {
                let tex = if self.stream_materials {
                    let before: usize = tex.mips.iter().map(Vec::len).sum();
                    let prepared = tex.into_streamable()?;
                    let after: usize = prepared.mips.iter().map(Vec::len).sum();
                    self.bytes_left = self
                        .bytes_left
                        .checked_sub(after - before)
                        .ok_or("streaming levels exceed the pack budget")?;
                    if prepared.has_cutout_alpha()? {
                        self.cutouts.insert(prepared.key);
                    }
                    prepared
                } else {
                    tex
                };
                needed.remove(&name);
                resolved.insert(name.clone(), tex.key);
                self.images.insert(texture_identity(&namespace, &name), tex);
            }
        }
        if !needed.is_empty() {
            return Err(format!("missing diffuse textures {needed:?}").into());
        }
        for mut mesh in part.meshes {
            let material = &part.materials[usize::from(mesh.shader_index)];
            let key = resolved[&material.diffuse];
            let slot = tile
                .diffuse
                .iter()
                .position(|k| *k == key)
                .unwrap_or_else(|| {
                    tile.diffuse.push(key);
                    tile.auxiliary += material.auxiliary.len();
                    tile.diffuse.len() - 1
                });
            mesh.shader_index = u16::try_from(slot)?;
            row.transform.apply(&mut mesh);
            super::partition::append(mesh, &mut tile.meshes)?;
            if tile.meshes.len() > 4096 {
                return Err("too many tile geometries after partitioning".into());
            }
        }
        Ok(())
    }
}

/// Convert a local tab-separated manifest. One pool per job, one ZDR and
/// one ZTYP per distinct tile name. A failed input produces no output files.
pub fn pack(
    name: &str,
    manifest: &Path,
    out: &Path,
    uv_policy: legacy::UvPolicy,
) -> Result<String> {
    pack_materials(name, manifest, out, uv_policy, false)
}

/// Optionally emit streamable mip levels and classify binary diffuse coverage.
pub fn pack_materials(
    name: &str,
    manifest: &Path,
    out: &Path,
    uv_policy: legacy::UvPolicy,
    stream_materials: bool,
) -> Result<String> {
    pack_with_options(
        name,
        manifest,
        out,
        PackOptions {
            uv_policy,
            stream_materials,
            merge_static: false,
            distant_textures: false,
        },
    )
}

#[derive(Clone, Copy)]
pub struct PackOptions {
    pub uv_policy: legacy::UvPolicy,
    pub stream_materials: bool,
    pub merge_static: bool,
    /// Raise the primary texture streaming area for scenery visible at a distance.
    pub distant_textures: bool,
}

pub fn pack_with_options(
    name: &str,
    manifest: &Path,
    out: &Path,
    options: PackOptions,
) -> Result<String> {
    pack_scene(name, manifest, out, options, None, None)
}

/// Resolve the manifest's dictionary column through a prebuilt texture catalog.
/// Only geometry and type definitions are emitted. Callers must mount the pools.
pub fn pack_linked(
    name: &str,
    manifest: &Path,
    out: &Path,
    options: PackOptions,
    materials: &Path,
) -> Result<String> {
    pack_scene(name, manifest, out, options, Some(materials), None)
}

/// Pack scenery with optional shared materials and tile-local light instances.
pub fn pack_scene(
    name: &str,
    manifest: &Path,
    out: &Path,
    options: PackOptions,
    materials: Option<&Path>,
    lights: Option<&Path>,
) -> Result<String> {
    if materials.is_some() && options.stream_materials {
        return Err("shared materials must already be prepared for streaming".into());
    }
    let table = materials.map(SharedMaterials::read).transpose()?;
    let shared = table.as_ref();
    let PackOptions {
        uv_policy,
        stream_materials,
        merge_static,
        distant_textures,
    } = options;
    if !valid_name(name) || out.try_exists()? {
        return Err("choose a valid pack name and new output directory".into());
    }
    if fs::metadata(manifest)?.len() > 32 * 1024 * 1024 {
        return Err("manifest exceeds 32 MiB".into());
    }
    let input = fs::read_to_string(manifest)?;
    let mut groups = BTreeMap::new();
    for (i, line) in input.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let row = Row::parse(line).map_err(|e| format!("line {}: {e}", i + 1))?;
        groups
            .entry(row.name)
            .or_insert_with(Vec::new)
            .push((i + 1, row));
    }
    if groups.is_empty() {
        return Err("no placements".into());
    }
    let lighting = lights
        .map(super::lighting::read)
        .transpose()?
        .unwrap_or_default();
    if let Some(name) = lighting.keys().find(|k| !groups.contains_key(k.as_str())) {
        return Err(format!("unknown light tile {name}").into());
    }
    let mut catalog = Catalog {
        shared,
        uv_policy,
        repaired_uvs: 0,
        stream_materials,
        cutouts: BTreeSet::new(),
        root: manifest.parent().ok_or("missing manifest path")?,
        pack: name,
        last_model: LastResource::default(),
        last_dict: LastResource::default(),
        images: BTreeMap::new(),
        bytes_left: 256 * 1024 * 1024,
    };
    let mut output = Vec::new();
    let (mut instances, mut triangles, mut unbound) = (0, 0, 0);
    let mut remaining = 512usize * 1024 * 1024;
    let (mut original_meshes, mut written_meshes) = (0usize, 0usize);
    for (tile_name, rows) in &groups {
        let distance = rows[0].1.distance;
        let mut tile = Building {
            meshes: vec![],
            diffuse: vec![],
            textures: BTreeMap::new(),
            auxiliary: 0,
        };
        for (line, row) in rows {
            if distance != row.distance {
                return Err(format!("line {line}: conflicting draw distances").into());
            }
            catalog
                .append(row, &mut tile)
                .map_err(|e| format!("line {line}, {}: {e}", row.model))?;
            instances += 1;
        }
        original_meshes += tile.meshes.len();
        let demand = if merge_static {
            super::partition::merge_static(&mut tile.meshes, distant_textures)?
        } else if distant_textures {
            TextureDemand::Distant
        } else {
            TextureDemand::Measured
        };
        written_meshes += tile.meshes.len();
        let mut bounds = Aabb::empty();
        for mesh in &tile.meshes {
            for &p in &mesh.vertices.positions {
                bounds.expand(p);
            }
        }
        let zdr = write_static_materials(
            tile_name,
            &tile.meshes,
            &tile.diffuse,
            distance,
            &catalog.cutouts,
            demand,
        )?
        .to_rsc8_bytes_uncompressed()?;
        remaining = remaining
            .checked_sub(zdr.len())
            .ok_or("split tile pack into jobs below 512 MiB")?;
        let stats =
            check_drawable(&tile, &zdr, bounds).map_err(|e| format!("tile {tile_name}: {e}"))?;
        triangles += stats.triangles;
        unbound += tile.auxiliary;
        let mut spec = ZtypCloneSpec::for_prop(*tile_name);
        spec.bounds = Some(bounds);
        spec.lod_dist = Some(distance);
        let layer = lighting.get(*tile_name).map_or(&[][..], Vec::as_slice);
        let ztyp = build_lit_ztyp(&spec, layer).map_err(|e| format!("tile {tile_name}: {e}"))?;
        let doc = ZtypDocument::parse_rsc8(&ztyp)?;
        let [arch] = doc.archetypes.as_slice() else {
            return Err("missing tile archetype".into());
        };
        if arch.lod_dist != distance || arch.bb_min != bounds.min || arch.bb_max != bounds.max {
            return Err("tile archetype bounds or draw distance changed".into());
        }
        output.push((format!("{tile_name}.zdr"), zdr));
        output.push((format!("{tile_name}.ztyp"), ztyp));
    }
    if shared.is_none() {
        let ttpf = pool(&catalog.images)?;
        output.push((format!("{name}.ttpf"), ttpf));
    }
    fs::create_dir(out)?;
    for (file, bytes) in output {
        fs::File::create_new(out.join(file))?.write_all(&bytes)?;
    }
    let suffix = if lights.is_some() {
        format!(" lights={}", lighting.values().map(Vec::len).sum::<usize>())
    } else {
        String::new()
    };
    Ok(format!(
        "placements={instances} tiles={} triangles={triangles} textures={} auxiliary_samplers_unbound={unbound} repaired_uvs={} input_meshes={original_meshes} output_meshes={written_meshes}{suffix}",
        groups.len(),
        catalog.images.len(),
        catalog.repaired_uvs
    ))
}
