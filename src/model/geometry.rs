//! RAGE9 Structure-of-Arrays (SOA) vertex buffer encoder/decoder (spec §3.3).

use crate::model::{Aabb, ModelError};
use crate::rsc::{ALIGN, align_up, read_f32, read_u32, read_u64};

/// Vertex layout table (320 bytes in system segment, 52 semantic slots).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VertexLayout {
    pub offsets: [u32; 52],
    pub sizes: [u8; 52],
    pub formats: [u8; 52],
    pub vertex_count: u32,
    pub flags: u32,
}

impl VertexLayout {
    pub const SIZE: usize = 320;
    /// Slot of the normal, packed with the tangent in format [`Self::NORMAL_TANGENT`].
    pub const NORMAL: usize = 4;
    /// Format of a normal slot packed with its tangent.
    pub const NORMAL_TANGENT: u8 = 41;
    /// Slot of the second tangent, a packed bitangent.
    pub const SECOND_TANGENT: usize = 9;
    pub const BLEND_WEIGHTS: usize = 16;
    pub const BLEND_INDICES: usize = 20;
    /// First of the three colour slots.
    pub const COLORS: usize = 24;
    /// First of the four UV slots.
    pub const UVS: usize = 28;
    /// An 8-byte stream whose meaning is unknown.
    pub const SLOT33: usize = 33;

    /// Which slots carry a stream.
    pub fn present(&self) -> [bool; 52] {
        self.sizes.map(|s| s != 0)
    }

    pub fn parse(data: &[u8]) -> Result<Self, ModelError> {
        if data.len() < Self::SIZE {
            return Err(ModelError::Truncated("VertexLayout (320B)"));
        }
        let mut offsets = [0u32; 52];
        let mut sizes = [0u8; 52];
        let mut formats = [0u8; 52];
        for k in 0..52 {
            offsets[k] = read_u32(data, k * 4);
            sizes[k] = data[0xD0 + k];
            formats[k] = data[0x104 + k];
        }
        let tail = read_u32(data, 0x138);
        Ok(Self {
            offsets,
            sizes,
            formats,
            vertex_count: tail >> 10,
            flags: tail & 0x3FF,
        })
    }

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        for k in 0..52 {
            out[k * 4..k * 4 + 4].copy_from_slice(&self.offsets[k].to_le_bytes());
            out[0xD0 + k] = self.sizes[k];
            out[0x104 + k] = self.formats[k];
        }
        let tail = (self.vertex_count << 10) | (self.flags & 0x3FF) | 1;
        out[0x138..0x13C].copy_from_slice(&tail.to_le_bytes());
        out
    }
}

/// Decoded 128-byte SOA vertex buffer header (graphics segment).
#[derive(Debug, Clone, PartialEq)]
pub struct SoaHeader {
    pub words: [u32; 24],
    pub pos_bias: [f32; 3],
    pub thin_axis: u32,
    pub pos_scale: [f32; 3],
    pub uv_scale: f32,
}

impl SoaHeader {
    pub const SIZE: usize = 128;

    pub fn parse(data: &[u8]) -> Result<Self, ModelError> {
        if data.len() < Self::SIZE {
            return Err(ModelError::Truncated("SOA vertex header (128B)"));
        }
        let mut words = [0u32; 24];
        for i in 0..24 {
            words[i] = read_u32(data, i * 4);
        }
        Ok(Self {
            words,
            pos_bias: [
                read_f32(data, 0x60),
                read_f32(data, 0x64),
                read_f32(data, 0x68),
            ],
            thin_axis: read_u32(data, 0x6C),
            pos_scale: [
                read_f32(data, 0x70),
                read_f32(data, 0x74),
                read_f32(data, 0x78),
            ],
            uv_scale: read_f32(data, 0x7C),
        })
    }

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        for i in 0..24 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.words[i].to_le_bytes());
        }
        for i in 0..3 {
            out[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&self.pos_bias[i].to_le_bytes());
            out[0x70 + i * 4..0x74 + i * 4].copy_from_slice(&self.pos_scale[i].to_le_bytes());
        }
        out[0x6C..0x70].copy_from_slice(&self.thin_axis.to_le_bytes());
        out[0x7C..0x80].copy_from_slice(&self.uv_scale.to_le_bytes());
        out
    }

    #[inline]
    pub fn stream_tag_and_offset(&self, word_idx: usize) -> Option<(u8, usize)> {
        let w = self.words[word_idx];
        if w == 0 {
            return None;
        }
        Some(((w & 0xFF) as u8, ((w >> 8) as usize) * 2))
    }
}

/// Decoded plain vertex arrays for R2 verification and Scene IR conversion.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedVertices {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tangents: Vec<[f32; 4]>,
    pub uvs: [Vec<[f32; 2]>; 4],
    pub colors: [Vec<[u8; 4]>; 3],
    pub blend_weights: Vec<[u8; 4]>,
    pub blend_indices: Vec<[u8; 4]>,
    pub second_tangents: Vec<u32>,
    pub has_slot33: bool,
    pub pos_bias: [f32; 3],
    pub pos_scale: [f32; 3],
    pub thin_axis: u32,
    pub uv_scale: f32,
}

/// Unpack a 64-bit RAGE9 quantised position (two 24-bit + one 16-bit) using bias, scale, and thin-axis selector.
#[inline]
pub fn decode_quantised_pos(q: u64, bias: [f32; 3], scale: [f32; 3], thin_axis: u32) -> [f32; 3] {
    let a = ((q >> 8) & 0xFF_FFFF) as f32;
    let b = ((((q >> 32) & 0xFFFF) << 8) | (q & 0xFF)) as f32;
    let c = ((q >> 48) & 0xFFFF) as f32;

    let v0 = bias[0] + scale[0] * a;
    let v1 = bias[1] + scale[1] * b;
    let v2 = bias[2] + scale[2] * c;

    match thin_axis {
        0 => [v2, v1, v0], // (a, b, c) = (z, y, x)
        1 => [v1, v2, v0], // (a, b, c) = (z, x, y)
        _ => [v0, v1, v2], // selector 2: (a, b, c) = (x, y, z)
    }
}

/// Pack a world-space position into RAGE9's 64-bit 24/24/16 quantised representation.
#[inline]
pub fn encode_quantised_pos(p: [f32; 3], bias: [f32; 3], scale: [f32; 3], thin_axis: u32) -> u64 {
    let ordered = match thin_axis {
        0 => [p[2], p[1], p[0]],
        1 => [p[2], p[0], p[1]],
        _ => [p[0], p[1], p[2]],
    };
    let qa = if scale[0] > 0.0 {
        ((ordered[0] - bias[0]) / scale[0])
            .round()
            .clamp(0.0, 16_777_215.0) as u64
    } else {
        0
    };
    let qb = if scale[1] > 0.0 {
        ((ordered[1] - bias[1]) / scale[1])
            .round()
            .clamp(0.0, 16_777_215.0) as u64
    } else {
        0
    };
    let qc = if scale[2] > 0.0 {
        ((ordered[2] - bias[2]) / scale[2])
            .round()
            .clamp(0.0, 65_535.0) as u64
    } else {
        0
    };

    (qb & 0xFF) | ((qa & 0xFF_FFFF) << 8) | (((qb >> 8) & 0xFFFF) << 32) | ((qc & 0xFFFF) << 48)
}

/// Choose optimal thin-axis selector (smallest extent -> 16-bit slot) and compute `(bias, scale, thin_axis)`.
pub fn compute_pos_quantisation(positions: &[[f32; 3]]) -> ([f32; 3], [f32; 3], u32) {
    let mut aabb = Aabb::empty();
    for &p in positions {
        aabb.expand(p);
    }
    if !aabb.is_valid() {
        return ([0.0; 3], [1.0; 3], 2);
    }
    let ext = [
        aabb.max[0] - aabb.min[0],
        aabb.max[1] - aabb.min[1],
        aabb.max[2] - aabb.min[2],
    ];
    let thin_axis = if ext[0] <= ext[1] && ext[0] <= ext[2] {
        0
    } else if ext[1] <= ext[0] && ext[1] <= ext[2] {
        1
    } else {
        2
    };
    let (b_ord, e_ord) = match thin_axis {
        0 => (
            [aabb.min[2], aabb.min[1], aabb.min[0]],
            [ext[2], ext[1], ext[0]],
        ),
        1 => (
            [aabb.min[2], aabb.min[0], aabb.min[1]],
            [ext[2], ext[0], ext[1]],
        ),
        _ => (
            [aabb.min[0], aabb.min[1], aabb.min[2]],
            [ext[0], ext[1], ext[2]],
        ),
    };
    let scale = [
        e_ord[0] / 16_777_215.0,
        e_ord[1] / 16_777_215.0,
        e_ord[2] / 65_535.0,
    ];
    (b_ord, scale, thin_axis)
}

#[inline]
fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-12 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 0.0, 1.0]
    }
}

#[inline]
pub(crate) fn ortho_basis(n: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let s = if n[2] >= 0.0 { 1.0f32 } else { -1.0f32 };
    let denom = s + n[2];
    let k = if denom.abs() > 1e-12 {
        1.0 / denom
    } else {
        0.0
    };
    let b1 = [s * n[0] * n[0] * k - 1.0, s * n[0] * n[1] * k, s * n[0]];
    let b2 = [n[0] * n[1] * k, n[1] * n[1] * k - s, n[1]];
    (b1, b2)
}

/// The one-texture static effect reads slot 4 as unsigned XYZ10 (tag 0x27).
/// The top two bits are unused. A tangent angle in the Z lane blacks out surfaces.
pub fn encode_packed_normal(normal: [f32; 3]) -> u32 {
    let [x, y, z] = normalize3(normal).map(|v| ((v + 1.) * 511.5).round().clamp(0., 1023.) as u32);
    x | (y << 10) | (z << 20)
}

fn decode_packed_normal(word: u32) -> [f32; 3] {
    normalize3([0, 10, 20].map(|shift| (((word >> shift) & 1023_u32) as f32) / 511.5 - 1.))
}

/// Decode RAGE9 packed normal+tangent (tag `0x21`, bit-31 octahedral form, spec §3.3).
pub fn decode_packed_normal_tangent(w: u32) -> ([f32; 3], [f32; 4]) {
    let ox = ((w & 0x3FF) as f32) * (2.0 / 1023.0) - 1.0;
    let oy = (((w >> 10) & 0x3FF) as f32) * (2.0 / 1023.0) - 1.0;
    let oz = 1.0 - ox.abs() - oy.abs();
    let (nx, ny) = if oz < 0.0 {
        let sx = if ox >= 0.0 { 1.0 } else { -1.0 };
        let sy = if oy >= 0.0 { 1.0 } else { -1.0 };
        ((1.0 - oy.abs()) * sx, (1.0 - ox.abs()) * sy)
    } else {
        (ox, oy)
    };
    let n = normalize3([nx, ny, oz]);

    let angle =
        (((w >> 20) & 0x3FF) as f32) * (std::f32::consts::TAU / 1023.0) - std::f32::consts::PI;
    let sign = if (w & (1 << 30)) != 0 { -1.0 } else { 1.0 };
    let (b1, b2) = ortho_basis(n);
    let (sin_a, cos_a) = angle.sin_cos();
    let t = normalize3([
        b1[0] * cos_a - b2[0] * sin_a,
        b1[1] * cos_a - b2[1] * sin_a,
        b1[2] * cos_a - b2[2] * sin_a,
    ]);
    (n, [t[0], t[1], t[2], sign])
}

/// Encode unit normal + tangent (`[tx, ty, tz, bitangent_sign]`) into RAGE9 bit-31 packed form.
pub fn encode_packed_normal_tangent(n_in: [f32; 3], t_in: [f32; 4]) -> u32 {
    let n = normalize3(n_in);
    let l1 = n[0].abs() + n[1].abs() + n[2].abs();
    let (mut ox, mut oy) = if l1 > 1e-12 {
        (n[0] / l1, n[1] / l1)
    } else {
        (0.0, 0.0)
    };
    if n[2] < 0.0 {
        let sx = if ox >= 0.0 { 1.0 } else { -1.0 };
        let sy = if oy >= 0.0 { 1.0 } else { -1.0 };
        let (tx, ty) = ((1.0 - oy.abs()) * sx, (1.0 - ox.abs()) * sy);
        ox = tx;
        oy = ty;
    }
    let qx = (((ox + 1.0) * 0.5) * 1023.0).round().clamp(0.0, 1023.0) as u32;
    let qy = (((oy + 1.0) * 0.5) * 1023.0).round().clamp(0.0, 1023.0) as u32;

    // Project tangent onto the orthonormal basis around the quantised normal for exact roundtrip.
    let n_q = {
        let fx = (qx as f32) * (2.0 / 1023.0) - 1.0;
        let fy = (qy as f32) * (2.0 / 1023.0) - 1.0;
        let fz = 1.0 - fx.abs() - fy.abs();
        let (rx, ry) = if fz < 0.0 {
            let sx = if fx >= 0.0 { 1.0 } else { -1.0 };
            let sy = if fy >= 0.0 { 1.0 } else { -1.0 };
            ((1.0 - fy.abs()) * sx, (1.0 - fx.abs()) * sy)
        } else {
            (fx, fy)
        };
        normalize3([rx, ry, fz])
    };
    let (b1, b2) = ortho_basis(n_q);
    let t = normalize3([t_in[0], t_in[1], t_in[2]]);
    let c = t[0] * b1[0] + t[1] * b1[1] + t[2] * b1[2];
    let s = -(t[0] * b2[0] + t[1] * b2[1] + t[2] * b2[2]);
    let angle = s.atan2(c); // [-pi, pi]
    let mut qa = (((angle + std::f32::consts::PI) / std::f32::consts::TAU) * 1023.0)
        .round()
        .clamp(0.0, 1023.0) as u32;
    if qa == 1023 {
        // -pi and +pi represent the exact same tangent; canonicalize to 0 for exact roundtrip.
        qa = 0;
    }
    let sign_bit = if t_in[3] < 0.0 { 1u32 << 30 } else { 0 };
    (1u32 << 31) | sign_bit | (qa << 20) | (qy << 10) | qx
}

/// Decode an SOA vertex buffer (graphics segment slice) given its `VertexLayout`.
pub fn decode_soa_vertices(
    vb_data: &[u8],
    layout: &VertexLayout,
) -> Result<DecodedVertices, ModelError> {
    let hdr = SoaHeader::parse(vb_data)?;
    let n = layout.vertex_count as usize;

    // Positions (slot 0, 8 bytes/vert)
    let pos_off = layout.offsets[0] as usize;
    if pos_off + n * 8 > vb_data.len() {
        return Err(ModelError::Truncated("SOA position stream"));
    }
    let mut positions = Vec::with_capacity(n);
    for i in 0..n {
        let q = read_u64(vb_data, pos_off + i * 8);
        positions.push(decode_quantised_pos(
            q,
            hdr.pos_bias,
            hdr.pos_scale,
            hdr.thin_axis,
        ));
    }

    // Slot 4 contains either XYZ10 or an octahedral normal plus tangent.
    let mut normals = Vec::new();
    let mut tangents = Vec::new();
    if layout.sizes[4] == 4 {
        let off = layout.offsets[4] as usize;
        if off + n * 4 > vb_data.len() {
            return Err(ModelError::Truncated("SOA normal stream"));
        }
        normals.reserve(n);
        let words = vb_data[off..off + n * 4]
            .chunks_exact(4)
            .map(|bytes| read_u32(bytes, 0));
        match (layout.formats[4], hdr.words[2] & 255) {
            (24, 0x27) => normals.extend(words.map(decode_packed_normal)),
            (41, 0x21) => {
                tangents.reserve(n);
                for word in words {
                    let (norm, tang) = decode_packed_normal_tangent(word);
                    normals.push(norm);
                    tangents.push(tang);
                }
            }
            (format, tag) => {
                return Err(ModelError::Invalid(format!(
                    "unsupported normal format {format} with stream tag {tag:#x}"
                )));
            }
        }
    }

    // Second tangents (slot 9, 4 bytes/vert)
    let mut second_tangents = Vec::new();
    if layout.sizes[9] == 4 {
        let off = layout.offsets[9] as usize;
        if off + n * 4 > vb_data.len() {
            return Err(ModelError::Truncated("SOA second tangent stream"));
        }
        second_tangents.reserve(n);
        for i in 0..n {
            second_tangents.push(read_u32(vb_data, off + i * 4));
        }
    }

    // Blend weights (slot 16) & indices (slot 20)
    let mut blend_weights = Vec::new();
    if layout.sizes[16] == 4 {
        let off = layout.offsets[16] as usize;
        if off + n * 4 > vb_data.len() {
            return Err(ModelError::Truncated("SOA blend weights stream"));
        }
        for i in 0..n {
            blend_weights.push(vb_data[off + i * 4..off + i * 4 + 4].try_into().unwrap());
        }
    }
    let mut blend_indices = Vec::new();
    if layout.sizes[20] == 4 {
        let off = layout.offsets[20] as usize;
        if off + n * 4 > vb_data.len() {
            return Err(ModelError::Truncated("SOA blend indices stream"));
        }
        for i in 0..n {
            blend_indices.push(vb_data[off + i * 4..off + i * 4 + 4].try_into().unwrap());
        }
    }

    // Colors (slots 24..26)
    let mut colors: [Vec<[u8; 4]>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for ci in 0..3 {
        let slot = 24 + ci;
        if layout.sizes[slot] == 4 {
            let off = layout.offsets[slot] as usize;
            if off + n * 4 > vb_data.len() {
                return Err(ModelError::Truncated("SOA color stream"));
            }
            for i in 0..n {
                colors[ci].push(vb_data[off + i * 4..off + i * 4 + 4].try_into().unwrap());
            }
        }
    }

    // UVs (slots 28..31; 4 bytes = i16*2 scaled by uv_scale/32767, 8 bytes = f32*2)
    let mut uvs: [Vec<[f32; 2]>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for ui in 0..4 {
        let slot = 28 + ui;
        let sz = layout.sizes[slot] as usize;
        if sz == 4 {
            let off = layout.offsets[slot] as usize;
            if off + n * 4 > vb_data.len() {
                return Err(ModelError::Truncated("SOA i16 UV stream"));
            }
            let scale = if hdr.uv_scale != 0.0 {
                hdr.uv_scale
            } else {
                4.0
            };
            for i in 0..n {
                let u = i16::from_le_bytes([vb_data[off + i * 4], vb_data[off + i * 4 + 1]]);
                let v = i16::from_le_bytes([vb_data[off + i * 4 + 2], vb_data[off + i * 4 + 3]]);
                uvs[ui].push([
                    (f32::from(u) / 32_767.0) * scale,
                    (f32::from(v) / 32_767.0) * scale,
                ]);
            }
        } else if sz == 8 {
            let off = layout.offsets[slot] as usize;
            if off + n * 8 > vb_data.len() {
                return Err(ModelError::Truncated("SOA f32 UV stream"));
            }
            for i in 0..n {
                uvs[ui].push([
                    read_f32(vb_data, off + i * 8),
                    read_f32(vb_data, off + i * 8 + 4),
                ]);
            }
        }
    }

    Ok(DecodedVertices {
        positions,
        normals,
        tangents,
        uvs,
        colors,
        blend_weights,
        blend_indices,
        second_tangents,
        has_slot33: layout.sizes[33] == 8,
        pos_bias: hdr.pos_bias,
        pos_scale: hdr.pos_scale,
        thin_axis: hdr.thin_axis,
        uv_scale: if hdr.uv_scale != 0.0 {
            hdr.uv_scale
        } else {
            4.0
        },
    })
}

/// Encode `DecodedVertices` into a RAGE9 SOA vertex buffer + matching `VertexLayout`.
pub fn encode_soa_vertices(verts: &DecodedVertices) -> (Vec<u8>, VertexLayout) {
    let stream = if verts.tangents.is_empty() {
        NormalStream::Xyz
    } else {
        NormalStream::WithTangent
    };
    encode_vertex_streams(verts, stream)
}

pub(super) fn encode_diffuse_vertices(verts: &DecodedVertices) -> (Vec<u8>, VertexLayout) {
    encode_vertex_streams(verts, NormalStream::Xyz)
}

enum NormalStream {
    Xyz,
    WithTangent,
}

fn encode_vertex_streams(verts: &DecodedVertices, stream: NormalStream) -> (Vec<u8>, VertexLayout) {
    let n = verts.positions.len();
    let mut layout = VertexLayout {
        offsets: [0; 52],
        sizes: [0; 52],
        formats: [0; 52],
        vertex_count: n as u32,
        flags: 1,
    };
    let mut words = [0u32; 24];
    words[0] = 0x0000_4042; // slot 0 position, tag 0x42, offset 128 -> (128/2)<<8 | 0x42
    words[23] = 0x0000_0200;

    let mut body = Vec::new();
    let mut push_stream =
        |slot: usize, word_idx: usize, tag: u8, elem_bytes: u8, fmt: u8, bytes: &[u8]| {
            let off = SoaHeader::SIZE + body.len();
            layout.offsets[slot] = off as u32;
            layout.sizes[slot] = elem_bytes;
            layout.formats[slot] = fmt;
            words[word_idx] = (((off / 2) as u32) << 8) | u32::from(tag);
            body.extend_from_slice(bytes);
        };

    // Slot 0: positions (word 0)
    let mut pos_bytes = Vec::with_capacity(n * 8);
    for &p in &verts.positions {
        let q = encode_quantised_pos(p, verts.pos_bias, verts.pos_scale, verts.thin_axis);
        pos_bytes.extend_from_slice(&q.to_le_bytes());
    }
    push_stream(0, 0, 0x42, 8, 16, &pos_bytes);

    // Word 2, layout slot 4. The shader determines the format even if the
    // input mesh has tangents for a normal map that this effect does not use.
    if verts.normals.len() == n {
        let mut nb = Vec::with_capacity(n * 4);
        let (tag, format) = match stream {
            NormalStream::Xyz => (0x27, 24),
            NormalStream::WithTangent => (0x21, 41),
        };
        for (i, &normal) in verts.normals.iter().enumerate() {
            let word = match stream {
                NormalStream::Xyz => encode_packed_normal(normal),
                NormalStream::WithTangent => {
                    let tangent = verts.tangents.get(i).copied().unwrap_or([1., 0., 0., 1.]);
                    encode_packed_normal_tangent(normal, tangent)
                }
            };
            nb.extend_from_slice(&word.to_le_bytes());
        }
        push_stream(4, 2, tag, 4, format, &nb);
    }

    // Slot 9: second tangents (word 11)
    if verts.second_tangents.len() == n {
        let mut sb = Vec::with_capacity(n * 4);
        for &w in &verts.second_tangents {
            sb.extend_from_slice(&w.to_le_bytes());
        }
        push_stream(9, 11, 0x27, 4, 24, &sb);
    }

    // Slot 16: blend weights (word 6)
    if verts.blend_weights.len() == n {
        let mut wb = Vec::with_capacity(n * 4);
        for w in &verts.blend_weights {
            wb.extend_from_slice(w);
        }
        push_stream(16, 6, 0x26, 4, 28, &wb);
    }

    // Slot 20: blend indices (word 8)
    if verts.blend_indices.len() == n {
        let mut ib = Vec::with_capacity(n * 4);
        for idx in &verts.blend_indices {
            ib.extend_from_slice(idx);
        }
        push_stream(20, 8, 0x25, 4, 30, &ib);
    }

    // Slots 24..26: color sets (words 1, 12, 13)
    const COLOR_WORDS: [usize; 3] = [1, 12, 13];
    for ci in 0..3 {
        if verts.colors[ci].len() == n {
            let mut cb = Vec::with_capacity(n * 4);
            for c in &verts.colors[ci] {
                cb.extend_from_slice(c);
            }
            push_stream(24 + ci, COLOR_WORDS[ci], 0x26, 4, 28, &cb);
        }
    }

    // Slots 28..31: UV sets (words 3, 4, 14, 15)
    const UV_WORDS: [usize; 4] = [3, 4, 14, 15];
    let uv_scale = if verts.uv_scale != 0.0 {
        verts.uv_scale
    } else {
        4.0
    };
    for ui in 0..4 {
        if verts.uvs[ui].len() == n {
            let needs_f32 = verts.uvs[ui]
                .iter()
                .any(|uv| uv[0].abs() > uv_scale || uv[1].abs() > uv_scale);
            if needs_f32 {
                let mut ub = Vec::with_capacity(n * 8);
                for uv in &verts.uvs[ui] {
                    ub.extend_from_slice(&uv[0].to_le_bytes());
                    ub.extend_from_slice(&uv[1].to_le_bytes());
                }
                push_stream(28 + ui, UV_WORDS[ui], 0x42, 8, 16, &ub);
            } else {
                let mut ub = Vec::with_capacity(n * 4);
                for uv in &verts.uvs[ui] {
                    let qu = ((uv[0] / uv_scale) * 32_767.0)
                        .round()
                        .clamp(-32_767.0, 32_767.0) as i16;
                    let qv = ((uv[1] / uv_scale) * 32_767.0)
                        .round()
                        .clamp(-32_767.0, 32_767.0) as i16;
                    ub.extend_from_slice(&qu.to_le_bytes());
                    ub.extend_from_slice(&qv.to_le_bytes());
                }
                push_stream(28 + ui, UV_WORDS[ui], 0x28, 4, 38, &ub);
            }
        }
    }

    // Slot 33: zero-filled 8-byte stream (word 17)
    if verts.has_slot33 {
        let zb = vec![0u8; n * 8];
        push_stream(33, 17, 0x42, 8, 16, &zb);
    }

    let hdr = SoaHeader {
        words,
        pos_bias: verts.pos_bias,
        thin_axis: verts.thin_axis,
        pos_scale: verts.pos_scale,
        uv_scale,
    };

    let mut out = Vec::with_capacity(align_up(SoaHeader::SIZE + body.len(), ALIGN));
    out.extend_from_slice(&hdr.to_bytes());
    out.extend_from_slice(&body);
    let aligned = align_up(out.len(), ALIGN);
    out.resize(aligned, 0);
    (out, layout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thin_y_uses_zxy_in_the_stored_stream() {
        // Independent expected bytes: two 24-bit lanes z=1, x=2 and a 16-bit lane y=3.
        // Using the same incorrect permutation for encode and decode would pass a round trip.
        let packed = 0x0003_0000_0000_0102;
        let bias = [30.0, 10.0, 20.0];
        let point = [12.0, 23.0, 31.0];
        assert_eq!(decode_quantised_pos(packed, bias, [1.0; 3], 1), point);
        assert_eq!(encode_quantised_pos(point, bias, [1.0; 3], 1), packed);
        let (origin, scale, axis) =
            compute_pos_quantisation(&[[10.0, 20.0, 30.0], [14.0, 21.0, 38.0]]);
        assert_eq!((origin, axis), (bias, 1));
        assert_eq!(
            scale,
            [8.0 / 16_777_215.0, 4.0 / 16_777_215.0, 1.0 / 65_535.0]
        );
    }

    #[test]
    fn soa_vertex_encode_decode_roundtrip() {
        let positions = vec![[-1.2, 0.0, -0.5], [1.2, 2.5, 0.5], [0.0, 1.0, 0.25]];
        let (bias, scale, thin_axis) = compute_pos_quantisation(&positions);
        let verts = DecodedVertices {
            positions: positions.clone(),
            normals: vec![[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
            tangents: vec![
                [1.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, -1.0],
                [0.0, 1.0, 0.0, 1.0],
            ],
            uvs: [
                vec![[0.0, 0.0], [1.0, 0.5], [0.25, 0.75]],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ],
            colors: [vec![[255, 255, 255, 255]; 3], Vec::new(), Vec::new()],
            blend_weights: vec![[255, 0, 0, 0]; 3],
            blend_indices: vec![[0, 0, 0, 0]; 3],
            second_tangents: Vec::new(),
            has_slot33: true,
            pos_bias: bias,
            pos_scale: scale,
            thin_axis,
            uv_scale: 4.0,
        };

        let (buf1, layout1) = encode_soa_vertices(&verts);
        let decoded = decode_soa_vertices(&buf1, &layout1).unwrap();
        for (a, b) in positions.iter().zip(decoded.positions.iter()) {
            for i in 0..3 {
                assert!((a[i] - b[i]).abs() < 1e-3, "pos mismatch {a:?} vs {b:?}");
            }
        }
        // Re-encoding decoded vertices must be byte-identical!
        let (buf2, layout2) = encode_soa_vertices(&decoded);
        assert_eq!(layout1, layout2);
        assert_eq!(buf1, buf2);
    }
}
