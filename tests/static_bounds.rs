use americasm_assetconv::{
    collision::{Chunk, Face, Primitive, TargetSurface, write_static_bounds},
    rsc::{decode_sys_ptr, header::Rsc8Container, read_f32, read_u16, read_u32, read_u64},
};
const TEST_SURFACE: TargetSurface = TargetSurface {
    material: 17,
    filter: [5, 6, 12, 4],
};
fn ptr(s: &[u8], at: usize) -> usize {
    decode_sys_ptr(read_u64(s, at), s.len()).unwrap()
}
fn grid() -> Chunk {
    let mut positions = Vec::new();
    for y in 0..4 {
        for x in 0..5 {
            positions.push([x as f32 * 2.0 - 4.0, y as f32 * 2.0 - 3.0, 1.5]);
        }
    }
    let mut faces = Vec::new();
    for y in 0..3 {
        for x in 0..4 {
            let v = 5 * y + x;
            for ids in [[v, v + 1, v + 5], [v + 5, v + 1, v + 6]] {
                faces.push(Face {
                    shape: Primitive::Triangle(ids),
                    material: 829,
                });
            }
        }
    }
    Chunk {
        positions,
        faces,
        filter: [56, 27],
    }
}
fn inspect(chunk: &Chunk) -> (Vec<u8>, usize) {
    let result = write_static_bounds(chunk, TEST_SURFACE).unwrap();
    let raw = result.to_rsc8_bytes_uncompressed().unwrap();
    let doc = Rsc8Container::from_rsc8_bytes(&raw).unwrap();
    assert_eq!(doc.header.version, 47);
    assert!(doc.gfx.is_empty());
    let sys = doc.sys;
    assert_eq!(sys[16], 6);
    assert_eq!(read_u32(&sys, 152), 0x10001);
    let g = ptr(&sys, ptr(&sys, 112));
    assert_eq!(sys[g + 16], 5);
    assert_eq!(ptr(&sys, 120), ptr(&sys, 128));
    for i in 0..4 {
        assert_eq!(
            read_u32(&sys, ptr(&sys, 136) + 4 * i),
            TEST_SURFACE.filter[i]
        );
    }
    assert_eq!(read_u64(&sys, ptr(&sys, g + 240)), TEST_SURFACE.material);
    assert_eq!(sys[g + 288], 1);
    (sys, g)
}
#[test]
fn flat_surface_preserves_vertices_and_relinks_shared_edges_after_sorting() {
    let c = grid();
    let (b, g) = inspect(&c);
    assert_eq!(read_u32(&b, g + 208), 20);
    assert_eq!(read_u32(&b, g + 212), 24);
    let verts = ptr(&b, g + 176);
    for (i, p) in c.positions.iter().enumerate() {
        for (axis, &actual) in p.iter().enumerate() {
            let at = verts + 6 * i + 2 * axis;
            let q = i16::from_le_bytes([b[at], b[at + 1]]);
            let step = read_f32(&b, g + 144 + 4 * axis);
            let restored = read_f32(&b, g + 160 + 4 * axis) + step * f32::from(q);
            assert!(step > 0.0 && (actual - restored).abs() <= 0.0001);
        }
    }
    let at = ptr(&b, g + 136);
    let tri = |i: usize| [0, 1, 2].map(|j| read_u16(&b, at + 16 * i + 4 + 2 * j));
    let mut found = (0..24).map(|i| tri(i).to_vec()).collect::<Vec<_>>();
    let mut expected = c
        .faces
        .iter()
        .map(|f| f.shape.indices().to_vec())
        .collect::<Vec<_>>();
    found.sort_unstable();
    expected.sort_unstable();
    assert_eq!(found, expected);
    let mut edges = 0;
    for i in 0..24 {
        for j in 0..3 {
            let neighbor = read_u16(&b, at + 16 * i + 10 + 2 * j);
            if neighbor == u16::MAX {
                edges += 1;
                continue;
            }
            let q = tri(usize::from(neighbor));
            assert!((0..3).any(|k| q[k] == tri(i)[(j + 1) % 3] && q[(k + 1) % 3] == tri(i)[j]));
        }
    }
    assert_eq!(edges, 14);
}

#[test]
fn tree_spans_each_polygon_once_with_bounded_leaves() {
    fn walk(s: &[u8], start: usize, seen: &mut Vec<usize>) -> usize {
        let n = usize::from(read_u16(s, start + 12));
        let count = usize::from(read_u16(s, start + 14));
        assert!(count <= 4);
        for i in 0..3 {
            let at = start + 2 * i;
            let q = |a: usize| i16::from_le_bytes([s[a], s[a + 1]]);
            assert!(q(at) <= q(at + 6));
        }
        if count > 0 {
            seen.extend(n..n + count);
            return 1;
        }
        let left = walk(s, start + 16, seen);
        let right = walk(s, start + 16 + 16 * left, seen);
        assert_eq!(n, left + right + 1);
        n
    }
    let (b, g) = inspect(&grid());
    let tree = ptr(&b, g + 304);
    let mut seen = Vec::new();
    let used = walk(&b, ptr(&b, tree + 80), &mut seen);
    assert_eq!(used as u32, read_u32(&b, tree + 88));
    assert_eq!(seen, (0..24).collect::<Vec<_>>());
}
#[test]
fn unused_outlier_does_not_move_the_road_or_expand_its_tree() {
    let c = grid();
    let mut dirty = c.clone();
    dirty.positions.push([100_000., -100_000., 100_000.]);
    let (a, ax) = inspect(&c);
    let (b, bx) = inspect(&dirty);
    // Keep source indices stable. Only compare the vertices used by faces.
    let used = c.positions.len() * 6;
    let av = ptr(&a, ax + 176);
    let bv = ptr(&b, bx + 176);
    for field in [32, 48, 144, 160] {
        for k in [0, 4, 8] {
            assert_eq!(read_f32(&a, ax + field + k), read_f32(&b, bx + field + k));
        }
    }
    assert_eq!(&a[av..av + used], &b[bv..bv + used]);
    assert_eq!(&a[32..64], &b[32..64]);
}

#[test]
fn quantized_box_reflections_fit_the_child_and_leaf() {
    let c = Chunk {
        positions: vec![
            [-600., 1., 1.],
            [300.006, -1., 1.],
            [200.007, 1., -1.],
            [99.992, -1., -1.],
        ],
        faces: vec![Face {
            shape: Primitive::Box([0, 1, 2, 3]),
            material: 0,
        }],
        filter: [0, 0],
    };
    let (b, g) = inspect(&c);
    let tree = ptr(&b, g + 304);
    let leaf = ptr(&b, tree + 80);
    let decode = |at: usize, k: usize| {
        let q = i16::from_le_bytes([b[at], b[at + 1]]);
        read_f32(&b, g + 160 + 4 * k) + f32::from(q) * read_f32(&b, g + 144 + 4 * k)
    };
    for k in 0..3 {
        let verts = [0, 1, 2, 3].map(|i| decode(ptr(&b, g + 176) + 6 * i + 2 * k, k));
        let twice_center = verts.iter().sum::<f32>() * 0.5;
        let lo = read_f32(&b, g + 48 + 4 * k).max(decode(leaf + 2 * k, k));
        let hi = read_f32(&b, g + 32 + 4 * k).min(decode(leaf + 6 + 2 * k, k));
        for v in verts {
            for x in [v, twice_center - v] {
                assert!((lo..=hi).contains(&x), "axis {k}: {x} outside {lo}..{hi}");
            }
        }
    }
}

#[test]
fn flat_translated_geometry_has_a_representable_frame_on_each_axis() {
    for elevation in [262144., -262144.] {
        let mut c = grid();
        for p in &mut c.positions {
            p[2] = elevation;
        }
        let (b, g) = inspect(&c);
        assert!(read_f32(&b, g + 56) < elevation);
        assert!(read_f32(&b, g + 40) > elevation);
        assert!(read_f32(&b, g + 152) > 0.);
    }
}

#[test]
fn invalid_source_is_refused_before_writing() {
    let c = grid();
    for (case, mut bad) in [c.clone(), c.clone(), c.clone(), c].into_iter().enumerate() {
        match case {
            0 => bad.faces.clear(),
            1 => bad.positions.clear(),
            2 => bad.positions[1][1] = f32::NAN,
            _ => bad.faces[0].shape = Primitive::Triangle([1, 2, 63]),
        }
        assert!(write_static_bounds(&bad, TEST_SURFACE).is_err());
    }
}

#[test]
fn box_uses_high_tag_byte_and_all_eight_extremes() {
    // The four stored corners alternate. The opposite of (3,0,1) is (-3,0,-1).
    let c = Chunk {
        positions: vec![[3., 0., 1.], [-1., 2., 1.], [-1., -1., -2.], [-1., -1., 0.]],
        faces: vec![Face {
            shape: Primitive::Box([1, 0, 2, 3]),
            material: 0,
        }],
        filter: [0, 0],
    };
    let (b, g) = inspect(&c);
    assert!(read_f32(&b, g + 48) <= -3.);
    let at = ptr(&b, g + 136);
    assert_eq!(read_u32(&b, at), 3 << 24);
    assert_eq!([4, 6, 8, 10].map(|i| read_u16(&b, at + i)), [1, 0, 2, 3]);
    assert_eq!(read_u32(&b, at + 12), u32::MAX);
}
