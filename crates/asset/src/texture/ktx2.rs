//! KTX2 container for one 2D image, no supercompression.
//!
//! `vkFormat` is the header field at byte 12. The DFD is required beside it and
//! carries the same transfer function; Vulkan images are created from `vkFormat`.

use crate::Error;

pub const BC7_SRGB: u32 = 146;
pub const BC7_UNORM: u32 = 145;
pub const BC5_UNORM: u32 = 141;
pub const BC4_UNORM: u32 = 139;
/// `VK_FORMAT_R16G16B16A16_SFLOAT`.
pub const RGBA16_SFLOAT: u32 = 97;

const IDENTIFIER: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];
const TRANSFER_LINEAR: u32 = 1;
const TRANSFER_SRGB: u32 = 2;
const MODEL_RGBA: u32 = 1;
const MODEL_BC4: u32 = 131;
const MODEL_BC5: u32 = 132;
const MODEL_BC7: u32 = 134;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub levels: u32,
}

/// Parses the KTX2 header without touching the payload. `bytes` must cover the header, the level
/// index and the descriptor block.
pub fn parse_header(bytes: &[u8]) -> Result<Header, Error> {
    if bytes.len() < 80 || bytes[..12] != IDENTIFIER {
        return Err(Error::Texture("not a ktx2 file".into()));
    }
    let format = read_u32(bytes, 12)?;
    if format == 0 || model_of(format).is_err() {
        return Err(Error::Texture(format!("unsupported vkFormat {format}")));
    }
    let width = read_u32(bytes, 20)?;
    let height = read_u32(bytes, 24)?;
    let levels = read_u32(bytes, 40)?;
    let dfd_offset = read_u32(bytes, 48)? as usize;
    let dfd_length = read_u32(bytes, 52)? as usize;
    if width == 0 || height == 0 || levels == 0 || dfd_length == 0 {
        return Err(Error::Texture("ktx2 header is empty".into()));
    }
    let dfd_end = dfd_offset
        .checked_add(dfd_length)
        .ok_or_else(|| Error::Texture("ktx2 dfd is out of range".into()))?;
    if dfd_end > bytes.len() || dfd_length < 16 {
        return Err(Error::Texture("ktx2 dfd is out of range".into()));
    }
    let transfer = bytes[dfd_offset + 4 + 10];
    let model = bytes[dfd_offset + 4 + 8];
    let (expected_transfer, expected_model, _) = model_of(format)?;
    if transfer != expected_transfer as u8 || model != expected_model as u8 {
        return Err(Error::Texture("ktx2 dfd does not match vkFormat".into()));
    }
    Ok(Header {
        format,
        width,
        height,
        levels,
    })
}

/// Number of bytes needed to hold the header, level index and DFD block.
pub fn prefix_len(bytes: &[u8]) -> Result<usize, Error> {
    if bytes.len() < 80 || bytes[..12] != IDENTIFIER {
        return Err(Error::Texture("not a ktx2 file".into()));
    }
    let levels = read_u32(bytes, 40)? as usize;
    let dfd_offset = read_u32(bytes, 48)? as usize;
    let dfd_length = read_u32(bytes, 52)? as usize;
    let index_end = levels
        .checked_mul(24)
        .and_then(|size| size.checked_add(80))
        .ok_or_else(|| Error::Texture("ktx2 index is out of range".into()))?;
    let dfd_end = dfd_offset
        .checked_add(dfd_length)
        .ok_or_else(|| Error::Texture("ktx2 dfd is out of range".into()))?;
    Ok(index_end.max(dfd_end))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelEntry {
    pub offset: u64,
    pub length: u64,
}

pub fn level_entries(bytes: &[u8]) -> Result<Vec<LevelEntry>, Error> {
    let header = parse_header(bytes)?;
    let mut entries = Vec::with_capacity(header.levels as usize);
    for index in 0..header.levels as usize {
        let entry = 80 + index * 24;
        entries.push(LevelEntry {
            offset: read_u64(bytes, entry)?,
            length: read_u64(bytes, entry + 8)?,
        });
    }
    Ok(entries)
}

pub fn level_extent_at(width: u32, height: u32, level: u32) -> (u32, u32) {
    level_extent(width, height, level)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded {
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
    pub levels: Vec<Level>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub width: u32,
    pub height: u32,
    pub offset: usize,
    pub bytes: usize,
}

pub fn write(format: u32, width: u32, height: u32, levels: &[Vec<u8>]) -> Result<Vec<u8>, Error> {
    if levels.is_empty() || width == 0 || height == 0 {
        return Err(Error::Texture("empty ktx2 image".into()));
    }
    let dfd = descriptor(format)?;
    let header = 80usize;
    let index_bytes = levels.len() * 24;
    let mut data_at = align(header + index_bytes + dfd.len(), 16);
    let mut level_places = Vec::with_capacity(levels.len());
    for level in levels {
        level_places.push((data_at, level.len()));
        data_at = align(data_at + level.len(), 16);
    }

    let mut out = vec![0u8; data_at];
    out[..12].copy_from_slice(&IDENTIFIER);
    write_u32(&mut out, 12, format);
    write_u32(&mut out, 16, 1);
    write_u32(&mut out, 20, width);
    write_u32(&mut out, 24, height);
    write_u32(&mut out, 36, 1);
    write_u32(&mut out, 40, levels.len() as u32);
    let dfd_at = header + index_bytes;
    write_u32(&mut out, 48, dfd_at as u32);
    write_u32(&mut out, 52, dfd.len() as u32);
    out[dfd_at..dfd_at + dfd.len()].copy_from_slice(&dfd);
    for (index, level) in levels.iter().enumerate() {
        let (offset, len) = level_places[index];
        let entry = header + index * 24;
        write_u64(&mut out, entry, offset as u64);
        write_u64(&mut out, entry + 8, len as u64);
        write_u64(&mut out, entry + 16, len as u64);
        out[offset..offset + len].copy_from_slice(level);
    }
    Ok(out)
}

pub fn read(bytes: &[u8]) -> Result<Decoded, Error> {
    if bytes.len() < 80 || bytes[..12] != IDENTIFIER {
        return Err(Error::Texture("not a ktx2 file".into()));
    }
    let format = read_u32(bytes, 12)?;
    if format == 0 || descriptor(format).is_err() {
        return Err(Error::Texture(format!("unsupported vkFormat {format}")));
    }
    let width = read_u32(bytes, 20)?;
    let height = read_u32(bytes, 24)?;
    let level_count = read_u32(bytes, 40)? as usize;
    let dfd_offset = read_u32(bytes, 48)? as usize;
    let dfd_length = read_u32(bytes, 52)? as usize;
    if width == 0 || height == 0 || level_count == 0 || dfd_length == 0 {
        return Err(Error::Texture("ktx2 header is empty".into()));
    }
    let dfd_end = dfd_offset
        .checked_add(dfd_length)
        .ok_or_else(|| Error::Texture("ktx2 dfd is out of range".into()))?;
    if dfd_end > bytes.len() || dfd_length < 16 {
        return Err(Error::Texture("ktx2 dfd is out of range".into()));
    }
    let transfer = bytes[dfd_offset + 4 + 10];
    let model = bytes[dfd_offset + 4 + 8];
    let (expected_transfer, expected_model, _) = model_of(format)?;
    if transfer != expected_transfer as u8 || model != expected_model as u8 {
        return Err(Error::Texture("ktx2 dfd does not match vkFormat".into()));
    }
    let mut decoded_levels = Vec::with_capacity(level_count);
    let mut payload = Vec::new();
    for index in 0..level_count {
        let entry = 80 + index * 24;
        let offset = read_u64(bytes, entry)? as usize;
        let len = read_u64(bytes, entry + 8)? as usize;
        let end = offset
            .checked_add(len)
            .ok_or_else(|| Error::Texture("ktx2 level is out of range".into()))?;
        if end > bytes.len() {
            return Err(Error::Texture("ktx2 level is out of range".into()));
        }
        let (level_width, level_height) = level_extent(width, height, index as u32);
        let expected = level_byte_count(format, level_width, level_height)?;
        if len != expected {
            return Err(Error::Texture("ktx2 level has the wrong size".into()));
        }
        let packed = payload.len();
        payload.extend_from_slice(&bytes[offset..end]);
        decoded_levels.push(Level {
            width: level_width,
            height: level_height,
            offset: packed,
            bytes: len,
        });
    }
    Ok(Decoded {
        format,
        width,
        height,
        bytes: payload,
        levels: decoded_levels,
    })
}

pub fn level_byte_count(format: u32, width: u32, height: u32) -> Result<usize, Error> {
    if format == RGBA16_SFLOAT {
        return Ok(width as usize * height as usize * 8);
    }
    let (_, _, block) = model_of(format)?;
    let blocks_x = ((width + 3) / 4) as usize;
    let blocks_y = ((height + 3) / 4) as usize;
    Ok(blocks_x * blocks_y * block)
}

fn descriptor(format: u32) -> Result<Vec<u8>, Error> {
    let (transfer, model, block) = model_of(format)?;
    let samples: &[(u32, u32, u32)] = match format {
        RGBA16_SFLOAT => &[(0, 15, 0), (16, 15, 1), (32, 15, 2), (48, 15, 3)],
        BC4_UNORM => &[(0, 63, 0)],
        BC5_UNORM => &[(0, 63, 0), (64, 63, 1)],
        BC7_UNORM | BC7_SRGB => &[(0, 127, 0)],
        _ => return Err(Error::Texture(format!("unsupported vkFormat {format}"))),
    };
    let words = 6 + samples.len() * 4;
    let mut dfd = vec![0u32; 1 + words];
    dfd[0] = (words * 4) as u32 + 4;
    dfd[2] = 2 | ((words * 4) as u32) << 16;
    dfd[3] = model | (1 << 8) | (transfer << 16);
    dfd[4] = if format == RGBA16_SFLOAT {
        0
    } else {
        3 | (3 << 8)
    };
    dfd[5] = block as u32;
    for (index, &(offset, length, channel)) in samples.iter().enumerate() {
        let word = 7 + index * 4;
        dfd[word] = offset | (length << 16) | (channel << 24);
        dfd[word + 3] = 0xFFFF_FFFF;
    }
    Ok(dfd.into_iter().flat_map(u32::to_le_bytes).collect())
}

fn model_of(format: u32) -> Result<(u32, u32, usize), Error> {
    Ok(match format {
        BC7_SRGB => (TRANSFER_SRGB, MODEL_BC7, 16),
        BC7_UNORM => (TRANSFER_LINEAR, MODEL_BC7, 16),
        BC5_UNORM => (TRANSFER_LINEAR, MODEL_BC5, 16),
        RGBA16_SFLOAT => (TRANSFER_LINEAR, MODEL_RGBA, 8),
        BC4_UNORM => (TRANSFER_LINEAR, MODEL_BC4, 8),
        _ => return Err(Error::Texture(format!("unsupported vkFormat {format}"))),
    })
}

fn level_extent(width: u32, height: u32, level: u32) -> (u32, u32) {
    ((width >> level).max(1), (height >> level).max(1))
}

fn align(value: usize, alignment: usize) -> usize {
    (value + alignment - 1) & !(alignment - 1)
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    let raw: [u8; 4] = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| Error::Texture("truncated ktx2".into()))?
        .try_into()
        .expect("four bytes");
    Ok(u32::from_le_bytes(raw))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, Error> {
    let raw: [u8; 8] = bytes
        .get(offset..offset + 8)
        .ok_or_else(|| Error::Texture("truncated ktx2".into()))?
        .try_into()
        .expect("eight bytes");
    Ok(u64::from_le_bytes(raw))
}

#[cfg(test)]
mod tests {
    use super::{BC4_UNORM, BC5_UNORM, BC7_SRGB, BC7_UNORM, level_byte_count, read, write};

    #[test]
    fn header_vkformat_and_level_sizes() {
        for (format, level_bytes) in [
            (BC7_SRGB, [64, 16, 16, 16]),
            (BC7_UNORM, [64, 16, 16, 16]),
            (BC5_UNORM, [64, 16, 16, 16]),
            (BC4_UNORM, [32, 8, 8, 8]),
        ] {
            let levels: Vec<Vec<u8>> = level_bytes.iter().map(|size| vec![0u8; *size]).collect();
            let file = write(format, 8, 8, &levels).expect("write");
            assert_eq!(u32::from_le_bytes(file[12..16].try_into().unwrap()), format);
            assert_ne!(format, 0);
            let decoded = read(&file).expect("read");
            assert_eq!(
                decoded
                    .levels
                    .iter()
                    .map(|level| level.bytes)
                    .collect::<Vec<_>>(),
                level_bytes
            );
            assert_eq!(
                level_byte_count(format, 5, 3).expect("odd"),
                if format == BC4_UNORM { 16 } else { 32 }
            );
        }
    }
}
