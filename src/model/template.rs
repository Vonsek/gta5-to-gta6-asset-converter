//! Stock RSC8 resources read as templates: their drawable parsed, their system segment
//! decomposed into blocks so the drawable's geometry can be replaced and the rest kept.

use std::collections::BTreeMap;

use crate::model::ModelError;
use crate::model::drawable::{Drawable, LodRecord};
use crate::rsc::block_graph::BlockGraph;
use crate::rsc::header::{ResourceKind, Rsc8Container};

/// A parsed template.
#[derive(Debug, Clone)]
pub struct Template {
    pub kind: ResourceKind,
    pub container: Rsc8Container,
    pub drawable: Drawable,
    pub(crate) graph: BlockGraph,
}

/// System offset of the drawable a template of `kind` holds.
pub(crate) fn drawable_offset(kind: ResourceKind) -> Result<usize, ModelError> {
    match kind {
        ResourceKind::Drawable => Ok(0),
        ResourceKind::Fragment => Err(ModelError::Invalid(
            "fragment templates are not supported yet".into(),
        )),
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
        Self::from_container(Rsc8Container::from_rsc8_bytes(bytes)?, kind)
    }

    pub fn from_container(
        container: Rsc8Container,
        kind: ResourceKind,
    ) -> Result<Self, ModelError> {
        container.header.validate_kind(kind)?;
        let drawable =
            Drawable::parse(&container.sys, container.gfx.len(), drawable_offset(kind)?)?;
        let graph = blocks(&container, &drawable)?;
        Ok(Self {
            kind,
            container,
            drawable,
            graph,
        })
    }

    /// The LOD lists a replacement can fill, in level order: those that hold a model.
    pub fn lods(&self) -> impl Iterator<Item = &LodRecord> {
        self.drawable.lods.iter().filter(|l| !l.models.is_empty())
    }
}
