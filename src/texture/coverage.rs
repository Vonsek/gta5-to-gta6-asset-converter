//! Classify mostly binary coverage in a diffuse image before tiling it.
use super::{DxgiFormat, TextureError, TextureInput};

#[derive(Default)]
struct Coverage {
    clear: usize,
    solid: usize,
    partial: usize,
}

impl Coverage {
    fn record(&mut self, alpha: u8) {
        match alpha {
            0..=47 => self.clear += 1,
            176..=255 => self.solid += 1,
            _ => self.partial += 1,
        }
    }

    fn masked(&self) -> bool {
        let n = self.clear + self.solid + self.partial;
        // Require at least one percent of each extreme. Avoid classifying
        // translucent panes or small compression outliers as cutout foliage.
        self.clear >= n.div_ceil(100)
            && self.solid >= n.div_ceil(100)
            && self.partial < n.div_ceil(5)
    }

    fn interpolated_alpha(&mut self, block: &[u8; 8]) {
        let a = u16::from(block[0]);
        let b = u16::from(block[1]);
        let mut selectors = u64::from_le_bytes(*block) >> 16;
        for _ in 0..16 {
            let k = (selectors & 7) as u16;
            let value = match k {
                0 => a,
                1 => b,
                6 if a <= b => 0,
                7 if a <= b => 255,
                _ if a > b => ((8 - k) * a + (k - 1) * b) / 7,
                _ => ((6 - k) * a + (k - 1) * b) / 5,
            };
            self.record(value as u8);
            selectors >>= 3;
        }
    }
}

impl TextureInput {
    /// Detect cutouts on full-block BC1/2/3 or 8-bit RGBA diffuse maps.
    pub fn has_cutout_alpha(&self) -> Result<bool, TextureError> {
        use DxgiFormat::*;
        let f = self.format;
        if self.width == 0
            || self.height == 0
            || !self.width.is_multiple_of(f.block_dim())
            || !self.height.is_multiple_of(f.block_dim())
        {
            return Err(TextureError::InvalidContainer(
                "expected whole diffuse blocks".into(),
            ));
        }
        let expected = f
            .mip_linear_bytes(self.width, self.height)
            .ok_or(TextureError::UnsupportedFormat(f.to_dxgi()))?;
        let data = self.mips.first().map_or(&[][..], Vec::as_slice);
        if data.len() != expected {
            return Err(TextureError::InvalidMipPayload {
                level: 0,
                expected,
                actual: data.len(),
            });
        }
        let mut coverage = Coverage::default();
        match f {
            Bc1Unorm | Bc1UnormSrgb => {
                for &[lo, hi, x, y, p, q, r, s] in data.as_chunks::<8>().0 {
                    if u16::from_le_bytes([lo, hi]) <= u16::from_le_bytes([x, y]) {
                        let bits = u32::from_le_bytes([p, q, r, s]);
                        coverage.clear +=
                            ((bits & (bits >> 1)) & 0x5555_5555).count_ones() as usize;
                    }
                }
                coverage.solid = data.len() * 2 - coverage.clear;
            }
            Bc2Unorm => {
                for block in data.as_chunks::<16>().0 {
                    for &byte in &block[..8] {
                        coverage.record((byte & 15) * 17);
                        coverage.record((byte >> 4) * 17);
                    }
                }
            }
            Bc3Unorm | Bc3UnormSrgb => {
                for block in data.as_chunks::<16>().0 {
                    coverage.interpolated_alpha(block.first_chunk().expect("16 byte BC3 block"));
                }
            }
            R8G8B8A8Unorm | R8G8B8A8UnormSrgb | B8G8R8A8Unorm | B8G8R8A8UnormSrgb => {
                for rgba in data.as_chunks::<4>().0 {
                    coverage.record(rgba[3]);
                }
            }
            Bc4Unorm | Bc5Unorm => return Ok(false),
            _ => return Err(TextureError::UnsupportedFormat(f.to_dxgi())),
        }
        Ok(coverage.masked())
    }
}
