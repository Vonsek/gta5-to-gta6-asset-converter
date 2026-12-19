//! Raw DEFLATE subset from the V4 asset converter.
use super::CodecError;

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u64,
    bit_count: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn fill(&mut self, n: u32) {
        while self.bit_count < n && self.byte_pos < self.data.len() {
            self.bit_buf |= u64::from(self.data[self.byte_pos]) << self.bit_count;
            self.byte_pos += 1;
            self.bit_count += 8;
        }
    }

    #[inline]
    fn read_bits(&mut self, n: u32) -> Result<u32, CodecError> {
        if n == 0 {
            return Ok(0);
        }
        self.fill(n);
        if self.bit_count < n {
            return Err(CodecError::UnexpectedEof("deflate bitstream"));
        }
        let val = (self.bit_buf & ((1u64 << n) - 1)) as u32;
        self.bit_buf >>= n;
        self.bit_count -= n;
        Ok(val)
    }

    fn align_to_byte(&mut self) {
        let drop = self.bit_count % 8;
        self.bit_buf >>= drop;
        self.bit_count -= drop;
    }

    fn read_aligned_u16(&mut self) -> Result<u16, CodecError> {
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }

    fn read_aligned_bytes(&mut self, count: usize, out: &mut Vec<u8>) -> Result<(), CodecError> {
        // Rewind any buffered whole bytes back into slice cursor.
        let buffered_bytes = (self.bit_count / 8) as usize;
        self.byte_pos -= buffered_bytes;
        self.bit_buf = 0;
        self.bit_count = 0;
        if self.byte_pos + count > self.data.len() {
            return Err(CodecError::UnexpectedEof("deflate stored block"));
        }
        out.extend_from_slice(&self.data[self.byte_pos..self.byte_pos + count]);
        self.byte_pos += count;
        Ok(())
    }

    fn bytes_consumed(&self) -> usize {
        self.byte_pos - (self.bit_count / 8) as usize
    }
}

const MAX_BITS: usize = 15;
const MAX_INFLATE_BYTES: usize = 256 * 1024 * 1024;

const PREFIX_BITS: usize = 9;
const PREFIX_COUNT: usize = 1 << PREFIX_BITS;

struct HuffmanTable {
    prefixes: [(u16, u8); PREFIX_COUNT],
    counts: [u16; MAX_BITS + 1],
    symbols: Vec<u16>,
    max_len: usize,
}

impl HuffmanTable {
    fn from_lengths(lengths: &[u8]) -> Result<Self, CodecError> {
        let mut counts = [0u16; MAX_BITS + 1];
        let mut max_len = 0usize;
        for &len in lengths {
            let l = len as usize;
            if l > MAX_BITS {
                return Err(CodecError::InvalidFormat(format!(
                    "huffman code length {l} > {MAX_BITS}"
                )));
            }
            if l > 0 {
                counts[l] += 1;
                if l > max_len {
                    max_len = l;
                }
            }
        }

        // Reject over-subscribed Huffman code length tables so decode can never index OOB.
        let mut left: i32 = 1;
        for bits in 1..=MAX_BITS {
            left = (left << 1) - i32::from(counts[bits]);
            if left < 0 {
                return Err(CodecError::InvalidFormat(
                    "over-subscribed huffman code length table".into(),
                ));
            }
        }

        let mut offsets = [0u16; MAX_BITS + 1];
        let mut total = 0u16;
        for bits in 1..=MAX_BITS {
            offsets[bits] = total;
            total += counts[bits];
        }

        let mut symbols = vec![0u16; total as usize];
        for (sym, &len) in lengths.iter().enumerate() {
            let l = len as usize;
            if l > 0 {
                let idx = offsets[l] as usize;
                symbols[idx] = sym as u16;
                offsets[l] += 1;
            }
        }

        // The bit reader presents the first bit in the least significant
        // position. Replicate short codes across all unused prefix bits.
        let mut prefixes = [(0, 0); PREFIX_COUNT];
        let mut code = 0usize;
        let mut index = 0;
        for (len, &count) in counts.iter().enumerate().take(PREFIX_BITS + 1).skip(1) {
            for _ in 0..count {
                let key = code.reverse_bits() >> (usize::BITS as usize - len);
                for slot in prefixes[key..].iter_mut().step_by(1 << len) {
                    *slot = (symbols[index], len as u8);
                }
                index += 1;
                code += 1;
            }
            code <<= 1;
        }
        Ok(Self {
            prefixes,
            counts,
            symbols,
            max_len,
        })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> Result<u16, CodecError> {
        br.fill(PREFIX_BITS as u32);
        let (symbol, bits) = self.prefixes[br.bit_buf as usize & (PREFIX_COUNT - 1)];
        let bits = u32::from(bits);
        if bits != 0 && br.bit_count >= bits {
            br.bit_buf >>= bits;
            br.bit_count -= bits;
            return Ok(symbol);
        }
        self.decode_bitwise(br)
    }

    fn decode_bitwise(&self, br: &mut BitReader<'_>) -> Result<u16, CodecError> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..=self.max_len {
            code |= br.read_bits(1)? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                let sym_idx = index + (code - first);
                if sym_idx < 0 {
                    return Err(CodecError::InvalidFormat("invalid huffman code".into()));
                }
                return self
                    .symbols
                    .get(sym_idx as usize)
                    .copied()
                    .ok_or_else(|| CodecError::InvalidFormat("invalid huffman code".into()));
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(CodecError::InvalidFormat("invalid huffman code".into()))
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
const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

fn fixed_tables() -> (HuffmanTable, HuffmanTable) {
    let mut lit_lens = [0u8; 288];
    for b in &mut lit_lens[0..=143] {
        *b = 8;
    }
    for b in &mut lit_lens[144..=255] {
        *b = 9;
    }
    for b in &mut lit_lens[256..=279] {
        *b = 7;
    }
    for b in &mut lit_lens[280..=287] {
        *b = 8;
    }
    let dist_lens = [5u8; 32];
    (
        HuffmanTable::from_lengths(&lit_lens).unwrap(),
        HuffmanTable::from_lengths(&dist_lens).unwrap(),
    )
}

fn read_dynamic_tables(br: &mut BitReader<'_>) -> Result<(HuffmanTable, HuffmanTable), CodecError> {
    let hlit = br.read_bits(5)? as usize + 257;
    let hdist = br.read_bits(5)? as usize + 1;
    let hclen = br.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err(CodecError::InvalidFormat(
            "invalid dynamic huffman header counts".into(),
        ));
    }

    let mut cl_lens = [0u8; 19];
    for i in 0..hclen {
        cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
    }
    let cl_table = HuffmanTable::from_lengths(&cl_lens)?;

    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let sym = cl_table.decode(br)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let prev = *lengths.last().ok_or_else(|| {
                    CodecError::InvalidFormat("repeat code 16 with no previous length".into())
                })?;
                let rep = br.read_bits(2)? as usize + 3;
                for _ in 0..rep {
                    lengths.push(prev);
                }
            }
            17 => {
                let rep = br.read_bits(3)? as usize + 3;
                lengths.resize(lengths.len() + rep, 0);
            }
            18 => {
                let rep = br.read_bits(7)? as usize + 11;
                lengths.resize(lengths.len() + rep, 0);
            }
            _ => {
                return Err(CodecError::InvalidFormat(format!(
                    "unexpected code-length symbol {sym}"
                )));
            }
        }
    }
    if lengths.len() > total {
        return Err(CodecError::InvalidFormat(
            "code length sequence exceeded hlit+hdist".into(),
        ));
    }

    let lit = HuffmanTable::from_lengths(&lengths[..hlit])?;
    let dist = HuffmanTable::from_lengths(&lengths[hlit..])?;
    Ok((lit, dist))
}

fn decode_huffman_block(
    br: &mut BitReader<'_>,
    lit_table: &HuffmanTable,
    dist_table: &HuffmanTable,
    out: &mut Vec<u8>,
) -> Result<(), CodecError> {
    loop {
        let sym = lit_table.decode(br)?;
        match sym {
            0..=255 => {
                if out.len() >= MAX_INFLATE_BYTES {
                    return Err(CodecError::InvalidFormat(
                        "deflate output exceeded safety cap".into(),
                    ));
                }
                out.push(sym as u8);
            }
            256 => return Ok(()),
            257..=285 => {
                let idx = (sym - 257) as usize;
                let extra = u32::from(LEN_EXTRA[idx]);
                let length = usize::from(LEN_BASE[idx]) + br.read_bits(extra)? as usize;

                let dsym = dist_table.decode(br)? as usize;
                if dsym >= 30 {
                    return Err(CodecError::InvalidFormat(format!(
                        "invalid distance symbol {dsym}"
                    )));
                }
                let dextra = u32::from(DIST_EXTRA[dsym]);
                let dist = usize::from(DIST_BASE[dsym]) + br.read_bits(dextra)? as usize;
                if dist == 0 || dist > out.len() {
                    return Err(CodecError::InvalidFormat(format!(
                        "distance {dist} exceeds output length {}",
                        out.len()
                    )));
                }
                if out.len().saturating_add(length) > MAX_INFLATE_BYTES {
                    return Err(CodecError::InvalidFormat(
                        "deflate output exceeded safety cap".into(),
                    ));
                }
                out.reserve(length);
                let start = out.len() - dist;
                for i in 0..length {
                    let b = out[start + i];
                    out.push(b);
                }
            }
            _ => {
                return Err(CodecError::InvalidFormat(format!(
                    "invalid literal/length symbol {sym}"
                )));
            }
        }
    }
}

/// Inflate raw RFC 1951 deflate stream, returning `(output, bytes_consumed)`.
pub fn inflate_raw_with_consumed(input: &[u8]) -> Result<(Vec<u8>, usize), CodecError> {
    let mut br = BitReader::new(input);
    let mut out = Vec::new();
    let mut fixed_cache: Option<(HuffmanTable, HuffmanTable)> = None;

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                br.align_to_byte();
                let len = br.read_aligned_u16()?;
                let nlen = br.read_aligned_u16()?;
                if len != !nlen {
                    return Err(CodecError::InvalidFormat(
                        "stored block len/nlen mismatch".into(),
                    ));
                }
                if out.len().saturating_add(usize::from(len)) > MAX_INFLATE_BYTES {
                    return Err(CodecError::InvalidFormat(
                        "deflate output exceeded safety cap".into(),
                    ));
                }
                br.read_aligned_bytes(usize::from(len), &mut out)?;
            }
            1 => {
                let (lt, dt) = fixed_cache.get_or_insert_with(fixed_tables);
                decode_huffman_block(&mut br, lt, dt, &mut out)?;
            }
            2 => {
                let (lt, dt) = read_dynamic_tables(&mut br)?;
                decode_huffman_block(&mut br, &lt, &dt, &mut out)?;
            }
            _ => {
                return Err(CodecError::InvalidFormat(
                    "reserved deflate block type 3".into(),
                ));
            }
        }
        if bfinal != 0 {
            break;
        }
    }

    br.align_to_byte();
    Ok((out, br.bytes_consumed()))
}
/// Compute Adler-32 checksum (RFC 1950).
pub fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for chunk in data.chunks(5552) {
        for &b in chunk {
            s1 += u32::from(b);
            s2 += s1;
        }
        s1 %= MOD;
        s2 %= MOD;
    }
    (s2 << 16) | s1
}
/// Inflate raw RFC 1951 deflate stream.
pub fn inflate_raw(input: &[u8]) -> Result<Vec<u8>, CodecError> {
    Ok(inflate_raw_with_consumed(input)?.0)
}

/// Decompress RFC 1950 zlib stream, returning `(output, bytes_consumed)`.
pub fn zlib_decompress_with_consumed(input: &[u8]) -> Result<(Vec<u8>, usize), CodecError> {
    if input.len() < 6 {
        return Err(CodecError::UnexpectedEof("zlib header"));
    }
    let cmf = input[0];
    let flg = input[1];
    if (cmf & 0x0F) != 8 {
        return Err(CodecError::InvalidFormat(format!(
            "unsupported zlib compression method {}",
            cmf & 0x0F
        )));
    }
    if ((u16::from(cmf) << 8) | u16::from(flg)) % 31 != 0 {
        return Err(CodecError::InvalidFormat(
            "zlib header FCHECK failed".into(),
        ));
    }
    if (flg & 0x20) != 0 {
        return Err(CodecError::Unsupported("zlib preset dictionary".into()));
    }

    let (out, raw_consumed) = inflate_raw_with_consumed(&input[2..])?;
    let adler_off = 2 + raw_consumed;
    if adler_off + 4 > input.len() {
        return Err(CodecError::UnexpectedEof("zlib adler32 trailer"));
    }
    let expected = u32::from_be_bytes(input[adler_off..adler_off + 4].try_into().unwrap());
    let actual = adler32(&out);
    if expected != actual {
        return Err(CodecError::ChecksumMismatch { expected, actual });
    }
    Ok((out, adler_off + 4))
}

/// Decompress RFC 1950 zlib stream.
pub fn zlib_decompress(input: &[u8]) -> Result<Vec<u8>, CodecError> {
    Ok(zlib_decompress_with_consumed(input)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_codes_match_bitwise_decoder_even_at_eof() {
        let (lit, dist) = fixed_tables();
        let long =
            HuffmanTable::from_lengths(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 15])
                .unwrap();
        for table in [&lit, &dist, &long] {
            for word in 0..=u16::MAX {
                let bytes = word.to_le_bytes();
                for data in [&bytes[..], &bytes[..1]] {
                    let mut fast = BitReader::new(data);
                    let mut slow = BitReader::new(data);
                    assert_eq!(
                        table.decode(&mut fast).ok(),
                        table.decode_bitwise(&mut slow).ok()
                    );
                    assert_eq!(
                        fast.byte_pos * 8 - fast.bit_count as usize,
                        slow.byte_pos * 8 - slow.bit_count as usize
                    );
                }
            }
        }
    }
}
