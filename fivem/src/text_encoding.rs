//! Reading text files that old Windows editors saved as Windows-1252 or UTF-16.

use std::{fs, io, path::Path};

/// Bytes 0x80 to 0x9F of Windows-1252. The five unused ones keep their own number.
const WINDOWS_1252_HIGH: [char; 32] = [
    '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}', '\u{8f}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
];

/// The text of a file that is not UTF-8, and the name of the encoding it was read as. `None` when
/// the bytes are UTF-8 already, or not text (compiled or encrypted scripts).
pub fn decode_legacy(bytes: &[u8]) -> Option<(String, &'static str)> {
    if std::str::from_utf8(bytes).is_ok() {
        return None;
    }
    let utf16 = |little: bool| {
        let units = bytes[2..].chunks(2).map(|pair| match pair {
            [a, b] if little => u16::from_le_bytes([*a, *b]),
            [a, b] => u16::from_be_bytes([*a, *b]),
            _ => 0xfffd,
        });
        char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    };
    match bytes {
        [0xff, 0xfe, ..] => return Some((utf16(true), "UTF-16")),
        [0xfe, 0xff, ..] => return Some((utf16(false), "UTF-16")),
        [0x1b, ..] | [b'F', b'X', b'A', b'P', ..] => return None,
        _ if bytes.contains(&0) => return None,
        _ => {}
    }
    let text = bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9f => WINDOWS_1252_HIGH[usize::from(b - 0x80)],
            _ => char::from(b),
        })
        .collect();
    Some((text, "Windows-1252"))
}

/// Saves the Lua and JSON files below `dir` as UTF-8 when they are not. Returns their paths,
/// relative to `dir`, with the encoding they had.
pub fn resave_scripts_as_utf8(dir: &Path) -> io::Result<Vec<String>> {
    let mut changed = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let mut entries: Vec<_> = fs::read_dir(&folder)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(path);
                continue;
            }
            let text_file = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lua") || e.eq_ignore_ascii_case("json"));
            if !kind.is_file() || !text_file {
                continue;
            }
            if let Some((text, encoding)) = decode_legacy(&fs::read(&path)?) {
                fs::write(&path, text)?;
                let shown = path.strip_prefix(dir).unwrap_or(&path).display();
                changed.push(format!("{shown} ({encoding})"));
            }
        }
    }
    changed.sort();
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_old_windows_editors_save_and_leaves_the_rest_alone() {
        assert_eq!(decode_legacy("Björn".as_bytes()), None);
        let (text, encoding) = decode_legacy(b"Bj\xf6rn \x80 5").unwrap();
        assert_eq!((text.as_str(), encoding), ("Björn € 5", "Windows-1252"));
        let little = [&[0xff, 0xfe][..], &[b'h', 0, 0xf6, 0]].concat();
        assert_eq!(decode_legacy(&little).unwrap().0, "hö");
        let big = [&[0xfe, 0xff][..], &[0, b'h', 0, 0xf6]].concat();
        assert_eq!(decode_legacy(&big).unwrap().0, "hö");
        // Compiled Lua and encrypted scripts are not text.
        assert_eq!(decode_legacy(b"\x1bLua\xff\x01"), None);
        assert_eq!(decode_legacy(b"FXAP\xff\x01"), None);
        assert_eq!(decode_legacy(b"a\0\xff"), None);
    }
}
