//! Segment builder and donor-based pointer relinker for writing new or modified RAGE9 resources.

use crate::rsc::{ALIGN, BIG_CHUNK_UNIT, GFX_BASE, SYS_BASE, align_up, write_u64};

/// Linear arena allocator for building fresh system & graphics segments with tracked pointers.
#[derive(Debug, Default)]
pub struct SegmentBuilder {
    pub sys: Vec<u8>,
    pub gfx: Vec<u8>,
    sys_crossing: usize,
    gfx_crossing: usize,
}

// Large chunks and tails may be mapped to unrelated addresses at runtime.
// Only the last 64 KiB boundary can become a split in this resource format.
fn remember_crossing(previous: &mut usize, offset: usize, end: usize) {
    let boundary = end / BIG_CHUNK_UNIT * BIG_CHUNK_UNIT;
    if offset < boundary && boundary < end {
        *previous = boundary;
    }
}

/// Copy `bytes` to the end of `segment` at the next offset congruent to `phase` modulo 16.
fn place(segment: &mut Vec<u8>, crossing: &mut usize, bytes: &[u8], phase: usize) -> usize {
    let off = align_up(segment.len(), ALIGN) + phase % ALIGN;
    segment.resize(off, 0);
    segment.extend_from_slice(bytes);
    remember_crossing(crossing, off, segment.len());
    off
}

fn mapped_len(len: usize, crossing: usize) -> usize {
    if crossing != 0 && len / BIG_CHUNK_UNIT * BIG_CHUNK_UNIT == crossing {
        align_up(len, BIG_CHUNK_UNIT)
    } else {
        align_up(len, ALIGN)
    }
}

impl SegmentBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocate `size` zeroed bytes in the system segment (16-byte aligned) and return its offset.
    pub fn alloc_sys(&mut self, size: usize) -> usize {
        let off = align_up(self.sys.len(), ALIGN);
        self.sys.resize(off + size, 0);
        remember_crossing(&mut self.sys_crossing, off, self.sys.len());
        off
    }

    /// Write raw bytes into the system segment (16-byte aligned) and return its offset.
    pub fn push_sys(&mut self, bytes: &[u8]) -> usize {
        let off = self.alloc_sys(bytes.len());
        self.sys[off..off + bytes.len()].copy_from_slice(bytes);
        off
    }

    /// Write a NUL-terminated ASCII/UTF-8 string into the system segment and return its offset.
    pub fn push_cstr(&mut self, s: &str) -> usize {
        let mut buf = s.as_bytes().to_vec();
        buf.push(0);
        self.push_sys(&buf)
    }

    /// Write raw bytes into the graphics segment (16-byte aligned) and return its offset.
    pub fn push_gfx(&mut self, bytes: &[u8]) -> usize {
        let off = align_up(self.gfx.len(), ALIGN);
        let padded = align_up(bytes.len(), ALIGN);
        self.gfx.resize(off + padded, 0);
        remember_crossing(&mut self.gfx_crossing, off, self.gfx.len());
        self.gfx[off..off + bytes.len()].copy_from_slice(bytes);
        off
    }

    /// Copy bytes into the system segment at the next offset congruent to `phase` modulo 16.
    /// Tagged pointers keep their low bits when a block keeps its phase.
    pub fn place_sys(&mut self, bytes: &[u8], phase: usize) -> usize {
        place(&mut self.sys, &mut self.sys_crossing, bytes, phase)
    }

    /// Copy bytes into the graphics segment at the next offset congruent to `phase` modulo 16.
    pub fn place_gfx(&mut self, bytes: &[u8], phase: usize) -> usize {
        let off = place(&mut self.gfx, &mut self.gfx_crossing, bytes, phase);
        // Padding to 16 cannot cross a 64 KiB boundary: boundaries are multiples of 16.
        self.gfx.resize(align_up(self.gfx.len(), ALIGN), 0);
        off
    }

    /// Write a system virtual pointer (`SYS_BASE + target_off`) at `field_off` in `sys`.
    pub fn write_sys_ptr(&mut self, field_off: usize, target_off: usize) {
        write_u64(&mut self.sys, field_off, SYS_BASE + target_off as u64);
    }

    /// Write a graphics virtual pointer (`GFX_BASE + target_off`) at `field_off` in `sys`.
    pub fn write_gfx_ptr(&mut self, field_off: usize, target_off: usize) {
        write_u64(&mut self.sys, field_off, GFX_BASE + target_off as u64);
    }

    /// Preserve complete allocations across separately mapped large and tail chunks.
    pub fn finish(mut self) -> (Vec<u8>, Vec<u8>) {
        let sys_len = mapped_len(self.sys.len(), self.sys_crossing);
        let gfx_len = mapped_len(self.gfx.len(), self.gfx_crossing);
        self.sys.resize(sys_len, 0);
        self.gfx.resize(gfx_len, 0);
        (self.sys, self.gfx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rsc::block_graph::BlockGraph;
    use std::collections::BTreeMap;

    #[test]
    fn builder_and_block_graph_roundtrip() {
        let mut b = SegmentBuilder::new();
        let root = b.alloc_sys(0x40);
        let pm = b.alloc_sys(0x10);
        let name = b.push_cstr("test_asset");
        let gfx = b.push_gfx(&[0xAA; 64]);

        b.write_sys_ptr(root + 0x08, pm);
        b.write_sys_ptr(root + 0x10, name);
        b.write_gfx_ptr(root + 0x18, gfx);

        let (sys, gfx_buf) = b.finish();
        let graph = BlockGraph::from_segments(&sys, gfx_buf.len(), &BTreeMap::new()).unwrap();
        assert_eq!(graph.blocks.len(), 3);
        let replay = graph.serialize_replay();
        assert_eq!(replay, sys);
    }
}
