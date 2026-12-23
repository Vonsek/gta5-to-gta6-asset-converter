//! Path globs shared by `fxmanifest.lua` import and `resource.toml` `[scripts]` lists.
//!
//! Syntax: `*` and `?` match inside one path segment, `**` matches any number of folders
//! (including none), `{a,b}` matches either alternative, and `[` / `]` are plain characters so
//! FiveM-style `[category]` folders need no escaping. Matching is ASCII case-insensitive.

use std::fs;
use std::path::{Path, PathBuf};

use crate::ResourceError;
use crate::fxmanifest::FX_MANIFEST_FILE_NAMES;
use crate::manifest::validate_relative_path;

/// Upper bound on files walked while expanding globs, so a stray `node_modules` cannot stall a scan.
pub(crate) const MAX_GLOB_WALK_FILES: usize = 20_000;
pub(crate) const MAX_GLOB_WALK_DEPTH: usize = 24;
/// Most alternatives one pattern may expand to through `{a,b}` groups.
const MAX_BRACE_ALTERNATIVES: usize = 64;

/// `true` when the entry needs expanding: it has `*` or `?`, or a `{a,b}` group.
pub(crate) fn is_glob(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?') || expand_braces(pattern).len() > 1
}

/// Expands the first `{a,b}` group (recursively) into plain alternatives. A `{...}` without a
/// comma stays literal. Stops growing past [`MAX_BRACE_ALTERNATIVES`].
fn expand_braces(pattern: &str) -> Vec<String> {
    let mut out = vec![pattern.to_owned()];
    let mut i = 0;
    while i < out.len() {
        let cur = out[i].clone();
        if let Some(open) = cur.find('{')
            && let Some(rel_close) = cur[open..].find('}')
        {
            let close = open + rel_close;
            let inner = &cur[open + 1..close];
            if inner.contains(',') && !inner.contains('{') {
                let (pre, post) = (&cur[..open], &cur[close + 1..]);
                let parts: Vec<String> = inner
                    .split(',')
                    .map(|a| format!("{pre}{a}{post}"))
                    .collect();
                if out.len() + parts.len() <= MAX_BRACE_ALTERNATIVES {
                    out.splice(i..=i, parts);
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// Matches one path segment against a pattern segment with `*` and `?` wildcards.
fn segment_matches(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (usize::MAX, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p].eq_ignore_ascii_case(&text[t])) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star_p = p;
            star_t = t;
            p += 1;
        } else if star_p != usize::MAX {
            p = star_p + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

/// Matches a `/`-separated relative path against a glob (`*`, `?`, `**`, `{a,b}`).
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    expand_braces(pattern)
        .iter()
        .any(|alt| glob_matches_plain(alt, path))
}

fn glob_matches_plain(pattern: &str, path: &str) -> bool {
    let pat: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // Suffix DP (`next[si]` = rest of the pattern matches `segs[si..]`): naive `**` recursion is
    // exponential in the number of `**` segments and patterns come from untrusted fxmanifests.
    let n = segs.len();
    let mut next = vec![false; n + 1];
    next[n] = true;
    for p in pat.iter().rev() {
        let mut cur = vec![false; n + 1];
        if *p == "**" {
            let mut any = false;
            for si in (0..=n).rev() {
                any |= next[si];
                cur[si] = any;
            }
        } else {
            for si in 0..n {
                cur[si] = next[si + 1] && segment_matches(p.as_bytes(), segs[si].as_bytes());
            }
        }
        next = cur;
    }
    next[0]
}

/// Lists every regular file under `root` as sorted `/`-separated relative paths
/// (symlinks and reparse points are skipped, like the resource scanner does).
pub(crate) fn walk_files(root: &Path) -> Result<Vec<String>, ResourceError> {
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, String, usize)> = vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|source| ResourceError::Io {
            path: dir.display().to_string(),
            source,
        })?;
        for entry in entries.flatten() {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() || crate::index::is_windows_reparse_point(&meta) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if meta.is_dir() {
                if depth < MAX_GLOB_WALK_DEPTH && name != ".git" && name != "node_modules" {
                    stack.push((entry.path(), rel, depth + 1));
                }
            } else if meta.is_file() {
                out.push(rel);
                if out.len() > MAX_GLOB_WALK_FILES {
                    return Err(ResourceError::InvalidManifest(format!(
                        "more than {MAX_GLOB_WALK_FILES} files under '{}'; narrow the manifest globs",
                        root.display()
                    )));
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Checks a glob pattern stays inside the resource folder and returns it with `/` separators.
pub(crate) fn check_glob_pattern(raw: &str) -> Result<String, ResourceError> {
    let unsafe_path = || ResourceError::UnsafePath(raw.to_owned());
    let entry = raw.trim().trim_start_matches("./").replace('\\', "/");
    if entry.is_empty()
        || entry.starts_with('/')
        || entry.contains(':')
        || entry.chars().any(|c| (c as u32) < 0x20 || c == '\x7f')
    {
        return Err(unsafe_path());
    }
    if entry.split('/').any(|s| s == ".." || s == ".") {
        return Err(unsafe_path());
    }
    Ok(entry)
}

/// Expands one `resource.toml` `[scripts]` list: plain paths stay as written, globs become the
/// matching files (sorted by path, skipping `ignore` matches), and nothing is listed twice.
/// `notes` collects a warning for every glob that matched nothing.
pub fn expand_list(
    entries: &[String],
    ignore: &[String],
    all_files: &mut Option<Vec<String>>,
    root: &Path,
    notes: &mut Vec<String>,
) -> Result<Vec<String>, ResourceError> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let expanded_ignores: Vec<String> = ignore.iter().flat_map(|g| expand_braces(g)).collect();
    for raw in entries {
        let entry = check_glob_pattern(raw)?;
        if !is_glob(&entry) {
            let norm = validate_relative_path(&entry)?;
            if seen.insert(norm.clone()) {
                out.push(norm);
            }
            continue;
        }
        if all_files.is_none() {
            *all_files = Some(walk_files(root)?);
        }
        let expanded_entry = expand_braces(&entry);
        let mut matched = 0usize;
        for f in all_files.as_deref().unwrap_or_default() {
            let lower = f.to_ascii_lowercase();
            if lower == "resource.toml"
                || FX_MANIFEST_FILE_NAMES.contains(&lower.as_str())
                || lower.ends_with(".sig.json")
                || expanded_ignores.iter().any(|g| glob_matches_plain(g, f))
            {
                continue;
            }
            if expanded_entry.iter().any(|alt| glob_matches_plain(alt, f)) {
                matched += 1;
                if seen.insert(f.clone()) {
                    out.push(f.clone());
                }
            }
        }
        if matched == 0 {
            notes.push(format!("glob '{entry}' matched no files"));
        }
    }
    Ok(out)
}

/// Expands a `resource.toml` list against a known set of resource-relative paths instead of the
/// disk, with the same rules as the server's expansion. Clients use it on the file list the server
/// sent, so a glob in `[scripts]`, `[nui].files` or `[stream].assets` classifies and orders the
/// downloaded files exactly as the server did. Invalid patterns are skipped.
pub fn expand_against(entries: &[String], ignore: &[String], files: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in entries {
        let Ok(entry) = check_glob_pattern(raw) else {
            continue;
        };
        if !is_glob(&entry) {
            if let Ok(norm) = validate_relative_path(&entry)
                && !out.contains(&norm)
            {
                out.push(norm);
            }
            continue;
        }
        let mut sorted: Vec<&String> = files.iter().collect();
        sorted.sort();
        for f in sorted {
            let lower = f.to_ascii_lowercase();
            if lower == "resource.toml"
                || FX_MANIFEST_FILE_NAMES.contains(&lower.as_str())
                || lower.ends_with(".sig.json")
                || ignore.iter().any(|g| glob_matches(g, f))
            {
                continue;
            }
            if glob_matches(&entry, f) && !out.contains(f) {
                out.push(f.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_against_matches_server_rules() {
        let files: Vec<String> = [
            "resource.toml",
            "lib/b.lua",
            "lib/a.lua",
            "client/main.lua",
            "web/index.html",
            "web/fonts/x.ttf",
            "web/locales/en.json",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            expand_against(&["lib/**/*.lua".into()], &[], &files),
            vec!["lib/a.lua", "lib/b.lua"]
        );
        assert_eq!(
            expand_against(&["web/**".into()], &[], &files),
            vec!["web/fonts/x.ttf", "web/index.html", "web/locales/en.json"]
        );
        assert_eq!(
            expand_against(
                &["client/main.lua".into(), "client/*.lua".into()],
                &[],
                &files
            ),
            vec!["client/main.lua"]
        );
        assert!(expand_against(&["../x/*.lua".into()], &[], &files).is_empty());
        assert!(
            expand_against(&["**".into()], &["web/**".into()], &files)
                .iter()
                .all(|f| !f.starts_with("web/") && f != "resource.toml")
        );
    }

    #[test]
    fn braces_and_brackets() {
        assert!(glob_matches("shared/**/*.{lua,json}", "shared/a/b.json"));
        assert!(!glob_matches("shared/**/*.{lua,json}", "shared/a/b.txt"));
        assert!(glob_matches(
            "server/{core,jobs}/**/*.lua",
            "server/jobs/x/y.lua"
        ));
        assert!(!glob_matches(
            "server/{core,jobs}/**/*.lua",
            "server/other/y.lua"
        ));
        assert!(glob_matches("[core]/**/*.lua", "[core]/sub/main.lua"));
        assert!(glob_matches("a/{x}/b.lua", "a/{x}/b.lua"));
        assert!(glob_matches("server/**/*.lua", "server/main.lua"));
        assert!(!is_glob("a/{x}/b.lua"));
        assert!(is_glob("a/{x,y}.lua"));
    }

    #[test]
    fn brace_explosion_is_capped() {
        let p = "{a,b}".repeat(30);
        assert!(expand_braces(&p).len() <= MAX_BRACE_ALTERNATIVES);
    }

    #[test]
    fn patterns_cannot_leave_the_resource() {
        for bad in [
            "../x/*.lua",
            "a/../../*.lua",
            "/etc/*",
            "C:/x/*.lua",
            "a/./b/*.lua",
        ] {
            assert!(check_glob_pattern(bad).is_err(), "{bad}");
        }
        assert_eq!(check_glob_pattern("./a\\*.lua").unwrap(), "a/*.lua");
    }

    #[test]
    fn expand_list_orders_ignores_and_dedups() {
        let dir = std::env::temp_dir().join(format!("am_glob_list_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for f in [
            "server/b.lua",
            "server/a.lua",
            "server/sub/c.lua",
            "server/a.test.lua",
            "server/dev/d.lua",
            "node_modules/x/y.lua",
            "resource.toml",
        ] {
            let p = dir.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "").unwrap();
        }
        let mut walked = None;
        let mut notes = Vec::new();
        let got = expand_list(
            &[
                "server/b.lua".into(),
                "server/**/*.lua".into(),
                "nothing/*.lua".into(),
            ],
            &["**/*.test.lua".into(), "server/dev/**".into()],
            &mut walked,
            &dir,
            &mut notes,
        )
        .unwrap();
        assert_eq!(got, ["server/b.lua", "server/a.lua", "server/sub/c.lua"]);
        assert_eq!(notes.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
