//! `fivem migrate <path> --interactive`: interactive FiveM-to-AmericasM
//! resource migrator (manifest conversion + Lua quick-fix rewrites + data_file inventory).

use std::fs;
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};

use crate::fxmanifest::{
    convert_fxmanifest_dir, generated_header, has_fxmanifest, render_resource_toml,
};

/// Options controlling a `migrate-fivem` run.
#[derive(Clone, Debug, Default)]
pub struct MigrateFivemOptions {
    pub interactive: bool,
    pub yes: bool,
    pub dry_run: bool,
    pub force: bool,
    pub rewrite_lua: bool,
}

/// One planned Lua quick-fix rewrite.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LuaRewriteChange {
    pub file: PathBuf,
    pub rule: &'static str,
    pub count: usize,
}

/// Result for one discovered FiveM resource folder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MigratedResource {
    pub name: String,
    pub dir: PathBuf,
    pub manifest_converted: bool,
    pub skipped: bool,
    pub skip_reason: Option<String>,
    pub lua_changes: Vec<LuaRewriteChange>,
    pub notes: Vec<String>,
}

/// Aggregate report returned by [`run_migrate_fivem`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MigrateFivemReport {
    pub resources: Vec<MigratedResource>,
    pub aborted: bool,
}

impl MigrateFivemReport {
    pub fn converted_count(&self) -> usize {
        self.resources
            .iter()
            .filter(|r| r.manifest_converted)
            .count()
    }

    pub fn total_lua_rewrites(&self) -> usize {
        self.resources
            .iter()
            .flat_map(|r| r.lua_changes.iter())
            .map(|c| c.count)
            .sum()
    }
}

const LUA_REWRITES: &[(&str, &str, &str)] = &[
    ("Citizen.CreateThread(", "CreateThread(", "AM001"),
    ("Citizen.Wait(", "Wait(", "AM002"),
    ("GetPlayerPed(-1)", "PlayerPedId()", "AM004"),
    ("MySQL.Async.fetchAll(", "MySQL.query.await(", "AM005"),
    ("MySQL.Sync.fetchAll(", "MySQL.query.await(", "AM005"),
    ("MySQL.Async.execute(", "MySQL.update.await(", "AM006"),
    ("MySQL.Sync.execute(", "MySQL.update.await(", "AM006"),
];

/// Runs `migrate-fivem` over `path`, optionally prompting interactively via `input` / `output`.
pub fn run_migrate_fivem<R: BufRead, W: Write>(
    path: &Path,
    opts: &MigrateFivemOptions,
    input: &mut R,
    output: &mut W,
) -> std::io::Result<MigrateFivemReport> {
    if !path.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("path does not exist: {}", path.display()),
        ));
    }
    let mut dirs = Vec::new();
    if has_fxmanifest(path) {
        dirs.push(path.to_path_buf());
    } else {
        collect_fivem_dirs(path, 0, &mut dirs);
    }

    let mut report = MigrateFivemReport::default();
    let mut approve_all = opts.yes || !opts.interactive;

    for dir in dirs {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "resource".to_owned());

        let conv = match convert_fxmanifest_dir(&dir, &name) {
            Ok(c) => c,
            Err(err) => {
                report.resources.push(MigratedResource {
                    name,
                    dir,
                    manifest_converted: false,
                    skipped: true,
                    skip_reason: Some(err.to_string()),
                    lua_changes: Vec::new(),
                    notes: Vec::new(),
                });
                continue;
            }
        };

        let target = dir.join("resource.toml");
        if target.exists() && !opts.force {
            report.resources.push(MigratedResource {
                name,
                dir,
                manifest_converted: false,
                skipped: true,
                skip_reason: Some(
                    "resource.toml already exists (pass --force to overwrite)".into(),
                ),
                lua_changes: Vec::new(),
                notes: conv.notes,
            });
            continue;
        }

        let lua_plan = if opts.rewrite_lua {
            scan_lua_rewrites(&dir)
        } else {
            Vec::new()
        };

        let mut apply_this = approve_all;
        if opts.interactive && !approve_all {
            let total_fixes: usize = lua_plan.iter().map(|(_, c)| c.count).sum();
            writeln!(
                output,
                "Migrate resource '{}' ({})? manifest=resource.toml, lua_quickfixes={}, notes={}",
                name,
                dir.display(),
                total_fixes,
                conv.notes.len()
            )?;
            write!(output, "  Apply? [y]es / [n]o / [a]ll / [q]uit: ")?;
            output.flush()?;
            let mut line = String::new();
            let read_n = input.read_line(&mut line)?;
            if read_n == 0 {
                report.aborted = true;
                break;
            }
            match line.trim().to_ascii_lowercase().as_str() {
                "y" | "yes" => apply_this = true,
                "a" | "all" => {
                    approve_all = true;
                    apply_this = true;
                }
                "q" | "quit" => {
                    report.aborted = true;
                    break;
                }
                _ => apply_this = false,
            }
        }

        if !apply_this {
            report.resources.push(MigratedResource {
                name,
                dir,
                manifest_converted: false,
                skipped: true,
                skip_reason: Some("skipped by user".into()),
                lua_changes: Vec::new(),
                notes: conv.notes,
            });
            continue;
        }

        let toml = render_resource_toml(&conv.manifest, conv.runtime, &generated_header(&conv));
        if !opts.dry_run {
            for (rel, contents) in &conv.generated_files {
                let safe_rel = validate_safe_rel_path(rel)?;
                let dest = dir.join(safe_rel);
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(dest, contents)?;
            }
            fs::write(&target, toml)?;
        }

        let mut applied_changes = Vec::new();
        for (new_text, change) in lua_plan {
            if !opts.dry_run {
                fs::write(&change.file, new_text)?;
            }
            applied_changes.push(change);
        }

        report.resources.push(MigratedResource {
            name,
            dir,
            manifest_converted: true,
            skipped: false,
            skip_reason: None,
            lua_changes: applied_changes,
            notes: conv.notes,
        });
    }

    Ok(report)
}

fn collect_fivem_dirs(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut sorted: Vec<_> = entries.flatten().collect();
    sorted.sort_by_key(|e| e.file_name());
    for entry in sorted {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.len() > 2 && name.starts_with('[') && name.ends_with(']') {
            if depth < 4 {
                collect_fivem_dirs(&p, depth + 1, out);
            }
        } else if has_fxmanifest(&p) {
            out.push(p);
        }
    }
}

/// Validates that a generated relative path contains only safe normal path components
/// (no `..`, no absolute root, no drive prefix, no backslashes or NUL bytes).
fn validate_safe_rel_path(rel: &str) -> std::io::Result<PathBuf> {
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') || rel.contains(':') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unsafe generated file path '{rel}'"),
        ));
    }
    let mut clean = PathBuf::new();
    let mut count = 0usize;
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => {
                clean.push(seg);
                count += 1;
            }
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("unsafe generated file path component in '{rel}'"),
                ));
            }
        }
    }
    if count == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("empty generated file path '{rel}'"),
        ));
    }
    Ok(clean)
}

/// Checks whether `bytes[pos..]` starts with a Lua long bracket `[=*[` and returns
/// `(equals_count, content_start_pos)`.
fn lua_long_bracket_open(bytes: &[u8], pos: usize) -> Option<(usize, usize)> {
    if bytes.get(pos) != Some(&b'[') {
        return None;
    }
    let mut i = pos + 1;
    while i < bytes.len() && bytes[i] == b'=' {
        i += 1;
    }
    if bytes.get(i) == Some(&b'[') {
        Some((i - pos - 1, i + 1))
    } else {
        None
    }
}

/// Scans past a Lua long bracket string/comment starting at `content_start` until `]=*]` or EOF.
fn skip_lua_long_bracket(bytes: &[u8], content_start: usize, eqs: usize) -> usize {
    let mut i = content_start;
    while i < bytes.len() {
        if bytes[i] == b']' {
            let mut j = i + 1;
            let mut seen = 0usize;
            while j < bytes.len() && seen < eqs && bytes[j] == b'=' {
                seen += 1;
                j += 1;
            }
            if seen == eqs && bytes.get(j) == Some(&b']') {
                return j + 1;
            }
        }
        i += 1;
    }
    bytes.len()
}

fn is_lua_ident_or_member_prefix(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':')
}

/// Context-aware Lua rewriter: only rewrites standalone calls outside comments and string literals,
/// enforcing word/member boundaries so identifiers like `MyCitizen.CreateThread(` are never mutated.
fn rewrite_lua_source(text: &str) -> (String, usize, &'static str) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut pos = 0usize;
    let mut total = 0usize;
    let mut first_rule = "AM001";

    while pos < len {
        // Line or block comment: -- ... or --[=*[ ... ]=*]
        if bytes[pos] == b'-' && bytes.get(pos + 1) == Some(&b'-') {
            let start = pos;
            pos += 2;
            if let Some((eqs, content_start)) = lua_long_bracket_open(bytes, pos) {
                pos = skip_lua_long_bracket(bytes, content_start, eqs);
            } else {
                while pos < len && bytes[pos] != b'\n' {
                    pos += 1;
                }
            }
            out.push_str(&text[start..pos]);
            continue;
        }

        // Quoted string literal: '...' or "..."
        if bytes[pos] == b'\'' || bytes[pos] == b'"' {
            let quote = bytes[pos];
            let start = pos;
            pos += 1;
            while pos < len {
                if bytes[pos] == b'\\' {
                    pos = (pos + 2).min(len);
                    continue;
                }
                let b = bytes[pos];
                pos += 1;
                if b == quote || b == b'\n' {
                    break;
                }
            }
            out.push_str(&text[start..pos]);
            continue;
        }

        // Long bracket string literal: [=*[ ... ]=*]
        if let Some((eqs, content_start)) = lua_long_bracket_open(bytes, pos) {
            let start = pos;
            pos = skip_lua_long_bracket(bytes, content_start, eqs);
            out.push_str(&text[start..pos]);
            continue;
        }

        // Code region: check word/member boundary before trying rewrite rules.
        let prev_is_ident = pos > 0 && is_lua_ident_or_member_prefix(bytes[pos - 1]);
        if !prev_is_ident {
            let rest = &text[pos..];
            let mut matched = false;
            for &(from, to, rule) in LUA_REWRITES {
                if rest.starts_with(from) {
                    if total == 0 {
                        first_rule = rule;
                    }
                    total += 1;
                    out.push_str(to);
                    pos += from.len();
                    matched = true;
                    break;
                }
            }
            if matched {
                continue;
            }
        }

        // Advance by one full UTF-8 scalar.
        let ch = text[pos..].chars().next().unwrap_or('\0');
        out.push(ch);
        pos += ch.len_utf8();
    }

    (out, total, first_rule)
}

fn scan_lua_rewrites(dir: &Path) -> Vec<(String, LuaRewriteChange)> {
    let mut lua_files = Vec::new();
    collect_lua_files(dir, 0, &mut lua_files);
    let mut out = Vec::new();
    for file in lua_files {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let (rewritten, total_for_file, first_rule) = rewrite_lua_source(&text);
        if total_for_file > 0 {
            out.push((
                rewritten,
                LuaRewriteChange {
                    file,
                    rule: first_rule,
                    count: total_for_file,
                },
            ));
        }
    }
    out
}

fn collect_lua_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut sorted: Vec<_> = entries.flatten().collect();
    sorted.sort_by_key(|e| e.file_name());
    for entry in sorted {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_lua_files(&p, depth + 1, out);
        } else if meta.is_file()
            && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lua"))
            && p.file_name().is_some_and(|n| {
                !n.eq_ignore_ascii_case("fxmanifest.lua")
                    && !n.eq_ignore_ascii_case("__resource.lua")
            })
        {
            out.push(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("am50_migrate_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn interactive_migrate_handles_yes_no_and_lua_rewrites() {
        let root = tmp_root("interactive");
        let res_a = root.join("alpha-mod");
        let res_b = root.join("beta-mod");
        fs::create_dir_all(&res_a).unwrap();
        fs::create_dir_all(&res_b).unwrap();

        let fx = "fx_version 'cerulean'\ngame 'gta5'\nclient_script 'client.lua'\n";
        fs::write(res_a.join("fxmanifest.lua"), fx).unwrap();
        fs::write(
            res_a.join("client.lua"),
            "Citizen.CreateThread(function()\n  local p = GetPlayerPed(-1)\n  Citizen.Wait(100)\nend)\n",
        )
        .unwrap();
        fs::write(res_b.join("fxmanifest.lua"), fx).unwrap();
        fs::write(res_b.join("client.lua"), "Citizen.Wait(50)\n").unwrap();

        // Approve alpha-mod ('y'), skip beta-mod ('n').
        let mut input = Cursor::new(b"y\nn\n".to_vec());
        let mut output = Vec::new();
        let opts = MigrateFivemOptions {
            interactive: true,
            yes: false,
            dry_run: false,
            force: false,
            rewrite_lua: true,
        };
        let report = run_migrate_fivem(&root, &opts, &mut input, &mut output).unwrap();
        assert_eq!(report.resources.len(), 2);
        assert_eq!(report.converted_count(), 1);
        assert_eq!(report.total_lua_rewrites(), 3);
        assert!(res_a.join("resource.toml").exists());
        assert!(!res_b.join("resource.toml").exists());

        let updated_lua = fs::read_to_string(res_a.join("client.lua")).unwrap();
        assert!(updated_lua.contains("CreateThread("));
        assert!(updated_lua.contains("PlayerPedId()"));
        assert!(updated_lua.contains("Wait(100)"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn medium_11_validates_generated_paths_and_preserves_lua_comments_strings_and_prefixes() {
        // 1. Path traversal / absolute / drive-relative generated paths must be rejected.
        for bad in [
            "../evil.lua",
            "a/../b.lua",
            "/etc/passwd",
            "\\abs\\path.lua",
            "C:evil.lua",
            "C:/evil.lua",
            "",
        ] {
            assert!(
                validate_safe_rel_path(bad).is_err(),
                "must reject unsafe generated path '{bad}'"
            );
        }
        assert_eq!(
            validate_safe_rel_path("shared/compat.lua").unwrap(),
            PathBuf::from("shared/compat.lua")
        );

        // 2. Context-aware Lua rewriter must NOT touch comments, string literals, or prefixed identifiers.
        let src = concat!(
            "-- Citizen.CreateThread(function() end)\n",
            "--[[ Citizen.Wait(100) GetPlayerPed(-1) ]]\n",
            "local s1 = \"Citizen.CreateThread(\"\n",
            "local s2 = 'GetPlayerPed(-1)'\n",
            "local s3 = [[MySQL.Async.fetchAll('SELECT 1')]]\n",
            "MyCitizen.CreateThread(function() end)\n",
            "obj.Citizen.Wait(5)\n",
            "Citizen.CreateThread(function()\n",
            "  local ped = GetPlayerPed(-1)\n",
            "  Citizen.Wait(50)\n",
            "end)\n",
        );
        let (out, count, rule) = rewrite_lua_source(src);
        assert_eq!(
            count, 3,
            "only the 3 real standalone calls should be rewritten"
        );
        assert_eq!(rule, "AM001");
        assert!(out.contains("-- Citizen.CreateThread(function() end)"));
        assert!(out.contains("--[[ Citizen.Wait(100) GetPlayerPed(-1) ]]"));
        assert!(out.contains("local s1 = \"Citizen.CreateThread(\""));
        assert!(out.contains("local s2 = 'GetPlayerPed(-1)'"));
        assert!(out.contains("local s3 = [[MySQL.Async.fetchAll('SELECT 1')]]"));
        assert!(out.contains("MyCitizen.CreateThread(function() end)"));
        assert!(out.contains("obj.Citizen.Wait(5)"));
        assert!(
            out.contains(
                "\nCreateThread(function()\n  local ped = PlayerPedId()\n  Wait(50)\nend)"
            )
        );
    }
}
