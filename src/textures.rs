use crate::rsc7::{Resource, Result, half, pointer, word};
use std::collections::BTreeSet;

#[derive(Default)]
pub struct Dictionaries {
    pub models: Vec<u32>,
    pub textures: Vec<Texture>,
}

pub struct Texture {
    pub address: usize,
    pub width: usize,
    pub height: usize,
    pub levels: u8,
    pub format: u32,
    pub size: usize,
}

fn texture(r: &Resource, address: usize) -> Result<Texture> {
    let obj = r.segment(address, 120)?;
    let width = half(obj, 80)?;
    let height = half(obj, 82)?;
    let depth = half(obj, 84)?;
    let format = word(obj, 88)?;
    // +92 is not the mip count in legacy PC dictionaries.
    let levels = obj[93];
    if width == 0 || height == 0 || depth != 1 || !(1..=16).contains(&levels) {
        return Err(format!(
            "invalid texture {width}x{height}x{depth}, {levels} levels"
        ));
    }
    let (block, unit) = match format {
        0x31545844 | 0x31495441 => (4, 8), // DXT1, ATI1
        0x33545844 | 0x35545844 | 0x32495441 | 0x20374342 | 0x374342 | 98 => (4, 16),
        21 | 22 | 32 => (1, 4),
        25 | 26 => (1, 2),
        28 | 50 => (1, 1),
        _ => return Err(format!("unrecognized texture encoding {format:#x}")),
    };
    let mut size = 0;
    for level in 0..levels {
        size += (width >> level).max(1).div_ceil(block)
            * (height >> level).max(1).div_ceil(block)
            * unit;
    }
    r.segment(pointer(obj, 112)?, size)?;
    Ok(Texture {
        address,
        width,
        height,
        levels,
        format,
        size,
    })
}

fn entries<'a>(r: &'a Resource, dict: &[u8]) -> Result<(&'a [u8], &'a [u8])> {
    let count = half(dict, 56)?;
    if half(dict, 40)? != count {
        return Err("dictionary key/value count mismatch".into());
    }
    if count == 0 {
        return Ok((&[], &[]));
    }
    Ok((
        r.segment(pointer(dict, 32)?, count * 4)?,
        r.segment(pointer(dict, 48)?, count * 8)?,
    ))
}

pub(crate) fn member(r: &Resource, hash: u32) -> Result<usize> {
    let (keys, values) = entries(r, r.segment(0x50000000, 64)?)?;
    let mut matched = None;
    for (key, value) in keys.chunks_exact(4).zip(values.chunks_exact(8)) {
        if word(key, 0)? == hash && matched.replace(pointer(value, 0)?).is_some() {
            return Err(format!("ambiguous drawable {hash:#x}"));
        }
    }
    matched.ok_or_else(|| format!("missing drawable {hash:#x}"))
}

fn embedded(r: &Resource, address: usize) -> Result<usize> {
    if address == 0 {
        return Ok(0);
    }
    let shaders = pointer(r.segment(address, 24)?, 16)?;
    if shaders == 0 {
        return Ok(0);
    }
    pointer(r.segment(shaders, 16)?, 8)
}

pub fn inspect(r: &Resource, ext: &str) -> Result<Dictionaries> {
    let mut result = Dictionaries::default();
    let mut dictionaries = BTreeSet::new();
    let root = r.segment(0x50000000, 64)?;
    match ext {
        "ytd" => {
            dictionaries.insert(0x50000000);
        }
        "ypt" => {
            dictionaries.insert(pointer(root, 32)?);
        }
        "ydr" => {
            dictionaries.insert(embedded(r, 0x50000000)?);
        }
        "yft" => {
            dictionaries.insert(embedded(r, pointer(root, 48)?)?);
        }
        "ydd" => {
            let (keys, drawables) = entries(r, root)?;
            for (key, drawable) in keys.chunks_exact(4).zip(drawables.chunks_exact(8)) {
                result.models.push(word(key, 0)?);
                dictionaries.insert(embedded(r, pointer(drawable, 0)?)?);
            }
        }
        _ => return Err(format!("unknown resource {ext}")),
    }
    result.textures = dictionary_textures(r, dictionaries)?;
    Ok(result)
}

pub(crate) fn member_textures(r: &Resource, hash: u32) -> Result<Vec<Texture>> {
    dictionary_textures(r, [embedded(r, member(r, hash)?)?])
}

fn dictionary_textures(
    r: &Resource,
    dictionaries: impl IntoIterator<Item = usize>,
) -> Result<Vec<Texture>> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for dict in dictionaries.into_iter().filter(|&address| address != 0) {
        let (_, values) = entries(r, r.segment(dict, 64)?)?;
        for entry in values.chunks_exact(8) {
            let at = pointer(entry, 0)?;
            if seen.insert(at) {
                result.push(texture(r, at)?)
            }
        }
    }
    Ok(result)
}
