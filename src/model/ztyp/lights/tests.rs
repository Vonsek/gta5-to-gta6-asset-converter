use super::*;
use crate::{
    model::{
        Aabb,
        ztyp::{ZtypDocument, decode_odrp_ptr},
    },
    rsc::{header::Rsc8Container, read_f32, read_u16, read_u32, read_u64},
};

fn prop() -> ZtypCloneSpec {
    let mut def = ZtypCloneSpec::for_prop("test_lit_pavilion");
    def.bounds = Some(Aabb {
        min: [-10.; 3],
        max: [10.; 3],
    });
    def
}

const LAMP: StaticLight = StaticLight {
    position: [1.5, 2., 4.],
    color: [210, 120, 105],
    intensity: 17.,
    radius: 15.,
    hour_mask: 0xf8003f,
    shape: Shape::Spot {
        direction: [0., 0., -1.],
        inner_degrees: 30.,
        outer_degrees: 65.,
    },
};

#[test]
fn keep_static_light_array_inside_the_first_system_page() {
    let def = prop();
    let raw = build_lit_ztyp(&def, &[LAMP; 92]).unwrap();
    let meta = ZtypDocument::parse_rsc8(&raw).unwrap();
    let lights = meta.blocks.iter().find(|b| b.struct_hash == ATTR).unwrap();
    assert_eq!(lights.byte_size as usize, 92 * STRIDE);
    let end = lights.sys_offset + lights.byte_size as usize;
    assert!(end <= 65536 && end + STRIDE > 65536);
    let sys = Rsc8Container::from_rsc8_bytes(&raw).unwrap().sys;
    assert_eq!(read_u32(&sys, end - STRIDE + 588), 92);
    for n in [93, 96] {
        assert!(build_lit_ztyp(&def, &vec![LAMP; n]).is_err(), "{n} lights");
    }
}

#[test]
fn lights_reachable_from_archetype() {
    let def = prop();
    let point = StaticLight {
        shape: Shape::Point,
        position: [0., -1., 2.],
        ..LAMP
    };
    let raw = build_lit_ztyp(&def, &[LAMP, point]).unwrap();
    let meta = ZtypDocument::parse_rsc8(&raw).unwrap();
    let sys = Rsc8Container::from_rsc8_bytes(&raw).unwrap().sys;
    let arch = meta
        .blocks
        .iter()
        .find(|b| b.struct_hash == 0x82d6_fc83)
        .unwrap()
        .sys_offset;
    assert_eq!(
        read_u16(&sys, arch + 152),
        1,
        "light extension was not attached"
    );
    assert_eq!(meta.structs.len(), 6);
    let resolve = |field: usize, hash: u32, bytes: usize| {
        let (id, delta) = decode_odrp_ptr(read_u64(&sys, field));
        let b = meta.blocks[id as usize - 1];
        assert_eq!(b.struct_hash, hash);
        assert!(delta + bytes <= b.byte_size as usize);
        b.sys_offset + delta
    };
    let list = resolve(arch + 144, 7, 8);
    let ext = resolve(list, 0x2792_2c43, 80);
    assert_eq!(read_u16(&sys, ext + 40), 2);
    assert_eq!(read_u16(&sys, ext + 42), 2);
    let attr = resolve(ext + 32, 0xf54b_227b, 2 * 672);
    for (i, lamp) in [LAMP, point].iter().enumerate() {
        let a = attr + i * 672;
        assert_eq!(super::super::read_vec3(&sys, a + 288), lamp.position);
        assert_eq!(super::super::read_vec3(&sys, a + 300), lamp.position);
        assert_eq!(read_f32(&sys, a + 312), lamp.intensity);
        assert_eq!(read_u32(&sys, a + 324), lamp.hour_mask);
        assert_eq!(read_f32(&sys, a + 328), lamp.radius);
        assert_eq!(read_u32(&sys, a + 604), 0);
        assert_eq!(&sys[a + 648..a + 651], lamp.color);
        assert_eq!(sys[a + 657], [2, 1][i]);
        assert_eq!(read_u32(&sys, a + 588) as usize, i + 1);
    }
    assert_eq!(super::super::read_vec3(&sys, attr + 416), [0., 0., -1.]);
    assert_eq!(read_f32(&sys, attr + 440), 30.);
    assert_eq!(read_f32(&sys, attr + 444), 65.);
    assert_eq!(build_lit_ztyp(&def, &[LAMP, point]).unwrap(), raw);
}

#[test]
fn empty_is_unchanged_and_invalid_lights_are_rejected() {
    let def = prop();
    assert_eq!(
        build_lit_ztyp(&def, &[]).unwrap(),
        build_synthetic_ztyp(&def).unwrap()
    );
    assert!(build_lit_ztyp(&ZtypCloneSpec::for_vehicle("vehicle"), &[LAMP]).is_err());
    for bad in [
        StaticLight {
            intensity: f32::NAN,
            ..LAMP
        },
        StaticLight { radius: 0., ..LAMP },
        StaticLight {
            hour_mask: 1 << 24,
            ..LAMP
        },
        StaticLight {
            position: [0., 25., 0.],
            ..LAMP
        },
        StaticLight {
            position: [0., 0., f32::NAN],
            ..LAMP
        },
        StaticLight {
            shape: Shape::Spot {
                direction: [0.; 3],
                inner_degrees: 30.,
                outer_degrees: 60.,
            },
            ..LAMP
        },
        StaticLight {
            shape: Shape::Spot {
                direction: [1., 0., 0.],
                inner_degrees: 40.,
                outer_degrees: 20.,
            },
            ..LAMP
        },
    ] {
        assert!(build_lit_ztyp(&def, &[bad]).is_err(), "{bad:?}");
    }
    assert!(build_lit_ztyp(&def, &[LAMP; 1561]).is_err());
}

#[test]
fn capsule_keeps_its_axis_tangent_and_length() {
    let light = |direction, tangent, length| StaticLight {
        shape: Shape::Capsule {
            direction,
            tangent,
            length,
        },
        ..LAMP
    };
    let dir = [0., 0., 2.];
    let tangent = [0., -3., 0.];
    let raw = build_lit_ztyp(&prop(), &[light(dir, tangent, 21.)]).unwrap();
    let meta = ZtypDocument::parse_rsc8(&raw).unwrap();
    let sys = Rsc8Container::from_rsc8_bytes(&raw).unwrap().sys;
    let a = meta
        .blocks
        .iter()
        .find(|b| b.struct_hash == 0xf54b_227b)
        .unwrap()
        .sys_offset;
    assert_eq!(sys[a + 657], 4);
    assert_eq!(super::super::read_vec3(&sys, a + 416), [0., 0., 1.]);
    assert_eq!(super::super::read_vec3(&sys, a + 428), [0., -1., 0.]);
    assert_eq!(super::super::read_vec3(&sys, a + 476), [21., 0., 0.]);
    assert_eq!(
        (read_f32(&sys, a + 440), read_f32(&sys, a + 444)),
        (10., 25.)
    );
    for bad in [
        light(dir, tangent, 0.),
        light(dir, tangent, f32::NAN),
        light(dir, dir, 1.),
        light([0.; 3], tangent, 1.),
        light(dir, [0.; 3], 1.),
        light(dir, [f32::INFINITY, 0., 0.], 1.),
    ] {
        assert!(build_lit_ztyp(&prop(), &[bad]).is_err());
    }
}
