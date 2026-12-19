use crate::{
    bounds::{self, BoundInfo},
    codec::joaat::joaat_lower,
    meta, packs,
    rsc7::{Result, decode},
    textures,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Bounds(Option<([f32; 3], [f32; 3])>);
impl Bounds {
    fn include(&mut self, point: [f32; 3]) {
        let (lo, hi) = self.0.get_or_insert((point, point));
        for i in 0..3 {
            lo[i] = lo[i].min(point[i]);
            hi[i] = hi[i].max(point[i]);
        }
    }
    fn describe(&self) -> String {
        match self.0 {
            Some((lo, hi)) => format!("min={lo:?} max={hi:?}"),
            None => "empty".to_owned(),
        }
    }
    fn columns(&self) -> String {
        match self.0 {
            Some((lo, hi)) => format!("{lo:?}\t{hi:?}"),
            None => "-\t-".to_owned(),
        }
    }
}

fn join(items: &[String]) -> String {
    if items.is_empty() {
        "-".into()
    } else {
        items.join("; ")
    }
}

#[derive(Default)]
struct Catalog {
    names: BTreeMap<u32, BTreeSet<String>>,
    assets: BTreeSet<(u32, u32)>,
    members: BTreeSet<(u32, u32)>,
    time_flags: BTreeSet<(u32, u32)>,
    definitions: BTreeMap<u32, BTreeSet<(u32, u32, u32)>>,
    refs: BTreeMap<(&'static str, u32), usize>,
    bounds: Bounds,
    envelope: Bounds,
    interior_count: usize,
    sizes: BTreeMap<String, (usize, u64)>,
    textures: BTreeMap<(String, usize, usize, u8, u32), (usize, usize)>,
    /// Archetype to non-zero `physicsDictionary` names.
    physics: BTreeMap<u32, BTreeSet<u32>>,
    mlos: BTreeMap<u32, meta::Mlo>,
    mlo_instances: Vec<(u32, [f32; 3], f32)>,
    /// `CMapData.physicsDictionaries` name to the number of maps listing it.
    map_physics: BTreeMap<u32, usize>,
    /// `.ybn` stem to root bound headers (`None` when the header could not be read).
    ybn: BTreeMap<u32, Vec<Option<BoundInfo>>>,
    /// `.ydr` stem to its embedded bound.
    ydr_bounds: BTreeMap<u32, BoundInfo>,
    pack: packs::Pack,
    notes: Vec<String>,
}

impl Catalog {
    fn candidate(&mut self, name: &str) {
        self.names
            .entry(joaat_lower(name))
            .or_default()
            .insert(name.to_ascii_lowercase());
    }

    fn register(&mut self, ext: &str, stem: &str, parent: &str, size: u64) {
        self.candidate(stem);
        self.pack.files.insert((
            ext.into(),
            stem.to_ascii_lowercase(),
            parent.to_ascii_lowercase(),
        ));
        let counts = self.sizes.entry(ext.into()).or_default();
        counts.0 += 1;
        counts.1 += size;
        let kind = match ext {
            "yft" => 1,
            "ydr" => 2,
            "ydd" => 3,
            _ => return,
        };
        self.assets.insert((kind, joaat_lower(stem)));
    }

    fn add_map(&mut self, path: &Path, map: meta::Map) {
        self.time_flags.extend(map.time_flags);
        for d in map.definitions {
            self.definitions
                .entry(d.hash)
                .or_default()
                .insert((d.kind, d.asset, d.dict));
            if d.physics != 0 {
                self.physics.entry(d.hash).or_default().insert(d.physics);
            }
        }
        for mlo in map.mlos {
            for &hash in &mlo.children {
                *self.refs.entry(("mlo_child", hash)).or_default() += 1;
            }
            for &hash in &mlo.set_children {
                *self.refs.entry(("mlo_entity_set", hash)).or_default() += 1;
            }
            match self.mlos.entry(mlo.hash) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(mlo);
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    slot.get_mut().issues.push("duplicate definition".into());
                }
            }
        }
        self.mlo_instances.extend(map.mlo_instances);
        for hash in map.physics {
            *self.map_physics.entry(hash).or_default() += 1;
        }
        for note in map.notes {
            self.notes.push(format!("{}: {note}", path.display()));
        }
        self.interior_count += map.interiors;
        for (hash, pos) in map.entities {
            self.bounds.include(pos);
            self.envelope.include(pos);
            *self.refs.entry(("entity", hash)).or_default() += 1;
        }
        for (hash, count, lo, hi) in map.grass {
            self.envelope.include(lo);
            self.envelope.include(hi);
            *self.refs.entry(("grass", hash)).or_default() += count;
        }
        for (hash, pos) in map.generators {
            self.envelope.include(pos);
            *self.refs.entry(("generator", hash)).or_default() += 1;
        }
    }

    fn add_dict(&mut self, ext: &str, stem: &str, dict: textures::Dictionaries) {
        self.pack.decoded.insert(
            (ext.into(), stem.to_ascii_lowercase()),
            (dict.models.len(), dict.textures.len()),
        );
        for hash in dict.models {
            self.members.insert((joaat_lower(stem), hash));
        }
        for t in dict.textures {
            let entry = self
                .textures
                .entry((ext.into(), t.width, t.height, t.levels, t.format))
                .or_default();
            entry.0 += 1;
            entry.1 += t.size;
        }
    }

    fn missing(&self) -> String {
        let mut rows = String::from("source\thash\tname_candidates\tplacements\treason\n");
        for (&(source, hash), count) in &self.refs {
            if source == "generator" && hash == 0 {
                continue;
            }
            let reason = if let Some(defs) = self.definitions.get(&hash) {
                if defs.iter().any(|&(kind, asset, dict)| match kind {
                    4 => true, // MLO definitions contain their own child list
                    3 => self.members.contains(&(dict, asset)),
                    _ => self.assets.contains(&(kind, asset)),
                }) {
                    continue;
                }
                if defs.iter().all(|&(_, asset, _)| asset == 0)
                    && (self.assets.contains(&(1, hash)) || self.assets.contains(&(2, hash)))
                {
                    "empty_asset_name"
                } else if defs.iter().any(|&(_, asset, _)| {
                    self.assets.contains(&(1, asset)) || self.assets.contains(&(2, asset))
                }) {
                    "asset_type_mismatch"
                } else {
                    "no_local_asset"
                }
            } else if self.assets.iter().any(|&(_, key)| key == hash) {
                if source == "generator" && self.assets.contains(&(1, hash)) {
                    continue;
                }
                "asset_without_archetype"
            } else {
                "no_local_match"
            };
            let names = self.names(hash);
            writeln!(rows, "{source}\t{hash:08x}\t{names}\t{count}\t{reason}").unwrap();
        }
        rows
    }

    fn names(&self, hash: u32) -> String {
        self.names
            .get(&hash)
            .map(|s| s.iter().cloned().collect::<Vec<_>>().join("|"))
            .unwrap_or_default()
    }

    /// `interiors.tsv` and `(definitions, instances without a local definition, issues)`.
    fn interiors(&self) -> (String, [usize; 3]) {
        let mut rows = String::from(
            "archetype\tname_candidates\tdefinition\trooms\tportals\tentity_sets\tchildren\tentity_set_children\tlocal_radius\tinstances\tworld_min\tworld_max\tissues\n",
        );
        let mut stats = [self.mlos.len(), 0, 0];
        let hashes: BTreeSet<u32> = self
            .mlos
            .keys()
            .copied()
            .chain(self.mlo_instances.iter().map(|i| i.0))
            .collect();
        for hash in hashes {
            let placed: Vec<_> = self.mlo_instances.iter().filter(|i| i.0 == hash).collect();
            let names = self.names(hash);
            let Some(mlo) = self.mlos.get(&hash) else {
                stats[1] += placed.len();
                writeln!(
                    rows,
                    "{hash:08x}\t{names}\tabsent\t-\t-\t-\t-\t-\t-\t{}\t-\t-\tno_local_definition",
                    placed.len()
                )
                .unwrap();
                continue;
            };
            let mut world = Bounds::default();
            for &&(_, origin, scale) in &placed {
                let r = mlo.radius * scale;
                world.include(origin.map(|v| v - r));
                world.include(origin.map(|v| v + r));
            }
            stats[2] += mlo.issues.len();
            writeln!(
                rows,
                "{hash:08x}\t{names}\tlocal\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                mlo.rooms,
                mlo.portals,
                mlo.entity_sets,
                mlo.children.len(),
                mlo.set_children.len(),
                mlo.radius,
                placed.len(),
                world.columns(),
                join(&mlo.issues)
            )
            .unwrap();
        }
        (rows, stats)
    }

    /// `collisions.tsv` and `(bound headers with problems, archetypes without collision,
    /// map physics dictionaries without a local .ybn)`.
    fn collisions(&self) -> (String, [usize; 3]) {
        let mut rows = String::from("source\thash\tname_candidates\tdetail\tmin\tmax\tstatus\n");
        let mut stats = [0; 3];
        let mut bound = |rows: &mut String, source: &str, hash: u32, info: Option<&BoundInfo>| {
            let names = self.names(hash);
            match info {
                Some(b) => {
                    stats[0] += usize::from(b.status() != "ok");
                    writeln!(
                        rows,
                        "{source}\t{hash:08x}\t{names}\t{}({})\t{:?}\t{:?}\t{}",
                        b.kind_name(),
                        b.kind,
                        b.min,
                        b.max,
                        b.status()
                    )
                }
                None => {
                    stats[0] += 1;
                    writeln!(rows, "{source}\t{hash:08x}\t{names}\t-\t-\t-\tunparsed")
                }
            }
            .unwrap();
        };
        for (&hash, infos) in &self.ybn {
            for info in infos {
                bound(&mut rows, "ybn", hash, info.as_ref());
            }
        }
        for (&hash, info) in &self.ydr_bounds {
            bound(&mut rows, "ydr_bound", hash, Some(info));
        }
        for (&hash, &maps) in &self.map_physics {
            let local = self.ybn.contains_key(&hash);
            stats[2] += usize::from(!local);
            writeln!(
                rows,
                "map_physics_dictionary\t{hash:08x}\t{}\tmaps={maps}\t-\t-\t{}",
                self.names(hash),
                if local { "local_ybn" } else { "no_local_ybn" }
            )
            .unwrap();
        }
        for (&hash, defs) in &self.definitions {
            for &(kind, asset, _) in defs.iter().filter(|d| (1..=3).contains(&d.0)) {
                let physics = self.physics.get(&hash).cloned().unwrap_or_default();
                let status = if kind == 1 && self.assets.contains(&(1, asset)) {
                    "fragment_not_inspected"
                } else if kind == 2 && self.ydr_bounds.contains_key(&asset) {
                    "ydr_embedded_bound"
                } else if [hash, asset]
                    .iter()
                    .chain(&physics)
                    .any(|h| self.ybn.contains_key(h))
                {
                    "ybn_name_match"
                } else if !physics.is_empty() {
                    stats[1] += 1;
                    "physics_dictionary_not_local"
                } else {
                    stats[1] += 1;
                    "no_collision_found"
                };
                let physics: Vec<String> = physics.iter().map(|h| format!("{h:08x}")).collect();
                writeln!(
                    rows,
                    "archetype\t{hash:08x}\t{}\tasset_type={kind} physics={}\t-\t-\t{status}",
                    self.names(hash),
                    if physics.is_empty() {
                        "-".into()
                    } else {
                        physics.join("|")
                    }
                )
                .unwrap();
            }
        }
        (rows, stats)
    }

    fn reports(&self) -> Vec<(&'static str, String)> {
        let mut files = String::from("extension\tfiles\tbytes\n");
        for (ext, (n, size)) in &self.sizes {
            writeln!(files, "{ext}\t{n}\t{size}").unwrap();
        }
        let mut textures =
            String::from("source\twidth\theight\tmips\tformat_hex\ttextures\tmip_bytes\n");
        for ((ext, w, h, m, f), (n, size)) in &self.textures {
            writeln!(textures, "{ext}\t{w}\t{h}\t{m}\t{f:08x}\t{n}\t{size}").unwrap();
        }
        let mut times = String::from("hash\ttime_flags\thours\n");
        for (hash, flags) in &self.time_flags {
            let hours = (0..24)
                .filter(|hour| flags & (1 << hour) != 0)
                .map(|hour| hour.to_string())
                .collect::<Vec<_>>()
                .join(",");
            writeln!(times, "{hash:08x}\t{flags:08x}\t{hours}").unwrap();
        }
        let count = |source: &str| {
            self.refs
                .iter()
                .filter(|((s, _), _)| *s == source)
                .map(|(_, n)| n)
                .sum::<usize>()
        };
        let missing = self.missing();
        let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
        for line in missing.lines().skip(1) {
            *reasons
                .entry(line.rsplit('\t').next().unwrap_or_default())
                .or_default() += 1;
        }
        let (interiors, interior_stats) = self.interiors();
        let (collisions, collision_stats) = self.collisions();
        let archetypes: BTreeSet<u32> = self.definitions.values().flatten().map(|d| d.1).collect();
        let (vehicles, vehicle_stats) = self.pack.vehicles(&archetypes);
        let (clothing, clothing_stats) = self.pack.clothing();
        let mut summary = format!(
            "files={} bytes={}\ntextures={} mip_bytes={}\nentities={} including_mlo={} {}\ngrass_instances={} vehicle_generators={}\nenvelope_including_grass_batches_and_generators {}\n",
            self.sizes.values().map(|s| s.0).sum::<usize>(),
            self.sizes.values().map(|s| s.1).sum::<u64>(),
            self.textures.values().map(|s| s.0).sum::<usize>(),
            self.textures.values().map(|s| s.1).sum::<usize>(),
            count("entity"),
            self.interior_count,
            self.bounds.describe(),
            count("grass"),
            count("generator"),
            self.envelope.describe()
        );
        let reasons: Vec<String> = reasons.iter().map(|(r, n)| format!("{r}={n}")).collect();
        writeln!(
            summary,
            "missing_rows {}\ninterior_definitions={} interior_instances_without_local_definition={} interior_children={} interior_entity_set_children={} interior_issues={}\ncollision_headers_with_problems={} archetypes_without_collision={} map_physics_dictionaries_without_local_ybn={}\nvehicles={} vehicles_without_local_yft={}\nclothing_drawables={} clothing_drawables_without_texture={}\nnotes={}",
            if reasons.is_empty() { "none".into() } else { reasons.join(" ") },
            interior_stats[0],
            interior_stats[1],
            count("mlo_child"),
            count("mlo_entity_set"),
            interior_stats[2],
            collision_stats[0],
            collision_stats[1],
            collision_stats[2],
            vehicle_stats[0],
            vehicle_stats[1],
            clothing_stats[0],
            clothing_stats[1],
            self.notes.len()
        )
        .unwrap();
        for note in &self.notes {
            writeln!(summary, "note {note}").unwrap();
        }
        vec![
            ("files.tsv", files),
            ("textures.tsv", textures),
            ("missing.tsv", missing),
            ("times.tsv", times),
            ("interiors.tsv", interiors),
            ("collisions.tsv", collisions),
            ("vehicles.tsv", vehicles),
            ("clothing.tsv", clothing),
            ("summary.txt", summary),
        ]
    }
}

fn walk(root: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for item in fs::read_dir(root)? {
        let item = item?;
        let kind = item.file_type()?;
        if kind.is_dir() {
            walk(&item.path(), files)?
        } else if kind.is_file() {
            files.push(item.path())
        } else {
            return Err(std::io::Error::other(format!(
                "unsupported link {}",
                item.path().display()
            )));
        }
    }
    Ok(())
}

fn inspect(path: &Path, catalog: &std::sync::Mutex<Catalog>) -> Result<()> {
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let size = path.metadata().map_err(|e| e.to_string())?.len();
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let parent = path
        .parent()
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy();
    catalog.lock().unwrap().register(&ext, &stem, &parent, size);
    if ext == "meta" {
        // Not every .meta is XML text. Anything unreadable is counted in files.tsv only.
        if size <= packs::MAX_META_BYTES
            && let Ok(text) = String::from_utf8(fs::read(path).map_err(|e| e.to_string())?)
        {
            let kind = packs::classify(&text);
            if kind != packs::MetaKind::Other {
                catalog.lock().unwrap().pack.metas.push((kind, text));
            }
        }
        return Ok(());
    }
    let version = match ext.as_str() {
        "ymap" | "ytyp" => 2,
        "ydr" | "ydd" => 165,
        "ytd" => 13,
        "yft" => 162,
        "ypt" => 68,
        "ybn" => bounds::YBN_VERSION,
        _ => return Ok(()),
    };
    if size > 256 * 1024 * 1024 {
        return Err("oversized input".into());
    }
    let resource = decode(&fs::read(path).map_err(|e| e.to_string())?, version)?;
    let key = joaat_lower(&stem);
    if version == 2 {
        let map = meta::parse(&resource, ext == "ytyp")?;
        catalog.lock().unwrap().add_map(path, map);
    } else if ext == "ybn" {
        let info = bounds::ybn(&resource);
        let mut catalog = catalog.lock().unwrap();
        if let Err(e) = &info {
            catalog
                .notes
                .push(format!("{}: bound header {e}", path.display()));
        }
        catalog.ybn.entry(key).or_default().push(info.ok());
    } else {
        let dict = textures::inspect(&resource, &ext)?;
        let embedded = (ext == "ydr").then(|| bounds::drawable(&resource));
        let mut catalog = catalog.lock().unwrap();
        catalog.add_dict(&ext, &stem, dict);
        match embedded {
            Some(Ok(Some(info))) => {
                catalog.ydr_bounds.insert(key, info);
            }
            Some(Err(e)) => catalog
                .notes
                .push(format!("{}: embedded bound {e}", path.display())),
            _ => {}
        }
    }
    Ok(())
}

pub fn inventory(input: &Path, out: &Path, names: &[PathBuf]) -> std::io::Result<()> {
    use std::io::Error;
    let input = input.canonicalize()?;
    let output = std::path::absolute(out)?;
    let parent = output
        .ancestors()
        .find(|p| p.exists())
        .ok_or_else(|| Error::other("missing output volume"))?;
    if parent.canonicalize()?.starts_with(&input)
        || output
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(Error::other("output inside source or ambiguous path"));
    }
    let mut files = Vec::new();
    walk(&input, &mut files)?;
    if files.is_empty() {
        return Err(Error::other("empty resource tree"));
    }
    let mut catalog = Catalog::default();
    for list in names {
        for line in fs::read_to_string(list)?.lines() {
            let name = line.split('=').next().unwrap_or_default().trim();
            if !name.is_empty() && !name.contains('\t') {
                catalog.candidate(name);
            }
        }
    }
    let workers = std::thread::available_parallelism()?.get().min(6);
    let shared = std::sync::Mutex::new(catalog);
    let queue = std::sync::Mutex::new(files.into_iter());
    std::thread::scope(|scope| {
        let mut handles = Vec::new();

        for _ in 0..workers {
            let queue = &queue;
            let shared = &shared;
            handles.push(scope.spawn(move || {
                loop {
                    let Some(path) = queue.lock().unwrap().next() else {
                        break;
                    };
                    if let Err(msg) = inspect(&path, shared) {
                        *queue.lock().unwrap() = Vec::new().into_iter();
                        return Err(Error::other(format!("{}: {msg}", path.display())));
                    }
                }

                Ok::<_, Error>(())
            }));
        }
        for h in handles {
            h.join()
                .map_err(|_| Error::other("inventory worker failed"))??;
        }
        Ok::<_, Error>(())
    })?;
    fs::create_dir_all(out)?;
    if out.canonicalize()?.starts_with(&input) {
        return Err(Error::other("output inside source"));
    }
    for (name, body) in shared.into_inner().unwrap().reports() {
        use std::io::Write;
        fs::File::create_new(out.join(name))?.write_all(body.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_absent_model_from_zero_asset_name_and_wrong_type() {
        let mut catalog = Catalog::default();
        catalog.register("yft", "a", "stream", 1024);
        let key = joaat_lower("a");
        catalog.refs.insert(("entity", key), 1);
        catalog
            .definitions
            .entry(key)
            .or_default()
            .insert((1, 0, 0));
        assert!(catalog.missing().contains("empty_asset_name"));
        catalog
            .definitions
            .insert(key, BTreeSet::from([(2, key, 0)]));
        assert!(catalog.missing().contains("asset_type_mismatch"));
        catalog
            .definitions
            .insert(key, BTreeSet::from([(1, key, 0)]));
        assert_eq!(catalog.missing().lines().count(), 1);
    }
}
