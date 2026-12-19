//! Jenkins one-at-a-time (JOAAT) hash used by RAGE for bone/group/shader names.

/// Compute Jenkins one-at-a-time hash over raw bytes.
pub fn joaat_bytes(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0;
    for &b in bytes {
        hash = hash.wrapping_add(u32::from(b));
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash
}

/// Compute case-sensitive JOAAT hash of a string.
pub fn joaat_exact(s: &str) -> u32 {
    joaat_bytes(s.as_bytes())
}

/// Compute lower-case ASCII JOAAT hash (standard for RAGE bone/group/model names).
pub fn joaat_lower(s: &str) -> u32 {
    let mut hash: u32 = 0;
    for b in s.bytes() {
        let lb = b.to_ascii_lowercase();
        hash = hash.wrapping_add(u32::from(lb));
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joaat_known_vectors() {
        assert_eq!(joaat_lower(""), 0);
        assert_eq!(joaat_lower("a"), 0xCA2E_9442);
        assert_eq!(joaat_lower("chassis"), joaat_lower("CHASSIS"));
        assert_eq!(joaat_exact("chassis"), joaat_lower("chassis"));
    }
}
