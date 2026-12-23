//! Stock RSC8 resources read as templates: their drawable parsed, their system segment
//! decomposed into blocks so the drawable's geometry can be replaced and the rest kept.

use std::collections::BTreeMap;

use crate::model::ModelError;
use crate::model::drawable::{Drawable, LodRecord};
use crate::rsc::block_graph::BlockGraph;
use crate::rsc::header::{ResourceKind, Rsc8Container};
use crate::rsc::{decode_sys_ptr, read_u64};

/// A parsed template.
#[derive(Debug, Clone)]
pub struct Template {
    pub kind: ResourceKind,
    pub container: Rsc8Container,
    pub drawable: Drawable,
    pub(crate) graph: BlockGraph,
}

/// Fragment root field pointing to the fragment's drawable.
const FRAGMENT_DRAWABLE: usize = 0x18;

/// System offset of the drawable a template of `kind` holds in its system segment `sys`: the
/// root of a drawable, the one a fragment's root points to at +0x18.
pub(crate) fn drawable_offset(kind: ResourceKind, sys: &[u8]) -> Result<usize, ModelError> {
    match kind {
        ResourceKind::Drawable => Ok(0),
        ResourceKind::Fragment => sys
            .get(FRAGMENT_DRAWABLE..FRAGMENT_DRAWABLE + 8)
            .and_then(|_| decode_sys_ptr(read_u64(sys, FRAGMENT_DRAWABLE), sys.len()))
            .ok_or_else(|| ModelError::Invalid("the fragment has no drawable".into())),
        other => Err(ModelError::Invalid(format!(
            "a template is a drawable or a fragment, not a {}",
            other.name()
        ))),
    }
}

/// Decompose `container`'s system segment into blocks, typed from `drawable`.
pub(crate) fn blocks(
    container: &Rsc8Container,
    drawable: &Drawable,
) -> Result<BlockGraph, ModelError> {
    let mut hints = BTreeMap::new();
    drawable.collect_hints(&mut hints);
    BlockGraph::from_segments(&container.sys, container.gfx.len(), &hints)
        .map_err(|e| ModelError::Invalid(format!("template does not decompose into blocks: {e}")))
}

impl Template {
    /// Read an RSC8 file as a template of `kind`.
    pub fn read(bytes: &[u8], kind: ResourceKind) -> Result<Self, ModelError> {
        let container = Rsc8Container::from_rsc8_bytes(bytes)?;
        container.header.validate_kind(kind)?;
        let drawable = Drawable::parse(
            &container.sys,
            container.gfx.len(),
            drawable_offset(kind, &container.sys)?,
        )?;
        let graph = blocks(&container, &drawable)?;
        Ok(Self {
            kind,
            container,
            drawable,
            graph,
        })
    }

    /// The LOD list at `level`, if it holds a model a replacement can fill.
    pub fn lod(&self, level: usize) -> Option<&LodRecord> {
        self.drawable
            .lods
            .iter()
            .find(|l| l.level == level && !l.models.is_empty())
    }
}
