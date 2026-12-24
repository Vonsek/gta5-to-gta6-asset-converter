//! Static reader for FiveM-style `fxmanifest.lua` / `__resource.lua` manifests.
//!
//! The manifest is never executed. A small tokenizer accepts the declarative subset that
//! resource manifests use in practice (`directive 'value'`, `directive { 'a', 'b' }`,
//! `directive('a')`, chained `directive 'a' 'b'`, comments and long strings) and rejects any
//! other Lua construct with a line number, so a server owner knows which manifest to convert
//! by hand.
//!
//! [`convert_fxmanifest_dir`] turns a parsed manifest into a validated [`ResourceManifest`]
//! (expanding `*` / `**` file globs against the resource folder) and
//! [`render_resource_toml`] writes the equivalent `resource.toml`.

use std::fs;
use std::path::Path;

use crate::ResourceError;
pub use crate::glob::glob_matches;
use crate::glob::{MAX_GLOB_WALK_FILES, is_glob, walk_files};
use crate::manifest::{
    CURRENT_API_VERSION, DependencySpec, ExportSignatureDoc, NuiLayer, ResourceManifest, Semver,
    resolve_confined_path, validate_relative_path, validate_resource_name,
};

/// File names recognised as FiveM-style manifests, in lookup order.
pub const FX_MANIFEST_FILE_NAMES: [&str; 2] = ["fxmanifest.lua", "__resource.lua"];

/// Compatibility resource that converted resources import so FiveM-style globals
/// (`Citizen`, `json`, `vector3`, `PlayerPedId`, ...) exist before their own scripts run.
pub const COMPAT_RESOURCE: &str = "americasm-compat-fivem";

/// Compat layer files a converted Lua resource imports, per side, in load order (paths inside
/// [`COMPAT_RESOURCE`]). `install.lua` comes last: it installs the globals the others define.
/// The import report's probe loads the same files, so its score matches what resources get.
pub const COMPAT_IMPORTS_SHARED: &[&str] = &[
    "shared/compat.lua",
    "shared/cfxlua.lua",
    "shared/api_state.lua",
    "shared/missing_natives.lua",
];
/// See [`COMPAT_IMPORTS_SHARED`].
pub const COMPAT_IMPORTS_SERVER: &[&str] = &[
    "server/compat.lua",
    "server/colshapes.lua",
    "server/install.lua",
];
/// See [`COMPAT_IMPORTS_SHARED`]. `natives_named.lua` holds the game's own natives under FiveM
/// names.
pub const COMPAT_IMPORTS_CLIENT: &[&str] = &[
    "client/compat.lua",
    "client/world.lua",
    "client/world_requests.lua",
    "client/natives_named.lua",
    "client/cfx_extra.lua",
    "client/handling.lua",
    "client/vehicle_cfx.lua",
    "client/install.lua",
];

/// Framework bridge resource that stands in for common FiveM framework resource names.
pub const FRAMEWORK_BRIDGE_RESOURCE: &str = "americasm-compat-framework";

/// MySQL-style database API that stands in for oxmysql, mysql-async and ghmattimysql.
pub const MYSQL_BRIDGE_RESOURCE: &str = "americasm-mysql";

/// Largest manifest accepted by the reader (real manifests are a few KiB).
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;

/// Well-known FiveM ecosystem resources and the AmericasM resource that replaces each one.
/// `(fivem_name, americasm_name, [(fivem_import_path, americasm_import_path)])`.
const DEPENDENCY_ALIASES: &[(&str, &str, &[(&str, &str)])] = &[
    ("ox_lib", "americasm-lib", &[("init.lua", "init.lua")]),
    (
        "esx_lib",
        "americasm-lib",
        &[
            ("imports.lua", "init.lua"),
            ("imports/catalog/bootstrap.lua", "shared/esx_catalog.lua"),
        ],
    ),
    (
        "es_extended",
        FRAMEWORK_BRIDGE_RESOURCE,
        &[
            ("imports.lua", "shared/framework.lua"),
            ("locale.lua", "shared/locale.lua"),
            ("client/modules/wrapper.lua", "client/wrapper.lua"),
        ],
    ),
    (
        "qb-core",
        FRAMEWORK_BRIDGE_RESOURCE,
        &[("shared/locale.lua", "shared/locale.lua")],
    ),
    (
        "qbx_core",
        FRAMEWORK_BRIDGE_RESOURCE,
        &[
            ("modules/lib.lua", "shared/framework.lua"),
            ("modules/playerdata.lua", "shared/framework.lua"),
        ],
    ),
    (
        "oxmysql",
        MYSQL_BRIDGE_RESOURCE,
        &[("lib/MySQL.lua", "lib/MySQL.lua")],
    ),
    (
        "mysql-async",
        MYSQL_BRIDGE_RESOURCE,
        &[("lib/MySQL.lua", "lib/MySQL.lua")],
    ),
    ("ghmattimysql", MYSQL_BRIDGE_RESOURCE, &[]),
    ("ox_inventory", "americasm-oxinventory", &[]),
    ("spawnmanager", "americasm-spawnmanager", &[]),
    (
        "PolyZone",
        "americasm-polyzone",
        &[
            ("client.lua", "client.lua"),
            ("BoxZone.lua", "BoxZone.lua"),
            ("CircleZone.lua", "CircleZone.lua"),
            ("EntityZone.lua", "EntityZone.lua"),
            ("ComboZone.lua", "ComboZone.lua"),
        ],
    ),
    ("spawnmanager", "americasm-spawnmanager", &[]),
];

/// FiveM resources with no drop-in replacement, and what to use instead.
const UNAVAILABLE_DEPENDENCY_HINTS: &[(&str, &str)] = &[(
    "chat",
    "use americasm-chat (TriggerClientEvent 'cta:ui:chatMessage')",
)];

/// Returns the AmericasM resource that replaces a well-known FiveM ecosystem resource.
pub fn alias_for_dependency(fivem_name: &str) -> Option<&'static str> {
    DEPENDENCY_ALIASES
        .iter()
        .find(|(name, _, _)| *name == fivem_name)
        .map(|(_, target, _)| *target)
}

/// One `directive args...` statement read from a manifest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FxDirective {
    pub name: String,
    /// One entry per call in a chain (`data_file 'A' 'b.meta'` -> `[["A"], ["b.meta"]]`).
    pub calls: Vec<Vec<String>>,
    pub line: usize,
}

impl FxDirective {
    /// All string arguments of every call in the chain, flattened in order.
    pub fn values(&self) -> impl Iterator<Item = &String> {
        self.calls.iter().flatten()
    }

    fn first(&self) -> Option<&String> {
        self.values().next()
    }
}

/// Parsed FiveM-style manifest (declarative directives only).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FxManifest {
    pub directives: Vec<FxDirective>,
}

impl FxManifest {
    fn all(&self, names: &[&str]) -> Vec<&FxDirective> {
        self.directives
            .iter()
            .filter(|d| names.contains(&d.name.as_str()))
            .collect()
    }

    fn values_of(&self, names: &[&str]) -> Vec<String> {
        self.all(names)
            .into_iter()
            .flat_map(|d| d.values().cloned())
            .collect()
    }

    fn last_value(&self, names: &[&str]) -> Option<String> {
        self.all(names)
            .into_iter()
            .filter_map(|d| d.first().cloned())
            .next_back()
    }
}

/// Evaluates a FiveM-style `fxmanifest.lua` / `__resource.lua` manifest inside the
/// strictly sandboxed, zero-I/O, instruction-capped pure-Rust Lua evaluator.
///
/// Supports both declarative directives (`fx_version 'cerulean'`, `files { ... }`,
/// `data_file 'A' 'b'`) and dynamic Lua constructs (local variables, tables, loops,
/// string formatting, conditionals) while blocking OS/I/O/network access.
pub fn parse_fxmanifest(text: &str) -> Result<FxManifest, ResourceError> {
    crate::fxmanifest_eval::eval_fxmanifest(text)
}

/// Result of converting a FiveM-style manifest.
#[derive(Clone, Debug)]
pub struct FxConversion {
    pub manifest: ResourceManifest,
    /// `[resource].runtime` to write (`None` = Lua default).
    pub runtime: Option<&'static str>,
    /// Which file the manifest was read from (`fxmanifest.lua` or `__resource.lua`).
    pub source_file: String,
    /// Human-readable notes: ignored directives, renamed dependencies, unsupported features.
    pub notes: Vec<String>,
    /// Files the conversion adds to the resource folder: `(relative path, contents)`.
    pub generated_files: Vec<(String, String)>,
}

/// Generated server script that carries a resource's `.sql` files to `americasm-mysql`.
pub const MYSQL_SCHEMA_SCRIPT: &str = "americasm_mysql_schema.lua";
/// Largest `.sql` file embedded for import.
const MAX_SQL_FILE_BYTES: u64 = 1024 * 1024;
/// Most `.sql` files embedded per resource.
const MAX_SQL_FILES: usize = 8;

/// `.sql` files in the resource (sorted, at most [`MAX_SQL_FILES`], each at most
/// [`MAX_SQL_FILE_BYTES`]) as `(relative path, text)`.
fn find_sql_files(root_dir: &Path, notes: &mut Vec<String>) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut stack = vec![(root_dir.to_path_buf(), 0usize)];
    let mut walked = 0usize;
    'walk: while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            walked += 1;
            if walked > MAX_GLOB_WALK_FILES {
                break 'walk;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if meta.is_dir() && !meta.file_type().is_symlink() {
                let skip = name.starts_with('.') || name == "node_modules" || name == "stream";
                if depth < 4 && !skip {
                    stack.push((entry.path(), depth + 1));
                }
            } else if meta.is_file() && name.to_ascii_lowercase().ends_with(".sql") {
                let Ok(rel) = entry
                    .path()
                    .strip_prefix(root_dir)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                else {
                    continue;
                };
                if meta.len() > MAX_SQL_FILE_BYTES {
                    notes.push(format!(
                        "{rel} is larger than {MAX_SQL_FILE_BYTES} bytes; import it by hand"
                    ));
                    continue;
                }
                match fs::read_to_string(entry.path()) {
                    Ok(text) => found.push((rel, text)),
                    Err(_) => notes.push(format!("{rel} is not UTF-8 text and was not embedded")),
                }
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    if found.len() > MAX_SQL_FILES {
        notes.push(format!(
            "only the first {MAX_SQL_FILES} .sql files are imported"
        ));
        found.truncate(MAX_SQL_FILES);
    }
    found
}

/// Generated shared script that hands a resource's `data_file` lines to americasm-compat-fivem.
pub const DATA_FILES_SCRIPT: &str = "americasm_data_files.lua";
/// Largest `.meta` file read for vehicle names.
const MAX_META_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Most vehicles taken from one resource's `vehicles.meta` files.
const MAX_META_VEHICLES: usize = 512;

/// One vehicle a `vehicles.meta` declares.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetaVehicle {
    /// Model name, lower case (what scripts spawn and `GetHashKey` hashes).
    pub model: String,
    /// Display name key (`gameName`).
    pub game_name: String,
    /// Manufacturer key (`vehicleMakeName`).
    pub make: String,
    /// `handlingId`.
    pub handling: String,
    /// `type`, such as `VEHICLE_TYPE_CAR`.
    pub vehicle_type: String,
    /// `vehicleClass`, such as `VC_SPORT`.
    pub class: String,
}

/// Reads the vehicles a `vehicles.meta` declares: every `<modelName>` starts an entry, and the
/// entry's other fields are the first matching tags before the next `<modelName>`.
pub fn parse_vehicles_meta(text: &str) -> Vec<MetaVehicle> {
    const OPEN: &str = "<modelName>";
    let starts: Vec<usize> = text.match_indices(OPEN).map(|(i, _)| i).collect();
    let mut out = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(text.len());
        let seg = &text[start..end];
        let field = |tag: &str| -> String {
            let open = format!("<{tag}>");
            let close = format!("</{tag}>");
            seg.find(&open)
                .and_then(|a| {
                    let from = a + open.len();
                    seg[from..].find(&close).map(|b| seg[from..from + b].trim())
                })
                .filter(|v| !v.contains('<') && v.len() <= 64)
                .unwrap_or_default()
                .to_owned()
        };
        let model = field("modelName").to_ascii_lowercase();
        if model.is_empty() || out.iter().any(|v: &MetaVehicle| v.model == model) {
            continue;
        }
        out.push(MetaVehicle {
            game_name: field("gameName"),
            make: field("vehicleMakeName"),
            handling: field("handlingId"),
            vehicle_type: field("type"),
            class: field("vehicleClass"),
            model,
        });
    }
    out
}

/// Entries read from a handling, carcols, carvariations or weapons `data_file`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DataFileSummary {
    /// What one entry is called in diagnostics (`handling`, `kit`, `variation`, `weapon`).
    pub entry_kind: &'static str,
    /// Entry names in file order, without duplicates.
    pub names: Vec<String>,
}

/// Text of every `<tag>...</tag>` in `text` that holds no nested tag (trimmed, at most 64 bytes).
fn tag_values(text: &str, tag: &str) -> Vec<String> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(a) = rest.find(&open) {
        let from = a + open.len();
        let Some(len) = rest[from..].find(&close) else {
            break;
        };
        let v = rest[from..from + len].trim();
        if !v.is_empty() && !v.contains('<') && v.len() <= 64 {
            out.push(v.to_owned());
        }
        rest = &rest[from + len + close.len()..];
    }
    out
}

/// Parses the entry names of a `HANDLING_FILE` (`handlingName`), `CARCOLS_FILE` (`kitName`),
/// `VEHICLE_VARIATION_FILE` (`modelName`) or `WEAPONINFO_FILE` (`<Name>WEAPON_*`). `None` for
/// other types. No engine path applies any of them yet, so this is only for validation.
pub fn parse_data_file_summary(kind: &str, text: &str) -> Option<DataFileSummary> {
    let (entry_kind, tag) = match kind {
        "HANDLING_FILE" => ("handling", "handlingName"),
        "CARCOLS_FILE" => ("kit", "kitName"),
        "VEHICLE_VARIATION_FILE" => ("variation", "modelName"),
        "WEAPONINFO_FILE" => ("weapon", "Name"),
        _ => return None,
    };
    let mut names: Vec<String> = Vec::new();
    for v in tag_values(text, tag) {
        let wanted = kind != "WEAPONINFO_FILE" || v.starts_with("WEAPON_");
        if wanted && !names.contains(&v) {
            names.push(v);
        }
    }
    Some(DataFileSummary { entry_kind, names })
}

/// What the server log says about a `data_file` type other than vehicle metadata.
fn data_file_hint(kind: &str) -> &'static str {
    match kind {
        "HANDLING_FILE" => "handling data",
        "VEHICLE_VARIATION_FILE" => "vehicle colours and mod kits",
        "CARCOLS_FILE" => "vehicle lights, sirens and mod kits",
        "VEHICLE_LAYOUTS_FILE" => "seat layouts",
        "WEAPONINFO_FILE" | "WEAPON_METADATA_FILE" | "WEAPON_ANIMATIONS_FILE" => "weapon data",
        "PED_METADATA_FILE" => "ped data",
        k if k.starts_with("AUDIO_") => "audio data",
        _ => "game data",
    }
}

/// Lua source that hands the `data_file` lines (and the vehicles of `vehicles.meta` files) to
/// `Compat.RegisterDataFiles`.
fn data_files_script(entries: &[(String, String, Vec<MetaVehicle>)]) -> String {
    let mut out = String::from(
        "-- Generated by AmericasM from this resource's data_file lines. Delete resource.toml to\n\
         -- regenerate.\n\nif type(Compat) == \"table\" and type(Compat.RegisterDataFiles) == \"function\" then\n    Compat.RegisterDataFiles({\n",
    );
    for (kind, path, vehicles) in entries {
        out.push_str(&format!(
            "        {{ kind = {}, path = {}",
            lua_string(kind),
            lua_string(path)
        ));
        if kind == "VEHICLE_METADATA_FILE" {
            out.push_str(", vehicles = {\n");
            for v in vehicles {
                out.push_str(&format!(
                    "            {{ model = {}, name = {}, make = {}, handling = {}, type = {}, class = {} }},\n",
                    lua_string(&v.model),
                    lua_string(&v.game_name),
                    lua_string(&v.make),
                    lua_string(&v.handling),
                    lua_string(&v.vehicle_type),
                    lua_string(&v.class)
                ));
            }
            out.push_str("        }");
        }
        out.push_str(" },\n");
    }
    out.push_str("    })\nend\n");
    out
}

/// Lua source that hands the `.sql` files to `@americasm-mysql/lib/MySQL.lua`.
fn mysql_schema_script(files: &[(String, String)]) -> String {
    let mut out = String::from(
        "-- Generated by AmericasM from this resource's .sql files. americasm-mysql imports them on the\n\
         -- first start (and again when a file changes) without dropping tables. Delete resource.toml\n\
         -- to regenerate.\n\nAmericasmMySqlSchema = {\n",
    );
    for (rel, text) in files {
        let mut eq = String::from("=");
        while text.contains(&format!("]{eq}]")) {
            eq.push('=');
        }
        let hash = blake3::hash(text.as_bytes()).to_hex();
        out.push_str(&format!(
            "    {{ file = {}, hash = \"{hash}\", sql = [{eq}[\n{text}\n]{eq}] }},\n",
            lua_string(rel)
        ));
    }
    out.push_str("}\n");
    out
}

fn lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Normalises FiveM `version` strings (`1.0`, `v2.1.3`, `1.0.0-beta`) to `major.minor.patch`.
pub fn normalize_fx_version(raw: &str) -> Option<String> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+', ' ']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.parse::<u64>().is_err()) {
        return None;
    }
    let mut nums = parts.clone();
    while nums.len() < 3 {
        nums.push("0");
    }
    let joined = nums.join(".");
    Semver::parse(&joined).ok().map(|v| v.to_string())
}

/// Expands manifest entries (plain paths and globs) against the resource folder.
/// How a note about a listed file that doesn't exist starts.
const MISSING_FILE_NOTE: &str = "missing file: ";

/// Tells the owner about files the manifest lists and that aren't there. The rest is loaded.
fn warn_missing_files(resource: &str, conv: &FxConversion) {
    for note in &conv.notes {
        if let Some(what) = note.strip_prefix(MISSING_FILE_NOTE) {
            tracing::warn!(
                resource,
                "{what} ({}); the resource is loaded without it",
                conv.source_file
            );
        }
    }
}

fn expand_entries(
    entries: &[String],
    all_files: &mut Option<Vec<String>>,
    root: &Path,
    notes: &mut Vec<String>,
) -> Result<Vec<String>, ResourceError> {
    let mut out: Vec<String> = Vec::new();
    for raw in entries {
        let entry = raw.trim().trim_start_matches("./").replace('\\', "/");
        if entry.is_empty() {
            continue;
        }
        if is_glob(&entry) {
            if all_files.is_none() {
                *all_files = Some(walk_files(root)?);
            }
            let mut matched = 0usize;
            for f in all_files.as_deref().unwrap_or_default() {
                let lower = f.to_ascii_lowercase();
                if lower == "resource.toml"
                    || FX_MANIFEST_FILE_NAMES.contains(&lower.as_str())
                    || lower.ends_with(".sig.json")
                {
                    continue;
                }
                if glob_matches(&entry, f) && !out.contains(f) {
                    out.push(f.clone());
                    matched += 1;
                }
            }
            if matched == 0 {
                notes.push(format!("glob '{entry}' matched no files"));
            }
        } else {
            let mut norm = validate_relative_path(&entry)?;
            // One file that isn't there doesn't take the whole resource with it, as in FiveM.
            if fs::symlink_metadata(root.join(&norm)).is_err() {
                if all_files.is_none() {
                    *all_files = Some(walk_files(root)?);
                }
                // Written on Windows, where upper and lower case are the same.
                let same_name = all_files
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .find(|f| f.eq_ignore_ascii_case(&norm));
                let Some(real) = same_name else {
                    notes.push(format!(
                        "{MISSING_FILE_NOTE}'{norm}' is listed but isn't there"
                    ));
                    continue;
                };
                notes.push(format!("'{norm}' is written '{real}' on disk"));
                norm = real.clone();
            }
            if !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    Ok(out)
}

/// RAGE9 (`.z*`, `.ttpf`) and legacy GTA V (`.y*`) streamed resource extensions.
const GAME_RESOURCE_EXTENSIONS: &[&str] = &[
    "zft", "zdr", "zdd", "ztd", "zbn", "zmap", "ztyp", "zmt", "znv", "zld", "zvr", "zcd", "zpt",
    "ttpf", "yft", "ydr", "ydd", "ytd", "ybn", "ymap", "ytyp", "ymt", "ynv", "yld", "yvr", "ycd",
    "ypt",
];

/// Game data that `data_file` lines and the engine read (`vehicles.meta`, `carcols.meta`,
/// `shop_ped_apparel.meta`, audio `.rel`/`.dat*`, `.awc` banks, name tables). Never a web asset.
const GAME_DATA_EXTENSIONS: &[&str] = &["meta", "rel", "nametable", "awc", "oac", "gxt2", "ymf"];

fn lower_ext(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// `true` for a game resource or game data file anywhere in the resource (`data/vehicles.meta`,
/// `data/x.ytyp`, `audio/game.dat151.rel`). Such a file is delivered as a plain resource file,
/// never served by the NUI host.
fn is_game_file(path: &str) -> bool {
    let ext = lower_ext(path);
    GAME_RESOURCE_EXTENSIONS.contains(&ext.as_str())
        || GAME_DATA_EXTENSIONS.contains(&ext.as_str())
        || (ext.starts_with("dat") && ext[3..].bytes().all(|b| b.is_ascii_digit()))
}

/// Game files explicitly named in an fxmanifest `files` list still belong to the stream
/// loader. Keep this limited to recognised RAGE9 and legacy GTA V resource extensions;
/// an explicitly listed image or other UI file under `stream/` may have a separate purpose.
fn is_stream_folder_game_asset(path: &str) -> bool {
    path.to_ascii_lowercase().starts_with("stream/")
        && GAME_RESOURCE_EXTENSIONS.contains(&lower_ext(path).as_str())
}

/// Non-NUI resource files declared in `files {}` (such as `.lua` modules/imports or `.json`/data
/// files outside web UI folders) must not be classified as `nui.files` (`FileKind::NuiFile`).
fn is_non_nui_resource_file(path: &str, ui_page: Option<&str>, loadscreen: Option<&str>) -> bool {
    let lower = path.to_ascii_lowercase();
    let ext = lower_ext(path);
    if ext == "lua" || is_game_file(path) {
        return true;
    }
    const DATA_EXTENSIONS: &[&str] = &["json", "xml", "txt", "cfg", "yml", "yaml", "toml", "sql"];
    if !DATA_EXTENSIONS.contains(&ext.as_str()) {
        return false;
    }
    const WEB_PREFIXES: &[&str] = &["html/", "ui/", "nui/", "web/"];
    if WEB_PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) {
        return false;
    }
    for page in [ui_page, loadscreen].into_iter().flatten() {
        if let Some((dir, _)) = page.rsplit_once('/') {
            let dir_lower = dir.to_ascii_lowercase();
            if !dir_lower.is_empty() && lower.starts_with(&format!("{dir_lower}/")) {
                return false;
            }
        }
    }
    true
}

/// Splits script entries into local paths and `@resource/path` imports.
fn split_imports(entries: Vec<String>) -> (Vec<String>, Vec<String>) {
    let (imports, local): (Vec<String>, Vec<String>) =
        entries.into_iter().partition(|e| e.trim().starts_with('@'));
    (local, imports)
}

/// Largest script read when looking for framework calls.
const MAX_FRAMEWORK_SCAN_BYTES: u64 = 512 * 1024;

/// `true` when a Lua script reaches for an ESX-style or QBCore-style shared object.
fn scripts_reference_framework(
    root_dir: &Path,
    scripts: &crate::manifest::ScriptsManifest,
) -> bool {
    scripts_contain_any(
        root_dir,
        scripts,
        &[
            "es_extended",
            "qb-core",
            "qbx_core",
            "esx:getSharedObject",
            "QBCore:GetObject",
            "GetCoreObject",
        ],
    )
}

/// `true` when a Lua script uses a MySQL-style API (oxmysql, mysql-async or ghmattimysql shapes).
fn scripts_reference_mysql(root_dir: &Path, scripts: &crate::manifest::ScriptsManifest) -> bool {
    scripts_contain_any(
        root_dir,
        scripts,
        &["MySQL.", "oxmysql", "mysql-async", "ghmattimysql"],
    )
}

/// `true` when a Lua script calls `exports.spawnmanager` / `exports['spawnmanager']`.
fn scripts_reference_spawnmanager(
    root_dir: &Path,
    scripts: &crate::manifest::ScriptsManifest,
) -> bool {
    scripts_contain_any(
        root_dir,
        scripts,
        &[
            "exports.spawnmanager",
            "exports['spawnmanager']",
            "exports[\"spawnmanager\"]",
        ],
    )
}

fn scripts_contain_any(
    root_dir: &Path,
    scripts: &crate::manifest::ScriptsManifest,
    markers: &[&str],
) -> bool {
    scripts
        .shared
        .iter()
        .chain(&scripts.server)
        .chain(&scripts.client)
        .filter(|p| {
            let lower = p.to_ascii_lowercase();
            lower.ends_with(".lua") || lower.ends_with(".luau")
        })
        .any(|rel| {
            let path = root_dir.join(rel);
            fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_FRAMEWORK_SCAN_BYTES)
                && fs::read_to_string(&path)
                    .is_ok_and(|text| markers.iter().any(|m| text.contains(m)))
        })
}

/// Rewrites an `@dep/path` import onto the AmericasM replacement of a well-known dependency.
fn map_import(spec: &str, notes: &mut Vec<String>) -> String {
    let body = spec.trim().trim_start_matches('@');
    let Some((dep, rel)) = body.split_once('/') else {
        return spec.trim().to_owned();
    };
    if let Some((_, target, paths)) = DEPENDENCY_ALIASES.iter().find(|(n, _, _)| *n == dep) {
        let mapped_rel = paths
            .iter()
            .find(|(from, _)| from.eq_ignore_ascii_case(rel))
            .map(|(_, to)| *to);
        if let Some(to) = mapped_rel {
            notes.push(format!("import '@{dep}/{rel}' now loads '@{target}/{to}'"));
            return format!("@{target}/{to}");
        }
    }
    format!("@{dep}/{rel}")
}

fn import_dependency(spec: &str) -> Option<String> {
    spec.trim()
        .trim_start_matches('@')
        .split_once('/')
        .map(|(dep, _)| dep.to_owned())
}

/// Reads `fxmanifest.lua` (or `__resource.lua`) from `root_dir` and converts it.
///
/// `resource_name` is normally the folder name (FiveM names resources after their folder).
pub fn convert_fxmanifest_dir(
    root_dir: &Path,
    resource_name: &str,
) -> Result<FxConversion, ResourceError> {
    let (source_file, text) = FX_MANIFEST_FILE_NAMES
        .iter()
        .find_map(|name| {
            let path = root_dir.join(name);
            if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                return None;
            }
            Some(crate::manifest::read_manifest_text(&path).map(|t| ((*name).to_owned(), t)))
        })
        .transpose()?
        .ok_or_else(|| {
            ResourceError::InvalidManifest(format!(
                "no fxmanifest.lua or __resource.lua in '{}'",
                root_dir.display()
            ))
        })?;
    let parsed = parse_fxmanifest(&text)?;
    convert_fxmanifest(&parsed, resource_name, root_dir, source_file)
}

/// Converts a parsed manifest into a validated `api_version = 2` [`ResourceManifest`].
pub fn convert_fxmanifest(
    fx: &FxManifest,
    resource_name: &str,
    root_dir: &Path,
    source_file: String,
) -> Result<FxConversion, ResourceError> {
    validate_resource_name(resource_name)?;
    let mut notes: Vec<String> = Vec::new();
    let mut manifest = ResourceManifest::default();
    manifest.resource.api_version = CURRENT_API_VERSION;
    manifest.resource.name = resource_name.to_owned();

    // Metadata.
    manifest.resource.author = fx.last_value(&["author"]).unwrap_or_default();
    manifest.resource.description = fx
        .last_value(&["description"])
        .unwrap_or_else(|| format!("Converted from {source_file}"));
    let raw_version = fx.last_value(&["version"]);
    manifest.resource.version = match raw_version.as_deref().map(normalize_fx_version) {
        Some(Some(v)) => v,
        Some(None) => {
            notes.push(format!(
                "version '{}' is not numeric; using 0.1.0",
                raw_version.unwrap_or_default()
            ));
            "0.1.0".to_owned()
        }
        None => "0.1.0".to_owned(),
    };

    // Scripts and file globs.
    let mut walk_cache: Option<Vec<String>> = None;
    let shared_raw = fx.values_of(&["shared_script", "shared_scripts"]);
    let server_raw = fx.values_of(&["server_script", "server_scripts"]);
    let client_raw = fx.values_of(&["client_script", "client_scripts"]);
    let (shared_local, shared_imports) = split_imports(shared_raw);
    let (server_local, server_imports) = split_imports(server_raw);
    let (client_local, client_imports) = split_imports(client_raw);
    manifest.scripts.shared = expand_entries(&shared_local, &mut walk_cache, root_dir, &mut notes)?;
    manifest.scripts.server = expand_entries(&server_local, &mut walk_cache, root_dir, &mut notes)?;
    manifest.scripts.client = expand_entries(&client_local, &mut walk_cache, root_dir, &mut notes)?;

    // A file listed as shared and also as server/client keeps its shared role only.
    let shared_set = manifest.scripts.shared.clone();
    manifest.scripts.server.retain(|p| !shared_set.contains(p));
    manifest.scripts.client.retain(|p| !shared_set.contains(p));
    let server_set = manifest.scripts.server.clone();
    let both: Vec<String> = manifest
        .scripts
        .client
        .iter()
        .filter(|p| server_set.contains(p))
        .cloned()
        .collect();
    if !both.is_empty() {
        manifest.scripts.server.retain(|p| !both.contains(p));
        manifest.scripts.client.retain(|p| !both.contains(p));
        for p in both {
            notes.push(format!(
                "'{p}' is both a client and server script; loading it as shared"
            ));
            manifest.scripts.shared.push(p);
        }
    }

    // C# (`*.net.dll`): server assemblies run on .NET once allowed by the server owner; client
    // and shared assemblies run in the sandboxed client C# host gated by `[features]
    // client_csharp_scripts` after full ECMA-335 CLR PE/IL verification.
    let is_dll = |p: &String| p.to_ascii_lowercase().ends_with(".dll");
    for list in [&manifest.scripts.client, &manifest.scripts.shared] {
        for p in list.iter().filter(|p| is_dll(p)) {
            notes.push(format!(
                "'{p}' is a C# client script: runs in the sandboxed client C# host when [features] client_csharp_scripts is enabled (see docs/CSHARP.md)"
            ));
        }
    }
    if manifest.scripts.server.iter().any(is_dll) {
        notes.push(format!(
            "C# server scripts run with the CitizenFX.Core API once the server owner allows '{resource_name}' for C# (see docs/CSHARP.md)"
        ));
    }

    // Runtime: Lua by default, JS when every script is JavaScript.
    let all_scripts: Vec<&String> = manifest
        .scripts
        .shared
        .iter()
        .chain(&manifest.scripts.server)
        .chain(&manifest.scripts.client)
        .collect();
    let js_count = all_scripts
        .iter()
        .filter(|p| {
            let l = p.to_ascii_lowercase();
            l.ends_with(".js") || l.ends_with(".mjs")
        })
        .count();
    let runtime = if js_count > 0 && js_count == all_scripts.len() {
        Some("js")
    } else {
        if js_count > 0 {
            notes.push(format!(
                "{js_count} JavaScript script(s) next to Lua scripts: server JS runs with Node.js once the server owner lists '{resource_name}' in allow_node_resources; client JS runs in the game's built-in JavaScript engine"
            ));
        }
        None
    };

    // Dependencies (FiveM `/server:1234`, `/onesync` constraints describe the FiveM host).
    let mut deps: Vec<String> = Vec::new();
    let push_dep = |name: String, notes: &mut Vec<String>, deps: &mut Vec<String>| {
        if let Some((_, hint)) = UNAVAILABLE_DEPENDENCY_HINTS
            .iter()
            .find(|(n, _)| *n == name)
        {
            notes.push(format!("dependency '{name}': {hint}"));
        }
        let mapped = match alias_for_dependency(&name) {
            Some(target) => {
                notes.push(format!("dependency '{name}' is provided by '{target}'"));
                target.to_owned()
            }
            None => name,
        };
        if mapped != resource_name && !deps.contains(&mapped) {
            deps.push(mapped);
        }
    };
    for dep in fx.values_of(&["dependency", "dependencies"]) {
        let dep = dep.trim().to_owned();
        if dep.is_empty() {
            continue;
        }
        if dep.starts_with('/') {
            notes.push(format!("host constraint '{dep}' ignored"));
            continue;
        }
        push_dep(dep, &mut notes, &mut deps);
    }

    // Static `@dep/path` imports.
    let lua_runtime = runtime.is_none();
    let mut imports_shared: Vec<String> = Vec::new();
    let mut imports_server: Vec<String> = Vec::new();
    let mut imports_client: Vec<String> = Vec::new();
    if lua_runtime {
        // FiveM-style globals first, so converted scripts find `Citizen`, `json`, `vector3`...
        push_dep(COMPAT_RESOURCE.to_owned(), &mut notes, &mut deps);
        for (files, list) in [
            (COMPAT_IMPORTS_SHARED, &mut imports_shared),
            (COMPAT_IMPORTS_SERVER, &mut imports_server),
            (COMPAT_IMPORTS_CLIENT, &mut imports_client),
        ] {
            list.extend(files.iter().map(|f| format!("@{COMPAT_RESOURCE}/{f}")));
        }
    }
    for (list, target) in [
        (&shared_imports, &mut imports_shared),
        (&server_imports, &mut imports_server),
        (&client_imports, &mut imports_client),
    ] {
        for spec in list {
            let mapped = map_import(spec, &mut notes);
            if let Some(dep) = import_dependency(&mapped) {
                push_dep(dep, &mut notes, &mut deps);
            }
            if !target.contains(&mapped) {
                target.push(mapped);
            }
        }
    }
    // ESX-style / QBCore-style resources get the framework objects in their own VM.
    let framework_import = format!("@{FRAMEWORK_BRIDGE_RESOURCE}/shared/framework.lua");
    let uses_framework = deps.iter().any(|d| d == FRAMEWORK_BRIDGE_RESOURCE)
        || scripts_reference_framework(root_dir, &manifest.scripts);
    if lua_runtime && uses_framework && resource_name != FRAMEWORK_BRIDGE_RESOURCE {
        push_dep(FRAMEWORK_BRIDGE_RESOURCE.to_owned(), &mut notes, &mut deps);
        if !imports_shared.contains(&framework_import) {
            let at = imports_shared.len().min(1);
            imports_shared.insert(at, framework_import);
            notes.push(format!(
                "ESX-style / QBCore-style calls are served by {FRAMEWORK_BRIDGE_RESOURCE} (money, jobs, items, callbacks; no menus or MySQL)"
            ));
        }
    }
    // Discord/web logging scripts call PerformHttpRequest. Declaring the capability lets them run
    // once the server owner allows the resource (allow_http_resources / sv_allow_http_resources)
    // and the host (webhook_allowed_hosts); private and loopback addresses stay blocked.
    if lua_runtime && scripts_contain_any(root_dir, &manifest.scripts, &["PerformHttpRequest"]) {
        manifest.capabilities.http = true;
        notes.push(format!(
            "PerformHttpRequest is used: http capability declared; the server owner must still add '{resource_name}' to sv_allow_http_resources (server.cfg) or allow_http_resources (server.toml) and the target host to webhook_allowed_hosts"
        ));
    }
    // MySQL-style calls get the MySQL.* API in the server VM and database access; shipped `.sql`
    // files are embedded so americasm-mysql creates their tables on the first start.
    let mysql_import = format!("@{MYSQL_BRIDGE_RESOURCE}/lib/MySQL.lua");
    let sql_files = if lua_runtime {
        find_sql_files(root_dir, &mut notes)
    } else {
        Vec::new()
    };
    let uses_mysql = deps.iter().any(|d| d == MYSQL_BRIDGE_RESOURCE)
        || !sql_files.is_empty()
        || scripts_reference_mysql(root_dir, &manifest.scripts);
    let mut generated_files = Vec::new();
    if lua_runtime && uses_mysql && resource_name != MYSQL_BRIDGE_RESOURCE {
        push_dep(MYSQL_BRIDGE_RESOURCE.to_owned(), &mut notes, &mut deps);
        imports_shared.retain(|i| i != &mysql_import);
        imports_client.retain(|i| i != &mysql_import);
        if !imports_server.contains(&mysql_import) {
            let at = imports_server
                .iter()
                .position(|i| !i.starts_with(&format!("@{COMPAT_RESOURCE}/")))
                .unwrap_or(imports_server.len());
            imports_server.insert(at, mysql_import);
        }
        manifest.capabilities.db = true;
        notes.push(format!(
            "MySQL-style calls (MySQL.*, exports.oxmysql / mysql-async / ghmattimysql) are served by {MYSQL_BRIDGE_RESOURCE}: MySQL dialect on SQLite, shared res_mysql__* tables, db access enabled"
        ));
        if !sql_files.is_empty() {
            let names: Vec<&str> = sql_files.iter().map(|(rel, _)| rel.as_str()).collect();
            notes.push(format!(
                "{} imported on the first start through {MYSQL_SCHEMA_SCRIPT} (tables are created, never dropped)",
                names.join(", ")
            ));
            generated_files.push((
                MYSQL_SCHEMA_SCRIPT.to_owned(),
                mysql_schema_script(&sql_files),
            ));
            if !manifest
                .scripts
                .server
                .iter()
                .any(|s| s == MYSQL_SCHEMA_SCRIPT)
            {
                manifest
                    .scripts
                    .server
                    .insert(0, MYSQL_SCHEMA_SCRIPT.to_owned());
            }
        }
    }
    let uses_spawnmanager = deps.iter().any(|d| d == "americasm-spawnmanager")
        || scripts_reference_spawnmanager(root_dir, &manifest.scripts);
    if lua_runtime && uses_spawnmanager && resource_name != "americasm-spawnmanager" {
        push_dep("americasm-spawnmanager".to_owned(), &mut notes, &mut deps);
    }
    manifest.imports.shared = imports_shared;
    manifest.imports.server = imports_server;
    manifest.imports.client = imports_client;
    manifest.resource.provides = fx.values_of(&["provide", "provides"]);
    manifest.resource.dependencies = deps
        .into_iter()
        .map(|d| DependencySpec::parse(&d))
        .collect::<Result<Vec<_>, _>>()?;

    // NUI page, loading screen and static files.
    let mut files_raw = fx.values_of(&["file", "files"]);
    if let Some(page) = fx.last_value(&["ui_page"]) {
        // `./html/index.html` and `html\index.html` are common in FiveM manifests.
        let page = page.trim().trim_start_matches("./").replace('\\', "/");
        if page.contains("://") {
            notes.push(format!(
                "ui_page '{page}' is a remote URL; AmericasM only serves NUI pages from the resource folder"
            ));
        } else {
            files_raw.push(page.clone());
            if runtime.is_none() {
                notes.push(format!(
                    "add <script src=\"https://americasm-nui.local/{COMPAT_RESOURCE}/nui/fivem-nui.js\"></script> as the first script in {page} so fetch('https://{resource_name}/...') reaches RegisterNUICallback"
                ));
            }
            manifest.nui.page = Some(page);
        }
    }
    if let Some(ls) = fx.last_value(&["loadscreen"]) {
        let ls = ls.trim().trim_start_matches("./").replace('\\', "/");
        if ls.contains("://") {
            notes.push(format!("loadscreen '{ls}' is a remote URL and was skipped"));
        } else {
            files_raw.push(ls.clone());
            manifest.nui.loadscreen = Some(ls);
        }
    }
    manifest.nui.loadscreen_manual_shutdown = fx
        .last_value(&["loadscreen_manual_shutdown"])
        .is_some_and(|v| v.eq_ignore_ascii_case("yes") || v == "true");
    // Opt-in: other resources may read this resource's KVP (read-only).
    manifest.capabilities.kvp_shared = fx
        .last_value(&["kvp_shared"])
        .is_some_and(|v| v.eq_ignore_ascii_case("yes") || v == "true");
    if let Some(v) = fx.last_value(&["nui_callback_strict_mode"]) {
        let v = v.trim();
        manifest.nui.callback_strict_mode =
            Some(!(v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no") || v == "0"));
    }
    let mut files = expand_entries(&files_raw, &mut walk_cache, root_dir, &mut notes)?;
    let script_set: Vec<String> = manifest
        .scripts
        .shared
        .iter()
        .chain(&manifest.scripts.client)
        .chain(&manifest.scripts.server)
        .map(|s| s.to_ascii_lowercase())
        .collect();
    files.retain(|f| !script_set.contains(&f.to_ascii_lowercase()));
    // FiveM often explicitly lists map archetypes (and other stream files) in `files`, as well as
    // importable Lua modules (`imports.lua`, `imports/**/client.lua`) and data files (`locales/*.json`).
    // Leaving those in NUI exposes scripts over the NUI host and breaks `@dep/file` import checks.
    let (stream_assets, remaining): (Vec<String>, Vec<String>) = files
        .into_iter()
        .partition(|path| is_stream_folder_game_asset(path));
    manifest.stream.assets = stream_assets;
    let ui_page = manifest.nui.page.as_deref();
    let loadscreen = manifest.nui.loadscreen.as_deref();
    (manifest.files.paths, manifest.nui.files) = remaining
        .into_iter()
        .partition(|path| is_non_nui_resource_file(path, ui_page, loadscreen));
    // FiveM server scripts can `require` / `LoadResourceModule` server-only `.lua` modules
    // (e.g. `server/service/*.lua`, `server/module/**/*.lua`) without listing them in `files {}`
    // (which in FiveM ships files to clients). Index them in `[files].paths` so `ResourceBundle`
    // classifies them as `FileKind::ServerResourceFile` (server-only, BLAKE3-verified, never sent to clients).
    if walk_cache.is_none() {
        walk_cache = Some(walk_files(root_dir)?);
    }
    if let Some(all_files) = walk_cache.as_deref() {
        let mut known: std::collections::HashSet<String> = script_set
            .iter()
            .cloned()
            .chain(manifest.files.paths.iter().map(|s| s.to_ascii_lowercase()))
            .chain(manifest.nui.files.iter().map(|s| s.to_ascii_lowercase()))
            .chain(
                manifest
                    .stream
                    .assets
                    .iter()
                    .map(|s| s.to_ascii_lowercase()),
            )
            .collect();
        for path in all_files {
            let lower = path.to_ascii_lowercase();
            if (!lower.ends_with(".lua") && !lower.ends_with(".luau"))
                || !crate::index::is_server_resource_path(path)
                || path.split('/').any(|seg| seg.starts_with('.'))
                || known.contains(&lower)
                || validate_relative_path(path).is_err()
            {
                continue;
            }
            known.insert(lower);
            manifest.files.paths.push(path.clone());
        }
    }
    if !manifest.stream.assets.is_empty() {
        manifest.capabilities.stream = true;
    }
    if manifest.nui.page.is_some() || manifest.nui.loadscreen.is_some() {
        manifest.capabilities.nui = true;
        // A loading screen always shows on the loading layer; `layer` is the page's.
        manifest.nui.layer = NuiLayer::Modal;
        manifest.nui.cursor_allowed = true;
    }

    // FiveM streams everything under `stream/` without listing it in the manifest.
    if fs::symlink_metadata(root_dir.join("stream"))
        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
    {
        manifest.stream.dirs.push("stream".to_owned());
        manifest.capabilities.stream = true;
        notes.push(
            "stream/ is sent to players and registered with the game; RAGE9 formats (.zft, .zdr, .ztd, ...) load, GTA V formats (.yft, .ydr, .ytd, ...) are skipped until converted"
                .to_owned(),
        );
    }

    // `data_file` lines: vehicles.meta names become known to scripts and spawn commands; other
    // types are listed in the server log (RAGE9 has no loader for them yet).
    let mut data_entries: Vec<(String, String, Vec<MetaVehicle>)> = Vec::new();
    let mut meta_vehicles = 0usize;
    for d in fx.all(&["data_file"]) {
        let vals: Vec<String> = d.values().cloned().collect();
        let [kind, pattern, ..] = vals.as_slice() else {
            notes.push(format!(
                "line {}: data_file needs a type and a file",
                d.line
            ));
            continue;
        };
        let kind = kind.trim().to_ascii_uppercase();
        let paths = expand_entries(
            std::slice::from_ref(pattern),
            &mut walk_cache,
            root_dir,
            &mut notes,
        )?;
        if paths.is_empty() {
            notes.push(format!(
                "line {}: data_file {kind} '{pattern}' matches no file",
                d.line
            ));
        }
        for path in paths {
            let mut vehicles = Vec::new();
            let read_confined_meta = || -> Option<String> {
                let (_, full) = resolve_confined_path(root_dir, &path).ok()?;
                let meta = fs::symlink_metadata(&full).ok()?;
                if !meta.is_file()
                    || meta.file_type().is_symlink()
                    || meta.len() > MAX_META_FILE_BYTES
                {
                    return None;
                }
                fs::read_to_string(&full).ok()
            };
            if kind == "VEHICLE_METADATA_FILE" {
                if let Some(text) = read_confined_meta() {
                    vehicles = parse_vehicles_meta(&text);
                    vehicles.truncate(MAX_META_VEHICLES.saturating_sub(meta_vehicles));
                    meta_vehicles += vehicles.len();
                }
                let names: Vec<&str> = vehicles.iter().map(|v| v.model.as_str()).collect();
                notes.push(format!(
                    "data_file {kind} {path}: {} vehicle name(s) known to scripts and /veh ({}); custom models also need RAGE9-format files in stream/",
                    vehicles.len(),
                    if names.is_empty() { "none found".to_owned() } else { names.join(", ") }
                ));
            } else {
                let text = read_confined_meta().unwrap_or_default();
                let reason = format!(
                    "{} is not loaded yet (this RAGE9 build has no loader or native for it)",
                    data_file_hint(&kind)
                );
                match parse_data_file_summary(&kind, &text) {
                    Some(sum) if sum.names.is_empty() => notes.push(format!(
                        "data_file {kind} {path}: 0 {} entries parsed (file missing, over {MAX_META_FILE_BYTES} bytes or not the expected XML); applied: no, {reason}",
                        sum.entry_kind
                    )),
                    Some(sum) => notes.push(format!(
                        "data_file {kind} {path}: {} {} entries parsed ({}); applied: no, {reason}",
                        sum.names.len(),
                        sum.entry_kind,
                        sum.names.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
                    )),
                    None => notes.push(format!("data_file {kind} {path}: {reason}")),
                }
            }
            data_entries.push((kind.clone(), path, vehicles));
        }
    }
    // Keep every `data_file` line in `[stream].data_files`, and make sure its file is delivered:
    // streamed archetypes / models stay on the stream plan, anything else (a `.meta`, `.dat`,
    // `.rel`, even under `stream/`) becomes a plain resource file instead of a mount attempt.
    let mut declared: std::collections::HashSet<String> = manifest
        .scripts
        .shared
        .iter()
        .chain(&manifest.scripts.server)
        .chain(&manifest.scripts.client)
        .chain(&manifest.nui.files)
        .chain(&manifest.files.paths)
        .chain(&manifest.stream.assets)
        .map(|p| p.to_ascii_lowercase())
        .collect();
    for (kind, path, _) in &data_entries {
        let entry = crate::manifest::DataFileEntry {
            kind: kind.clone(),
            path: path.clone(),
        };
        if !manifest.stream.data_files.contains(&entry) {
            manifest.stream.data_files.push(entry);
        }
        if !is_stream_folder_game_asset(path) && declared.insert(path.to_ascii_lowercase()) {
            manifest.files.paths.push(path.clone());
        }
    }
    if let Some(flag) = fx.last_value(&["this_is_a_map"]) {
        let flag = flag.trim();
        manifest.stream.is_map =
            flag.eq_ignore_ascii_case("yes") || flag.eq_ignore_ascii_case("true") || flag == "1";
    }
    if lua_runtime && !data_entries.is_empty() {
        generated_files.push((
            DATA_FILES_SCRIPT.to_owned(),
            data_files_script(&data_entries),
        ));
        if !manifest
            .scripts
            .shared
            .iter()
            .any(|s| s == DATA_FILES_SCRIPT)
        {
            manifest
                .scripts
                .shared
                .insert(0, DATA_FILES_SCRIPT.to_owned());
        }
    }

    // Exports declared in the manifest (documentation only: `exports('name', fn)` registers them).
    let export_doc = |name: String| ExportSignatureDoc {
        name,
        params: Vec::new(),
        returns: "any".to_owned(),
        description: String::new(),
    };
    for name in fx.values_of(&["export", "exports", "client_export", "client_exports"]) {
        if !manifest.exports.client.iter().any(|e| e.name == name) {
            manifest.exports.client.push(export_doc(name));
        }
    }
    for name in fx.values_of(&["server_export", "server_exports"]) {
        if !manifest.exports.server.iter().any(|e| e.name == name) {
            manifest.exports.server.push(export_doc(name));
        }
    }

    // Everything else is either FiveM host metadata or a feature with no AmericasM equivalent.
    const KNOWN: &[&str] = &[
        "fx_version",
        "game",
        "games",
        "author",
        "description",
        "version",
        "name",
        "repository",
        "contact",
        "lua54",
        "use_fxv2_oal",
        "use_experimental_fxv2_oal",
        "resource_manifest_version",
        "shared_script",
        "shared_scripts",
        "server_script",
        "server_scripts",
        "client_script",
        "client_scripts",
        "file",
        "files",
        "ui_page",
        "loadscreen",
        "loadscreen_manual_shutdown",
        "kvp_shared",
        "loadscreen_cursor",
        "nui_callback_strict_mode",
        "data_file",
        "this_is_a_map",
        "dependency",
        "dependencies",
        "export",
        "exports",
        "client_export",
        "client_exports",
        "server_export",
        "server_exports",
        "escrow_ignore",
        "node_version",
    ];
    for d in &fx.directives {
        match d.name.as_str() {
            n if KNOWN.contains(&n) => {}
            "provide" | "provides" => notes.push(format!(
                "line {}: 'provide' supplies a dependency alias",
                d.line
            )),
            "replace_level_meta" | "before_level_meta" | "after_level_meta" => notes.push(format!(
                "line {}: '{}' (game data/map streaming) has no AmericasM equivalent and was skipped",
                d.line, d.name
            )),
            other => notes.push(format!("line {}: unknown directive '{other}' ignored", d.line)),
        }
    }

    manifest.validate()?;
    Ok(FxConversion {
        manifest,
        runtime,
        source_file,
        notes,
        generated_files,
    })
}

fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn toml_array(items: &[String]) -> String {
    if items.is_empty() {
        return "[]".to_owned();
    }
    let mut out = String::from("[\n");
    for item in items {
        out.push_str("    ");
        out.push_str(&toml_string(item));
        out.push_str(",\n");
    }
    out.push(']');
    out
}

fn toml_exports(items: &[ExportSignatureDoc]) -> String {
    if items.is_empty() {
        return "[]".to_owned();
    }
    let mut out = String::from("[\n");
    for e in items {
        out.push_str("    { name = ");
        out.push_str(&toml_string(&e.name));
        out.push_str(", params = ");
        let params: Vec<String> = e.params.iter().map(|p| toml_string(p)).collect();
        out.push('[');
        out.push_str(&params.join(", "));
        out.push(']');
        out.push_str(", returns = ");
        out.push_str(&toml_string(&e.returns));
        if !e.description.is_empty() {
            out.push_str(", description = ");
            out.push_str(&toml_string(&e.description));
        }
        out.push_str(" },\n");
    }
    out.push(']');
    out
}

/// Renders a manifest as `resource.toml` text that [`crate::parse_resource_toml`] reads back
/// to an equal manifest. `header` lines are written as leading `#` comments.
pub fn render_resource_toml(
    manifest: &ResourceManifest,
    runtime: Option<&str>,
    header: &[String],
) -> String {
    let mut out = String::new();
    for line in header {
        out.push_str("# ");
        out.push_str(&line.replace(['\r', '\n'], " "));
        out.push('\n');
    }
    if !header.is_empty() {
        out.push('\n');
    }
    let r = &manifest.resource;
    out.push_str("[resource]\n");
    out.push_str(&format!("api_version = {}\n", r.api_version));
    out.push_str(&format!("name = {}\n", toml_string(&r.name)));
    out.push_str(&format!("version = {}\n", toml_string(&r.version)));
    out.push_str(&format!("author = {}\n", toml_string(&r.author)));
    out.push_str(&format!("description = {}\n", toml_string(&r.description)));
    if let Some(rt) = runtime {
        out.push_str(&format!("runtime = {}\n", toml_string(rt)));
    }
    let deps: Vec<String> = r.dependencies.iter().map(|d| d.to_string()).collect();
    out.push_str(&format!("dependencies = {}\n", toml_array(&deps)));
    if !r.provides.is_empty() {
        out.push_str(&format!("provides = {}\n", toml_array(&r.provides)));
    }

    let c = &manifest.capabilities;
    out.push_str("\n[capabilities]\n");
    for (key, on) in [
        ("nui", c.nui),
        ("db", c.db),
        ("http", c.http),
        ("stream", c.stream),
        ("entity_spawn", c.entity_spawn),
        ("routing_buckets", c.routing_buckets),
        ("ace_mutate", c.ace_mutate),
        ("audio", c.audio),
        ("ped_damage", c.ped_damage),
        ("kvp_shared", c.kvp_shared),
    ] {
        out.push_str(&format!("{key} = {on}\n"));
    }

    let im = &manifest.imports;
    if !im.is_empty() {
        out.push_str("\n[imports]\n");
        out.push_str(&format!("shared = {}\n", toml_array(&im.shared)));
        out.push_str(&format!("server = {}\n", toml_array(&im.server)));
        out.push_str(&format!("client = {}\n", toml_array(&im.client)));
    }

    let s = &manifest.scripts;
    out.push_str("\n[scripts]\n");
    out.push_str(&format!("shared = {}\n", toml_array(&s.shared)));
    out.push_str(&format!("server = {}\n", toml_array(&s.server)));
    out.push_str(&format!("client = {}\n", toml_array(&s.client)));

    let n = &manifest.nui;
    if n.page.is_some()
        || n.loadscreen.is_some()
        || !n.files.is_empty()
        || n.callback_strict_mode.is_some()
    {
        out.push_str("\n[nui]\n");
        if let Some(page) = &n.page {
            out.push_str(&format!("page = {}\n", toml_string(page)));
        }
        if let Some(ls) = &n.loadscreen {
            out.push_str(&format!("loadscreen = {}\n", toml_string(ls)));
            out.push_str(&format!(
                "loadscreen_manual_shutdown = {}\n",
                n.loadscreen_manual_shutdown
            ));
        }
        out.push_str(&format!("layer = {}\n", toml_string(n.layer.as_str())));
        out.push_str(&format!("cursor_allowed = {}\n", n.cursor_allowed));
        if let Some(strict) = n.callback_strict_mode {
            out.push_str(&format!("callback_strict_mode = {strict}\n"));
        }
        if n.lazy {
            out.push_str("lazy = true\n");
        }
        out.push_str(&format!("files = {}\n", toml_array(&n.files)));
    }

    if !manifest.files.paths.is_empty() {
        out.push_str("\n[files]\n");
        out.push_str(&format!("paths = {}\n", toml_array(&manifest.files.paths)));
    }

    let st = &manifest.stream;
    if !st.assets.is_empty() || !st.dirs.is_empty() || st.is_map || !st.data_files.is_empty() {
        out.push_str("\n[stream]\n");
        out.push_str(&format!("dirs = {}\n", toml_array(&st.dirs)));
        out.push_str(&format!("assets = {}\n", toml_array(&st.assets)));
        if st.is_map {
            out.push_str("is_map = true\n");
        }
        if !st.data_files.is_empty() {
            out.push_str("data_files = [\n");
            for d in &st.data_files {
                out.push_str(&format!(
                    "    {{ kind = {}, path = {} }},\n",
                    toml_string(&d.kind),
                    toml_string(&d.path)
                ));
            }
            out.push_str("]\n");
        }
    }

    let ex = &manifest.exports;
    if !ex.server.is_empty() || !ex.client.is_empty() {
        out.push_str("\n[exports]\n");
        out.push_str(&format!("server = {}\n", toml_exports(&ex.server)));
        out.push_str(&format!("client = {}\n", toml_exports(&ex.client)));
    }
    out
}

/// Header written at the top of generated manifests.
pub fn generated_header(conv: &FxConversion) -> Vec<String> {
    let mut header = vec![
        format!(
            "Generated by AmericasM from {}. Edit freely: AmericasM reads this file, not {}.",
            conv.source_file, conv.source_file
        ),
        "Delete this file to regenerate it from the FiveM manifest.".to_owned(),
    ];
    for note in &conv.notes {
        header.push(format!("note: {note}"));
    }
    header
}

/// Converts the FiveM manifest in `root_dir` and writes `resource.toml` next to it.
/// Never overwrites an existing `resource.toml`.
pub fn import_fxmanifest_dir(
    root_dir: &Path,
    resource_name: &str,
) -> Result<FxConversion, ResourceError> {
    let target = root_dir.join("resource.toml");
    if target.exists() {
        return Err(ResourceError::InvalidManifest(format!(
            "'{}' already exists; delete it to regenerate from the FiveM manifest",
            target.display()
        )));
    }
    let conv = convert_fxmanifest_dir(root_dir, resource_name)?;
    warn_missing_files(resource_name, &conv);
    for (rel, contents) in &conv.generated_files {
        let path = root_dir.join(rel);
        // `fs::write` follows symlinks: never let a planted link redirect the write elsewhere.
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(ResourceError::UnsafePath(rel.clone()));
        }
        fs::write(&path, contents).map_err(|source| ResourceError::Io {
            path: path.display().to_string(),
            source,
        })?;
    }
    fs::write(&target, stamped_generated_toml(&conv)).map_err(|source| ResourceError::Io {
        path: target.display().to_string(),
        source,
    })?;
    Ok(conv)
}

/// Header line that records the BLAKE3 of the rest of a generated `resource.toml`. While the
/// file still matches it, nobody edited the file, so it can follow `fxmanifest.lua` changes.
const GENERATED_HASH_PREFIX: &str = "# generated-hash: ";

fn stamped_generated_toml(conv: &FxConversion) -> String {
    let body = render_resource_toml(&conv.manifest, conv.runtime, &generated_header(conv));
    let hash = blake3::hash(body.as_bytes()).to_hex();
    format!("{body}{GENERATED_HASH_PREFIX}{hash}\n")
}

/// The body of an unedited generated `resource.toml` (its last line, the hash line, still
/// matches the rest), else `None`.
fn unedited_generated_body(text: &str) -> Option<&str> {
    let at = text.rfind(GENERATED_HASH_PREFIX)?;
    let (body, line) = text.split_at(at);
    let hash = line.strip_prefix(GENERATED_HASH_PREFIX)?.trim();
    (blake3::hash(body.as_bytes()).to_hex().as_str() == hash).then_some(body)
}

/// Regenerates a `resource.toml` that AmericasM generated from `fxmanifest.lua` and nobody edited
/// since, so edits to the FiveM manifest and new or renamed files (hashed web build output) are
/// picked up on refresh. An edited or hand-written `resource.toml` is never touched. Returns
/// whether the file was rewritten.
pub fn refresh_generated_toml(root_dir: &Path, resource_name: &str) -> Result<bool, ResourceError> {
    let target = root_dir.join("resource.toml");
    let Ok(current) = fs::read_to_string(&target) else {
        return Ok(false);
    };
    let Some(old_body) = unedited_generated_body(&current) else {
        return Ok(false);
    };
    let conv = convert_fxmanifest_dir(root_dir, resource_name)?;
    warn_missing_files(resource_name, &conv);
    let fresh = stamped_generated_toml(&conv);
    if unedited_generated_body(&fresh) == Some(old_body) {
        return Ok(false);
    }
    for (rel, contents) in &conv.generated_files {
        let path = root_dir.join(rel);
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(ResourceError::UnsafePath(rel.clone()));
        }
        fs::write(&path, contents).map_err(|source| ResourceError::Io {
            path: path.display().to_string(),
            source,
        })?;
    }
    if fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(ResourceError::UnsafePath("resource.toml".to_owned()));
    }
    fs::write(&target, fresh).map_err(|source| ResourceError::Io {
        path: target.display().to_string(),
        source,
    })?;
    Ok(true)
}

/// Returns `true` if `dir` holds a FiveM-style manifest.
pub fn has_fxmanifest(dir: &Path) -> bool {
    FX_MANIFEST_FILE_NAMES.iter().any(|name| {
        fs::symlink_metadata(dir.join(name))
            .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_file_that_is_missing_is_noted_and_the_rest_loads() {
        let dir = std::env::temp_dir().join(format!("am-fx-missing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Client.lua"), "print(1)").unwrap();
        fs::write(dir.join("server.lua"), "print(1)").unwrap();
        fs::write(
            dir.join("fxmanifest.lua"),
            "fx_version 'cerulean'\ngame 'gta5'\nserver_scripts {'server.lua', 'gone.lua'}\nclient_script 'client.lua'\nfile 'gone.png'\n",
        )
        .unwrap();
        let conv = convert_fxmanifest_dir(&dir, "fx-missing").unwrap();
        assert_eq!(conv.manifest.scripts.server, ["server.lua"]);
        // The name as it is on disk; Windows finds the file under both.
        assert!(conv.manifest.scripts.client[0].eq_ignore_ascii_case("client.lua"));
        assert!(dir.join(&conv.manifest.scripts.client[0]).is_file());
        for gone in ["gone.lua", "gone.png"] {
            assert!(
                conv.notes
                    .iter()
                    .any(|n| n.starts_with(MISSING_FILE_NOTE) && n.contains(gone))
            );
        }
        // A file that is added later is picked up from the same manifest.
        import_fxmanifest_dir(&dir, "fx-missing").unwrap();
        fs::write(dir.join("gone.lua"), "print(2)").unwrap();
        assert!(refresh_generated_toml(&dir, "fx-missing").unwrap());
        assert!(
            fs::read_to_string(dir.join("resource.toml"))
                .unwrap()
                .contains("gone.lua")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parses_common_directive_shapes() {
        let src = r#"
-- header comment
fx_version 'cerulean'
game "gta5"
lua54 'yes'
--[[ block
comment ]]
author 'Someone'
description [[Multi
line]]
version '1.2'
shared_scripts { '@ox_lib/init.lua', 'config.lua', }
client_script 'client/main.lua'
server_scripts {
    'server/*.lua';
}
ui_page('html/index.html')
data_file 'DLC_ITEM_PACK' 'stream/items.meta'
dependencies { '/server:5848', 'oxmysql' }
"#;
        let m = parse_fxmanifest(src).unwrap();
        let names: Vec<&str> = m.directives.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "fx_version",
                "game",
                "lua54",
                "author",
                "description",
                "version",
                "shared_scripts",
                "client_script",
                "server_scripts",
                "ui_page",
                "data_file",
                "dependencies"
            ]
        );
        assert_eq!(m.last_value(&["description"]).unwrap(), "Multi\nline");
        assert_eq!(
            m.values_of(&["shared_scripts"]),
            ["@ox_lib/init.lua", "config.lua"]
        );
        let data_file = m.all(&["data_file"])[0];
        assert_eq!(data_file.calls.len(), 2);
    }

    #[test]
    fn nui_callback_strict_mode_is_read_and_written_back() {
        let dir = std::env::temp_dir().join(format!("am_fx_nuistrict_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (value, expect) in [("'false'", Some(false)), ("'true'", Some(true))] {
            let src =
                format!("fx_version 'cerulean'\ngame 'gta5'\nnui_callback_strict_mode {value}\n");
            let fx = parse_fxmanifest(&src).unwrap();
            let conv = convert_fxmanifest(&fx, "provider", &dir, "fxmanifest.lua".into()).unwrap();
            assert_eq!(conv.manifest.nui.callback_strict_mode, expect);
            assert!(
                !conv
                    .notes
                    .iter()
                    .any(|n| n.contains("nui_callback_strict_mode")),
                "the directive is known: {:?}",
                conv.notes
            );
            let text = render_resource_toml(&conv.manifest, conv.runtime, &[]);
            let back = crate::parse_resource_toml(&text).unwrap();
            assert_eq!(back.nui.callback_strict_mode, expect);
        }
        // Unset: strict mode stays on (the default).
        let fx = parse_fxmanifest("fx_version 'cerulean'\ngame 'gta5'\n").unwrap();
        let conv = convert_fxmanifest(&fx, "consumer", &dir, "fxmanifest.lua".into()).unwrap();
        assert_eq!(conv.manifest.nui.callback_strict_mode, None);
        assert!(conv.manifest.nui.strict_callbacks());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_invalid_syntax_and_sandbox_escapes() {
        assert!(parse_fxmanifest("client_script").is_err());
        assert!(parse_fxmanifest("files { 'a.html'").is_err());
        assert!(parse_fxmanifest("description 'unterminated").is_err());
        // Forbidden OS / I/O / loader globals are rejected by the sandbox.
        let io_err =
            parse_fxmanifest("fx_version 'cerulean'\nio.open('/etc/passwd')\n").unwrap_err();
        assert!(io_err.to_string().contains("not permitted"), "{io_err}");
        let os_err = parse_fxmanifest("os.execute('whoami')\n").unwrap_err();
        assert!(os_err.to_string().contains("not permitted"), "{os_err}");
        let req_err = parse_fxmanifest("require('os')\n").unwrap_err();
        assert!(req_err.to_string().contains("not permitted"), "{req_err}");
        // Infinite loops hit the instruction cap cleanly.
        let loop_err = parse_fxmanifest("while true do end\n").unwrap_err();
        assert!(
            loop_err.to_string().contains("instruction limit"),
            "{loop_err}"
        );
    }

    #[test]
    fn evaluates_dynamic_fxmanifest_loops_variables_and_directives() {
        let src = r#"
            fx_version 'cerulean'
            game 'gta5'
            lua54 'yes'
            use_experimental_fxv2_oal 'yes'
            provide 'es_extended'
            dependency '/onesync'

            local modules = { 'hud', 'garage', 'shop' }
            local file_list = { 'ui/index.html' }
            for i, m in ipairs(modules) do
                table.insert(file_list, 'locales/' .. m .. '.json')
                client_script('client/' .. m .. '.lua')
            end
            for i = 1, 2 do
                table.insert(file_list, string.format('ui/page_%d.js', i))
            end
            files(file_list)

            local ignore = { 'config.lua' }
            if true then
                escrow_ignore(ignore)
            end
        "#;
        let fx = parse_fxmanifest(src).unwrap();
        assert_eq!(fx.last_value(&["fx_version"]).as_deref(), Some("cerulean"));
        assert_eq!(
            fx.last_value(&["use_experimental_fxv2_oal"]).as_deref(),
            Some("yes")
        );
        assert_eq!(fx.values_of(&["provide"]), vec!["es_extended"]);
        assert_eq!(fx.values_of(&["dependency"]), vec!["/onesync"]);
        assert_eq!(
            fx.values_of(&["client_script"]),
            vec!["client/hud.lua", "client/garage.lua", "client/shop.lua"]
        );
        assert_eq!(
            fx.values_of(&["files"]),
            vec![
                "ui/index.html",
                "locales/hud.json",
                "locales/garage.json",
                "locales/shop.json",
                "ui/page_1.js",
                "ui/page_2.js",
            ]
        );
        assert_eq!(fx.values_of(&["escrow_ignore"]), vec!["config.lua"]);
    }

    #[test]
    fn version_normalisation() {
        assert_eq!(normalize_fx_version("1.0").unwrap(), "1.0.0");
        assert_eq!(normalize_fx_version("v2.3.4").unwrap(), "2.3.4");
        assert_eq!(normalize_fx_version("1.0.0-beta").unwrap(), "1.0.0");
        assert_eq!(normalize_fx_version("3").unwrap(), "3.0.0");
        assert!(normalize_fx_version("latest").is_none());
        assert!(normalize_fx_version("1.2.3.4").is_none());
    }

    #[test]
    fn glob_semantics() {
        assert!(glob_matches("client/*.lua", "client/main.lua"));
        assert!(!glob_matches("client/*.lua", "client/sub/main.lua"));
        assert!(glob_matches("html/**/*", "html/a/b/c.png"));
        assert!(glob_matches("html/**/*", "html/index.html"));
        assert!(glob_matches("**/*.lua", "main.lua"));
        assert!(glob_matches("ui/?.js", "ui/a.js"));
        assert!(!glob_matches("ui/?.js", "ui/ab.js"));
        assert!(glob_matches("HTML/*.CSS", "html/style.css"));
    }

    #[test]
    fn sql_walk_stops_entirely_once_the_file_cap_is_hit() {
        let dir = std::env::temp_dir().join(format!("am_fx_sqlcap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/x.sql"), "select 1;").unwrap();
        for i in 0..=MAX_GLOB_WALK_FILES + 5 {
            fs::write(dir.join(format!("f{i}.txt")), "").unwrap();
        }
        let mut notes = Vec::new();
        assert!(find_sql_files(&dir, &mut notes).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_with_many_double_stars_is_not_exponential() {
        let pattern = format!("{}x", "**/a/".repeat(24));
        let path = "a/".repeat(60) + "y";
        let t = std::time::Instant::now();
        assert!(!glob_matches(&pattern, &path));
        assert!(t.elapsed() < std::time::Duration::from_secs(2));
        assert!(glob_matches("**/a/**/b", "x/a/y/b"));
    }

    #[test]
    fn import_refuses_to_write_through_symlinked_generated_file() {
        let dir = std::env::temp_dir().join(format!("am_fx_symlink_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim.txt");
        fs::write(&victim, "keep").unwrap();
        fs::write(
            dir.join("fxmanifest.lua"),
            "fx_version 'cerulean'\ndata_file 'VEHICLE_METADATA_FILE' 'v.meta'\n",
        )
        .unwrap();
        fs::write(dir.join("v.meta"), "<modelName>abc</modelName>").unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&victim, dir.join(DATA_FILES_SCRIPT)).is_ok();
        #[cfg(windows)]
        let linked =
            std::os::windows::fs::symlink_file(&victim, dir.join(DATA_FILES_SCRIPT)).is_ok();
        if linked {
            let _ = import_fxmanifest_dir(&dir, "symres");
            assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
