//! Clean-room RAGE9 `.ttpf` texture pool reader, writer, Gfx10/RDNA2 surface tiler, and mip generator.
//!
//! Public API designed to plug directly into `americasm-assetconv`'s `texpool`, `vehicle`, and
//! `prop` subcommands with zero new Cargo dependencies.

mod coverage;
pub mod mips;
mod repack;
pub use repack::{MAX_REPACK_BYTES, repack_pools, repack_scene};
mod streaming;
pub mod tiling;
pub mod ttpf;

use crate::codec::murmur3::murmur3_x64_128_lo;

pub use mips::{
    LodMipValidation, MIN_REQUIRED_LOD_MIPS, MipLevel, ParsedDds, ensure_lod_mips,
    generate_rgba8_mips, max_mip_count, parse_dds_texture, required_lod_mips, validate_lod_mips,
    write_dds_texture,
};
pub use tiling::{
    DxgiFormat, MipLayout, SurfaceLayout, TileMode, choose_tile_mode, compute_surface_layout,
    detile_surface, tile_surface,
};
pub use ttpf::{
    ChunkCodec, DEFAULT_CHUNK_VIRTUAL_BYTES, DecodedTexture, EtpfRecord, MAX_TEXTURES_PER_POOL,
    Rds5ChunkEntry, TextureInput, TtpfPool, TtpfPoolBuilder, TtpfWriteOptions,
};

/// Errors produced while reading, writing, tiling, or validating `.ttpf` texture pools.
#[derive(Debug)]
pub enum TextureError {
    InvalidDimensions {
        width: u32,
        height: u32,
        mips: u32,
    },
    UnsupportedFormat(u8),
    UnsupportedTileMode(u16),
    UnsupportedCodec(u8),
    InvalidContainer(String),
    InvalidDds(String),
    PoolLimitExceeded(usize),
    DuplicateKey(u64),
    UnsortedKeys {
        index: usize,
        prev: u64,
        curr: u64,
    },
    IndexOutOfBounds(usize),
    KeyNotFound(u64),
    MipCountMismatch {
        expected: usize,
        actual: usize,
    },
    InvalidMipPayload {
        level: u32,
        expected: usize,
        actual: usize,
    },
    TruncatedSurface {
        expected: usize,
        actual: usize,
    },
    Codec(String),
    Io(std::io::Error),
}

/// Keep the final slash as the boundary for existing pools. When it cannot
/// identify the boundary, prefix the byte length in a domain that an ordinary
/// resource name cannot use (NUL terminates the source string).
pub(crate) fn texture_identity(pack_name: &str, texture_name: &str) -> String {
    if texture_name.contains('/') || pack_name.starts_with('/') || pack_name.ends_with('/') {
        format!("\0{}:{pack_name}{texture_name}", pack_name.len())
    } else {
        format!("{pack_name}/{texture_name}")
    }
}

/// Compute the low 64 bits of Murmur3 over the ASCII-folded texture identity.
pub fn custom_texture_key(pack_name: &str, texture_name: &str) -> u64 {
    let mut combined = texture_identity(pack_name, texture_name);
    combined.make_ascii_lowercase();
    murmur3_x64_128_lo(combined.as_bytes(), 0)
}

impl From<std::io::Error> for TextureError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
impl std::fmt::Display for TextureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for TextureError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_page_streaming_descriptors_match_surface_sizes() {
        // Tile packing and texture streaming have different boundaries.
        // Confirm that split reads identify the packed remainder and all
        // standalone levels, including when their raw bytes round-trip.
        use DxgiFormat::{Bc1Unorm as Bc1, Bc3Unorm as Bc3};
        let cases = [
            (128, 128, Bc1, 6, (2, 0, 0, 0)),
            (256, 128, Bc1, 6, (4, 1, 130, 0)),
            (256, 256, Bc1, 7, (4, 1, 259, 0)),
            (256, 256, Bc3, 7, (4, 1, 358, 0)),
            (512, 512, Bc1, 8, (6, 3, 65, 0x00b8_00d4)),
            (512, 512, Bc3, 8, (4, 3, 1154, 0x0150_00f5)),
            (1024, 1024, Bc1, 9, (4, 3, 1283, 0x00b0_0106)),
            (1024, 1024, Bc3, 9, (0, 3, 0, 0)),
        ];
        for (width, height, format, mips, fields) in cases {
            let input = TextureInput {
                key: 7,
                width,
                height,
                format,
                tile_mode: None,
                mips: (0..mips)
                    .map(|k| {
                        vec![k as u8; format.mip_linear_bytes(width >> k, height >> k).unwrap()]
                    })
                    .collect(),
            };
            let mut writer = TtpfPoolBuilder::new();
            writer.add_texture(input.clone()).unwrap();
            let raw = writer
                .build(TtpfWriteOptions {
                    codec: ChunkCodec::Raw,
                    ..Default::default()
                })
                .unwrap();
            let parsed = TtpfPool::parse(raw).unwrap();
            let rec = parsed.records[0];
            assert_eq!(
                (rec.mode, rec.non_tail, rec.c_high, rec.aux_d),
                fields,
                "{width}x{height} {format:?}"
            );
            assert_eq!(parsed.decode_texture(0).unwrap().mips, input.mips);
        }
    }

    #[test]
    fn r3_synthetic_ttpf_roundtrip_raw_and_zlib() {
        let k_bc1 = custom_texture_key("v4_pack", "body_albedo");
        let k_bc3 = custom_texture_key("v4_pack", "decal_alpha");
        let k_bc5 = custom_texture_key("v4_pack", "body_normal");
        let k_bc7 = custom_texture_key("v4_pack", "interior_detail");
        let k_rgba = custom_texture_key("v4_pack", "badge_rgba");

        let make_bc = |w: u32, h: u32, mips: u32, fmt: DxgiFormat, seed: u8| -> Vec<Vec<u8>> {
            (0..mips)
                .map(|l| {
                    let mw = (w >> l).max(1);
                    let mh = (h >> l).max(1);
                    let sz = fmt.mip_linear_bytes(mw, mh).unwrap();
                    (0..sz)
                        .map(|i| seed.wrapping_add((i % 251) as u8).wrapping_add(l as u8))
                        .collect()
                })
                .collect()
        };

        let bc1_mips = make_bc(128, 128, 6, DxgiFormat::Bc1UnormSrgb, 11);
        let bc3_mips = make_bc(64, 64, 5, DxgiFormat::Bc3Unorm, 29);
        let bc5_mips = make_bc(256, 256, 7, DxgiFormat::Bc5Unorm, 47);
        let bc7_mips = make_bc(128, 64, 5, DxgiFormat::Bc7UnormSrgb, 73);
        let rgba_base: Vec<u8> = (0..64 * 64 * 4)
            .map(|i| ((i * 17 + 5) & 0xFF) as u8)
            .collect();
        let expected_rgba_mips: Vec<Vec<u8>> = generate_rgba8_mips(64, 64, &rgba_base)
            .unwrap()
            .into_iter()
            .map(|m| m.data)
            .collect();

        // Write DDS for BC7 and ingest via add_dds to exercise DDS -> TTPF path too.
        let bc7_dds = write_dds_texture(128, 64, DxgiFormat::Bc7UnormSrgb, &bc7_mips).unwrap();

        for codec in [ChunkCodec::Raw, ChunkCodec::Zlib] {
            let mut builder = TtpfPoolBuilder::new();
            // Insert out of order to verify ascending u64 key sorting!
            builder
                .add_texture(TextureInput {
                    key: k_bc5,
                    width: 256,
                    height: 256,
                    format: DxgiFormat::Bc5Unorm,
                    tile_mode: None,
                    mips: bc5_mips.clone(),
                })
                .unwrap();
            builder
                .add_texture(TextureInput {
                    key: k_bc1,
                    width: 128,
                    height: 128,
                    format: DxgiFormat::Bc1UnormSrgb,
                    tile_mode: None,
                    mips: bc1_mips.clone(),
                })
                .unwrap();
            builder.add_dds(k_bc7, &bc7_dds).unwrap();
            builder.add_rgba8(k_rgba, 64, 64, &rgba_base).unwrap();
            builder
                .add_texture(TextureInput {
                    key: k_bc3,
                    width: 64,
                    height: 64,
                    format: DxgiFormat::Bc3Unorm,
                    tile_mode: None,
                    mips: bc3_mips.clone(),
                })
                .unwrap();

            let raw_pool = builder
                .build(TtpfWriteOptions {
                    codec,
                    chunk_virtual_bytes: 64 * 1024,
                })
                .unwrap();

            let original_ptr = raw_pool.as_ptr();
            let parsed = TtpfPool::parse(raw_pool).unwrap();
            assert_eq!(parsed.len(), 5);
            // Verify keys strictly sorted ascending
            assert!(parsed.keys.windows(2).all(|w| w[0] < w[1]));

            assert_eq!(parsed.decode_by_key(k_bc1).unwrap().mips, bc1_mips);
            assert_eq!(parsed.decode_by_key(k_bc3).unwrap().mips, bc3_mips);
            assert_eq!(parsed.decode_by_key(k_bc5).unwrap().mips, bc5_mips);
            assert_eq!(parsed.decode_by_key(k_bc7).unwrap().mips, bc7_mips);
            assert_eq!(
                parsed.decode_by_key(k_rgba).unwrap().mips,
                expected_rgba_mips
            );
            let recovered = parsed.into_bytes();
            assert_eq!(recovered.as_ptr(), original_ptr);
        }
    }

    #[test]
    fn rejects_duplicate_and_reserved_keys() {
        let k = custom_texture_key("pack", "tex");
        let mut b = TtpfPoolBuilder::new().with_reserved_keys([k]);
        let err = b.add_rgba8(k, 4, 4, &[0u8; 64]).unwrap_err();
        assert!(matches!(err, TextureError::DuplicateKey(x) if x == k));
    }

    #[test]
    fn r3_stock_vehicle_pool_roundtrip_if_present() {
        let Some(stock_path) =
            std::env::var_os("AMERICASM_TEST_STOCK_POOL").map(std::path::PathBuf::from)
        else {
            return;
        };

        let pool = TtpfPool::open(stock_path).expect("parse stock ttdb_vehicles.ttpf");
        assert!(pool.len() >= 100);

        // Pick up to 50 zlib/raw 2D textures across formats & sizes and roundtrip through our writer.
        let mut builder = TtpfPoolBuilder::new();
        let mut expected = Vec::new();
        for idx in 0..pool.len() {
            if expected.len() >= 50 {
                break;
            }
            if let Ok(decoded) = pool.decode_texture(idx) {
                builder
                    .add_texture(TextureInput {
                        key: decoded.key,
                        width: decoded.width,
                        height: decoded.height,
                        format: decoded.format,
                        tile_mode: Some(decoded.tile_mode),
                        mips: decoded.mips.clone(),
                    })
                    .unwrap();
                expected.push(decoded);
            }
        }
        assert!(
            expected.len() >= 25,
            "expected at least 25 decodable stock vehicle textures, got {}",
            expected.len()
        );

        let rebuilt_bytes = builder
            .build(TtpfWriteOptions {
                codec: ChunkCodec::Raw,
                chunk_virtual_bytes: 256 * 1024,
            })
            .expect("build R3 raw pool");
        let rebuilt = TtpfPool::parse(rebuilt_bytes).expect("parse R3 rebuilt pool");
        assert_eq!(rebuilt.len(), expected.len());
        for orig in &expected {
            let got = rebuilt.decode_by_key(orig.key).expect("decode rebuilt key");
            assert_eq!(got.width, orig.width);
            assert_eq!(got.height, orig.height);
            assert_eq!(got.format, orig.format);
            assert_eq!(got.mips, orig.mips, "pixel mismatch on key {:#x}", orig.key);
        }
    }
}
