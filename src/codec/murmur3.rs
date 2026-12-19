//! MurmurHash3_x64_128 clean-room implementation for RAGE9 64-bit asset/archetype keys.

const C1: u64 = 0x87c3_7b91_1142_53d5;
const C2: u64 = 0x4cf5_ad43_2745_937f;

#[inline]
fn fmix64(mut k: u64) -> u64 {
    k ^= k >> 33;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^= k >> 33;
    k
}

/// Compute MurmurHash3_x64_128 returning `(low64, high64)`.
pub fn murmur3_x64_128(data: &[u8], seed: u32) -> (u64, u64) {
    let nblocks = data.len() / 16;
    let mut h1 = u64::from(seed);
    let mut h2 = u64::from(seed);

    for i in 0..nblocks {
        let base = i * 16;
        let mut k1 = u64::from_le_bytes(data[base..base + 8].try_into().unwrap());
        let mut k2 = u64::from_le_bytes(data[base + 8..base + 16].try_into().unwrap());

        k1 = k1.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
        h1 ^= k1;
        h1 = h1
            .rotate_left(27)
            .wrapping_add(h2)
            .wrapping_mul(5)
            .wrapping_add(0x52dc_e729);

        k2 = k2.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
        h2 ^= k2;
        h2 = h2
            .rotate_left(31)
            .wrapping_add(h1)
            .wrapping_mul(5)
            .wrapping_add(0x3849_5ab5);
    }

    let tail = &data[nblocks * 16..];
    let mut k1: u64 = 0;
    let mut k2: u64 = 0;

    if tail.len() > 8 {
        for (idx, &b) in tail[8..].iter().enumerate() {
            k2 ^= u64::from(b) << (idx * 8);
        }
        k2 = k2.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
        h2 ^= k2;
    }
    if !tail.is_empty() {
        let end = tail.len().min(8);
        for (idx, &b) in tail[..end].iter().enumerate() {
            k1 ^= u64::from(b) << (idx * 8);
        }
        k1 = k1.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
        h1 ^= k1;
    }

    let len = data.len() as u64;
    h1 ^= len;
    h2 ^= len;

    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);

    h1 = fmix64(h1);
    h2 = fmix64(h2);

    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);

    (h1, h2)
}

/// Low 64 bits of `MurmurHash3_x64_128(data, seed)`.
pub fn murmur3_x64_128_lo(data: &[u8], seed: u32) -> u64 {
    murmur3_x64_128(data, seed).0
}

/// Standard RAGE9 64-bit asset/archetype key: `murmur3_x64_128_lo(lowercase(name), 0)`.
pub fn rage9_asset_key(name: &str) -> u64 {
    let lower = name.to_ascii_lowercase();
    murmur3_x64_128_lo(lower.as_bytes(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn murmur3_known_vectors() {
        assert_eq!(murmur3_x64_128(b"", 0), (0, 0));
        // Little-endian u64 word of MurmurHash3_x64_128("The quick brown fox jumps over the lazy dog", 0)
        let (lo, _hi) = murmur3_x64_128(b"The quick brown fox jumps over the lazy dog", 0);
        assert_eq!(lo.swap_bytes(), 0x6c1b_07bc_7bbc_4be3);
        // Verified RAGE9 vehicle model keys
        assert_eq!(rage9_asset_key("coquette4"), 0x96F7_9E5E_3405_B7E9);
        assert_eq!(rage9_asset_key("COQUETTE4"), 0x96F7_9E5E_3405_B7E9);
        assert_eq!(rage9_asset_key("tempesta"), 0xC5DF_EB18_0225_A12A);
        assert_eq!(rage9_asset_key("buffalo"), 0x4A10_7770_FE63_D53A);
        assert_eq!(rage9_asset_key("cheetah2"), 0xA7F6_AF9F_0637_077C);
        assert_eq!(rage9_asset_key("sultan"), 0x17E4_7FD6_41C9_4862);
    }
}
