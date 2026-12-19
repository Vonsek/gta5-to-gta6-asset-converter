//! Clean-room AMD Gfx10 / RDNA2 (RbPlus) console surface tiling, de-tiling, and mip-tail layout.
//!
//! Supports `SW_4KB_S` (4 KiB tiles) and `SW_64KB_D` (64 KiB tiles, RDNA2 RbPlus bit order) for
//! 1-, 2-, 4-, 8-, and 16-byte elements (uncompressed pixels and 4x4 BCn blocks).

use crate::texture::TextureError;

/// DXGI texture formats supported by RAGE9 `.ttpf` pools.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum DxgiFormat {
    R16G16B16A16Float,
    R16G16B16A16Unorm,
    R8G8B8A8Unorm,
    R8G8B8A8UnormSrgb,
    R16Float,
    R8Unorm,
    A8Unorm,
    Bc1Unorm,
    Bc1UnormSrgb,
    Bc2Unorm,
    Bc3Unorm,
    Bc3UnormSrgb,
    Bc4Unorm,
    Bc5Unorm,
    B8G8R8A8Unorm,
    B8G8R8A8UnormSrgb,
    Bc6hUf16,
    Bc6hSf16,
    Bc7Unorm,
    Bc7UnormSrgb,
    Unknown(u8),
}

impl DxgiFormat {
    /// Convert from raw 7-bit DXGI format code stored in ETPF records.
    pub const fn from_dxgi(code: u8) -> Self {
        match code {
            10 => Self::R16G16B16A16Float,
            11 => Self::R16G16B16A16Unorm,
            28 => Self::R8G8B8A8Unorm,
            29 => Self::R8G8B8A8UnormSrgb,
            54 => Self::R16Float,
            61 => Self::R8Unorm,
            65 => Self::A8Unorm,
            71 => Self::Bc1Unorm,
            72 => Self::Bc1UnormSrgb,
            74 => Self::Bc2Unorm,
            77 => Self::Bc3Unorm,
            78 => Self::Bc3UnormSrgb,
            80 => Self::Bc4Unorm,
            83 => Self::Bc5Unorm,
            87 => Self::B8G8R8A8Unorm,
            91 => Self::B8G8R8A8UnormSrgb,
            95 => Self::Bc6hUf16,
            96 => Self::Bc6hSf16,
            98 => Self::Bc7Unorm,
            99 => Self::Bc7UnormSrgb,
            other => Self::Unknown(other),
        }
    }

    /// Convert to raw DXGI format code.
    pub const fn to_dxgi(self) -> u8 {
        match self {
            Self::R16G16B16A16Float => 10,
            Self::R16G16B16A16Unorm => 11,
            Self::R8G8B8A8Unorm => 28,
            Self::R8G8B8A8UnormSrgb => 29,
            Self::R16Float => 54,
            Self::R8Unorm => 61,
            Self::A8Unorm => 65,
            Self::Bc1Unorm => 71,
            Self::Bc1UnormSrgb => 72,
            Self::Bc2Unorm => 74,
            Self::Bc3Unorm => 77,
            Self::Bc3UnormSrgb => 78,
            Self::Bc4Unorm => 80,
            Self::Bc5Unorm => 83,
            Self::B8G8R8A8Unorm => 87,
            Self::B8G8R8A8UnormSrgb => 91,
            Self::Bc6hUf16 => 95,
            Self::Bc6hSf16 => 96,
            Self::Bc7Unorm => 98,
            Self::Bc7UnormSrgb => 99,
            Self::Unknown(v) => v,
        }
    }

    /// Bytes per surface element (pixel for uncompressed, 4x4 block for BCn).
    pub const fn element_bytes(self) -> Option<usize> {
        match self {
            Self::R8Unorm | Self::A8Unorm => Some(1),
            Self::R16Float => Some(2),
            Self::R8G8B8A8Unorm
            | Self::R8G8B8A8UnormSrgb
            | Self::B8G8R8A8Unorm
            | Self::B8G8R8A8UnormSrgb => Some(4),
            Self::R16G16B16A16Float
            | Self::R16G16B16A16Unorm
            | Self::Bc1Unorm
            | Self::Bc1UnormSrgb
            | Self::Bc4Unorm => Some(8),
            Self::Bc2Unorm
            | Self::Bc3Unorm
            | Self::Bc3UnormSrgb
            | Self::Bc5Unorm
            | Self::Bc6hUf16
            | Self::Bc6hSf16
            | Self::Bc7Unorm
            | Self::Bc7UnormSrgb => Some(16),
            Self::Unknown(_) => None,
        }
    }

    /// Block width/height in texels (4 for BCn, 1 for uncompressed).
    pub const fn block_dim(self) -> u32 {
        match self {
            Self::Bc1Unorm
            | Self::Bc1UnormSrgb
            | Self::Bc2Unorm
            | Self::Bc3Unorm
            | Self::Bc3UnormSrgb
            | Self::Bc4Unorm
            | Self::Bc5Unorm
            | Self::Bc6hUf16
            | Self::Bc6hSf16
            | Self::Bc7Unorm
            | Self::Bc7UnormSrgb => 4,
            _ => 1,
        }
    }

    /// Linear byte size of one 2D mip level.
    pub fn mip_linear_bytes(self, width: u32, height: u32) -> Option<usize> {
        let elem = self.element_bytes()?;
        let bd = self.block_dim();
        let ew = width.max(1).div_ceil(bd) as usize;
        let eh = height.max(1).div_ceil(bd) as usize;
        ew.checked_mul(eh)?.checked_mul(elem)
    }
}

/// Gfx10 micro-tile family used by 2D `.ttpf` surfaces.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum TileMode {
    /// 4 KiB tile (`SW_4KB_S`), ETPF descriptor `mode` with `(mode >> 1) & 0xF` in `1..=3`.
    Sw4KbS,
    /// 64 KiB tile (`SW_64KB_D`, RDNA2/RbPlus), ETPF descriptor `mode` with `(mode >> 1) & 0xF == 0`.
    Sw64KbD,
}

impl TileMode {
    /// Decode from the 9-bit ETPF `mode` field (`b >> 23`).
    pub const fn from_etpf_mode(mode: u16) -> Result<Self, TextureError> {
        match (mode >> 1) & 0xF {
            0 => Ok(Self::Sw64KbD),
            1..=3 => Ok(Self::Sw4KbS),
            _ => Err(TextureError::UnsupportedTileMode(mode)),
        }
    }

    /// Tile size in bytes (4096 or 65536).
    pub const fn tile_bytes(self) -> usize {
        match self {
            Self::Sw4KbS => 4096,
            Self::Sw64KbD => 65536,
        }
    }

    /// Maximum number of tail slots in a single shared mip-tail tile.
    pub const fn max_tail_mips(self) -> u32 {
        match self {
            Self::Sw4KbS => 8,
            Self::Sw64KbD => 12,
        }
    }

    /// Tile dimensions `(tile_w, tile_h)` in surface elements for a given `element_bytes`.
    pub const fn tile_dims(self, element_bytes: usize) -> Option<(u32, u32)> {
        match (self, element_bytes) {
            (Self::Sw4KbS, 1) => Some((64, 64)),
            (Self::Sw4KbS, 2) => Some((64, 32)),
            (Self::Sw4KbS, 4) => Some((32, 32)),
            (Self::Sw4KbS, 8) => Some((32, 16)),
            (Self::Sw4KbS, 16) => Some((16, 16)),
            (Self::Sw64KbD, 1) => Some((256, 256)),
            (Self::Sw64KbD, 2) => Some((256, 128)),
            (Self::Sw64KbD, 4) => Some((128, 128)),
            (Self::Sw64KbD, 8) => Some((128, 64)),
            (Self::Sw64KbD, 16) => Some((64, 64)),
            _ => None,
        }
    }
}

/// Pick the standard tile mode for a new 2D texture (matches stock pool conventions).
pub fn choose_tile_mode(width: u32, height: u32, format: DxgiFormat) -> TileMode {
    let mip0 = format.mip_linear_bytes(width, height).unwrap_or(0);
    if (format.block_dim() == 4 && mip0 > 524_288) || (format.block_dim() != 4 && mip0 >= 65_536) {
        TileMode::Sw64KbD
    } else {
        TileMode::Sw4KbS
    }
}

/// One bit source in an intra-tile swizzle address: positive = X bit `(v - 1)`, negative = Y bit `(-v - 1)`.
type BitAxis = i8;

/// Standard AMD Gfx10 / RDNA2 (RbPlus) intra-tile element address bit tables.
///
/// Each slice maps address bits `bpp_log2 .. tile_log2` to either an X bit (`+1..`) or Y bit (`-1..`).
/// For 64 KiB 4 BPP (`SW_64KB_D`), RDNA2/RbPlus uses `(X2, Y2)` at bits 6..7.
fn intra_tile_bit_order(mode: TileMode, element_bytes: usize) -> Option<&'static [BitAxis]> {
    // Bit 0 is +1 (X0) or -1 (Y0), bit 1 is +2 (X1) or -2 (Y1), etc.
    match (mode, element_bytes) {
        // SW_4KB_S (12 address bits total)
        (TileMode::Sw4KbS, 1) => Some(&[1, 2, 3, 4, -1, -2, -3, -4, -5, 5, -6, 6]),
        (TileMode::Sw4KbS, 2) => Some(&[1, 2, 3, -1, -2, -3, 4, -4, 5, -5, 6]),
        (TileMode::Sw4KbS, 4) => Some(&[1, 2, -1, -2, -3, 3, -4, 4, -5, 5]),
        (TileMode::Sw4KbS, 8) => Some(&[1, -1, -2, 2, 3, -3, 4, -4, 5]),
        (TileMode::Sw4KbS, 16) => Some(&[-1, -2, 1, 2, -3, 3, -4, 4]),

        // SW_64KB_D (16 address bits total, RDNA2/RbPlus)
        (TileMode::Sw64KbD, 1) => Some(&[1, 2, 3, -2, -1, -3, 4, -4, -5, 5, -6, 6, -7, 7, -8, 8]),
        (TileMode::Sw64KbD, 2) => Some(&[1, 2, 3, -1, -2, -3, 4, -4, 5, -5, 6, -6, 7, -7, 8]),
        // RDNA2/RbPlus 4 BPP: bits 6..7 are (X2, Y2) = (3, -3)
        (TileMode::Sw64KbD, 4) => Some(&[1, 2, -1, -2, 3, -3, -4, 4, -5, 5, -6, 6, -7, 7]),
        (TileMode::Sw64KbD, 8) => Some(&[1, -1, 2, 3, -2, -3, 4, -4, 5, -5, 6, -6, 7]),
        (TileMode::Sw64KbD, 16) => Some(&[1, -1, 2, -2, -3, 3, -4, 4, -5, 5, -6, 6]),
        _ => None,
    }
}

/// Compute the byte offset of element `(x, y)` inside a single micro-tile.
#[inline]
pub fn intra_tile_byte_offset(mode: TileMode, element_bytes: usize, x: u32, y: u32) -> usize {
    let bits =
        intra_tile_bit_order(mode, element_bytes).expect("validated tile mode and element_bytes");
    let mut elem_idx: usize = 0;
    for (bit_pos, &axis) in bits.iter().enumerate() {
        let bit = if axis > 0 {
            (x >> (axis as u32 - 1)) & 1
        } else {
            (y >> ((-axis) as u32 - 1)) & 1
        };
        elem_idx |= (bit as usize) << bit_pos;
    }
    elem_idx * element_bytes
}

/// Inverse of `intra_tile_byte_offset`: recover `(x, y)` inside a micro-tile from a byte offset.
#[inline]
pub fn intra_tile_coords_from_byte_offset(
    mode: TileMode,
    element_bytes: usize,
    byte_off: usize,
) -> (u32, u32) {
    let bits =
        intra_tile_bit_order(mode, element_bytes).expect("validated tile mode and element_bytes");
    let elem_idx = byte_off / element_bytes;
    let mut x: u32 = 0;
    let mut y: u32 = 0;
    for (bit_pos, &axis) in bits.iter().enumerate() {
        let bit = ((elem_idx >> bit_pos) & 1) as u32;
        if axis > 0 {
            x |= bit << (axis as u32 - 1);
        } else {
            y |= bit << ((-axis) as u32 - 1);
        }
    }
    (x, y)
}

/// Layout of a single mip level inside a tiled `.ttpf` surface allocation.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MipLayout {
    pub level: u32,
    pub width: u32,
    pub height: u32,
    /// Width in surface elements (pixels or 4x4 BC blocks).
    pub elem_width: u32,
    /// Height in surface elements (pixels or 4x4 BC blocks).
    pub elem_height: u32,
    /// Byte offset of this mip's region inside the texture's virtual allocation.
    pub byte_offset: usize,
    /// Byte size of this mip's region (for packed tail mips, this is the shared tail tile size).
    pub region_bytes: usize,
    /// True if this mip lives inside the shared packed mip-tail tile at offset 0.
    pub in_tail: bool,
    /// Element origin `(x, y)` inside the shared tail tile (`(0, 0)` for standalone mips).
    pub tail_origin: (u32, u32),
    /// Linear byte size of the de-tiled mip (`elem_width * elem_height * element_bytes`).
    pub linear_bytes: usize,
}

/// Full tiled layout of a 2D texture surface inside a `.ttpf` pool.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SurfaceLayout {
    pub width: u32,
    pub height: u32,
    pub format: DxgiFormat,
    pub tile_mode: TileMode,
    pub element_bytes: usize,
    pub tile_w: u32,
    pub tile_h: u32,
    pub first_tail_mip: u32,
    pub total_bytes: usize,
    pub mips: Vec<MipLayout>,
}

/// Compute the exact AMD Gfx10 tiled mip-chain layout for a 2D surface.
///
/// Standalone mips are padded to whole tiles and laid out **smallest-first** above the shared
/// packed mip-tail tile (which sits at byte offset 0 whenever at least one mip enters the tail).
pub fn compute_surface_layout(
    width: u32,
    height: u32,
    mip_count: u32,
    format: DxgiFormat,
    tile_mode: TileMode,
) -> Result<SurfaceLayout, TextureError> {
    if width == 0 || height == 0 || mip_count == 0 {
        return Err(TextureError::InvalidDimensions {
            width,
            height,
            mips: mip_count,
        });
    }
    let element_bytes = format
        .element_bytes()
        .ok_or(TextureError::UnsupportedFormat(format.to_dxgi()))?;
    let (tile_w, tile_h) = tile_mode
        .tile_dims(element_bytes)
        .ok_or(TextureError::UnsupportedFormat(format.to_dxgi()))?;
    let tile_bytes = tile_mode.tile_bytes();
    let block_dim = format.block_dim();
    let max_tail = tile_mode.max_tail_mips();

    // Determine which mips fit in the shared packed tail tile.
    let mut mip_dims = Vec::with_capacity(mip_count as usize);
    let mut first_tail = mip_count;
    for level in 0..mip_count {
        let mw = (width >> level).max(1);
        let mh = (height >> level).max(1);
        let ew = mw.div_ceil(block_dim);
        let eh = mh.div_ceil(block_dim);
        let remaining = mip_count - level;
        let fits_tail = remaining <= max_tail && ew <= tile_w / 2 && eh <= tile_h;
        if fits_tail && first_tail == mip_count {
            first_tail = level;
        }
        mip_dims.push((mw, mh, ew, eh));
    }

    let has_tail = first_tail < mip_count;
    let mut cursor: usize = if has_tail { tile_bytes } else { 0 };
    let mut mips = vec![
        MipLayout {
            level: 0,
            width: 0,
            height: 0,
            elem_width: 0,
            elem_height: 0,
            byte_offset: 0,
            region_bytes: 0,
            in_tail: false,
            tail_origin: (0, 0),
            linear_bytes: 0,
        };
        mip_count as usize
    ];

    // Tail mips share the tile at offset 0.
    if has_tail {
        for level in first_tail..mip_count {
            let (mw, mh, ew, eh) = mip_dims[level as usize];
            let k = level - first_tail;
            let m = max_tail - 1 - k;
            let entry_byte_off: usize = if m > 6 {
                16usize << m
            } else {
                (m as usize) << 8
            };
            let origin =
                intra_tile_coords_from_byte_offset(tile_mode, element_bytes, entry_byte_off);
            mips[level as usize] = MipLayout {
                level,
                width: mw,
                height: mh,
                elem_width: ew,
                elem_height: eh,
                byte_offset: 0,
                region_bytes: tile_bytes,
                in_tail: true,
                tail_origin: origin,
                linear_bytes: (ew as usize) * (eh as usize) * element_bytes,
            };
        }
    }

    // Standalone mips are stored smallest-first (from first_tail - 1 down to 0).
    for level in (0..first_tail).rev() {
        let (mw, mh, ew, eh) = mip_dims[level as usize];
        let tiles_x = ew.div_ceil(tile_w) as usize;
        let tiles_y = eh.div_ceil(tile_h) as usize;
        let region = tiles_x * tiles_y * tile_bytes;
        mips[level as usize] = MipLayout {
            level,
            width: mw,
            height: mh,
            elem_width: ew,
            elem_height: eh,
            byte_offset: cursor,
            region_bytes: region,
            in_tail: false,
            tail_origin: (0, 0),
            linear_bytes: (ew as usize) * (eh as usize) * element_bytes,
        };
        cursor += region;
    }

    Ok(SurfaceLayout {
        width,
        height,
        format,
        tile_mode,
        element_bytes,
        tile_w,
        tile_h,
        first_tail_mip: first_tail,
        total_bytes: cursor,
        mips,
    })
}

// Within a tile each output bit belongs to exactly one axis. Cache the
// contributions separately so the pixel loops do two lookups and one OR.
// The largest supported tile is 256 x 256 one-byte elements.
struct TileOffsets {
    columns: [usize; 256],
    rows: [usize; 256],
}

impl TileOffsets {
    fn new(mode: TileMode, elem: usize) -> Self {
        let (w, h) = mode.tile_dims(elem).expect("validated tile dimensions");
        let mut offsets = Self {
            columns: [0; 256],
            rows: [0; 256],
        };
        for x in 0..w {
            offsets.columns[x as usize] = intra_tile_byte_offset(mode, elem, x, 0);
        }
        for y in 0..h {
            offsets.rows[y as usize] = intra_tile_byte_offset(mode, elem, 0, y);
        }
        offsets
    }

    #[inline]
    fn at(&self, x: u32, y: u32) -> usize {
        self.columns[x as usize] | self.rows[y as usize]
    }
}

/// Tile linear mip payloads into a single Gfx10/RDNA2 swizzled surface allocation.
pub fn tile_surface(
    linear_mips: &[Vec<u8>],
    layout: &SurfaceLayout,
) -> Result<Vec<u8>, TextureError> {
    if linear_mips.len() != layout.mips.len() {
        return Err(TextureError::MipCountMismatch {
            expected: layout.mips.len(),
            actual: linear_mips.len(),
        });
    }
    let elem = layout.element_bytes;
    let offsets = TileOffsets::new(layout.tile_mode, elem);
    let tile_bytes = layout.tile_mode.tile_bytes();
    let tw = layout.tile_w;
    let th = layout.tile_h;
    let mut out = vec![0u8; layout.total_bytes];

    for (mip_data, mip) in linear_mips.iter().zip(&layout.mips) {
        if mip_data.len() != mip.linear_bytes {
            return Err(TextureError::InvalidMipPayload {
                level: mip.level,
                expected: mip.linear_bytes,
                actual: mip_data.len(),
            });
        }
        let tiles_x = mip.elem_width.div_ceil(tw) as usize;
        let (ox, oy) = mip.tail_origin;
        for y in 0..mip.elem_height {
            let row_src = (y as usize) * (mip.elem_width as usize) * elem;
            for x in 0..mip.elem_width {
                let src_off = row_src + (x as usize) * elem;
                let dst_off = if mip.in_tail {
                    mip.byte_offset + offsets.at(ox + x, oy + y)
                } else {
                    let tx = (x / tw) as usize;
                    let ty = (y / th) as usize;
                    let lx = x % tw;
                    let ly = y % th;
                    let tile_idx = ty * tiles_x + tx;
                    mip.byte_offset + tile_idx * tile_bytes + offsets.at(lx, ly)
                };
                out[dst_off..dst_off + elem].copy_from_slice(&mip_data[src_off..src_off + elem]);
            }
        }
    }
    Ok(out)
}

/// De-tile a Gfx10/RDNA2 swizzled surface allocation back into linear mip payloads.
pub fn detile_surface(tiled: &[u8], layout: &SurfaceLayout) -> Result<Vec<Vec<u8>>, TextureError> {
    if tiled.len() < layout.total_bytes {
        return Err(TextureError::TruncatedSurface {
            expected: layout.total_bytes,
            actual: tiled.len(),
        });
    }
    let elem = layout.element_bytes;
    let offsets = TileOffsets::new(layout.tile_mode, elem);
    let tile_bytes = layout.tile_mode.tile_bytes();
    let tw = layout.tile_w;
    let th = layout.tile_h;
    let mut out_mips = Vec::with_capacity(layout.mips.len());

    for mip in &layout.mips {
        let mut linear = vec![0u8; mip.linear_bytes];
        let tiles_x = mip.elem_width.div_ceil(tw) as usize;
        let (ox, oy) = mip.tail_origin;
        for y in 0..mip.elem_height {
            let row_dst = (y as usize) * (mip.elem_width as usize) * elem;
            for x in 0..mip.elem_width {
                let dst_off = row_dst + (x as usize) * elem;
                let src_off = if mip.in_tail {
                    mip.byte_offset + offsets.at(ox + x, oy + y)
                } else {
                    let tx = (x / tw) as usize;
                    let ty = (y / th) as usize;
                    let lx = x % tw;
                    let ly = y % th;
                    let tile_idx = ty * tiles_x + tx;
                    mip.byte_offset + tile_idx * tile_bytes + offsets.at(lx, ly)
                };
                linear[dst_off..dst_off + elem].copy_from_slice(&tiled[src_off..src_off + elem]);
            }
        }
        out_mips.push(linear);
    }
    Ok(out_mips)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_ramps_match_independent_tile_decoding() {
        // Fill a tile with increasing element addresses, decode it independently,
        // then sum the byte offsets weighted by squared (row-major index + 17).
        // One-byte elements use two passes for the low and high address bytes.
        // An encoder/decoder round trip alone hides matching permutation bugs.
        let cases = [
            (
                TileMode::Sw4KbS,
                [
                    0x34dd6908a800_u64,
                    0x6b27227a800,
                    0xdb117b6800,
                    0x1cdb7b9800,
                    0x3ec9a6400,
                ],
            ),
            (
                TileMode::Sw64KbD,
                [
                    0x33eb612a95fa8000,
                    0x680cec953fa8000,
                    0xd0662c52868000,
                    0x1a31b0bedf8000,
                    0x34ae357578000,
                ],
            ),
        ];
        for (mode, expected) in cases {
            for (size, reference) in [1, 2, 4, 8, 16].into_iter().zip(expected) {
                let (w, h) = mode.tile_dims(size).unwrap();
                let mut sum = 0u64;
                for i in 0..w * h {
                    let addr = intra_tile_byte_offset(mode, size, i % w, i / w);
                    sum += (u64::from(i) + 17).pow(2) * addr as u64;
                }
                assert_eq!(sum, reference, "{mode:?} with {size}-byte elements");
            }
        }
    }

    #[test]
    fn precomputed_offsets_match_reference_for_every_tile_element() {
        for mode in [TileMode::Sw4KbS, TileMode::Sw64KbD] {
            for size in [1, 2, 4, 8, 16] {
                let (w, h) = mode.tile_dims(size).unwrap();
                let offsets = TileOffsets::new(mode, size);
                for y in 0..h {
                    for x in 0..w {
                        assert_eq!(offsets.at(x, y), intra_tile_byte_offset(mode, size, x, y));
                    }
                }
            }
        }
    }

    #[test]
    fn layout_matches_verified_stock_spans() {
        // 1024x1024 BC5, 9 mips, SW_64KB_D -> 22 * 64 KiB = 0x160000
        let l1 =
            compute_surface_layout(1024, 1024, 9, DxgiFormat::Bc5Unorm, TileMode::Sw64KbD).unwrap();
        assert_eq!(l1.total_bytes, 0x160_000);
        assert_eq!(l1.first_tail_mip, 3);

        // 512x512 BC1, 8 mips, SW_4KB_S -> 43 * 4 KiB = 0x2b000
        let l2 = compute_surface_layout(512, 512, 8, DxgiFormat::Bc1UnormSrgb, TileMode::Sw4KbS)
            .unwrap();
        assert_eq!(l2.total_bytes, 0x2b_000);
        assert_eq!(l2.first_tail_mip, 3);

        // 256x64 BC7, 5 mips, SW_4KB_S -> 8 * 4 KiB = 0x8000
        let l3 =
            compute_surface_layout(256, 64, 5, DxgiFormat::Bc7UnormSrgb, TileMode::Sw4KbS).unwrap();
        assert_eq!(l3.total_bytes, 0x8_000);
        assert_eq!(l3.first_tail_mip, 3);
    }

    #[test]
    fn tile_and_detile_roundtrip_all_formats_and_modes() {
        let cases = [
            (64, 64, 5, DxgiFormat::Bc1Unorm, TileMode::Sw4KbS),
            (128, 64, 6, DxgiFormat::Bc3UnormSrgb, TileMode::Sw4KbS),
            (256, 256, 7, DxgiFormat::Bc5Unorm, TileMode::Sw64KbD),
            (128, 128, 6, DxgiFormat::Bc7Unorm, TileMode::Sw64KbD),
            (64, 64, 7, DxgiFormat::R8G8B8A8Unorm, TileMode::Sw4KbS),
            (256, 256, 9, DxgiFormat::R8G8B8A8Unorm, TileMode::Sw64KbD),
            (64, 32, 6, DxgiFormat::R8Unorm, TileMode::Sw4KbS),
        ];
        for (w, h, mips, fmt, mode) in cases {
            let layout = compute_surface_layout(w, h, mips, fmt, mode).unwrap();
            let mut src_mips = Vec::new();
            for m in &layout.mips {
                let mut data = vec![0u8; m.linear_bytes];
                for (i, b) in data.iter_mut().enumerate() {
                    *b = ((i.wrapping_mul(37) ^ (m.level as usize * 131)) & 0xFF) as u8;
                }
                src_mips.push(data);
            }
            let tiled = tile_surface(&src_mips, &layout).unwrap();
            let recovered = detile_surface(&tiled, &layout).unwrap();
            assert_eq!(
                recovered, src_mips,
                "roundtrip mismatch for {w}x{h} {fmt:?} {mode:?}"
            );
        }
    }
}
