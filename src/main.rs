use std::io::{Error, Result};
use std::path::PathBuf;

fn main() -> Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if matches!(args.len(), 4 | 6)
        && matches!(args[0].to_str(), Some("repack-pools" | "repack-scene"))
    {
        use americasm_assetconv::texture::{MAX_REPACK_BYTES, repack_pools, repack_scene};
        let repack = if args[0].as_os_str() == "repack-scene" {
            repack_scene
        } else {
            repack_pools
        };
        let name = args[1]
            .to_str()
            .ok_or_else(|| Error::other("invalid pool name"))?;
        let limit = match &args[4..] {
            [] => MAX_REPACK_BYTES,
            [flag, n] if flag.as_os_str() == "--max-bytes" => n
                .to_str()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| Error::other("invalid size limit"))?,
            _ => return Err(Error::other("unknown repack option")),
        };
        let output = (args[3].as_os_str() != "--check").then_some(args[3].as_path());
        let report =
            repack(name, &args[2], output, limit).map_err(|e| Error::other(e.to_string()))?;
        println!("{report}");
        return Ok(());
    }
    if (3..=4).contains(&args.len()) && args[0].as_os_str() == "bounds" {
        use americasm_assetconv::collision::{pack_bounds, pack_grouped_bounds};
        let pack = match args.get(3) {
            None => pack_bounds,
            Some(flag) if flag.as_os_str() == "--group" => pack_grouped_bounds,
            Some(_) => return Err(Error::other("unknown bounds option")),
        };
        let report = pack(&args[1], &args[2]).map_err(|e| Error::other(e.to_string()))?;
        println!("{report}");
        return Ok(());
    }
    if (4..=11).contains(&args.len()) && args[0].as_os_str() == "pack" {
        use americasm_assetconv::building::{PackOptions, UvPolicy, pack_scene};
        let mut policy = UvPolicy::Strict;
        let mut stream = false;
        let mut merge = false;
        let mut distant_textures = false;
        let mut shared = None;
        let mut lights = None;
        let mut flags = args[4..].iter();
        while let Some(flag) = flags.next() {
            match flag.to_str() {
                Some("--repair-uv") if policy == UvPolicy::Strict => policy = UvPolicy::Repair,
                Some("--stream-materials") if !stream => stream = true,
                Some("--shared-materials") if shared.is_none() => {
                    shared = Some(
                        flags
                            .next()
                            .ok_or_else(|| Error::other("expected material catalog"))?,
                    );
                }
                Some("--lights") if lights.is_none() => {
                    lights = Some(
                        flags
                            .next()
                            .ok_or_else(|| Error::other("expected light manifest"))?
                            .as_path(),
                    );
                }
                Some("--merge-static") if !merge => merge = true,
                Some("--distant-textures") if !distant_textures => distant_textures = true,
                _ => return Err(Error::other("unknown or duplicate pack option")),
            }
        }
        let name = args[1]
            .to_str()
            .ok_or_else(|| Error::other("invalid pack name"))?;
        let options = PackOptions {
            uv_policy: policy,
            stream_materials: stream,
            merge_static: merge,
            distant_textures,
        };
        let report = pack_scene(
            name,
            &args[2],
            &args[3],
            options,
            shared.map(PathBuf::as_path),
            lights,
        )
        .map_err(|e| Error::other(e.to_string()))?;
        println!("{report}");
        return Ok(());
    }
    if args.len() >= 5 && args[0].as_os_str() == "building" {
        let name = args[1]
            .to_str()
            .ok_or_else(|| Error::other("invalid asset name"))?;
        let report = americasm_assetconv::building::convert_with_parents(
            name,
            &args[2],
            &args[3],
            &args[4],
            &args[5..],
        )
        .map_err(|e| Error::other(e.to_string()))?;
        println!("{report}");
        return Ok(());
    }
    if matches!(args.len(), 5 | 6) && args[0].as_os_str() == "bundle" {
        let name = args[1]
            .to_str()
            .ok_or_else(|| Error::other("invalid asset name"))?;
        let report = americasm_assetconv::building::bundle(
            name,
            &args[2],
            &args[3],
            &args[4],
            args.get(5).map(PathBuf::as_path),
        )
        .map_err(|e| Error::other(e.to_string()))?;
        println!("{report}");
        return Ok(());
    }
    if args.len() == 4 && args[0].as_os_str() == "replace" {
        let name = args[1]
            .to_str()
            .ok_or_else(|| Error::other("invalid resource name"))?;
        let report = americasm_assetconv::building::replace(name, &args[2], &args[3])
            .map_err(|e| Error::other(e.to_string()))?;
        println!("{report}");
        return Ok(());
    }
    if args.len() < 3 || args[0].as_os_str() != "inventory" {
        return Err(Error::other(
            "usage: americasm-assetconv repack-scene NAME SCENE.tsv NEW_DIRECTORY|--check [--max-bytes N]\n       americasm-assetconv repack-pools NAME SELECTION.tsv NEW_DIRECTORY|--check [--max-bytes N]\n       americasm-assetconv bounds MANIFEST.tsv NEW_DIRECTORY [--group]\n       americasm-assetconv pack NAME MANIFEST.tsv NEW_DIRECTORY [--repair-uv] [--stream-materials | --shared-materials KEYS.tsv] [--merge-static] [--distant-textures] [--lights LIGHTS.tsv]\n       americasm-assetconv inventory INPUT OUTPUT [NAME_LIST ...]\n       americasm-assetconv building NAME INPUT.ydr INPUT.ytd NEW_DIRECTORY [PARENT.ytd ...]\n       americasm-assetconv bundle NAME INPUT.ydr INPUT.ytd NEW_RESOURCE_DIRECTORY [COLLISION.ybn]\n       americasm-assetconv replace NAME MANIFEST.tsv NEW_RESOURCE_DIRECTORY",
        ));
    }
    americasm_assetconv::inventory::inventory(&args[1], &args[2], &args[3..])
}
