//! File helpers the manifest converter shares with the AmericasM server.

use std::fs;

/// Returns `true` when a `[files]` entry is server-scoped by FiveM path convention.
pub fn is_server_resource_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    lower.starts_with("server/")
        || lower.contains("/server/")
        || lower == "server.lua"
        || lower.ends_with("/server.lua")
        || lower.ends_with(".server.lua")
}

#[cfg(windows)]
pub(crate) fn is_windows_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
pub(crate) fn is_windows_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}
