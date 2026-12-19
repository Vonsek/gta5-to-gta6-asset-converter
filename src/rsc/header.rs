//! RSC8 loose-file header, store version table, 4-chunk layout, and zlib framing.

use crate::codec::deflate::zlib_compress;
use crate::codec::inflate::zlib_decompress_with_consumed;
use crate::rsc::{ALIGN, BIG_CHUNK_UNIT, RscError, align_up, decode_sys_ptr, read_u64};

/// `'RSC8'` in little-endian (`0x38435352`).
pub const RSC8_MAGIC: u32 = 0x3843_5352;
/// Unencrypted flag byte at header `+5`.
pub const RSC8_FLAG_UNENCRYPTED: u8 = 0x1F;

/// Known RAGE9 resource store types and their required version numbers (spec §1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Drawable,           // .zdr = 177
    Fragment,           // .zft = 98
    DrawableDictionary, // .zdd = 177
    TextureDictionary,  // .ztd = 3
    StaticBounds,       // .zbn = 47
    MapData,            // .zmap = 122
    MapTypes,           // .ztyp = 122 (0x7A, MapTypesStore accepts any nonzero version)
}

impl ResourceKind {
    pub const fn version(self) -> u8 {
        match self {
            ResourceKind::Drawable => 177,
            ResourceKind::Fragment => 98,
            ResourceKind::DrawableDictionary => 177,
            ResourceKind::TextureDictionary => 3,
            ResourceKind::StaticBounds => 47,
            ResourceKind::MapData | ResourceKind::MapTypes => 0x7A,
        }
    }

    pub const fn ext(self) -> &'static str {
        match self {
            ResourceKind::Drawable => "zdr",
            ResourceKind::Fragment => "zft",
            ResourceKind::DrawableDictionary => "zdd",
            ResourceKind::TextureDictionary => "ztd",
            ResourceKind::StaticBounds => "zbn",
            ResourceKind::MapData => "zmap",
            ResourceKind::MapTypes => "ztyp",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            ResourceKind::Drawable => "Drawable",
            ResourceKind::Fragment => "Fragment",
            ResourceKind::DrawableDictionary => "DrawableDictionary",
            ResourceKind::TextureDictionary => "TextureDictionary",
            ResourceKind::StaticBounds => "StaticBounds",
            ResourceKind::MapData => "MapData",
            ResourceKind::MapTypes => "MapTypes",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "zdr" | "ydr" => Some(ResourceKind::Drawable),
            "zft" | "yft" => Some(ResourceKind::Fragment),
            "zdd" | "ydd" => Some(ResourceKind::DrawableDictionary),
            "ztd" | "ytd" => Some(ResourceKind::TextureDictionary),
            "zbn" | "ybn" => Some(ResourceKind::StaticBounds),
            "zmap" | "ymap" => Some(ResourceKind::MapData),
            "ztyp" | "ytyp" | "ityp" => Some(ResourceKind::MapTypes),
            _ => None,
        }
    }
}

/// Decoded 16-byte `RSC8` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rsc8Header {
    pub version: u8,
    pub flags: u8,
    pub d0: u32,
    pub d1: u32,
}

impl Rsc8Header {
    /// Construct an unencrypted `RSC8` header from segment byte sizes (must be 16-aligned).
    pub fn from_sizes(version: u8, sys_size: usize, gfx_size: usize) -> Result<Self, RscError> {
        if version == 0 {
            return Err(RscError::InvalidHeader("version must be non-zero".into()));
        }
        if !sys_size.is_multiple_of(ALIGN) || !gfx_size.is_multiple_of(ALIGN) {
            return Err(RscError::InvalidHeader(format!(
                "segment sizes must be 16-byte aligned (sys={sys_size}, gfx={gfx_size})"
            )));
        }
        // System big chunk fits in bits 16..30 (max 2 GiB - 64 KiB).
        if sys_size >= 0x8000_0000 {
            return Err(RscError::SegmentTooLarge {
                segment: "system",
                size: sys_size,
            });
        }
        // Graphics big chunk fits in bits 16..31 (max 4 GiB - 64 KiB).
        if gfx_size as u64 >= 0x1_0000_0000 {
            return Err(RscError::SegmentTooLarge {
                segment: "graphics",
                size: gfx_size,
            });
        }

        let sys_big = (sys_size & 0x7FFF_0000) as u32;
        let sys_tail = (sys_size & 0xFFF0) as u32;
        let gfx_big = ((gfx_size as u64) & 0xFFFF_0000) as u32;
        let gfx_tail = (gfx_size & 0xFFF0) as u32;

        let d0 = sys_big | sys_tail | u32::from((version >> 4) & 0xF);
        let d1 = gfx_big | gfx_tail | u32::from(version & 0xF);
        Ok(Self {
            version,
            flags: RSC8_FLAG_UNENCRYPTED,
            d0,
            d1,
        })
    }

    pub fn sys_big_size(&self) -> usize {
        (self.d0 & 0x7FFF_0000) as usize
    }

    pub fn sys_tail_size(&self) -> usize {
        (self.d0 & 0xFFF0) as usize
    }

    pub fn gfx_big_size(&self) -> usize {
        ((self.d1 >> 16) << 16) as usize
    }

    pub fn gfx_tail_size(&self) -> usize {
        (self.d1 & 0xFFF0) as usize
    }

    pub fn sys_total_size(&self) -> usize {
        self.sys_big_size() + self.sys_tail_size()
    }

    pub fn gfx_total_size(&self) -> usize {
        self.gfx_big_size() + self.gfx_tail_size()
    }

    pub fn sys_chunk_count(&self) -> u8 {
        u8::from(self.sys_big_size() > 0) + u8::from(self.sys_tail_size() > 0)
    }

    pub fn gfx_chunk_count(&self) -> u8 {
        u8::from(self.gfx_big_size() > 0) + u8::from(self.gfx_tail_size() > 0)
    }

    pub fn chunk_sizes(&self) -> [usize; 4] {
        [
            self.sys_big_size(),
            self.sys_tail_size(),
            self.gfx_big_size(),
            self.gfx_tail_size(),
        ]
    }

    pub fn to_bytes(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&RSC8_MAGIC.to_le_bytes());
        let ver_word = (u32::from(self.flags) << 8) | u32::from(self.version);
        out[4..8].copy_from_slice(&ver_word.to_le_bytes());
        out[8..12].copy_from_slice(&self.d0.to_le_bytes());
        out[12..16].copy_from_slice(&self.d1.to_le_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, RscError> {
        if bytes.len() < 16 {
            return Err(RscError::InvalidHeader("file shorter than 16 bytes".into()));
        }
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        if magic != RSC8_MAGIC {
            return Err(RscError::BadMagic);
        }
        let version = bytes[4];
        let flags = bytes[5];
        if version == 0 {
            return Err(RscError::InvalidHeader("version byte is 0".into()));
        }
        let d0 = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let d1 = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
        let check_ver = (((d0 & 0xF) << 4) | (d1 & 0xF)) as u8;
        if check_ver != version {
            return Err(RscError::InvalidHeader(format!(
                "version nibble mismatch: header byte +4 is {version}, d0/d1 nibbles give {check_ver}"
            )));
        }
        Ok(Self {
            version,
            flags,
            d0,
            d1,
        })
    }

    pub fn validate_kind(&self, kind: ResourceKind) -> Result<(), RscError> {
        if self.version != kind.version() {
            return Err(RscError::VersionMismatch {
                kind: kind.name(),
                expected: kind.version(),
                actual: self.version,
            });
        }
        Ok(())
    }
}

/// Decoded RSC8 resource container (virtual system + graphics segments).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rsc8Container {
    pub header: Rsc8Header,
    pub sys: Vec<u8>,
    pub gfx: Vec<u8>,
}

/// Split a segment into `(big_chunk, tail_chunk)` using the 64 KiB / 16-byte rule (spec §1.4).
pub fn split_segment_chunks(seg: &[u8]) -> (&[u8], &[u8]) {
    let big_len = (seg.len() / BIG_CHUNK_UNIT) * BIG_CHUNK_UNIT;
    (&seg[..big_len], &seg[big_len..])
}

/// Inspect the 16-byte page map header pointed to by root `+0x08` (`+8` sys chunks, `+9` gfx chunks).
pub fn read_page_map_counts(sys: &[u8]) -> Option<(usize, u8, u8)> {
    if sys.len() < 16 {
        return None;
    }
    let pm_off = decode_sys_ptr(read_u64(sys, 8), sys.len())?;
    if pm_off + 16 > sys.len() {
        return None;
    }
    Some((pm_off, sys[pm_off + 8], sys[pm_off + 9]))
}

/// Update the page map chunk counts at root `+0x08` to match the segment sizes.
pub fn patch_page_map_counts(sys: &mut [u8], header: &Rsc8Header) -> bool {
    if sys.len() < 16 {
        return false;
    }
    let Some(pm_off) = decode_sys_ptr(read_u64(sys, 8), sys.len()) else {
        return false;
    };
    if pm_off + 16 > sys.len() {
        return false;
    }
    sys[pm_off + 8] = header.sys_chunk_count();
    sys[pm_off + 9] = header.gfx_chunk_count();
    true
}

impl Rsc8Container {
    /// Build a container from raw `sys` and `gfx` segments (padding to 16-byte alignment).
    pub fn from_segments(
        version: u8,
        mut sys: Vec<u8>,
        mut gfx: Vec<u8>,
    ) -> Result<Self, RscError> {
        let sys_aligned = align_up(sys.len(), ALIGN);
        sys.resize(sys_aligned, 0);
        let gfx_aligned = align_up(gfx.len(), ALIGN);
        gfx.resize(gfx_aligned, 0);
        let header = Rsc8Header::from_sizes(version, sys.len(), gfx.len())?;
        patch_page_map_counts(&mut sys, &header);
        Ok(Self { header, sys, gfx })
    }

    /// Encode to a loose `RSC8` file: 16-byte header + 16-byte-aligned zlib streams per non-empty chunk.
    pub fn to_rsc8_bytes(&self) -> Result<Vec<u8>, RscError> {
        let mut out = Vec::with_capacity(16 + (self.sys.len() + self.gfx.len()) / 2);
        out.extend_from_slice(&self.header.to_bytes());

        let (sys_big, sys_tail) = split_segment_chunks(&self.sys);
        let (gfx_big, gfx_tail) = split_segment_chunks(&self.gfx);

        for chunk in [sys_big, sys_tail, gfx_big, gfx_tail] {
            if chunk.is_empty() {
                continue;
            }
            let pad = align_up(out.len(), ALIGN) - out.len();
            out.resize(out.len() + pad, 0);
            let compressed = zlib_compress(chunk);
            out.extend_from_slice(&compressed);
        }

        // Pad final file length to 16 bytes for clean alignment.
        let final_len = align_up(out.len(), ALIGN);
        out.resize(final_len, 0);
        Ok(out)
    }

    /// Encode to a loose **uncompressed** `RSC8` file: `[16-byte RSC8 header] + [raw sys bytes] + [raw gfx bytes]`.
    ///
    /// Live RAGE9 verification (`REPORT_LIVE_STEPS12_QA.md`) confirmed that loose files registered
    /// via `str_register_individual_file` bypass RPF9 zlib decompression and map the payload directly
    /// after the 16-byte `RSC8` header.
    pub fn to_rsc8_bytes_uncompressed(&self) -> Result<Vec<u8>, RscError> {
        let mut out = Vec::with_capacity(16 + self.sys.len() + self.gfx.len());
        out.extend_from_slice(&self.header.to_bytes());
        out.extend_from_slice(&self.sys);
        out.extend_from_slice(&self.gfx);
        Ok(out)
    }

    /// Decode a loose `RSC8` file (either uncompressed `[hdr][sys][gfx]` or RPF-style zlib-chunked)
    /// back into header + inflated `sys` and `gfx` segments.
    pub fn from_rsc8_bytes(data: &[u8]) -> Result<Self, RscError> {
        let header = Rsc8Header::from_bytes(data)?;
        let sys_total = header.sys_total_size();
        let gfx_total = header.gfx_total_size();
        let uncompressed_len = 16usize
            .checked_add(sys_total)
            .and_then(|v| v.checked_add(gfx_total));

        // Fast path: loose uncompressed RSC8 (`16 + sys_total + gfx_total == data.len()`).
        // Verify payload does not start with a valid zlib header (or fall back to uncompressed if
        // zlib decoding does not match).
        if uncompressed_len == Some(data.len()) {
            let looks_zlib = data.len() >= 18
                && data[16] == 0x78
                && (((u16::from(data[16]) << 8) | u16::from(data[17])) % 31 == 0);
            if !looks_zlib {
                let sys = data[16..16 + sys_total].to_vec();
                let gfx = data[16 + sys_total..16 + sys_total + gfx_total].to_vec();
                return Ok(Self { header, sys, gfx });
            }
        }

        let expected_sizes = header.chunk_sizes();
        let mut pos = 16usize;

        // Avoid pre-allocating gigabytes from an untrusted header on a truncated file.
        let cap_hint = data.len().saturating_mul(16);
        let mut sys = Vec::with_capacity(sys_total.min(cap_hint));
        let mut gfx = Vec::with_capacity(gfx_total.min(cap_hint));

        for (idx, &expected) in expected_sizes.iter().enumerate() {
            if expected == 0 {
                continue;
            }
            pos = align_up(pos, ALIGN);
            if pos >= data.len() {
                if uncompressed_len == Some(data.len()) {
                    return Ok(Self {
                        header,
                        sys: data[16..16 + sys_total].to_vec(),
                        gfx: data[16 + sys_total..16 + sys_total + gfx_total].to_vec(),
                    });
                }
                return Err(RscError::InvalidHeader(format!(
                    "truncated RSC8 chunk {idx} at offset {pos:#x}"
                )));
            }
            let (inflated, consumed) = match zlib_decompress_with_consumed(&data[pos..]) {
                Ok(v) => v,
                Err(_) if uncompressed_len == Some(data.len()) => {
                    return Ok(Self {
                        header,
                        sys: data[16..16 + sys_total].to_vec(),
                        gfx: data[16 + sys_total..16 + sys_total + gfx_total].to_vec(),
                    });
                }
                Err(e) => return Err(e.into()),
            };
            if inflated.len() != expected {
                return Err(RscError::InvalidHeader(format!(
                    "chunk {idx} inflated size {} != header size {expected}",
                    inflated.len()
                )));
            }
            pos += consumed;
            if idx < 2 {
                sys.extend_from_slice(&inflated);
            } else {
                gfx.extend_from_slice(&inflated);
            }
        }

        Ok(Self { header, sys, gfx })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsc8_header_and_container_roundtrip() {
        let mut sys = vec![0u8; 70_224]; // 65536 big + 4688 tail
        // Put page map at 0x100
        sys[8..16].copy_from_slice(&(0x5000_0100u64).to_le_bytes());
        for i in (0x200..sys.len()).step_by(32) {
            sys[i] = (i & 0xFF) as u8;
        }
        let mut gfx = vec![0u8; 131_072]; // 2*65536 big + 0 tail
        for i in (0..gfx.len()).step_by(64) {
            gfx[i] = 0x42;
        }

        let container = Rsc8Container::from_segments(ResourceKind::Fragment.version(), sys, gfx)
            .expect("build container");
        assert_eq!(container.header.sys_big_size(), 65_536);
        assert_eq!(container.header.sys_tail_size(), 4_688);
        assert_eq!(container.header.gfx_big_size(), 131_072);
        assert_eq!(container.header.gfx_tail_size(), 0);
        assert_eq!(container.header.sys_chunk_count(), 2);
        assert_eq!(container.header.gfx_chunk_count(), 1);

        let encoded = container.to_rsc8_bytes().expect("encode");
        assert!(
            encoded.len() < container.sys.len() + container.gfx.len(),
            "loose RSC8 must compress smaller than raw payload (spec §1.3)"
        );

        let decoded = Rsc8Container::from_rsc8_bytes(&encoded).expect("decode");
        assert_eq!(decoded.header, container.header);
        assert_eq!(decoded.sys, container.sys);
        assert_eq!(decoded.gfx, container.gfx);

        let raw_encoded = container
            .to_rsc8_bytes_uncompressed()
            .expect("encode uncompressed");
        assert_eq!(
            raw_encoded.len(),
            16 + container.sys.len() + container.gfx.len()
        );
        let raw_decoded =
            Rsc8Container::from_rsc8_bytes(&raw_encoded).expect("decode uncompressed");
        assert_eq!(raw_decoded.header, container.header);
        assert_eq!(raw_decoded.sys, container.sys);
        assert_eq!(raw_decoded.gfx, container.gfx);
    }
}
