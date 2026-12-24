//! `fivem import` and `fivem migrate` as the command line tool runs them.

use americasm_fivem::{command, parse_resource_toml};
use std::fs;
use std::path::{Path, PathBuf};

const EXAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/example");

fn args(list: &[&str]) -> Vec<PathBuf> {
    list.iter().map(PathBuf::from).collect()
}

fn fresh(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fivem-command-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn resource(root: &Path, name: &str, script: &str) -> PathBuf {
    let dir = root.join("[local]").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("fxmanifest.lua"),
        "fx_version 'cerulean'\ngame 'gta5'\nclient_script 'client.lua'\n",
    )
    .unwrap();
    fs::write(dir.join("client.lua"), script).unwrap();
    dir
}

#[test]
fn a_dry_run_shows_the_manifest_and_writes_nothing() {
    let out = command(&args(&["import", EXAMPLE, "--dry-run"])).unwrap();
    assert!(out.contains("ui_page") || out.contains("[nui]"), "{out}");
    assert!(out.ends_with("1 converted, 0 failed, 1 total"), "{out}");
    assert!(!Path::new(EXAMPLE).join("resource.toml").exists());
}

#[test]
fn import_finds_resources_in_categories_and_keeps_existing_manifests() {
    let root = fresh("import");
    let shop = resource(&root, "shop", "print('hi')\n");
    let path = root.to_str().unwrap();
    let out = command(&args(&["import", path])).unwrap();
    assert!(out.ends_with("1 converted, 0 failed, 1 total"), "{out}");
    let text = fs::read_to_string(shop.join("resource.toml")).unwrap();
    let manifest = parse_resource_toml(&text).unwrap();
    assert_eq!(manifest.resource.name, "shop");
    assert_eq!(manifest.scripts.client, ["client.lua"]);

    let mine = "# written by hand\n";
    fs::write(shop.join("resource.toml"), mine).unwrap();
    let out = command(&args(&["import", path, "--force"])).unwrap();
    assert!(out.starts_with("SKIPPED"), "{out}");
    assert_eq!(
        fs::read_to_string(shop.join("resource.toml")).unwrap(),
        mine
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn migrate_renames_calls_only_when_asked_to_write() {
    let root = fresh("migrate");
    let script = "Citizen.Wait(5) -- Citizen.Wait(5)\nlocal s = 'Citizen.Wait('\n";
    let shop = resource(&root, "shop", script);
    let client = shop.join("client.lua");
    let path = root.to_str().unwrap();

    let out = command(&args(&["migrate", path, "--dry-run"])).unwrap();
    assert!(out.contains("1 Lua call(s) renamed"), "{out}");
    assert_eq!(fs::read_to_string(&client).unwrap(), script);
    assert!(!shop.join("resource.toml").exists());

    command(&args(&["migrate", path])).unwrap();
    assert_eq!(
        fs::read_to_string(&client).unwrap(),
        "Wait(5) -- Citizen.Wait(5)\nlocal s = 'Citizen.Wait('\n"
    );
    assert!(shop.join("resource.toml").exists());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn unknown_verbs_and_options_are_refused() {
    assert!(command(&args(&["import"])).is_err());
    assert!(command(&args(&["export", EXAMPLE])).is_err());
    assert!(command(&args(&["import", EXAMPLE, "--keep-lua"])).is_err());
    assert!(command(&args(&["import", EXAMPLE, "--dryrun"])).is_err());
}
