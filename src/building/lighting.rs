//! Optional, tab-separated tile-local lighting supplied by the caller.
use super::{Result, valid_name};
use crate::model::ztyp::lights::{Shape, StaticLight};
use std::{collections::BTreeMap, fs, path::Path};

fn parse(row: &str) -> Result<(&str, StaticLight)> {
    let fields: Vec<_> = row.split('\t').collect();
    let [tile, x, y, z, r, g, b, intensity, radius, hours, shape @ ..] = fields.as_slice() else {
        return Err("short light row".into());
    };
    if !valid_name(tile) {
        return Err("invalid tile name".into());
    }
    let shape = match shape {
        ["point"] => Shape::Point,
        ["spot", dx, dy, dz, inner, outer] => Shape::Spot {
            direction: [dx.parse()?, dy.parse()?, dz.parse()?],
            inner_degrees: inner.parse()?,
            outer_degrees: outer.parse()?,
        },
        ["capsule", dx, dy, dz, tx, ty, tz, length] => Shape::Capsule {
            direction: [dx.parse()?, dy.parse()?, dz.parse()?],
            tangent: [tx.parse()?, ty.parse()?, tz.parse()?],
            length: length.parse()?,
        },
        _ => return Err("invalid point, spot or capsule fields".into()),
    };
    let hour_mask = match hours.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16)?,
        None => hours.parse()?,
    };
    Ok((
        tile,
        StaticLight {
            position: [x.parse()?, y.parse()?, z.parse()?],
            color: [r.parse()?, g.parse()?, b.parse()?],
            intensity: intensity.parse()?,
            radius: radius.parse()?,
            hour_mask,
            shape,
        },
    ))
}

pub(super) fn read(path: &Path) -> Result<BTreeMap<String, Vec<StaticLight>>> {
    if fs::metadata(path)?.len() > 32 * 1024 * 1024 {
        return Err("light manifest exceeds 32 MiB".into());
    }
    let text = fs::read_to_string(path)?;
    let mut groups = BTreeMap::<String, Vec<StaticLight>>::new();
    for (i, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, light) = parse(line).map_err(|e| format!("light line {}: {e}", i + 1))?;
        let lights = groups.entry(key.to_owned()).or_default();
        if lights.len() >= StaticLight::MAX_PER_BLOCK {
            return Err(format!(
                "too many lights on tile {key}, split it into groups of at most {}",
                StaticLight::MAX_PER_BLOCK
            )
            .into());
        }
        lights.push(light);
    }
    if groups.is_empty() {
        return Err("no light rows".into());
    }
    Ok(groups)
}
