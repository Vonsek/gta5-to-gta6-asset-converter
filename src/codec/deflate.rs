//! Clean-room RFC 1951 LZ77 + fixed-Huffman deflate + RFC 1950 zlib wrapper.
//!
//! Emits real LZ77 backreferences encoded with RFC 1951 fixed Huffman codes so loose
//! RSC8 resource files stay smaller than their raw virtual+physical payload (spec §1.3).

use super::inflate::adler32;

struct BitWriter {
    out: Vec<u8>,
    bit_buf: u64,
    bit_count: u32,
}

impl BitWriter {
    fn with_capacity(cap: usize) -> Self {
        Self {
            out: Vec::with_capacity(cap),
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, bits: u32, count: u32) {
        self.bit_buf |= u64::from(bits) << self.bit_count;
        self.bit_count += count;
        while self.bit_count >= 8 {
            self.out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_count -= 8;
        }
    }

    #[inline]
    fn write_bits_msb(&mut self, code: u32, count: u32) {
        // Huffman codes are transmitted MSB-first in the LSB-first bitstream.
        let rev = code.reverse_bits() >> (32 - count);
        self.write_bits(rev, count);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bit_count > 0 {
            self.out.push((self.bit_buf & 0xFF) as u8);
        }
        self.out
    }
}

#[inline]
fn write_fixed_lit_len(bw: &mut BitWriter, sym: u16) {
    match sym {
        0..=143 => bw.write_bits_msb(0b0011_0000 + u32::from(sym), 8),
        144..=255 => bw.write_bits_msb(0b1_1001_0000 + u32::from(sym - 144), 9),
        256..=279 => bw.write_bits_msb(u32::from(sym - 256), 7),
        280..=287 => bw.write_bits_msb(0b1100_0000 + u32::from(sym - 280), 8),
        _ => unreachable!(),
    }
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

#[inline]
fn encode_length(length: usize) -> (u16, u32, u32) {
    if length == 258 {
        return (285, 0, 0);
    }
    let l = length as u16;
    for i in (0..28).rev() {
        if l >= LEN_BASE[i] {
            return (
                257 + i as u16,
                u32::from(l - LEN_BASE[i]),
                u32::from(LEN_EXTRA[i]),
            );
        }
    }
    unreachable!()
}

#[inline]
fn encode_distance(dist: usize) -> (u32, u32, u32) {
    let d = dist as u16;
    for i in (0..30).rev() {
        if d >= DIST_BASE[i] {
            return (
                i as u32,
                u32::from(d - DIST_BASE[i]),
                u32::from(DIST_EXTRA[i]),
            );
        }
    }
    unreachable!()
}

#[inline]
fn hash3(data: &[u8], pos: usize) -> usize {
    let v =
        (u32::from(data[pos]) << 16) | (u32::from(data[pos + 1]) << 8) | u32::from(data[pos + 2]);
    ((v.wrapping_mul(0x1E35_A7BD)) >> (32 - 15)) as usize
}

/// Compress data into a raw RFC 1951 deflate stream using LZ77 + fixed Huffman codes.
pub fn deflate_raw(input: &[u8]) -> Vec<u8> {
    const HASH_SIZE: usize = 1 << 15;
    const WINDOW_SIZE: usize = 32_768;
    const WINDOW_MASK: usize = WINDOW_SIZE - 1;
    const MAX_CHAIN: usize = 32;
    const MAX_MATCH: usize = 258;
    const MIN_MATCH: usize = 3;

    let mut bw = BitWriter::with_capacity(input.len() / 2 + 16);
    // BFINAL = 1, BTYPE = 01 (fixed Huffman)
    bw.write_bits(1, 1);
    bw.write_bits(1, 2);

    let len = input.len();
    if len == 0 {
        write_fixed_lit_len(&mut bw, 256);
        return bw.finish();
    }

    let mut head = vec![u32::MAX; HASH_SIZE];
    let mut prev = vec![u32::MAX; WINDOW_SIZE];

    let mut pos = 0usize;
    while pos < len {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;

        if pos + MIN_MATCH <= len {
            let h = hash3(input, pos);
            let mut cand = head[h];
            prev[pos & WINDOW_MASK] = cand;
            head[h] = pos as u32;

            let max_len = (len - pos).min(MAX_MATCH);
            let mut steps = 0usize;
            while cand != u32::MAX && steps < MAX_CHAIN {
                let cpos = cand as usize;
                let dist = pos - cpos;
                if dist == 0 || dist > WINDOW_SIZE {
                    break;
                }
                if input[cpos] == input[pos]
                    && input[cpos + 1] == input[pos + 1]
                    && input[cpos + 2] == input[pos + 2]
                {
                    let mut mlen = 3usize;
                    while mlen < max_len && input[cpos + mlen] == input[pos + mlen] {
                        mlen += 1;
                    }
                    if mlen > best_len {
                        best_len = mlen;
                        best_dist = dist;
                        if best_len == max_len {
                            break;
                        }
                    }
                }
                let next_cand = prev[cpos & WINDOW_MASK];
                if next_cand >= cand {
                    break;
                }
                cand = next_cand;
                steps += 1;
            }
        }

        if best_len >= MIN_MATCH {
            let (lsym, lextra, lbits) = encode_length(best_len);
            write_fixed_lit_len(&mut bw, lsym);
            if lbits > 0 {
                bw.write_bits(lextra, lbits);
            }
            let (dsym, dextra, dbits) = encode_distance(best_dist);
            bw.write_bits_msb(dsym, 5);
            if dbits > 0 {
                bw.write_bits(dextra, dbits);
            }

            // Insert skipped positions into hash chain for better compression.
            let end_pos = pos + best_len;
            pos += 1;
            while pos < end_pos && pos + MIN_MATCH <= len {
                let h = hash3(input, pos);
                prev[pos & WINDOW_MASK] = head[h];
                head[h] = pos as u32;
                pos += 1;
            }
            pos = end_pos;
        } else {
            write_fixed_lit_len(&mut bw, u16::from(input[pos]));
            pos += 1;
        }
    }

    write_fixed_lit_len(&mut bw, 256);
    bw.finish()
}

/// Compress data into an RFC 1950 zlib stream (`78 9C` header + deflate + Adler-32).
pub fn zlib_compress(input: &[u8]) -> Vec<u8> {
    let deflated = deflate_raw(input);
    let mut out = Vec::with_capacity(2 + deflated.len() + 4);
    // CMF=0x78 (deflate, 32 KiB window), FLG=0x9C (default compression, FCHECK valid: 0x789C % 31 == 0)
    out.push(0x78);
    out.push(0x9C);
    out.extend_from_slice(&deflated);
    out.extend_from_slice(&adler32(input).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::inflate::zlib_decompress;

    #[test]
    fn zlib_roundtrip_and_compression_ratio() {
        let mut payload = Vec::new();
        for i in 0..4096u32 {
            payload.extend_from_slice(&(i % 16).to_le_bytes());
            payload.extend_from_slice(&[0u8; 12]);
        }
        let compressed = zlib_compress(&payload);
        assert!(
            compressed.len() < payload.len() / 4,
            "expected strong compression on repetitive resource-like data, got {} vs {}",
            compressed.len(),
            payload.len()
        );
        let decoded = zlib_decompress(&compressed).expect("zlib decompress");
        assert_eq!(decoded, payload);
    }

    #[test]
    fn zlib_roundtrip_empty_and_small() {
        for sample in [b"".as_slice(), b"a", b"hello world hello world hello world"] {
            let c = zlib_compress(sample);
            let d = zlib_decompress(&c).unwrap();
            assert_eq!(d, sample);
        }
    }
}
