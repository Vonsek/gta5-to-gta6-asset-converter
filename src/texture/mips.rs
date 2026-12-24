//! Clean-room box-filter mipmap generator and DDS (BC1/BC3/BC4/BC5/BC6H/BC7/RGBA8) reader/writer.

use crate::texture::TextureError;
use crate::texture::tiling::DxgiFormat;

/// One linear mip level payload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MipLevel {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Maximum mip levels permitted in a DDS texture (supports up to 32768x32768 full chain).
pub const MAX_DDS_MIPS: usize = 16;

/// Full DirectX/DDS mip chain length down to 1x1 (`floor(log2(max(w, h))) + 1`).
pub fn full_dds_mip_count(width: u32, height: u32) -> u32 {
    let dim = width.max(height);
    if dim == 0 {
        return 0;
    }
    32 - dim.leading_zeros()
}

/// Maximum valid mip count for a 2D texture (stopping at 4x4 for BCn or 1x1 for uncompressed).
pub fn max_mip_count(width: u32, height: u32, format: DxgiFormat) -> u32 {
    let min_dim = format.block_dim();
    let mut w = width.max(1);
    let mut h = height.max(1);
    let mut count = 1u32;
    while w > min_dim || h > min_dim {
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        count += 1;
        if w <= min_dim && h <= min_dim {
            break;
        }
    }
    count
}

/// Generate a full RGBA8 mipmap chain using a 2x2 box filter (with odd-dimension clamping).
pub fn generate_rgba8_mips(
    width: u32,
    height: u32,
    base_rgba8: &[u8],
) -> Result<Vec<MipLevel>, TextureError> {
    if width == 0 || height == 0 {
        return Err(TextureError::InvalidDimensions {
            width,
            height,
            mips: 1,
        });
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(TextureError::InvalidDimensions {
            width,
            height,
            mips: 1,
        })?;
    if base_rgba8.len() != expected {
        return Err(TextureError::InvalidMipPayload {
            level: 0,
            expected,
            actual: base_rgba8.len(),
        });
    }

    let mut chain = Vec::new();
    chain.push(MipLevel {
        width,
        height,
        data: base_rgba8.to_vec(),
    });

    while let Some(prev) = chain.last() {
        if prev.width == 1 && prev.height == 1 {
            break;
        }
        let nw = (prev.width / 2).max(1);
        let nh = (prev.height / 2).max(1);
        let mut next = vec![0u8; (nw as usize) * (nh as usize) * 4];
        for y in 0..nh {
            let sy0 = (y * 2).min(prev.height - 1) as usize;
            let sy1 = (y * 2 + 1).min(prev.height - 1) as usize;
            for x in 0..nw {
                let sx0 = (x * 2).min(prev.width - 1) as usize;
                let sx1 = (x * 2 + 1).min(prev.width - 1) as usize;
                let idx = |px: usize, py: usize| (py * (prev.width as usize) + px) * 4;
                let p00 = &prev.data[idx(sx0, sy0)..idx(sx0, sy0) + 4];
                let p10 = &prev.data[idx(sx1, sy0)..idx(sx1, sy0) + 4];
                let p01 = &prev.data[idx(sx0, sy1)..idx(sx0, sy1) + 4];
                let p11 = &prev.data[idx(sx1, sy1)..idx(sx1, sy1) + 4];
                let dst = ((y as usize) * (nw as usize) + (x as usize)) * 4;
                for c in 0..4 {
                    let sum = u32::from(p00[c])
                        + u32::from(p10[c])
                        + u32::from(p01[c])
                        + u32::from(p11[c])
                        + 2;
                    next[dst + c] = (sum >> 2) as u8;
                }
            }
        }
        chain.push(MipLevel {
            width: nw,
            height: nh,
            data: next,
        });
    }

    Ok(chain)
}

/// Parsed DDS texture surface (linear mip chain).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedDds {
    pub width: u32,
    pub height: u32,
    pub format: DxgiFormat,
    pub mips: Vec<Vec<u8>>,
}

/// Parse a DDS file (DX9 FourCC or DX10 extended header) supporting BC1/BC3/BC4/BC5/BC6H/BC7 & RGBA8.
pub fn parse_dds_texture(bytes: &[u8]) -> Result<ParsedDds, TextureError> {
    if bytes.len() < 128 || &bytes[0..4] != b"DDS " {
        return Err(TextureError::InvalidDds(
            "missing DDS magic or truncated header".into(),
        ));
    }
    let header_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if header_size != 124 {
        return Err(TextureError::InvalidDds(format!(
            "unexpected DDS header size {header_size}"
        )));
    }
    let height = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    let width = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
    let mip_count = u32::from_le_bytes(bytes[28..32].try_into().unwrap()).max(1);
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return Err(TextureError::InvalidDimensions {
            width,
            height,
            mips: mip_count,
        });
    }
    let max_mips = 32 - width.max(height).leading_zeros();
    if mip_count > max_mips {
        return Err(TextureError::InvalidDds(format!(
            "DDS mip count {mip_count} exceeds max {max_mips} for {width}x{height}"
        )));
    }
    let pf_flags = u32::from_le_bytes(bytes[80..84].try_into().unwrap());
    let fourcc = &bytes[84..88];
    let rgb_bit_count = u32::from_le_bytes(bytes[88..92].try_into().unwrap());
    let r_mask = u32::from_le_bytes(bytes[92..96].try_into().unwrap());
    let g_mask = u32::from_le_bytes(bytes[96..100].try_into().unwrap());
    let b_mask = u32::from_le_bytes(bytes[100..104].try_into().unwrap());

    const DDPF_FOURCC: u32 = 0x4;
    let (format, data_start) = if (pf_flags & DDPF_FOURCC) != 0 {
        match fourcc {
            b"DXT1" => (DxgiFormat::Bc1Unorm, 128usize),
            b"DXT5" => (DxgiFormat::Bc3Unorm, 128usize),
            b"ATI1" | b"BC4U" => (DxgiFormat::Bc4Unorm, 128usize),
            b"ATI2" | b"BC5U" => (DxgiFormat::Bc5Unorm, 128usize),
            b"DX10" => {
                if bytes.len() < 148 {
                    return Err(TextureError::InvalidDds("truncated DX10 header".into()));
                }
                let dxgi = u32::from_le_bytes(bytes[128..132].try_into().unwrap());
                let fmt = DxgiFormat::from_dxgi(u8::try_from(dxgi).unwrap_or(0));
                if fmt.element_bytes().is_none() {
                    return Err(TextureError::UnsupportedFormat(fmt.to_dxgi()));
                }
                (fmt, 148usize)
            }
            _ => {
                return Err(TextureError::InvalidDds(format!(
                    "unsupported DDS FourCC {:?}",
                    fourcc
                )));
            }
        }
    } else if rgb_bit_count == 32 && g_mask == 0x0000_FF00 {
        if r_mask == 0x0000_00FF && b_mask == 0x00FF_0000 {
            (DxgiFormat::R8G8B8A8Unorm, 128usize)
        } else if r_mask == 0x00FF_0000 && b_mask == 0x0000_00FF {
            (DxgiFormat::B8G8R8A8Unorm, 128usize)
        } else {
            return Err(TextureError::InvalidDds(
                "unsupported 32-bit RGB channel masks".into(),
            ));
        }
    } else {
        return Err(TextureError::InvalidDds(format!(
            "unsupported uncompressed DDS bit count {rgb_bit_count}"
        )));
    };

    let mut offset = data_start;
    let mut mips = Vec::with_capacity(mip_count as usize);
    for level in 0..mip_count {
        let mw = width.checked_shr(level).unwrap_or(0).max(1);
        let mh = height.checked_shr(level).unwrap_or(0).max(1);
        let sz = format
            .mip_linear_bytes(mw, mh)
            .ok_or(TextureError::UnsupportedFormat(format.to_dxgi()))?;
        let end = offset
            .checked_add(sz)
            .ok_or_else(|| TextureError::InvalidDds("DDS mip offset overflow".into()))?;
        if end > bytes.len() {
            return Err(TextureError::InvalidDds(format!(
                "truncated DDS payload at mip {level}: need {end} bytes, have {}",
                bytes.len()
            )));
        }
        mips.push(bytes[offset..end].to_vec());
        offset = end;
    }

    Ok(ParsedDds {
        width,
        height,
        format,
        mips,
    })
}

/// Write a DX10 DDS file from linear mip payloads.
pub fn write_dds_texture(
    width: u32,
    height: u32,
    format: DxgiFormat,
    mips: &[Vec<u8>],
) -> Result<Vec<u8>, TextureError> {
    if width == 0
        || height == 0
        || mips.is_empty()
        || mips.len() > MAX_DDS_MIPS
        || (mips.len() as u32) > full_dds_mip_count(width, height)
    {
        return Err(TextureError::InvalidDimensions {
            width,
            height,
            mips: mips.len() as u32,
        });
    }
    let elem = format
        .element_bytes()
        .ok_or(TextureError::UnsupportedFormat(format.to_dxgi()))?;
    let bd = format.block_dim();
    let total_payload: usize = mips.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(148 + total_payload);

    // DDS magic
    out.extend_from_slice(b"DDS ");
    // DDS_HEADER (124 bytes)
    let is_bc = bd > 1;
    let flags: u32 = 0x1 | 0x2 | 0x4 | 0x1000 | 0x2_0000 | if is_bc { 0x8_0000 } else { 0x8 };
    let pitch_or_linear: u32 = if is_bc {
        format.mip_linear_bytes(width, height).unwrap_or(0) as u32
    } else {
        (width as usize * elem) as u32
    };
    out.extend_from_slice(&124u32.to_le_bytes()); // dwSize
    out.extend_from_slice(&flags.to_le_bytes()); // dwFlags
    out.extend_from_slice(&height.to_le_bytes()); // dwHeight
    out.extend_from_slice(&width.to_le_bytes()); // dwWidth
    out.extend_from_slice(&pitch_or_linear.to_le_bytes()); // dwPitchOrLinearSize
    out.extend_from_slice(&1u32.to_le_bytes()); // dwDepth
    out.extend_from_slice(&(mips.len() as u32).to_le_bytes()); // dwMipMapCount
    out.extend_from_slice(&[0u8; 44]); // dwReserved1[11]
    // DDS_PIXELFORMAT (32 bytes): DX10 FourCC
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&0x4u32.to_le_bytes()); // DDPF_FOURCC
    out.extend_from_slice(b"DX10");
    out.extend_from_slice(&[0u8; 20]);
    // Caps (20 bytes)
    let caps1: u32 = 0x1000 | if mips.len() > 1 { 0x40_0008 } else { 0 };
    out.extend_from_slice(&caps1.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);

    // DDS_HEADER_DXT10 (20 bytes)
    out.extend_from_slice(&u32::from(format.to_dxgi()).to_le_bytes());
    out.extend_from_slice(&3u32.to_le_bytes()); // D3D10_RESOURCE_DIMENSION_TEXTURE2D
    out.extend_from_slice(&0u32.to_le_bytes()); // miscFlag
    out.extend_from_slice(&1u32.to_le_bytes()); // arraySize
    out.extend_from_slice(&0u32.to_le_bytes()); // miscFlags2

    for (level, mip) in mips.iter().enumerate() {
        let mw = width.checked_shr(level as u32).unwrap_or(0).max(1);
        let mh = height.checked_shr(level as u32).unwrap_or(0).max(1);
        let expected = format.mip_linear_bytes(mw, mh).unwrap_or(0);
        if mip.len() != expected {
            return Err(TextureError::InvalidMipPayload {
                level: level as u32,
                expected,
                actual: mip.len(),
            });
        }
        out.extend_from_slice(mip);
    }

    Ok(out)
}

/// Minimum LOD mip levels required by RAGE9 streaming so custom ped face and world
/// textures do not vanish at normal camera distance when the renderer steps down LODs.
pub const MIN_REQUIRED_LOD_MIPS: u32 = 4;

/// Validation & repair report for a texture's 4-LOD mip chain.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LodMipValidation {
    pub width: u32,
    pub height: u32,
    pub format: DxgiFormat,
    pub original_mips: u32,
    pub final_mips: u32,
    pub required_mips: u32,
    pub max_mips: u32,
    pub passed: bool,
    pub repaired: bool,
}

/// Returns how many LOD mip levels a texture of `(width, height, format)` must carry.
pub fn required_lod_mips(width: u32, height: u32, format: DxgiFormat) -> u32 {
    MIN_REQUIRED_LOD_MIPS.min(max_mip_count(width, height, format))
}

/// Validates whether `mip_count` satisfies the 4-LOD streaming requirement.
/// Accepts standard full DirectX/texconv DDS mip chains down to 1x1; tail mips below 4x4 are
/// cleanly truncated during `.ttpf` packing.
pub fn validate_lod_mips(
    width: u32,
    height: u32,
    format: DxgiFormat,
    mip_count: u32,
) -> LodMipValidation {
    let full_max = full_dds_mip_count(width, height);
    let pack_max = max_mip_count(width, height, format);
    let required = MIN_REQUIRED_LOD_MIPS.min(pack_max);
    let passed = width > 0 && height > 0 && mip_count >= required && mip_count <= full_max;
    LodMipValidation {
        width,
        height,
        format,
        original_mips: mip_count,
        final_mips: mip_count,
        required_mips: required,
        max_mips: full_max,
        passed,
        repaired: false,
    }
}

/// Ensures a texture carries at least [`required_lod_mips`] mip levels, automatically
/// generating missing lower LOD mips via box-filter downsampling for RGBA8, BGRA8, BC1, BC3,
/// BC4, and BC5 textures, and truncating standard full-chain tail mips cleanly for `.ttpf` packing.
pub fn ensure_lod_mips(
    width: u32,
    height: u32,
    format: DxgiFormat,
    mut mips: Vec<Vec<u8>>,
) -> Result<(Vec<Vec<u8>>, LodMipValidation), TextureError> {
    let full_max = full_dds_mip_count(width, height);
    if width == 0
        || height == 0
        || mips.is_empty()
        || mips.len() > MAX_DDS_MIPS
        || (mips.len() as u32) > full_max
    {
        return Err(TextureError::InvalidDimensions {
            width,
            height,
            mips: mips.len() as u32,
        });
    }
    let pack_max = max_mip_count(width, height, format);
    let required = MIN_REQUIRED_LOD_MIPS.min(pack_max);
    let original_mips = mips.len() as u32;

    for (level, payload) in mips.iter().enumerate() {
        let mw = width.checked_shr(level as u32).unwrap_or(0).max(1);
        let mh = height.checked_shr(level as u32).unwrap_or(0).max(1);
        let expected = format
            .mip_linear_bytes(mw, mh)
            .ok_or(TextureError::UnsupportedFormat(format.to_dxgi()))?;
        if payload.len() != expected {
            return Err(TextureError::InvalidMipPayload {
                level: level as u32,
                expected,
                actual: payload.len(),
            });
        }
    }

    if original_mips >= required {
        if original_mips > pack_max {
            mips.truncate(pack_max as usize);
        }
        let final_mips = mips.len() as u32;
        return Ok((
            mips,
            LodMipValidation {
                width,
                height,
                format,
                original_mips,
                final_mips,
                required_mips: required,
                max_mips: full_max,
                passed: true,
                repaired: false,
            },
        ));
    }

    // Generate missing lower LOD mip levels from the lowest existing mip.
    let last_level = mips.len() - 1;
    let last_w = width.checked_shr(last_level as u32).unwrap_or(0).max(1);
    let last_h = height.checked_shr(last_level as u32).unwrap_or(0).max(1);

    let mut rgba_cur = match format {
        DxgiFormat::R8G8B8A8Unorm
        | DxgiFormat::R8G8B8A8UnormSrgb
        | DxgiFormat::B8G8R8A8Unorm
        | DxgiFormat::B8G8R8A8UnormSrgb => mips[last_level].clone(),
        DxgiFormat::Bc1Unorm | DxgiFormat::Bc1UnormSrgb => {
            decode_bc1_to_rgba8(last_w, last_h, &mips[last_level])
        }
        DxgiFormat::Bc3Unorm | DxgiFormat::Bc3UnormSrgb => {
            decode_bc3_to_rgba8(last_w, last_h, &mips[last_level])
        }
        DxgiFormat::Bc4Unorm => decode_bc4_to_rgba8(last_w, last_h, &mips[last_level]),
        DxgiFormat::Bc5Unorm => decode_bc5_to_rgba8(last_w, last_h, &mips[last_level]),
        _ => {
            return Err(TextureError::InvalidDds(format!(
                "texture {width}x{height} ({format:?}) has {original_mips} mips (< required {required} for 4 LODs) and format cannot be auto-recompressed; re-export with >= {required} mips"
            )));
        }
    };

    let mut cur_w = last_w;
    let mut cur_h = last_h;
    while (mips.len() as u32) < required {
        let next_w = (cur_w / 2).max(1);
        let next_h = (cur_h / 2).max(1);
        let next_rgba = downsample_rgba8_2x2(cur_w, cur_h, &rgba_cur, next_w, next_h);
        let encoded = match format {
            DxgiFormat::R8G8B8A8Unorm
            | DxgiFormat::R8G8B8A8UnormSrgb
            | DxgiFormat::B8G8R8A8Unorm
            | DxgiFormat::B8G8R8A8UnormSrgb => next_rgba.clone(),
            DxgiFormat::Bc1Unorm | DxgiFormat::Bc1UnormSrgb => {
                encode_rgba8_to_bc1(next_w, next_h, &next_rgba)
            }
            DxgiFormat::Bc3Unorm | DxgiFormat::Bc3UnormSrgb => {
                encode_rgba8_to_bc3(next_w, next_h, &next_rgba)
            }
            DxgiFormat::Bc4Unorm => encode_rgba8_to_bc4(next_w, next_h, &next_rgba),
            DxgiFormat::Bc5Unorm => encode_rgba8_to_bc5(next_w, next_h, &next_rgba),
            _ => unreachable!(),
        };
        mips.push(encoded);
        rgba_cur = next_rgba;
        cur_w = next_w;
        cur_h = next_h;
    }

    let final_mips = mips.len() as u32;
    Ok((
        mips,
        LodMipValidation {
            width,
            height,
            format,
            original_mips,
            final_mips,
            required_mips: required,
            max_mips: full_max,
            passed: true,
            repaired: true,
        },
    ))
}

fn downsample_rgba8_2x2(src_w: u32, src_h: u32, src: &[u8], dst_w: u32, dst_h: u32) -> Vec<u8> {
    let mut dst = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    for y in 0..dst_h {
        let sy0 = (y * 2).min(src_h - 1) as usize;
        let sy1 = (y * 2 + 1).min(src_h - 1) as usize;
        for x in 0..dst_w {
            let sx0 = (x * 2).min(src_w - 1) as usize;
            let sx1 = (x * 2 + 1).min(src_w - 1) as usize;
            let idx = |px: usize, py: usize| (py * (src_w as usize) + px) * 4;
            let p00 = &src[idx(sx0, sy0)..idx(sx0, sy0) + 4];
            let p10 = &src[idx(sx1, sy0)..idx(sx1, sy0) + 4];
            let p01 = &src[idx(sx0, sy1)..idx(sx0, sy1) + 4];
            let p11 = &src[idx(sx1, sy1)..idx(sx1, sy1) + 4];
            let out_off = ((y as usize) * (dst_w as usize) + (x as usize)) * 4;
            for c in 0..4 {
                let sum = u32::from(p00[c])
                    + u32::from(p10[c])
                    + u32::from(p01[c])
                    + u32::from(p11[c])
                    + 2;
                dst[out_off + c] = (sum >> 2) as u8;
            }
        }
    }
    dst
}

fn unpack_rgb565(c: u16) -> [u8; 3] {
    let r5 = ((c >> 11) & 0x1F) as u8;
    let g6 = ((c >> 5) & 0x3F) as u8;
    let b5 = (c & 0x1F) as u8;
    [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    ]
}

fn pack_rgb565(r: u8, g: u8, b: u8) -> u16 {
    ((u16::from(r >> 3)) << 11) | ((u16::from(g >> 2)) << 5) | u16::from(b >> 3)
}

fn decode_bc1_block(block: &[u8]) -> [[u8; 4]; 16] {
    let c0 = u16::from_le_bytes([block[0], block[1]]);
    let c1 = u16::from_le_bytes([block[2], block[3]]);
    let bits = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    let rgb0 = unpack_rgb565(c0);
    let rgb1 = unpack_rgb565(c1);
    let mut palette = [[0u8; 4]; 4];
    palette[0] = [rgb0[0], rgb0[1], rgb0[2], 255];
    palette[1] = [rgb1[0], rgb1[1], rgb1[2], 255];
    if c0 > c1 {
        for ch in 0..3 {
            palette[2][ch] = ((2 * u16::from(rgb0[ch]) + u16::from(rgb1[ch]) + 1) / 3) as u8;
            palette[3][ch] = ((u16::from(rgb0[ch]) + 2 * u16::from(rgb1[ch]) + 1) / 3) as u8;
        }
        palette[2][3] = 255;
        palette[3][3] = 255;
    } else {
        for ch in 0..3 {
            palette[2][ch] = ((u16::from(rgb0[ch]) + u16::from(rgb1[ch])) / 2) as u8;
        }
        palette[2][3] = 255;
        palette[3] = [0, 0, 0, 0];
    }
    let mut out = [[0u8; 4]; 16];
    for (i, px) in out.iter_mut().enumerate() {
        let code = ((bits >> (i * 2)) & 0x3) as usize;
        *px = palette[code];
    }
    out
}

fn encode_bc1_block(pixels: &[[u8; 4]; 16]) -> [u8; 8] {
    let mut min_rgb = [255u8; 3];
    let mut max_rgb = [0u8; 3];
    for px in pixels {
        for ch in 0..3 {
            min_rgb[ch] = min_rgb[ch].min(px[ch]);
            max_rgb[ch] = max_rgb[ch].max(px[ch]);
        }
    }
    let mut c0 = pack_rgb565(max_rgb[0], max_rgb[1], max_rgb[2]);
    let mut c1 = pack_rgb565(min_rgb[0], min_rgb[1], min_rgb[2]);
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let rgb0 = unpack_rgb565(c0);
    let rgb1 = unpack_rgb565(c1);
    let mut pal = [[0u8; 3]; 4];
    pal[0] = rgb0;
    pal[1] = rgb1;
    if c0 > c1 {
        for ch in 0..3 {
            pal[2][ch] = ((2 * u16::from(rgb0[ch]) + u16::from(rgb1[ch]) + 1) / 3) as u8;
            pal[3][ch] = ((u16::from(rgb0[ch]) + 2 * u16::from(rgb1[ch]) + 1) / 3) as u8;
        }
    } else {
        for ch in 0..3 {
            pal[2][ch] = ((u16::from(rgb0[ch]) + u16::from(rgb1[ch])) / 2) as u8;
        }
        pal[3] = rgb1;
    }
    let mut bits = 0u32;
    for (i, px) in pixels.iter().enumerate() {
        let mut best_idx = 0u32;
        let mut best_dist = u32::MAX;
        for (idx, p) in pal.iter().enumerate() {
            let dr = i32::from(px[0]) - i32::from(p[0]);
            let dg = i32::from(px[1]) - i32::from(p[1]);
            let db = i32::from(px[2]) - i32::from(p[2]);
            let dist = (dr * dr + dg * dg + db * db) as u32;
            if dist < best_dist {
                best_dist = dist;
                best_idx = idx as u32;
            }
        }
        bits |= best_idx << (i * 2);
    }
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..8].copy_from_slice(&bits.to_le_bytes());
    out
}

fn decode_bc4_block(block: &[u8]) -> [u8; 16] {
    let a0 = block[0];
    let a1 = block[1];
    let mut pal = [0u8; 8];
    pal[0] = a0;
    pal[1] = a1;
    if a0 > a1 {
        for i in 1..=6 {
            pal[i + 1] =
                (((7 - i) as u16 * u16::from(a0) + (i as u16) * u16::from(a1) + 3) / 7) as u8;
        }
    } else {
        for i in 1..=4 {
            pal[i + 1] =
                (((5 - i) as u16 * u16::from(a0) + (i as u16) * u16::from(a1) + 2) / 5) as u8;
        }
        pal[6] = 0;
        pal[7] = 255;
    }
    let mut bits = 0u64;
    for i in 0..6 {
        bits |= u64::from(block[2 + i]) << (i * 8);
    }
    let mut out = [0u8; 16];
    for (i, v) in out.iter_mut().enumerate() {
        let code = ((bits >> (i * 3)) & 0x7) as usize;
        *v = pal[code];
    }
    out
}

fn encode_bc4_block(values: &[u8; 16]) -> [u8; 8] {
    let min_v = values.iter().copied().min().unwrap_or(0);
    let max_v = values.iter().copied().max().unwrap_or(0);
    let a0 = max_v;
    let a1 = min_v;
    let mut pal = [0u8; 8];
    pal[0] = a0;
    pal[1] = a1;
    if a0 > a1 {
        for i in 1..=6 {
            pal[i + 1] =
                (((7 - i) as u16 * u16::from(a0) + (i as u16) * u16::from(a1) + 3) / 7) as u8;
        }
    } else {
        pal.fill(a0);
    }
    let mut bits = 0u64;
    for (i, &val) in values.iter().enumerate() {
        let mut best_idx = 0u64;
        let mut best_diff = u16::MAX;
        for (idx, &p) in pal.iter().enumerate() {
            let diff = val.abs_diff(p) as u16;
            if diff < best_diff {
                best_diff = diff;
                best_idx = idx as u64;
            }
        }
        bits |= best_idx << (i * 3);
    }
    let mut out = [0u8; 8];
    out[0] = a0;
    out[1] = a1;
    for i in 0..6 {
        out[2 + i] = ((bits >> (i * 8)) & 0xFF) as u8;
    }
    out
}

fn decode_bc1_to_rgba8(width: u32, height: u32, data: &[u8]) -> Vec<u8> {
    let bw = width.div_ceil(4) as usize;
    let bh = height.div_ceil(4) as usize;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let blk = &data[(by * bw + bx) * 8..(by * bw + bx) * 8 + 8];
            let px = decode_bc1_block(blk);
            for py in 0..4usize {
                let y = by * 4 + py;
                if y >= height as usize {
                    continue;
                }
                for px_i in 0..4usize {
                    let x = bx * 4 + px_i;
                    if x >= width as usize {
                        continue;
                    }
                    let off = (y * width as usize + x) * 4;
                    out[off..off + 4].copy_from_slice(&px[py * 4 + px_i]);
                }
            }
        }
    }
    out
}

fn encode_rgba8_to_bc1(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bw = width.div_ceil(4) as usize;
    let bh = height.div_ceil(4) as usize;
    let mut out = Vec::with_capacity(bw * bh * 8);
    for by in 0..bh {
        for bx in 0..bw {
            let mut block_px = [[0u8; 4]; 16];
            for py in 0..4usize {
                let y = (by * 4 + py).min(height as usize - 1);
                for px_i in 0..4usize {
                    let x = (bx * 4 + px_i).min(width as usize - 1);
                    let off = (y * width as usize + x) * 4;
                    block_px[py * 4 + px_i].copy_from_slice(&rgba[off..off + 4]);
                }
            }
            out.extend_from_slice(&encode_bc1_block(&block_px));
        }
    }
    out
}

fn decode_bc3_to_rgba8(width: u32, height: u32, data: &[u8]) -> Vec<u8> {
    let bw = width.div_ceil(4) as usize;
    let bh = height.div_ceil(4) as usize;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let blk = &data[(by * bw + bx) * 16..(by * bw + bx) * 16 + 16];
            let alpha = decode_bc4_block(&blk[0..8]);
            let mut px = decode_bc1_block(&blk[8..16]);
            for i in 0..16 {
                px[i][3] = alpha[i];
            }
            for py in 0..4usize {
                let y = by * 4 + py;
                if y >= height as usize {
                    continue;
                }
                for px_i in 0..4usize {
                    let x = bx * 4 + px_i;
                    if x >= width as usize {
                        continue;
                    }
                    let off = (y * width as usize + x) * 4;
                    out[off..off + 4].copy_from_slice(&px[py * 4 + px_i]);
                }
            }
        }
    }
    out
}

fn encode_rgba8_to_bc3(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bw = width.div_ceil(4) as usize;
    let bh = height.div_ceil(4) as usize;
    let mut out = Vec::with_capacity(bw * bh * 16);
    for by in 0..bh {
        for bx in 0..bw {
            let mut block_px = [[0u8; 4]; 16];
            let mut alphas = [255u8; 16];
            for py in 0..4usize {
                let y = (by * 4 + py).min(height as usize - 1);
                for px_i in 0..4usize {
                    let x = (bx * 4 + px_i).min(width as usize - 1);
                    let off = (y * width as usize + x) * 4;
                    let idx = py * 4 + px_i;
                    block_px[idx].copy_from_slice(&rgba[off..off + 4]);
                    alphas[idx] = rgba[off + 3];
                }
            }
            out.extend_from_slice(&encode_bc4_block(&alphas));
            out.extend_from_slice(&encode_bc1_block(&block_px));
        }
    }
    out
}

fn decode_bc4_to_rgba8(width: u32, height: u32, data: &[u8]) -> Vec<u8> {
    let bw = width.div_ceil(4) as usize;
    let bh = height.div_ceil(4) as usize;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let blk = &data[(by * bw + bx) * 8..(by * bw + bx) * 8 + 8];
            let red = decode_bc4_block(blk);
            for py in 0..4usize {
                let y = by * 4 + py;
                if y >= height as usize {
                    continue;
                }
                for px_i in 0..4usize {
                    let x = bx * 4 + px_i;
                    if x >= width as usize {
                        continue;
                    }
                    let v = red[py * 4 + px_i];
                    let off = (y * width as usize + x) * 4;
                    out[off..off + 4].copy_from_slice(&[v, v, v, 255]);
                }
            }
        }
    }
    out
}

fn encode_rgba8_to_bc4(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bw = width.div_ceil(4) as usize;
    let bh = height.div_ceil(4) as usize;
    let mut out = Vec::with_capacity(bw * bh * 8);
    for by in 0..bh {
        for bx in 0..bw {
            let mut red = [0u8; 16];
            for py in 0..4usize {
                let y = (by * 4 + py).min(height as usize - 1);
                for px_i in 0..4usize {
                    let x = (bx * 4 + px_i).min(width as usize - 1);
                    red[py * 4 + px_i] = rgba[(y * width as usize + x) * 4];
                }
            }
            out.extend_from_slice(&encode_bc4_block(&red));
        }
    }
    out
}

fn decode_bc5_to_rgba8(width: u32, height: u32, data: &[u8]) -> Vec<u8> {
    let bw = width.div_ceil(4) as usize;
    let bh = height.div_ceil(4) as usize;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let blk = &data[(by * bw + bx) * 16..(by * bw + bx) * 16 + 16];
            let red = decode_bc4_block(&blk[0..8]);
            let green = decode_bc4_block(&blk[8..16]);
            for py in 0..4usize {
                let y = by * 4 + py;
                if y >= height as usize {
                    continue;
                }
                for px_i in 0..4usize {
                    let x = bx * 4 + px_i;
                    if x >= width as usize {
                        continue;
                    }
                    let idx = py * 4 + px_i;
                    let off = (y * width as usize + x) * 4;
                    out[off..off + 4].copy_from_slice(&[red[idx], green[idx], 255, 255]);
                }
            }
        }
    }
    out
}

fn encode_rgba8_to_bc5(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bw = width.div_ceil(4) as usize;
    let bh = height.div_ceil(4) as usize;
    let mut out = Vec::with_capacity(bw * bh * 16);
    for by in 0..bh {
        for bx in 0..bw {
            let mut red = [0u8; 16];
            let mut green = [0u8; 16];
            for py in 0..4usize {
                let y = (by * 4 + py).min(height as usize - 1);
                for px_i in 0..4usize {
                    let x = (bx * 4 + px_i).min(width as usize - 1);
                    let off = (y * width as usize + x) * 4;
                    red[py * 4 + px_i] = rgba[off];
                    green[py * 4 + px_i] = rgba[off + 1];
                }
            }
            out.extend_from_slice(&encode_bc4_block(&red));
            out.extend_from_slice(&encode_bc4_block(&green));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_filter_rgba8_mips_averages_correctly() {
        // 4x4 image: top-left 2x2 is (100, 0, 0, 255), rest is (200, 100, 50, 255)
        let mut base = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let off = (y * 4 + x) * 4;
                if x < 2 && y < 2 {
                    base[off..off + 4].copy_from_slice(&[100, 0, 0, 255]);
                } else {
                    base[off..off + 4].copy_from_slice(&[200, 100, 50, 255]);
                }
            }
        }
        let mips = generate_rgba8_mips(4, 4, &base).unwrap();
        assert_eq!(mips.len(), 3); // 4x4, 2x2, 1x1
        assert_eq!((mips[1].width, mips[1].height), (2, 2));
        assert_eq!(&mips[1].data[0..4], &[100, 0, 0, 255]);
        assert_eq!(&mips[1].data[4..8], &[200, 100, 50, 255]);
        assert_eq!((mips[2].width, mips[2].height), (1, 1));
        assert_eq!(&mips[2].data[0..4], &[175, 75, 38, 255]);
    }

    #[test]
    fn dds_roundtrip_bc7_and_rgba8() {
        let mip0 = vec![0xABu8; 16 * 16]; // 16x16 BC7 = 4x4 blocks * 16 bytes
        let mip1 = vec![0xCDu8; 4 * 16]; // 8x8 BC7 = 2x2 blocks * 16 bytes
        let dds =
            write_dds_texture(16, 16, DxgiFormat::Bc7Unorm, &[mip0.clone(), mip1.clone()]).unwrap();
        let parsed = parse_dds_texture(&dds).unwrap();
        assert_eq!(parsed.width, 16);
        assert_eq!(parsed.height, 16);
        assert_eq!(parsed.format, DxgiFormat::Bc7Unorm);
        assert_eq!(parsed.mips, vec![mip0, mip1]);
    }

    #[test]
    fn lod_mip_validator_detects_and_repairs_single_mip_ped_face_392() {
        // regression: 256x256 custom ped face texture exported with only 1 mip (BC1 / BC3 / RGBA8)
        let v_bad = validate_lod_mips(256, 256, DxgiFormat::Bc1UnormSrgb, 1);
        assert!(!v_bad.passed);
        assert_eq!(v_bad.required_mips, 4);

        let bc1_mip0 = vec![0xFFu8; DxgiFormat::Bc1UnormSrgb.mip_linear_bytes(256, 256).unwrap()];
        let (repaired_bc1, report_bc1) =
            ensure_lod_mips(256, 256, DxgiFormat::Bc1UnormSrgb, vec![bc1_mip0]).unwrap();
        assert!(report_bc1.passed && report_bc1.repaired);
        assert_eq!(report_bc1.original_mips, 1);
        assert_eq!(report_bc1.final_mips, 4);
        assert_eq!(repaired_bc1.len(), 4);
        assert_eq!(
            repaired_bc1[3].len(),
            DxgiFormat::Bc1UnormSrgb.mip_linear_bytes(32, 32).unwrap()
        );

        let bc3_mip0 = vec![0xAAu8; DxgiFormat::Bc3Unorm.mip_linear_bytes(128, 128).unwrap()];
        let (repaired_bc3, report_bc3) =
            ensure_lod_mips(128, 128, DxgiFormat::Bc3Unorm, vec![bc3_mip0]).unwrap();
        assert!(report_bc3.passed && report_bc3.repaired);
        assert_eq!(repaired_bc3.len(), 4);

        let rgba_mip0 = vec![0x80u8; 64 * 64 * 4];
        let (repaired_rgba, report_rgba) =
            ensure_lod_mips(64, 64, DxgiFormat::R8G8B8A8Unorm, vec![rgba_mip0]).unwrap();
        assert!(report_rgba.passed && report_rgba.repaired);
        assert_eq!(repaired_rgba.len(), 4);
    }

    #[test]
    fn lod_mip_validator_caps_small_textures_at_max_mips() {
        // 8x8 BC1 only has 2 possible mips (8x8, 4x4) in RAGE9, and 4 full-chain DDS mips (down to 1x1).
        assert_eq!(required_lod_mips(8, 8, DxgiFormat::Bc1Unorm), 2);
        let v = validate_lod_mips(8, 8, DxgiFormat::Bc1Unorm, 2);
        assert!(v.passed);
    }

    #[test]
    fn high_14_and_medium_10_accept_full_dds_chain_and_reject_shift_overflow_mips() {
        // Standard DirectX/texconv 64x64 BC1 full chain has 7 mips (64, 32, 16, 8, 4, 2, 1).
        let v = validate_lod_mips(64, 64, DxgiFormat::Bc1Unorm, 7);
        assert!(
            v.passed,
            "valid 7-mip full-chain 64x64 BC1 DDS must pass validation"
        );
        assert_eq!(v.max_mips, 7);
        assert!(!validate_lod_mips(64, 64, DxgiFormat::Bc1Unorm, 8).passed);

        let full_mips: Vec<Vec<u8>> = (0..7u32)
            .map(|lvl| {
                let w = (64u32 >> lvl).max(1);
                let h = (64u32 >> lvl).max(1);
                vec![0x55u8; DxgiFormat::Bc1Unorm.mip_linear_bytes(w, h).unwrap()]
            })
            .collect();
        let (packed, rep) = ensure_lod_mips(64, 64, DxgiFormat::Bc1Unorm, full_mips).unwrap();
        assert!(rep.passed && !rep.repaired);
        assert_eq!(
            packed.len(),
            5,
            "tail 2x2 and 1x1 mips truncated cleanly for .ttpf packing"
        );

        // MEDIUM-10: >= 32 mips must return InvalidDimensions error, NEVER shift-overflow panic.
        let too_many: Vec<Vec<u8>> = (0..40).map(|_| vec![0u8; 8]).collect();
        assert!(matches!(
            write_dds_texture(64, 64, DxgiFormat::Bc1Unorm, &too_many),
            Err(TextureError::InvalidDimensions { .. })
        ));
        assert!(matches!(
            ensure_lod_mips(64, 64, DxgiFormat::Bc1Unorm, too_many),
            Err(TextureError::InvalidDimensions { .. })
        ));
    }
}
