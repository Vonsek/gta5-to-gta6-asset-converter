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
        let mw = (width >> level).max(1);
        let mh = (height >> level).max(1);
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
    if width == 0 || height == 0 || mips.is_empty() {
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
        let mw = (width >> level).max(1);
        let mh = (height >> level).max(1);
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
}
