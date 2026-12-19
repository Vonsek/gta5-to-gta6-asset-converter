use americasm_assetconv::texture::{
    ChunkCodec, DxgiFormat, TextureInput, TtpfPool, TtpfPoolBuilder, TtpfWriteOptions,
};

fn source(format: DxgiFormat, width: u32, height: u32, levels: u32) -> TextureInput {
    let mips = (0..levels)
        .map(|k| {
            let n = format.mip_linear_bytes(width >> k, height >> k).unwrap();
            (0..n).map(|i| (i * 19 + 21 + k as usize) as u8).collect()
        })
        .collect();
    TextureInput {
        key: 7,
        width,
        height,
        format,
        tile_mode: None,
        mips,
    }
}

fn promoted(input: TextureInput) -> TextureInput {
    input.into_streamable().unwrap()
}

#[test]
fn streamed_material_keeps_source_levels_and_adds_a_separate_read_when_needed() {
    use DxgiFormat::{B8G8R8A8Unorm as Bgra, Bc1Unorm as Bc1, Bc2Unorm as Bc2, Bc3Unorm as Bc3};
    for (f, w, h, n) in [
        (Bc1, 128, 128, 6),
        (Bc1, 64, 64, 5),
        (Bc1, 4, 4, 1),
        (Bc1, 128, 1024, 6),
        (Bc1, 256, 64, 5),
        (Bc1, 512, 512, 1),
        (Bc1, 1024, 1024, 9),
        (Bc3, 64, 128, 5),
        (Bc2, 32, 32, 4),
        (Bgra, 32, 32, 1),
    ] {
        let orig = source(f, w, h, n);
        let tex = promoted(orig.clone());
        assert_eq!(tex.key, orig.key);
        assert_eq!(tex.format, f);
        let extra = tex.mips.len() - orig.mips.len();
        if (w, h, n) == (1024, 1024, 9) {
            assert_eq!(extra, 0);
        }
        assert_eq!((tex.width, tex.height), (w << extra, h << extra));
        assert_eq!(tex.mips[extra..], orig.mips);
        let mut builder = TtpfPoolBuilder::new();
        builder.add_texture(tex.clone()).unwrap();
        let data = builder
            .build(TtpfWriteOptions {
                codec: ChunkCodec::Raw,
                ..Default::default()
            })
            .unwrap();
        let pool = TtpfPool::parse(data).unwrap();
        assert!(
            pool.records[0].non_tail > 0,
            "no independent texture read for {w}x{h} {f:?}"
        );
        assert_eq!(pool.decode_texture(0).unwrap().mips, tex.mips);
    }
}

fn index(stream: &[u8], bits: u32, xy: usize) -> u64 {
    let packed = stream
        .iter()
        .enumerate()
        .fold(0u64, |acc, (i, b)| acc | (u64::from(*b) << (8 * i)));
    (packed >> (xy as u32 * bits)) & ((1 << bits) - 1)
}

#[test]
fn enlargement_keeps_block_endpoints_and_color_and_alpha_indices() {
    for f in [
        DxgiFormat::Bc1Unorm,
        DxgiFormat::Bc2Unorm,
        DxgiFormat::Bc3Unorm,
    ] {
        let old = source(f, 32, 32, 4);
        let tex = promoted(old.clone());
        assert!(tex.mips.len() > 4);
        let bytes = f.element_bytes().unwrap();
        let top = &tex.mips[tex.mips.len() - 5];
        for y in 0..64 {
            for x in 0..64 {
                let src = &old.mips[0][(y / 8 * 8 + x / 8) * bytes..][..bytes];
                let dst = &top[(y / 4 * 16 + x / 4) * bytes..][..bytes];
                let a = (y / 2 % 4) * 4 + x / 2 % 4;
                let b = y % 4 * 4 + x % 4;
                assert_eq!(&src[bytes - 8..bytes - 4], &dst[bytes - 8..bytes - 4]);
                assert_eq!(
                    index(&src[bytes - 4..], 2, a),
                    index(&dst[bytes - 4..], 2, b)
                );
                if f == DxgiFormat::Bc3Unorm {
                    assert_eq!(&src[..2], &dst[..2]);
                    assert_eq!(index(&src[2..8], 3, a), index(&dst[2..8], 3, b));
                } else if f == DxgiFormat::Bc2Unorm {
                    assert_eq!(index(&src[..8], 4, a), index(&dst[..8], 4, b));
                }
            }
        }
    }
}

#[test]
fn rejects_empty_or_short_payloads_and_partial_blocks() {
    for (w, h, n) in [(0, 8, 1), (4, 4, 0), (7, 8, 1), (8, 8, 16)] {
        assert!(
            source(DxgiFormat::Bc1Unorm, w, h, n)
                .into_streamable()
                .is_err()
        );
    }
    let mut bad = source(DxgiFormat::Bc3Unorm, 16, 16, 3);
    bad.mips[1].pop();
    assert!(bad.into_streamable().is_err());
}

#[test]
fn separates_binary_coverage_from_opaque_and_translucent_maps() {
    let mut t = source(DxgiFormat::Bc3Unorm, 4, 4, 1);
    t.mips[0].fill(0);
    t.mips[0][0] = 255;
    assert!(!t.has_cutout_alpha().unwrap());
    t.mips[0][2] = 1;
    assert!(t.has_cutout_alpha().unwrap());
    t.mips[0][0] = 125;
    assert!(!t.has_cutout_alpha().unwrap());
    t.mips[0].fill(0);
    t.mips[0][2] = 7;
    assert!(t.has_cutout_alpha().unwrap());
    t.format = DxgiFormat::Bc2Unorm;
    t.mips[0][2] = 15;
    assert!(t.has_cutout_alpha().unwrap());
    t.mips[0][..8].fill(0x88);
    assert!(!t.has_cutout_alpha().unwrap());
    let mut t = source(DxgiFormat::Bc1Unorm, 4, 4, 1);
    t.mips[0] = vec![255, 255, 0, 0, 0, 0, 255, 255];
    assert!(!t.has_cutout_alpha().unwrap());
    t.mips[0].truncate(7);
    assert!(t.has_cutout_alpha().is_err());
    let mut t = source(DxgiFormat::B8G8R8A8Unorm, 4, 4, 1);
    t.mips[0].fill(255);
    t.mips[0][11] = 0;
    assert!(t.has_cutout_alpha().unwrap());
    t.mips[0].fill(0);
    assert!(!t.has_cutout_alpha().unwrap());
}
