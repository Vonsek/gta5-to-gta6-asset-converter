//! Page sizes from the V4 RSC7 reader.
pub fn flag_size(flags: u32) -> usize {
    let shift = (flags & 0xF) as usize;
    let base_size = 0x2000usize << shift;
    let c0 = ((flags >> 4) & 0x1) as usize;
    let c1 = ((flags >> 5) & 0x3) as usize;
    let c2 = ((flags >> 7) & 0xF) as usize;
    let c3 = ((flags >> 11) & 0x3F) as usize;
    let c4 = ((flags >> 17) & 0x7F) as usize;
    let c5 = ((flags >> 24) & 0x1) as usize;
    let c6 = ((flags >> 25) & 0x1) as usize;
    let c7 = ((flags >> 26) & 0x1) as usize;
    let c8 = ((flags >> 27) & 0x1) as usize;

    base_size * (c0 * 16 + c1 * 8 + c2 * 4 + c3 * 2 + c4)
        + (base_size >> 1) * c5
        + (base_size >> 2) * c6
        + (base_size >> 3) * c7
        + (base_size >> 4) * c8
}

use crate::codec::inflate::inflate_raw_with_consumed;

pub type Result<T> = std::result::Result<T, String>;

pub fn bytes<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N]> {
    data.get(at..)
        .and_then(|tail| tail.first_chunk())
        .copied()
        .ok_or_else(|| format!("truncated field at {at:#x}"))
}

pub fn word(data: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(data, at)?))
}

pub fn half(data: &[u8], at: usize) -> Result<usize> {
    Ok(usize::from(u16::from_le_bytes(bytes(data, at)?)))
}

pub fn pointer(data: &[u8], at: usize) -> Result<usize> {
    usize::try_from(u64::from_le_bytes(bytes(data, at)?))
        .map_err(|_| format!("pointer too large at {at:#x}"))
}

pub struct Resource {
    data: Vec<u8>,
    split: usize,
}

impl Resource {
    pub fn name(&self, address: usize) -> Result<String> {
        let start = address
            .checked_sub(0x5000_0000)
            .ok_or("invalid name pointer")?;
        let tail = self
            .data
            .get(start..self.split)
            .ok_or("name outside system segment")?;
        let len = tail
            .iter()
            .take(256)
            .position(|&b| b == 0)
            .ok_or("unterminated name")?;
        let name = std::str::from_utf8(&tail[..len]).map_err(|_| "invalid name")?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic() || b == 32) {
            return Err("invalid resource name".into());
        }
        Ok(name.to_ascii_lowercase())
    }

    pub fn segment(&self, address: usize, len: usize) -> Result<&[u8]> {
        let (system, graphics) = self.data.split_at(self.split);
        let segment = match address >> 28 {
            5 => system,
            6 => graphics,
            _ => return Err(format!("invalid page address {address:#x}")),
        };
        segment
            .get(address & 0xfff_ffff..)
            .and_then(|p| p.get(..len))
            .ok_or_else(|| format!("invalid span {address:#x} + {len}"))
    }
}

pub fn decode(file: &[u8], version: u32) -> Result<Resource> {
    if &bytes::<4>(file, 0)? != b"RSC7" || word(file, 4)? != version {
        return Err(format!("expected RSC7 version {version}"));
    }
    let split = flag_size(word(file, 8)?);
    let graphics = flag_size(word(file, 12)?);
    let size = split
        .checked_add(graphics)
        .ok_or("resource size overflow")?;
    if split == 0 || size > 256 * 1024 * 1024 {
        return Err(format!("unsupported resource size {size}"));
    }
    let (data, used) = inflate_raw_with_consumed(&file[16..]).map_err(|e| e.to_string())?;
    let trailer = &file[16 + used..];
    if data.len() != size
        || (!trailer.is_empty() && trailer != crate::codec::inflate::adler32(&data).to_be_bytes())
    {
        return Err(format!(
            "unexpected payload length {} (expected {size}), {} trailing bytes",
            data.len(),
            file.len() - 16 - used
        ));
    }
    Ok(Resource { data, split })
}
