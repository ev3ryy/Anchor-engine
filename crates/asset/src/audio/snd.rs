use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::Error;

use super::{
    Format, MAX_DURATION_SECONDS, MAX_FRAMES, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE, audio_error,
};

const MAGIC: [u8; 4] = *b"SND1";
const VERSION: u32 = 1;
pub const HEADER_SIZE: usize = 32;
pub(crate) const NO_LOOP: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SndHeader {
    pub channels: u16,
    pub sample_rate: u32,
    pub frames: u32,
    pub data_size: u32,
    pub loop_start: Option<u32>,
    pub loop_end: Option<u32>,
}

impl SndHeader {
    pub const SIZE: usize = HEADER_SIZE;

    /// Parses a 32-byte `SND1` header as untrusted input.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < HEADER_SIZE {
            return Err(audio_error("truncated SND1 header"));
        }
        let magic = bytes
            .get(0..4)
            .ok_or_else(|| audio_error("truncated SND1 header"))?;
        if magic != MAGIC.as_slice() {
            return Err(audio_error("bad SND1 magic"));
        }
        let version = read_u32(bytes, 4)?;
        if version != VERSION {
            return Err(audio_error(format!("unsupported SND1 version {version}")));
        }
        let channels = read_u32(bytes, 8)?;
        if channels != 1 && channels != 2 {
            return Err(audio_error(format!("unsupported channel count {channels}")));
        }
        let sample_rate = read_u32(bytes, 12)?;
        if sample_rate < MIN_SAMPLE_RATE || sample_rate > MAX_SAMPLE_RATE {
            return Err(audio_error(format!(
                "sample rate {sample_rate} outside {MIN_SAMPLE_RATE}..={MAX_SAMPLE_RATE}"
            )));
        }
        let frames = read_u32(bytes, 16)?;
        let max_frames =
            u64::from(MAX_FRAMES).min(u64::from(sample_rate).saturating_mul(MAX_DURATION_SECONDS));
        if u64::from(frames) > max_frames {
            return Err(audio_error(format!(
                "frame count {frames} exceeds limit {max_frames}"
            )));
        }
        let data_size = read_u32(bytes, 20)?;
        let expected_data_size = u64::from(frames)
            .checked_mul(u64::from(channels))
            .and_then(|value| value.checked_mul(2))
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| audio_error("SND1 data size overflow"))?;
        if data_size != expected_data_size {
            return Err(audio_error(format!(
                "SND1 data size {data_size} does not match {frames} frames x {channels} channels"
            )));
        }
        let loop_start_raw = read_u32(bytes, 24)?;
        let loop_end_raw = read_u32(bytes, 28)?;
        let (loop_start, loop_end) = match (loop_start_raw, loop_end_raw) {
            (NO_LOOP, NO_LOOP) => (None, None),
            (start, end) => {
                if start >= end || end > frames {
                    return Err(audio_error(format!(
                        "invalid SND1 loop markers {start}..{end} for {frames} frames"
                    )));
                }
                (Some(start), Some(end))
            }
        };
        Ok(Self {
            channels: channels as u16,
            sample_rate,
            frames,
            data_size,
            loop_start,
            loop_end,
        })
    }

    pub fn total_size(&self) -> u64 {
        HEADER_SIZE as u64 + u64::from(self.data_size)
    }

    pub fn validate_file_len(&self, len: u64) -> Result<(), Error> {
        let total = self.total_size();
        if len < total {
            return Err(audio_error("truncated SND1 data"));
        }
        if len > total {
            return Err(audio_error(format!(
                "SND1 trailing bytes: expected {total} bytes, found {len}"
            )));
        }
        Ok(())
    }

    /// Reads and validates a header from an open file path. The PCM data is not loaded.
    pub fn read(path: &Path) -> Result<Self, Error> {
        let mut file = File::open(path)
            .map_err(|err| audio_error(format!("snd {}: {err}", path.display())))?;
        let len = file
            .metadata()
            .map_err(|err| audio_error(format!("snd {}: {err}", path.display())))?
            .len();
        let mut bytes = [0u8; HEADER_SIZE];
        file.read_exact(&mut bytes)
            .map_err(|err| audio_error(format!("snd {}: {err}", path.display())))?;
        let header = Self::parse(&bytes)?;
        header.validate_file_len(len)?;
        Ok(header)
    }
}

pub fn parse_header(bytes: &[u8]) -> Result<SndHeader, Error> {
    SndHeader::parse(bytes)
}

pub fn read_header(path: &Path) -> Result<SndHeader, Error> {
    SndHeader::read(path)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SndClip {
    pub channels: u16,
    pub sample_rate: u32,
    pub frames: u32,
    pub loop_start: Option<u32>,
    pub loop_end: Option<u32>,
    pub pcm: Vec<i16>,
}

pub(crate) fn encode_header(
    format: Format,
    frames: u32,
    loop_start: u32,
    loop_end: u32,
) -> Result<[u8; HEADER_SIZE], Error> {
    if format.channels != 1 && format.channels != 2 {
        return Err(audio_error(format!(
            "unsupported channel count {}",
            format.channels
        )));
    }
    if format.sample_rate < MIN_SAMPLE_RATE || format.sample_rate > MAX_SAMPLE_RATE {
        return Err(audio_error(format!(
            "sample rate {} outside {MIN_SAMPLE_RATE}..={MAX_SAMPLE_RATE}",
            format.sample_rate
        )));
    }
    if frames > MAX_FRAMES {
        return Err(audio_error(format!(
            "frame count {frames} exceeds limit {MAX_FRAMES}"
        )));
    }
    let data_size = frames
        .checked_mul(u32::from(format.channels))
        .and_then(|value| value.checked_mul(2))
        .ok_or_else(|| audio_error("SND1 data size overflow"))?;
    let mut header = [0u8; HEADER_SIZE];
    write_bytes(&mut header, 0, &MAGIC)?;
    write_u32(&mut header, 4, VERSION)?;
    write_u32(&mut header, 8, u32::from(format.channels))?;
    write_u32(&mut header, 12, format.sample_rate)?;
    write_u32(&mut header, 16, frames)?;
    write_u32(&mut header, 20, data_size)?;
    write_u32(&mut header, 24, loop_start)?;
    write_u32(&mut header, 28, loop_end)?;
    Ok(header)
}

fn write_bytes(header: &mut [u8], offset: usize, bytes: &[u8]) -> Result<(), Error> {
    let end = offset
        .checked_add(bytes.len())
        .ok_or_else(|| audio_error("SND1 header offset overflow"))?;
    let slot = header
        .get_mut(offset..end)
        .ok_or_else(|| audio_error("SND1 header offset out of range"))?;
    slot.copy_from_slice(bytes);
    Ok(())
}

fn write_u32(header: &mut [u8], offset: usize, value: u32) -> Result<(), Error> {
    write_bytes(header, offset, &value.to_le_bytes())
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| audio_error("SND1 header offset overflow"))?;
    let raw = bytes
        .get(offset..end)
        .ok_or_else(|| audio_error("truncated SND1 header"))?;
    let array: [u8; 4] = raw
        .try_into()
        .map_err(|_| audio_error("truncated SND1 header"))?;
    Ok(u32::from_le_bytes(array))
}

/// Parses and validates a cooked `SND1` blob as untrusted input.
pub fn parse(bytes: &[u8]) -> Result<SndClip, Error> {
    let header = SndHeader::parse(bytes)?;
    let total = usize::try_from(header.total_size())
        .map_err(|_| audio_error("SND1 total size overflow"))?;
    if bytes.len() < total {
        return Err(audio_error("truncated SND1 data"));
    }
    if bytes.len() > total {
        return Err(audio_error(format!(
            "SND1 trailing bytes: expected {total} bytes, found {}",
            bytes.len()
        )));
    }
    let data = bytes
        .get(HEADER_SIZE..total)
        .ok_or_else(|| audio_error("truncated SND1 data"))?;
    decode_pcm(header, data)
}

fn decode_pcm(header: SndHeader, data: &[u8]) -> Result<SndClip, Error> {
    let sample_count = (header.frames as usize)
        .checked_mul(header.channels as usize)
        .ok_or_else(|| audio_error("SND1 sample count overflow"))?;
    let mut pcm = Vec::with_capacity(sample_count);
    for pair in data.chunks_exact(2) {
        let array: [u8; 2] = pair
            .try_into()
            .map_err(|_| audio_error("malformed SND1 pcm data"))?;
        pcm.push(i16::from_le_bytes(array));
    }
    if pcm.len() != sample_count {
        return Err(audio_error("SND1 pcm length mismatch"));
    }
    Ok(SndClip {
        channels: header.channels,
        sample_rate: header.sample_rate,
        frames: header.frames,
        loop_start: header.loop_start,
        loop_end: header.loop_end,
        pcm,
    })
}

pub fn load(path: &Path) -> Result<SndClip, Error> {
    let mut file = File::open(path)
        .map_err(|err| audio_error(format!("snd {}: {err}", path.display())))?;
    let len = file
        .metadata()
        .map_err(|err| audio_error(format!("snd {}: {err}", path.display())))?
        .len();
    let mut header_bytes = [0u8; HEADER_SIZE];
    file.read_exact(&mut header_bytes)
        .map_err(|err| audio_error(format!("snd {}: {err}", path.display())))?;
    let header = SndHeader::parse(&header_bytes)?;
    header.validate_file_len(len)?;
    let data_size = usize::try_from(header.data_size)
        .map_err(|_| audio_error("SND1 data size exceeds address space"))?;
    let mut data = vec![0u8; data_size];
    file.read_exact(&mut data)
        .map_err(|err| audio_error(format!("snd {}: {err}", path.display())))?;
    decode_pcm(header, &data)
}
