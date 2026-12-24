//! Resource folders that `bundle` and `replace` write: their name, `resource.toml`, and the
//! entries read back to check the folder holds exactly what was written.
use super::Result;
use std::{collections::BTreeSet, fs, path::Path};

/// Windows device names cannot be folder names, so the server refuses them as resource names.
pub(crate) fn reserved(name: &str) -> bool {
    matches!(name, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|p| {
            name.strip_prefix(p)
                .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit() && n != "0")
        })
}

/// `resource.toml` in the subset of the format that `americasm-resources` reads back:
/// `comment` lines, then a stream resource listing `assets`.
pub(super) fn resource_toml(
    name: &str,
    comment: &str,
    description: &str,
    assets: &[String],
) -> String {
    let list: Vec<String> = assets.iter().map(|a| format!("\"{a}\"")).collect();
    format!(
        "{comment}\
         \n\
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
         [stream]\n\
         dirs = []\n\
         assets = [{}]\n",
        list.join(", ")
    )
}

fn unquote(value: &str) -> Result<String> {
    let inner = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .filter(|v| !v.contains(['"', '\\']))
        .ok_or_else(|| format!("expected a plain string, got {value}"))?;
    Ok(inner.to_owned())
}

/// Read back the fields a resource folder relies on: `(name, stream assets)`.
pub(super) fn read_manifest(text: &str) -> Result<(String, Vec<String>)> {
    let (mut section, mut name, mut api, mut stream, mut list) = ("", None, None, None, None);
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s;
            continue;
        }
        let (key, value) = line.split_once('=').ok_or("expected key = value")?;
        match (section, key.trim(), value.trim()) {
            ("resource", "name", v) => name = Some(unquote(v)?),
            ("resource", "api_version", v) => api = Some(v),
            ("capabilities", "stream", v) => stream = Some(v),
            ("stream", "assets", v) => {
                let inner = v
                    .strip_prefix('[')
                    .and_then(|v| v.strip_suffix(']'))
                    .ok_or("stream assets must be a one-line array")?;
                list = Some(
                    inner
                        .split(',')
                        .map(|a| unquote(a.trim()))
                        .collect::<Result<Vec<_>>>()?,
                );
            }
            _ => {}
        }
    }
    if api != Some("2") || stream != Some("true") {
        return Err("manifest must declare api_version 2 and the stream capability".into());
    }
    Ok((
        name.ok_or("manifest has no name")?,
        list.ok_or("manifest has no stream assets")?,
    ))
}

/// The names in `dir`.
pub(super) fn entries(dir: &Path) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "non-UTF-8 entry")?;
        out.insert(name);
    }
    Ok(out)
}
