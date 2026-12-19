//! Virtual pointer-walk block graph for RAGE9 system segments (R1 validation & relinking).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::rsc::{
    ALIGN, GFX_BASE, RscError, SYS_BASE, align_up, decode_gfx_ptr, decode_sys_ptr, read_u64,
    write_u64,
};

/// A single relocation entry inside a block's byte payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtrFixup {
    /// Points to another block in the system segment `(target_block_id, addend_inside_target)`.
    Sys {
        field_offset: usize,
        target_block: usize,
        addend: usize,
    },
    /// Points into the graphics segment at byte offset `gfx_offset`.
    Gfx {
        field_offset: usize,
        gfx_offset: usize,
    },
}

impl PtrFixup {
    /// Offset of the pointer field inside its block.
    pub fn field_offset(&self) -> usize {
        let (Self::Sys { field_offset, .. } | Self::Gfx { field_offset, .. }) = *self;
        field_offset
    }
}

/// Semantic tag for blocks discovered during the R1 pointer walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Root,
    PageMap,
    Drawable,
    Lod,
    Model,
    Geometry,
    VertexLayout,
    IndexDesc,
    IndexBuffer,
    Skeleton,
    ShaderGroup,
    Shader,
    Opaque,
}

/// One contiguous allocation inside the system segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysBlock {
    pub id: usize,
    pub original_offset: usize,
    pub kind: BlockKind,
    pub data: Vec<u8>,
    pub fixups: Vec<PtrFixup>,
}

/// Complete pointer-graph decomposition of a RAGE9 system segment.
#[derive(Debug, Clone)]
pub struct BlockGraph {
    pub blocks: Vec<SysBlock>,
    pub original_sys_len: usize,
    pub original_gfx_len: usize,
}

impl BlockGraph {
    /// Decompose a system segment into contiguous blocks by walking all `0x50000000` pointers
    /// starting from root offset `0`, plus any known typed hints.
    ///
    /// Guarantees:
    /// - Every non-zero byte of `sys` is claimed by exactly one block (otherwise returns `UnclaimedBytes`).
    /// - Every internal `sys` and `gfx` pointer at 8-byte aligned offsets is recorded as a `PtrFixup`.
    pub fn from_segments(
        sys: &[u8],
        gfx_len: usize,
        typed_hints: &BTreeMap<usize, BlockKind>,
    ) -> Result<Self, RscError> {
        if sys.len() < 16 {
            return Err(RscError::OutOfBounds {
                segment: "system",
                offset: 0,
                len: sys.len(),
            });
        }

        // Phase 1: discover all block start offsets reachable by pointer walk + hints.
        // We scan all 8-byte aligned u64s in `sys` that point into `0x50000000..0x50000000+sys.len()`.
        // Using BFS from offset 0 ensures we follow the actual pointer graph, and we also seed
        // any typed hints.
        let mut starts: BTreeSet<usize> = BTreeSet::new();
        starts.insert(0);
        for &off in typed_hints.keys() {
            if off < sys.len() {
                starts.insert(off);
            }
        }

        // First collect all candidate pointer targets across the segment to establish block
        // boundaries accurately (RAGE9 packs blocks tightly back-to-back in system memory).
        let mut ptr_targets: Vec<(usize, usize)> = Vec::new(); // (src_off, dst_off)
        let mut off = 0usize;
        while off + 8 <= sys.len() {
            let val = read_u64(sys, off);
            if let Some(dst) = decode_sys_ptr(val, sys.len()) {
                ptr_targets.push((off, dst));
            }
            off += 8;
        }

        // Build adjacency map from rough intervals, then run reachability from root 0.
        // Every target referenced from inside a reachable region becomes a block start.
        let mut all_candidates: BTreeSet<usize> = starts.clone();
        for &(_, dst) in &ptr_targets {
            all_candidates.insert(dst);
        }
        let cand_list: Vec<usize> = all_candidates.iter().copied().collect();

        // Map each candidate offset to its index in cand_list to walk reachability from root (0).
        let mut visited: BTreeSet<usize> = BTreeSet::new();
        let mut queue: VecDeque<usize> = VecDeque::new();
        visited.insert(0);
        queue.push_back(0);
        for &hint_off in typed_hints.keys() {
            if hint_off < sys.len() && visited.insert(hint_off) {
                queue.push_back(hint_off);
            }
        }

        while let Some(blk_start) = queue.pop_front() {
            let next_pos = cand_list
                .binary_search(&blk_start)
                .map(|i| i + 1)
                .unwrap_or_else(|i| i);
            let blk_end = cand_list.get(next_pos).copied().unwrap_or(sys.len());

            // Scan 8-byte aligned slots inside [blk_start, blk_end) for pointers.
            let mut scan = align_up(blk_start, 8);
            while scan + 8 <= blk_end {
                let val = read_u64(sys, scan);
                if let Some(dst) = decode_sys_ptr(val, sys.len())
                    && visited.insert(dst)
                {
                    queue.push_back(dst);
                }
                scan += 8;
            }
        }

        // Check if any non-zero bytes lie outside visited blocks (unclaimed bytes check for R1).
        let ordered_starts: Vec<usize> = visited.iter().copied().collect();
        let mut claimed = vec![false; sys.len()];
        let mut blocks = Vec::with_capacity(ordered_starts.len());
        let mut off_to_id: BTreeMap<usize, usize> = BTreeMap::new();

        for (id, &start) in ordered_starts.iter().enumerate() {
            let end = ordered_starts.get(id + 1).copied().unwrap_or(sys.len());
            for c in &mut claimed[start..end] {
                *c = true;
            }
            off_to_id.insert(start, id);
            let kind = if start == 0 {
                typed_hints.get(&0).copied().unwrap_or(BlockKind::Root)
            } else {
                typed_hints
                    .get(&start)
                    .copied()
                    .unwrap_or(BlockKind::Opaque)
            };
            blocks.push(SysBlock {
                id,
                original_offset: start,
                kind,
                data: sys[start..end].to_vec(),
                fixups: Vec::new(),
            });
        }

        // Verify zero unclaimed non-zero bytes.
        let mut unclaimed_count = 0usize;
        let mut first_unclaimed = 0usize;
        for (idx, (&b, &is_claimed)) in sys.iter().zip(claimed.iter()).enumerate() {
            if !is_claimed && b != 0 {
                if unclaimed_count == 0 {
                    first_unclaimed = idx;
                }
                unclaimed_count += 1;
            }
        }
        if unclaimed_count > 0 {
            return Err(RscError::UnclaimedBytes {
                count: unclaimed_count,
                first: first_unclaimed,
            });
        }

        // Phase 2: record exact pointer fixups inside each block.
        for blk in &mut blocks {
            let mut rel = align_up(blk.original_offset, 8) - blk.original_offset;
            while rel + 8 <= blk.data.len() {
                let val = read_u64(&blk.data, rel);
                if let Some(dst_off) = decode_sys_ptr(val, sys.len()) {
                    // Find owning block (largest block start <= dst_off).
                    if let Some((&target_start, &target_id)) =
                        off_to_id.range(..=dst_off).next_back()
                    {
                        blk.fixups.push(PtrFixup::Sys {
                            field_offset: rel,
                            target_block: target_id,
                            addend: dst_off - target_start,
                        });
                    }
                } else if let Some(gfx_off) = decode_gfx_ptr(val, gfx_len)
                    && (gfx_len > 0 || val == GFX_BASE)
                {
                    blk.fixups.push(PtrFixup::Gfx {
                        field_offset: rel,
                        gfx_offset: gfx_off,
                    });
                }
                rel += 8;
            }
        }

        Ok(Self {
            blocks,
            original_sys_len: sys.len(),
            original_gfx_len: gfx_len,
        })
    }

    /// Re-serialize the block graph in original block order (R1 replay mode -> byte-identical).
    pub fn serialize_replay(&self) -> Vec<u8> {
        let mut offsets = vec![0usize; self.blocks.len()];
        let mut cursor = 0usize;
        for blk in &self.blocks {
            offsets[blk.id] = cursor;
            cursor += blk.data.len();
        }
        let total = align_up(cursor, ALIGN);
        let mut out = vec![0u8; total];

        for blk in &self.blocks {
            let base = offsets[blk.id];
            out[base..base + blk.data.len()].copy_from_slice(&blk.data);
            for fix in &blk.fixups {
                match *fix {
                    PtrFixup::Sys {
                        field_offset,
                        target_block,
                        addend,
                    } => {
                        let addr = SYS_BASE + (offsets[target_block] + addend) as u64;
                        write_u64(&mut out, base + field_offset, addr);
                    }
                    PtrFixup::Gfx {
                        field_offset,
                        gfx_offset,
                    } => {
                        let addr = GFX_BASE + gfx_offset as u64;
                        write_u64(&mut out, base + field_offset, addr);
                    }
                }
            }
        }
        out
    }

    /// Re-serialize the block graph with a fresh 16-byte-aligned allocator (relocating all pointers).
    pub fn serialize_relinked(&self) -> (Vec<u8>, Vec<usize>) {
        let mut offsets = vec![0usize; self.blocks.len()];
        let mut cursor = 0usize;
        for blk in &self.blocks {
            // Preserve sub-16 alignment offset relative to 16 if a block started on an 8-byte boundary
            // inside an array, otherwise 16-byte align.
            let align = if blk.original_offset % ALIGN == 0 {
                ALIGN
            } else {
                8
            };
            cursor = align_up(cursor, align);
            offsets[blk.id] = cursor;
            cursor += blk.data.len();
        }
        let total = align_up(cursor, ALIGN);
        let mut out = vec![0u8; total];

        for blk in &self.blocks {
            let base = offsets[blk.id];
            out[base..base + blk.data.len()].copy_from_slice(&blk.data);
            for fix in &blk.fixups {
                match *fix {
                    PtrFixup::Sys {
                        field_offset,
                        target_block,
                        addend,
                    } => {
                        let addr = SYS_BASE + (offsets[target_block] + addend) as u64;
                        write_u64(&mut out, base + field_offset, addr);
                    }
                    PtrFixup::Gfx {
                        field_offset,
                        gfx_offset,
                    } => {
                        let addr = GFX_BASE + gfx_offset as u64;
                        write_u64(&mut out, base + field_offset, addr);
                    }
                }
            }
        }
        (out, offsets)
    }

    /// Count total system and graphics pointer fixups across all blocks.
    pub fn fixup_counts(&self) -> (usize, usize) {
        let mut sys_n = 0usize;
        let mut gfx_n = 0usize;
        for blk in &self.blocks {
            for f in &blk.fixups {
                match f {
                    PtrFixup::Sys { .. } => sys_n += 1,
                    PtrFixup::Gfx { .. } => gfx_n += 1,
                }
            }
        }
        (sys_n, gfx_n)
    }

    /// Look up the block containing `original_offset`.
    pub fn find_block_at(&self, original_offset: usize) -> Option<&SysBlock> {
        self.blocks
            .iter()
            .find(|b| b.original_offset == original_offset)
    }
}
