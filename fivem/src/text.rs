//! Text files as their owners saved them: script and manifest files that aren't plain UTF-8.

/// The characters of Windows-1252 bytes 0x80 to 0x9F. The other bytes are the same as Unicode.
const WINDOWS_1252_80_9F: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

/// The text of a script, manifest or config file. A UTF-8 byte order mark (older Notepad) is left
/// out, and a file that starts with a UTF-16 one (Notepad's "Unicode") is read as that. Any other
/// file that isn't UTF-8 is read as Windows-1252, which is how older editors save "ANSI" text, and
/// `label` is named in the log once per read.
pub fn decode(mut bytes: Vec<u8>, label: &str) -> String {
    if bytes.starts_with(b"\xEF\xBB\xBF") {
        bytes.drain(..3);
    }
    let utf16 = |read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| read([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes.get(..2) {
        Some([0xFF, 0xFE]) => return utf16(u16::from_le_bytes),
        Some([0xFE, 0xFF]) => return utf16(u16::from_be_bytes),
        _ => {}
    }
    String::from_utf8(bytes).unwrap_or_else(|err| {
        tracing::warn!(
            "'{label}' is not saved as UTF-8, so it is read as Windows-1252. Save it as UTF-8 if letters look wrong"
        );
        err.as_bytes()
            .iter()
            .map(|&b| match b {
                0x80..=0x9F => WINDOWS_1252_80_9F[usize::from(b - 0x80)],
                _ => char::from(b),
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn byte_order_marks_and_windows_1252_are_read() {
        assert_eq!(
            decode(b"\xEF\xBB\xBFprint(1)".to_vec(), "a.lua"),
            "print(1)"
        );
        assert_eq!(decode(b"\xFF\xFEo\0k\0".to_vec(), "a.lua"), "ok");
        assert_eq!(decode(b"\xFE\xFF\0o\0k".to_vec(), "a.lua"), "ok");
        assert_eq!(decode("å ñ 猫".as_bytes().to_vec(), "a.lua"), "å ñ 猫");
        assert_eq!(
            decode(b"Bj\xF6rn \x80 5 \x96 \xF1".to_vec(), "a.lua"),
            "Björn € 5 – ñ"
        );
    }
}
