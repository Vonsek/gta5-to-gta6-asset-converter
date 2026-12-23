//! Custom vehicles and vehicle skins as resources ready to drop into `resources/`.
//!
//! [`add_vehicle`] makes a new vehicle from the `.zft` and `.ztyp` of an existing one: the archetype
//! gets the new name (everything else in it stays: seats, handling, sounds), and textures can be
//! exchanged for that vehicle alone. [`skin`] shows other textures on the vehicles the game already
//! has, without a model file.
//!
//! A model names its textures by 64-bit key. Replacement pictures are `.dds` files named by the key
//! of the texture they replace (`0123456789abcdef.dds`, or `0123456789abcdef_hood.dds`);
//! [`texture_keys`] lists the keys of a model.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use crate::model::drawable::Drawable;
use crate::model::lod_check;
use crate::model::ztyp::{ZtypCloneSpec, ZtypDocument, clone_ztyp_from_donor};
use crate::rsc::header::{ResourceKind, Rsc8Container};
use crate::texture::mips::write_dds_texture;
use crate::texture::{TtpfPool, TtpfPoolBuilder, TtpfWriteOptions, custom_texture_key};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Largest input file read.
const MAX_INPUT_BYTES: u64 = 256 * 1024 * 1024;
/// Most textures one skin exchanges: the client's limit of replacements per resource
/// (`MAX_TEXTURE_REPLACEMENTS_PER_RESOURCE` in americasm-scripting).
pub const MAX_SKIN_TEXTURES: usize = 128;

/// What `/veh` and vehicle lists show for a new vehicle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listing {
    pub label: Option<String>,
    pub seats: u8,
    pub class: String,
    /// Job whose garage hands the vehicle out in the RP set.
    pub job: Option<String>,
    /// Price at the RP set's dealership.
    pub price: Option<u32>,
}

impl Default for Listing {
    fn default() -> Self {
        Self {
            label: None,
            seats: 4,
            class: "custom".to_owned(),
            job: None,
            price: None,
        }
    }
}

/// A model or resource name every part of the chain takes: the file name, the engine's asset name
/// and the resource folder.
fn check_name(name: &str) -> Result<()> {
    let ok = (2..=48).contains(&name.len())
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'));
    if !ok || crate::building::reserved(name) {
        return Err(format!(
            "'{name}' is no usable name: use 2 to 48 of a-z, 0-9, _ and -, starting with a letter"
        )
        .into());
    }
    Ok(())
}

fn check_text(what: &str, text: &str) -> Result<()> {
    let ok = (1..=64).contains(&text.len())
        && text.trim() == text
        && !text.contains(|c: char| c.is_control() || matches!(c, '"' | '\\' | '<' | '>'));
    if ok {
        Ok(())
    } else {
        Err(format!("{what} must be 1 to 64 characters without quotes, \\, < or >").into())
    }
}

fn read_input(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_INPUT_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(format!("{} is larger than 256 MiB", path.display()).into());
    }
    Ok(bytes)
}

fn container(path: &Path, kind: ResourceKind) -> Result<Rsc8Container> {
    let bytes = read_input(path)?;
    if bytes.starts_with(b"RSC7") {
        return Err(format!(
            "{} is a GTA V file; this needs the .{} of this game",
            path.display(),
            kind.ext()
        )
        .into());
    }
    let container = Rsc8Container::from_rsc8_bytes(&bytes)
        .and_then(|c| c.header.validate_kind(kind).map(|()| c))
        .map_err(|e| format!("{} is no usable .{}: {e}", path.display(), kind.ext()))?;
    Ok(container)
}

/// The key a texture file is named by: 16 hex digits, then nothing or `_` or `-` and any text.
fn key_of_file(stem: &str) -> Option<u64> {
    let stem = stem
        .strip_prefix("0x")
        .or_else(|| stem.strip_prefix("0X"))
        .unwrap_or(stem);
    let (hex, rest) = stem.split_at_checked(16)?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit())
        || !(rest.is_empty() || rest.starts_with(['_', '-']))
    {
        return None;
    }
    u64::from_str_radix(hex, 16).ok().filter(|&key| key != 0)
}

/// The replacement pictures in `dir`, by the key they replace.
fn read_pictures(dir: &Path) -> Result<BTreeMap<u64, Vec<u8>>> {
    let mut out = BTreeMap::new();
    let listing = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in listing {
        let path = entry?.path();
        let shown = path.file_name().unwrap_or_default().to_string_lossy();
        if shown.starts_with('.') || path.is_dir() {
            continue;
        }
        let is_dds = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("dds"));
        if !is_dds {
            return Err(
                format!("{shown} is no .dds file; save it as DDS first (BC7, BC3 or BC1)").into(),
            );
        }
        let key = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(key_of_file)
            .ok_or_else(|| {
                format!("{shown}: name the file by the texture it replaces, such as 0123456789abcdef_hood.dds (`vehicle textures` lists them)")
            })?;
        if out.insert(key, read_input(&path)?).is_some() {
            return Err(format!("two files replace texture {key:016x}").into());
        }
    }
    if out.is_empty() {
        return Err(format!("{} holds no .dds files", dir.display()).into());
    }
    Ok(out)
}

/// The key a picture gets in the resource `name`, so that nobody else's texture changes with it.
fn new_key(name: &str, old: u64) -> u64 {
    custom_texture_key(name, &format!("{old:016x}"))
}

/// Packs the pictures under their new keys.
fn pack_pictures(name: &str, pictures: &BTreeMap<u64, Vec<u8>>) -> Result<Vec<u8>> {
    let mut builder = TtpfPoolBuilder::new();
    for (&old, dds) in pictures {
        builder
            .add_dds_with_lod_repair(new_key(name, old), dds)
            .map_err(|e| format!("the picture for texture {old:016x} cannot be used: {e}"))?;
    }
    let bytes = builder.build(TtpfWriteOptions::default())?;
    let back = TtpfPool::parse(bytes)?;
    for &old in pictures.keys() {
        back.decode_by_key(new_key(name, old))?;
    }
    Ok(back.into_bytes())
}

/// Every texture reference in `sys` (an 8-byte word equal to the key) to its new key. Returns the
/// number of words changed per old key.
fn exchange_keys(sys: &mut [u8], keys: &BTreeMap<u64, u64>) -> BTreeMap<u64, usize> {
    let mut changed: BTreeMap<u64, usize> = keys.keys().map(|&k| (k, 0)).collect();
    for word in sys.as_chunks_mut::<8>().0 {
        let old = u64::from_le_bytes(*word);
        if let Some(new) = keys.get(&old) {
            *word = new.to_le_bytes();
            *changed.entry(old).or_default() += 1;
        }
    }
    changed
}

fn drawable(model: &Rsc8Container, path: &Path) -> Result<Drawable> {
    let start = lod_check::drawable_offset(&model.sys, true)
        .ok_or_else(|| format!("{} has no drawable", path.display()))?;
    Ok(Drawable::parse(&model.sys, model.gfx.len(), start)
        .map_err(|e| format!("{} cannot be read: {e}", path.display()))?)
}

/// The textures a vehicle uses in all its detail levels, one line per texture. `pools` (`.ttpf` files) add the size
/// of each texture they hold.
pub fn texture_keys(model: &Path, pools: &[impl AsRef<Path>]) -> Result<String> {
    let pools = pools
        .iter()
        .map(|p| {
            TtpfPool::open(p).map_err(|e| format!("cannot read {}: {e}", p.as_ref().display()))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut lines = Vec::new();
    for (_, path) in model_levels(model)? {
        let parsed = drawable(&container(&path, ResourceKind::Fragment)?, &path)?;
        for line in lod_check::texture_lines(&parsed, &pools) {
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines.push(format!("{} texture(s)", lines.len()));
    Ok(lines.join("\n"))
}

/// Writes the vehicle's textures that `pools` hold to the new folder `out`, as `KEY.dds`: the
/// starting point for a livery. Returns what was written and what the pools lack.
pub fn save_pictures(model: &Path, out: &Path, pools: &[impl AsRef<Path>]) -> Result<String> {
    let mut keys = BTreeSet::new();
    for (_, path) in model_levels(model)? {
        let parsed = drawable(&container(&path, ResourceKind::Fragment)?, &path)?;
        let shaders = parsed.shader_group.iter().flat_map(|g| &g.shaders);
        keys.extend(
            shaders
                .flat_map(|s| s.textures.iter().flatten())
                .map(|t| t.asset_key),
        );
    }
    let mut files = Vec::new();
    for pool in pools {
        let shown = pool.as_ref().display();
        let pool = TtpfPool::open(pool).map_err(|e| format!("cannot read {shown}: {e}"))?;
        let held: Vec<u64> = keys
            .iter()
            .copied()
            .filter(|&k| pool.find_by_key(k).is_some())
            .collect();
        for key in held {
            let t = pool.decode_by_key(key)?;
            files.push((
                format!("{key:016x}.dds"),
                write_dds_texture(t.width, t.height, t.format, &t.mips)?,
            ));
            keys.remove(&key);
        }
    }
    if files.is_empty() {
        return Err("the given texture pools hold none of the vehicle's textures".into());
    }
    write_files(out, &files)?;
    let mut report = format!("{} picture(s) in {}", files.len(), out.display());
    for key in keys {
        report += &format!("\n{key:016x} is in none of the given pools");
    }
    Ok(report)
}

fn manifest(name: &str, description: &str, files: &[String], scripts: &str) -> String {
    let assets: Vec<String> = files.iter().map(|f| format!("\"stream/{f}\"")).collect();
    format!(
        "# Made by the AmericasM vehicle tool.\n\
         [resource]\n\
         api_version = 2\n\
         name = \"{name}\"\n\
         version = \"1.0.0\"\n\
         author = \"\"\n\
         description = \"{description}\"\n\
         dependencies = []\n\
         \n\
         [capabilities]\n\
         stream = true\n\
         \n\
         [scripts]\n\
         {scripts}\n\
         \n\
         [stream]\n\
         dirs = []\n\
         assets = [{}]\n",
        assets.join(", ")
    )
}

fn vehicle_script(name: &str, listing: &Listing) -> String {
    let mut extra = String::new();
    if let Some(job) = &listing.job {
        extra = format!(", job = \"{job}\"");
    }
    if let Some(price) = listing.price {
        extra = format!(", price = {price}");
    }
    format!(
        "-- Puts the vehicle in the lists: /veh, and with a job or a price also the RP set.\n\
         -- job = \"police\" hands it out in the police garage, price = 25000 sells it at the dealership.\n\
         local vehicle = {{ model = \"{name}\", label = \"{}\", seats = {}, class = \"{}\"{extra} }}\n\
         \n\
         local lists = {{ [\"americasm-vehicles\"] = true, [\"asx-vehicles\"] = vehicle.job ~= nil or vehicle.price ~= nil }}\n\
         \n\
         local function register(list)\n\
         \x20   if not lists[list] or GetResourceState(list) ~= \"started\" then\n\
         \x20       return\n\
         \x20   end\n\
         \x20   local ok, result = pcall(function()\n\
         \x20       return exports[list]:RegisterVehicle(vehicle)\n\
         \x20   end)\n\
         \x20   if not ok or type(result) ~= \"table\" or not result.ok then\n\
         \x20       local why = ok and type(result) == \"table\" and result.error or result\n\
         \x20       print(vehicle.model .. \" is not in the list of \" .. list .. \": \" .. tostring(why))\n\
         \x20   end\n\
         end\n\
         \n\
         AddEventHandler(\"onResourceStart\", function(started)\n\
         \x20   if started == GetCurrentResourceName() then\n\
         \x20       register(\"americasm-vehicles\")\n\
         \x20       register(\"asx-vehicles\")\n\
         \x20   else\n\
         \x20       register(started)\n\
         \x20   end\n\
         end)\n",
        listing.label.as_deref().unwrap_or(name),
        listing.seats,
        listing.class
    )
}

fn skin_script(name: &str, keys: impl Iterator<Item = u64>) -> String {
    let rows: String = keys
        .map(|old| {
            format!(
                "    [\"0x{old:016x}\"] = \"0x{:016x}\",\n",
                new_key(name, old)
            )
        })
        .collect();
    format!(
        "-- Shows this resource's textures in place of the game's: [game's texture] = ours.\n\
         -- The game's own come back when the resource stops.\n\
         local textures = {{\n{rows}}}\n\
         \n\
         for original, ours in pairs(textures) do\n\
         \x20   AddReplaceTexture(\"*\", original, \"*\", ours)\n\
         end\n"
    )
}

/// Writes the files to the new folder `out`; leaves nothing behind when that fails.
fn write_files(out: &Path, files: &[(String, Vec<u8>)]) -> Result<()> {
    if out.try_exists()? {
        return Err(format!("{} exists already; choose a new folder", out.display()).into());
    }
    fs::create_dir(out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let write = || -> Result<()> {
        for (rel, bytes) in files {
            let path = out.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::File::create_new(&path)?.write_all(bytes)?;
            if fs::read(&path)? != *bytes {
                return Err(format!("{rel} did not read back as written").into());
            }
        }
        Ok(())
    };
    write().inspect_err(|_| {
        // The folder is ours: it did not exist before this run.
        let _ = fs::remove_dir_all(out);
    })
}

/// Makes the vehicle `name` from the model and archetype files of an existing one, as the new
/// resource folder `out`. `pictures` is a folder of replacement textures (see the module docs).
pub fn add_vehicle(
    name: &str,
    model: &Path,
    archetype: &Path,
    out: &Path,
    pictures: Option<&Path>,
    listing: &Listing,
) -> Result<String> {
    check_name(name)?;
    check_text("the label", listing.label.as_deref().unwrap_or(name))?;
    check_text("the class", &listing.class)?;
    if let Some(job) = &listing.job {
        check_name(job)?;
        if listing.price.is_some() {
            return Err("a work vehicle (--job) has no price".into());
        }
    }
    if listing.price == Some(0) {
        return Err("the price must be above 0".into());
    }
    if !(1..=16).contains(&listing.seats) {
        return Err("seats must be 1 to 16".into());
    }

    let donor = read_input(archetype)?;
    let source = ZtypDocument::parse_rsc8(&donor)
        .map_err(|e| format!("{} is no usable .ztyp: {e}", archetype.display()))?;
    if !source.is_vehicle_ztyp() {
        return Err(format!(
            "{} describes no vehicle; use the .ztyp that belongs to the vehicle's .zft",
            archetype.display()
        )
        .into());
    }
    let from = source.vehicle_model_name.clone().unwrap_or_default();
    if from.eq_ignore_ascii_case(name) {
        return Err(format!("the new vehicle needs another name than '{from}'").into());
    }
    let ztyp = clone_ztyp_from_donor(&donor, &ZtypCloneSpec::for_vehicle(name))?;
    let named = ZtypDocument::parse_rsc8(&ztyp)?.vehicle_model_name;
    if named.as_deref() != Some(name) {
        return Err(format!("the archetype kept the name {named:?}").into());
    }

    let mut levels = Vec::new();
    for (suffix, path) in model_levels(model)? {
        let fragment = container(&path, ResourceKind::Fragment)?;
        drawable(&fragment, &path)?;
        levels.push((suffix, fragment));
    }

    let mut files = Vec::new();
    let mut exchanged = 0;
    if let Some(dir) = pictures {
        let pictures = read_pictures(dir)?;
        let keys: BTreeMap<u64, u64> = pictures
            .keys()
            .map(|&old| (old, new_key(name, old)))
            .collect();
        let mut unused: BTreeSet<u64> = keys.keys().copied().collect();
        for (_, fragment) in &mut levels {
            for (key, uses) in exchange_keys(&mut fragment.sys, &keys) {
                if uses > 0 {
                    unused.remove(&key);
                }
            }
        }
        if let Some(key) = unused.first() {
            return Err(format!(
                "{} uses no texture {key:016x} (`vehicle textures` lists the ones it uses)",
                model.display()
            )
            .into());
        }
        exchanged = pictures.len();
        // Never NAME.ttpf: the game reads a store name ending in _<i>_<n> as part of a split store.
        files.push((
            format!("{name}_textures.ttpf"),
            pack_pictures(name, &pictures)?,
        ));
    }
    for (suffix, fragment) in &levels {
        // Uncompressed: the game maps a loose file as it is.
        files.push((
            format!("{name}{suffix}.zft"),
            fragment.to_rsc8_bytes_uncompressed()?,
        ));
    }
    files.push((format!("{name}.ztyp"), ztyp));

    let names: Vec<String> = files.iter().map(|(f, _)| f.clone()).collect();
    let mut all: Vec<(String, Vec<u8>)> = files
        .into_iter()
        .map(|(f, bytes)| (format!("stream/{f}"), bytes))
        .collect();
    all.push((
        "resource.toml".to_owned(),
        manifest(
            name,
            &format!("Vehicle {name}"),
            &names,
            "server = [\"server.lua\"]",
        )
        .into_bytes(),
    ));
    all.push((
        "server.lua".to_owned(),
        vehicle_script(name, listing).into_bytes(),
    ));
    write_files(out, &all)?;
    Ok(format!(
        "vehicle={name} made_from={from} model_files={} textures_exchanged={exchanged}\nresource folder: {}\nAdd `ensure {name}` to server.cfg, then /veh {name}",
        levels.len(),
        out.display()
    ))
}

/// The model files of a vehicle: the one given, and its `_mid` and `_hi` levels when they lie next
/// to it. The game shows those up close.
fn model_levels(model: &Path) -> Result<Vec<(&'static str, PathBuf)>> {
    let stem = model
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("the model needs a file name")?;
    if stem.ends_with("_mid") || stem.ends_with("_hi") {
        return Err(format!(
            "{stem} is one detail level; give the vehicle's plain .zft and keep the _mid and _hi files next to it"
        )
        .into());
    }
    let mut levels = vec![("", model.to_owned())];
    for suffix in ["_mid", "_hi"] {
        let path = model.with_file_name(format!("{stem}{suffix}.zft"));
        if path.try_exists()? {
            levels.push((suffix, path));
        }
    }
    Ok(levels)
}

/// Makes a resource that shows the pictures of `pictures` in place of the game's own textures, on
/// every vehicle that uses them.
pub fn skin(name: &str, pictures: &Path, out: &Path) -> Result<String> {
    check_name(name)?;
    let pictures = read_pictures(pictures)?;
    if pictures.len() > MAX_SKIN_TEXTURES {
        return Err(format!(
            "{} textures; one resource can exchange {MAX_SKIN_TEXTURES}, so split them",
            pictures.len()
        )
        .into());
    }
    let pool = format!("{name}_textures.ttpf");
    let files = [
        (format!("stream/{pool}"), pack_pictures(name, &pictures)?),
        (
            "resource.toml".to_owned(),
            manifest(
                name,
                &format!("Vehicle skin {name}"),
                std::slice::from_ref(&pool),
                "client = [\"client.lua\"]",
            )
            .into_bytes(),
        ),
        (
            "client.lua".to_owned(),
            skin_script(name, pictures.keys().copied()).into_bytes(),
        ),
    ];
    write_files(out, &files)?;
    Ok(format!(
        "skin={name} textures={}\nresource folder: {}\nAdd `ensure {name}` to server.cfg",
        pictures.len(),
        out.display()
    ))
}

pub const USAGE: &str = "\
vehicle textures MODEL.zft [TEXTURES.ttpf ...]
vehicle pictures MODEL.zft NEW_DIRECTORY TEXTURES.ttpf ...
vehicle add NAME MODEL.zft MODEL.ztyp NEW_RESOURCE_DIRECTORY [--textures DDS_DIRECTORY] [--label TEXT] [--seats N] [--class TEXT] [--job JOB | --price N]
vehicle skin NAME DDS_DIRECTORY NEW_RESOURCE_DIRECTORY";

/// Runs `vehicle ARGS` for the command line tools and returns what to print.
pub fn command(args: &[PathBuf]) -> Result<String> {
    fn text(arg: &Path) -> Result<&str> {
        Ok(arg
            .to_str()
            .ok_or_else(|| format!("{} is not UTF-8", arg.display()))?)
    }
    let verb = args.first().and_then(|a| a.to_str());
    match (verb, args.get(1..).unwrap_or_default()) {
        (Some("textures"), [model, pools @ ..]) => texture_keys(model, pools),
        (Some("pictures"), [model, out, pools @ ..]) if !pools.is_empty() => {
            save_pictures(model, out, pools)
        }
        (Some("skin"), [name, pictures, out]) => skin(text(name)?, pictures, out),
        (Some("add"), [name, model, archetype, out, flags @ ..]) => {
            let mut listing = Listing::default();
            let mut pictures = None;
            for flag in flags.chunks(2) {
                let [flag, value] = flag else {
                    return Err(format!("{} needs a value", flag[0].display()).into());
                };
                let number = || -> Result<u32> {
                    text(value)?
                        .parse::<u32>()
                        .map_err(|_| format!("{} takes a whole number", flag.display()).into())
                };
                match text(flag)? {
                    "--textures" => pictures = Some(value.as_path()),
                    "--label" => listing.label = Some(text(value)?.to_owned()),
                    "--class" => listing.class = text(value)?.to_owned(),
                    "--job" => listing.job = Some(text(value)?.to_owned()),
                    "--price" => listing.price = Some(number()?),
                    "--seats" => listing.seats = number()?.try_into().unwrap_or(u8::MAX),
                    other => return Err(format!("unknown option {other}\n{USAGE}").into()),
                }
            }
            add_vehicle(text(name)?, model, archetype, out, pictures, &listing)
        }
        _ => Err(format!("usage:\n{USAGE}").into()),
    }
}
