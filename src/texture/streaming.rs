//! Add an independently streamable level to small, otherwise tail-only images.
use super::{DxgiFormat, TextureError, TextureInput, choose_tile_mode, compute_surface_layout};

fn quadrant(indices: &[u8], bits: usize, x: usize, y: usize, output: &mut [u8]) {
    let mut packed = [0; 8];
    packed[..indices.len()].copy_from_slice(indices);
    let src = u64::from_le_bytes(packed);
    let mut dst = 0u64;
    for i in 0..16 {
        let j = ((y % 2) * 2 + i / 8) * 4 + (x % 2) * 2 + (i % 4) / 2;
        dst |= ((src >> (bits * j)) & ((1 << bits) - 1)) << (bits * i);
    }
    output.copy_from_slice(&dst.to_le_bytes()[..output.len()]);
}

// Split each block into four blocks. Each new block uses the same palette
// and repeats its quadrant's selectors, so even BC1 punch-through is exact.
fn double_level(input: &TextureInput) -> Result<Vec<u8>, TextureError> {
    use DxgiFormat::*;
    let f = input.format;
    if !matches!(
        f,
        Bc1Unorm
            | Bc1UnormSrgb
            | Bc2Unorm
            | Bc3Unorm
            | Bc3UnormSrgb
            | R8G8B8A8Unorm
            | R8G8B8A8UnormSrgb
            | B8G8R8A8Unorm
            | B8G8R8A8UnormSrgb
    ) {
        return Err(TextureError::UnsupportedFormat(f.to_dxgi()));
    }
    let bytes = f
        .element_bytes()
        .ok_or(TextureError::UnsupportedFormat(f.to_dxgi()))?;
    let (w, h) = (input.width / f.block_dim(), input.height / f.block_dim());
    if w == 0
        || h == 0
        || !input.width.is_multiple_of(f.block_dim())
        || !input.height.is_multiple_of(f.block_dim())
    {
        return Err(TextureError::InvalidContainer(
            "partial block enlargement".into(),
        ));
    }
    let (w, h) = (w as usize, h as usize);
    let src = &input.mips[0];
    let mut out = vec![0; src.len() * 4];
    for y in 0..h * 2 {
        for x in 0..w * 2 {
            let from = &src[(y / 2 * w + x / 2) * bytes..][..bytes];
            let to = &mut out[(y * w * 2 + x) * bytes..][..bytes];
            to.copy_from_slice(from);
            if f.block_dim() == 4 {
                quadrant(&from[bytes - 4..], 2, x, y, &mut to[bytes - 4..]);
                match f {
                    Bc2Unorm => quadrant(&from[..8], 4, x, y, &mut to[..8]),
                    Bc3Unorm | Bc3UnormSrgb => quadrant(&from[2..8], 3, x, y, &mut to[2..8]),
                    _ => {}
                }
            }
        }
    }
    Ok(out)
}

impl TextureInput {
    /// For loose static models on clients where tail-only materials sample
    /// black. Preserve the source chain byte-for-byte, prepending nearest
    /// copies only until the pool has a separate read. Adds no source detail.
    /// Opt in before packing. This may change the dimensions and tile mode.
    pub fn into_streamable(mut self) -> Result<Self, TextureError> {
        if self.mips.is_empty()
            || self.mips.len() > 15
            || self.width == 0
            || self.height == 0
            || self.width > 16384
            || self.height > 16384
        {
            return Err(TextureError::InvalidContainer(
                "invalid streamed dimensions or mip count".into(),
            ));
        }
        for (i, payload) in self.mips.iter().enumerate() {
            let expected = self
                .format
                .mip_linear_bytes(self.width >> i, self.height >> i)
                .ok_or(TextureError::UnsupportedFormat(self.format.to_dxgi()))?;
            if expected != payload.len() {
                return Err(TextureError::InvalidMipPayload {
                    level: i as u32,
                    expected,
                    actual: payload.len(),
                });
            }
        }
        loop {
            let mode = self
                .tile_mode
                .unwrap_or_else(|| choose_tile_mode(self.width, self.height, self.format));
            let layout = compute_surface_layout(
                self.width,
                self.height,
                self.mips.len() as u32,
                self.format,
                mode,
            )?;
            if super::ttpf::has_separate_read(&layout) {
                return Ok(self);
            }
            if self.width > 8192
                || self.height > 8192
                || self.mips.len() >= 15
                || self.mips[0].len() > 4 * 1024 * 1024
            {
                return Err(TextureError::InvalidContainer(
                    "no bounded streamable enlargement".into(),
                ));
            }
            let top = double_level(&self)?;
            self.width *= 2;
            self.height *= 2;
            self.tile_mode = None;
            self.mips.insert(0, top);
        }
    }
}
