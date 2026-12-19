//! Link static tiles to a caller-supplied catalog of pooled textures.
//! A scoped lookup preserves dictionary precedence across unrelated packs.
use super::{Result, valid_name};
use std::collections::{BTreeMap, BTreeSet};
use std::{fs, path::Path};

#[derive(Default)]
pub(super) struct SharedMaterials {
    dictionaries: BTreeMap<String, BTreeMap<String, u64>>,
    cutouts: BTreeMap<u64, bool>,
}

impl SharedMaterials {
    pub(super) fn read(path: &Path) -> Result<Self> {
        if fs::metadata(path)?.len() > 32 * 1024 * 1024 {
            return Err("material catalog exceeds 32 MiB".into());
        }
        let mut table = Self::default();
        for (i, line) in fs::read_to_string(path)?.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            table
                .insert(line)
                .map_err(|e| format!("material catalog line {}: {e}", i + 1))?;
        }
        if table.dictionaries.is_empty() {
            return Err("empty material catalog".into());
        }
        Ok(table)
    }

    fn insert(&mut self, line: &str) -> Result<()> {
        let fields = line.split('\t').collect::<Vec<_>>();
        let [dictionary, name, key, cutout] = fields.as_slice() else {
            return Err("expected dictionary, texture, asset key and cutout flag".into());
        };
        if !valid_name(dictionary)
            || name.is_empty()
            || name.len() > 255
            || !name.bytes().all(|b| b.is_ascii_graphic() || b == 32)
            || key.len() != 16
            || !key.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("invalid dictionary, texture name or asset key".into());
        }
        let key = u64::from_str_radix(key, 16)?;
        let cutout = match *cutout {
            "0" => false,
            "1" => true,
            _ => return Err("expected cutout flag 0 or 1".into()),
        };
        if key == 0
            || self
                .cutouts
                .insert(key, cutout)
                .is_some_and(|previous| previous != cutout)
        {
            return Err("zero key or conflicting coverage for a shared texture".into());
        }
        let images = self
            .dictionaries
            .entry((*dictionary).to_owned())
            .or_default();
        if images.insert(name.to_ascii_lowercase(), key).is_some() {
            return Err("duplicate texture in dictionary".into());
        }
        Ok(())
    }

    pub(super) fn link(
        &self,
        dictionary: &str,
        needed: &mut BTreeSet<String>,
        resolved: &mut BTreeMap<String, u64>,
        cutouts: &mut BTreeSet<u64>,
    ) -> Result<()> {
        let scope = self
            .dictionaries
            .get(dictionary)
            .ok_or_else(|| format!("unknown material dictionary {dictionary}"))?;
        needed.retain(|name| {
            let Some(&key) = scope.get(name) else {
                return true;
            };
            if self.cutouts[&key] {
                cutouts.insert(key);
            }
            resolved.insert(name.clone(), key);
            false
        });
        Ok(())
    }
}
