//! Converts FiveM resources for AmericasM: `fxmanifest.lua` / `__resource.lua` to
//! `resource.toml`, and common Lua calls to their AmericasM names.
//!
//! The manifest reader never runs the Lua it reads. The modules come from the AmericasM server,
//! so a manifest converted here is the one the server would generate.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub mod fxmanifest;
pub mod fxmanifest_eval;
pub mod glob;
pub mod import_fivem;
pub mod index;
pub mod manifest;
pub mod migrate_fivem;
pub mod text;
pub mod text_encoding;
pub mod typed_events;

pub use fxmanifest::{
    DataFileSummary, FxConversion, FxManifest, convert_fxmanifest_dir, has_fxmanifest,
    parse_data_file_summary, parse_fxmanifest, render_resource_toml,
};
pub use import_fivem::{ImportFivemReport, ImportOutcome, import_fivem};
pub use manifest::{ResourceManifest, parse_resource_toml};
pub use migrate_fivem::{MigrateFivemOptions, MigrateFivemReport, run_migrate_fivem};

/// Errors produced while parsing, validating, indexing, or ordering resources.
#[derive(Debug, thiserror::Error)]
pub enum ResourceError {
    #[error("I/O error at '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid resource.toml manifest: {0}")]
    InvalidManifest(String),
    #[error("invalid resource name '{0}'")]
    InvalidResourceName(String),
    #[error("unsafe resource file path rejected (path traversal / absolute): '{0}'")]
    UnsafePath(String),
    #[error("missing resource '{0}'")]
    MissingResource(String),
    #[error("resource '{resource}' depends on missing resource '{dependency}'")]
    MissingDependency {
        resource: String,
        dependency: String,
    },
    #[error(
        "resource '{resource}' requires '{dependency} {required}', but found version '{found}'"
    )]
    IncompatibleDependencyVersion {
        resource: String,
        dependency: String,
        required: String,
        found: String,
    },
    #[error("dependency cycle detected: {}", .0.join(" -> "))]
    DependencyCycle(Vec<String>),
    #[error("invalid import '{import}' in resource '{resource}': {reason}")]
    InvalidImport {
        resource: String,
        import: String,
        reason: String,
    },
    /// A script did not compile; the message names the file and line.
    #[error("resource '{resource}' did not compile: {message}")]
    Compile { resource: String, message: String },
}

pub const USAGE: &str = "\
fivem import PATH [--force] [--dry-run]
fivem migrate PATH [--interactive] [--force] [--dry-run] [--keep-lua]";

/// Runs `fivem ARGS` for the command line tool and returns what to print.
pub fn command(args: &[PathBuf]) -> Result<String, String> {
    let usage = || format!("usage:\n{USAGE}");
    let [verb, path, flags @ ..] = args else {
        return Err(usage());
    };
    let (mut force, mut dry_run, mut interactive, mut keep_lua) = (false, false, false, false);
    let migrate = match verb.to_str() {
        Some("import") => false,
        Some("migrate") => true,
        _ => return Err(usage()),
    };
    for flag in flags {
        match flag.to_str() {
            Some("--force") => force = true,
            Some("--dry-run") => dry_run = true,
            Some("--interactive") if migrate => interactive = true,
            Some("--keep-lua") if migrate => keep_lua = true,
            _ => return Err(format!("unknown option {}\n{}", flag.display(), usage())),
        }
    }
    if migrate {
        let options = MigrateFivemOptions {
            interactive,
            yes: !interactive,
            dry_run,
            force,
            rewrite_lua: !keep_lua,
        };
        migrate_report(path, &options)
    } else {
        import_report(path, force, dry_run)
    }
}

fn import_report(path: &Path, force: bool, dry_run: bool) -> Result<String, String> {
    let report = import_fivem(path, force, dry_run)?;
    let mut out = String::new();
    for res in &report.resources {
        let _ = match &res.outcome {
            ImportOutcome::Converted { notes } => {
                let _ = writeln!(out, "CONVERTED {} ({})", res.name, res.dir.display());
                for note in notes {
                    let _ = writeln!(out, "  note: {note}");
                }
                match &res.toml {
                    Some(text) if dry_run => {
                        writeln!(out, "----- {}/resource.toml -----\n{text}", res.name)
                    }
                    _ => Ok(()),
                }
            }
            ImportOutcome::Skipped { reason } => writeln!(out, "SKIPPED   {} ({reason})", res.name),
            ImportOutcome::Failed { error } => writeln!(out, "FAILED    {}: {error}", res.name),
        };
    }
    let _ = write!(
        out,
        "{} converted, {} failed, {} total",
        report.converted(),
        report.failed(),
        report.resources.len()
    );
    if report.failed() > 0 {
        Err(out)
    } else {
        Ok(out)
    }
}

fn migrate_report(path: &Path, options: &MigrateFivemOptions) -> Result<String, String> {
    let report = run_migrate_fivem(
        path,
        options,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout(),
    )
    .map_err(|e| e.to_string())?;
    let mut out = String::new();
    for res in &report.resources {
        let _ = match &res.skip_reason {
            Some(reason) => writeln!(out, "SKIPPED   {} ({reason})", res.name),
            None => writeln!(out, "MIGRATED  {} ({})", res.name, res.dir.display()),
        };
        for change in &res.lua_changes {
            let _ = writeln!(
                out,
                "  {}: {} call(s) renamed",
                change.file.display(),
                change.count
            );
        }
        for note in &res.notes {
            let _ = writeln!(out, "  note: {note}");
        }
    }
    let _ = write!(
        out,
        "{} migrated, {} Lua call(s) renamed, {} total",
        report.converted_count(),
        report.total_lua_rewrites(),
        report.resources.len()
    );
    if report.aborted {
        out.push_str("\nstopped before the end");
    }
    Ok(out)
}
