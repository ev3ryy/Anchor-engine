use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::Error;

use super::{
    Format, Limits, Sink, audio_error, check_frames, sanitize, validate_format,
};

const MAX_CHUNKS: usize = 4_096;
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const EXTENSIBLE_TAIL: [u8; 12] = [
    0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    Pcm8,
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
}

impl Encoding {
    fn for_tag(tag: u32, bits: u16) -> Result<Self, Error> {
        match (tag, bits) {
            (1, 8) => Ok(Self::Pcm8),
            (1, 16) => Ok(Self::Pcm16),
            (1, 24) => Ok(Self::Pcm24),
            (1, 32) => Ok(Self::Pcm32),
            (3, 32) => Ok(Self::Float32),
            _ => Err(audio_error(format!(
                "unsupported wav encoding tag {tag} with {bits} bits"
            ))),
        }
    }

    fn sample_bytes(self) -> usize {
        match self {
            Self::Pcm8 => 1,
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
            Self::Pcm32 | Self::Float32 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WavFormat {
    encoding: Encoding,
    channels: u16,
    sample_rate: u32,
    block_align: u16,
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, Error> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| audio_error("wav header offset overflow"))?;
    let raw = bytes
        .get(offset..end)
        .ok_or_else(|| audio_error("truncated wav fmt chunk"))?;
    let array: [u8; 2] = raw
        .try_into()
        .map_err(|_| audio_error("truncated wav fmt chunk"))?;
    Ok(u16::from_le_bytes(array))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| audio_error("wav header offset overflow"))?;
    let raw = bytes
        .get(offset..end)
        .ok_or_else(|| audio_error("truncated wav fmt chunk"))?;
    let array: [u8; 4] = raw
        .try_into()
        .map_err(|_| audio_error("truncated wav fmt chunk"))?;
    Ok(u32::from_le_bytes(array))
}

fn parse_format(bytes: &[u8], limits: &Limits) -> Result<WavFormat, Error> {
    if bytes.len() < 16 {
        return Err(audio_error("wav fmt chunk shorter than 16 bytes"));
    }
    let tag = read_u16(bytes, 0)?;
    let channels = read_u16(bytes, 2)?;
    let sample_rate = read_u32(bytes, 4)?;
    let byte_rate = read_u32(bytes, 8)?;
    let block_align = read_u16(bytes, 12)?;
    let bits = read_u16(bytes, 14)?;
    validate_format(limits, channels, sample_rate)?;
    let encoding = match tag {
        WAVE_FORMAT_PCM | WAVE_FORMAT_IEEE_FLOAT => {
            Encoding::for_tag(u32::from(tag), bits)?
        }
        WAVE_FORMAT_EXTENSIBLE => {
            if bytes.len() < 40 {
                return Err(audio_error("wav extensible fmt chunk shorter than 40 bytes"));
            }
            let cb_size = read_u16(bytes, 16)?;
            let declared = 18usize
                .checked_add(usize::from(cb_size))
                .ok_or_else(|| audio_error("wav extensible fmt size overflow"))?;
            if usize::from(cb_size) < 22 || declared > bytes.len() {
                return Err(audio_error("invalid wav extensible fmt size"));
            }
            let valid_bits = read_u16(bytes, 18)?;
            if valid_bits == 0 || valid_bits > bits {
                return Err(audio_error(format!(
                    "invalid wav valid bits {valid_bits} for {bits}-bit container"
                )));
            }
            let tail = bytes
                .get(28..40)
                .ok_or_else(|| audio_error("truncated wav extensible guid"))?;
            if tail != EXTENSIBLE_TAIL.as_slice() {
                return Err(audio_error("unsupported wav extensible subformat guid"));
            }
            let subformat_tag = read_u32(bytes, 24)?;
            Encoding::for_tag(subformat_tag, bits)?
        }
        _ => {
            return Err(audio_error(format!(
                "unsupported wav format tag {tag}"
            )));
        }
    };
    let bytes_per_sample = encoding.sample_bytes();
    let expected_align = usize::from(channels)
        .checked_mul(bytes_per_sample)
        .and_then(|value| u16::try_from(value).ok())
        .ok_or_else(|| audio_error("wav block alignment overflow"))?;
    if block_align != expected_align {
        return Err(audio_error(format!(
            "wav block alignment {block_align} does not match {channels} channels x {bytes_per_sample} bytes"
        )));
    }
    let expected_rate = sample_rate
        .checked_mul(u32::from(block_align))
        .ok_or_else(|| audio_error("wav byte rate overflow"))?;
    if byte_rate != expected_rate {
        return Err(audio_error(format!(
            "wav byte rate {byte_rate} does not match {sample_rate} Hz x {block_align} bytes"
        )));
    }
    Ok(WavFormat {
        encoding,
        channels,
        sample_rate,
        block_align,
    })
}

pub(crate) fn decode(
    path: &Path,
    limits: &Limits,
    sink: &mut dyn Sink,
) -> Result<(Format, u64), Error> {
    let io_error = |err: std::io::Error| audio_error(format!("wav {}: {err}", path.display()));
    let file = File::open(path).map_err(io_error)?;
    let file_len = file.metadata().map_err(io_error)?.len();
    if file_len < 12 {
        return Err(audio_error("truncated wav header"));
    }
    let mut reader = BufReader::new(file);
    let mut header = [0u8; 12];
    reader.read_exact(&mut header).map_err(io_error)?;
    if header.get(0..4) != Some(b"RIFF".as_slice())
        || header.get(8..12) != Some(b"WAVE".as_slice())
    {
        return Err(audio_error("not a RIFF/WAVE file"));
    }
    let riff_size = read_u32(&header, 4)?;
    let declared_end = 8u64
        .checked_add(u64::from(riff_size))
        .ok_or_else(|| audio_error("wav riff size overflow"))?;
    if declared_end != file_len {
        return Err(audio_error(format!(
            "wav riff size mismatch: declared {declared_end} bytes, file has {file_len}"
        )));
    }

    let mut format: Option<WavFormat> = None;
    let mut data: Option<(u64, u64)> = None;
    let mut offset = 12u64;
    let mut chunks = 0usize;
    while offset < file_len {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(audio_error(format!(
                "wav has more than {MAX_CHUNKS} chunks"
            )));
        }
        let header_end = offset
            .checked_add(8)
            .ok_or_else(|| audio_error("wav chunk offset overflow"))?;
        if header_end > file_len {
            return Err(audio_error("truncated wav chunk header"));
        }
        reader
            .seek(SeekFrom::Start(offset))
            .map_err(io_error)?;
        let mut chunk = [0u8; 8];
        reader.read_exact(&mut chunk).map_err(io_error)?;
        let id = chunk
            .get(0..4)
            .ok_or_else(|| audio_error("truncated wav chunk header"))?;
        let size = u64::from(read_u32(&chunk, 4)?);
        let body_start = header_end;
        let body_end = body_start
            .checked_add(size)
            .ok_or_else(|| audio_error("wav chunk size overflow"))?;
        if body_end > file_len {
            return Err(audio_error("wav chunk extends past end of file"));
        }
        if id == b"fmt " {
            if format.is_some() {
                return Err(audio_error("duplicate wav fmt chunk"));
            }
            if size < 16 || size > 1024 {
                return Err(audio_error(format!("invalid wav fmt chunk size {size}")));
            }
            reader
                .seek(SeekFrom::Start(body_start))
                .map_err(io_error)?;
            let mut bytes = vec![0u8; size as usize];
            reader.read_exact(&mut bytes).map_err(io_error)?;
            format = Some(parse_format(&bytes, limits)?);
        } else if id == b"data" {
            if data.is_some() {
                return Err(audio_error("duplicate wav data chunk"));
            }
            data = Some((body_start, size));
        }
        let next = body_end
            .checked_add(size & 1)
            .ok_or_else(|| audio_error("wav chunk offset overflow"))?;
        if next > file_len {
            return Err(audio_error("truncated wav chunk padding"));
        }
        offset = next;
    }
    let format = format.ok_or_else(|| audio_error("wav has no fmt chunk"))?;
    let (data_offset, data_size) = data.ok_or_else(|| audio_error("wav has no data chunk"))?;
    let align = u64::from(format.block_align);
    if data_size % align != 0 {
        return Err(audio_error(format!(
            "wav data size {data_size} is not a multiple of block alignment {align}"
        )));
    }
    let frames = data_size / align;
    check_frames(limits, format.sample_rate, frames)?;
    let info = Format {
        channels: format.channels,
        sample_rate: format.sample_rate,
    };
    sink.begin(info)?;
    reader
        .seek(SeekFrom::Start(data_offset))
        .map_err(io_error)?;

    let align = align as usize;
    let chunk_frames = (64 * 1024 / align).max(1);
    let chunk_bytes = chunk_frames * align;
    let mut buffer = vec![0u8; chunk_bytes];
    let mut samples = Vec::with_capacity(chunk_frames * usize::from(format.channels));
    let mut remaining = data_size;
    let mut decoded_frames: u64 = 0;
    while remaining > 0 {
        let want = remaining.min(chunk_bytes as u64) as usize;
        let target = buffer
            .get_mut(..want)
            .ok_or_else(|| audio_error("wav read buffer overflow"))?;
        reader.read_exact(target).map_err(io_error)?;
        let data = buffer
            .get(..want)
            .ok_or_else(|| audio_error("wav read buffer overflow"))?;
        samples.clear();
        decode_chunk(data, &format, &mut samples)?;
        sink.samples(&samples)?;
        decoded_frames += (want / align) as u64;
        remaining -= want as u64;
        if sink.done() {
            break;
        }
    }
    Ok((info, decoded_frames))
}

fn decode_chunk(bytes: &[u8], format: &WavFormat, out: &mut Vec<f32>) -> Result<(), Error> {
    let align = usize::from(format.block_align);
    let sample_bytes = format.encoding.sample_bytes();
    for frame in bytes.chunks_exact(align) {
        for sample in frame.chunks_exact(sample_bytes) {
            let value = match format.encoding {
                Encoding::Pcm8 => {
                    let array: [u8; 1] = sample
                        .try_into()
                        .map_err(|_| audio_error("malformed wav pcm8 sample"))?;
                    (f32::from(array[0]) - 128.0) / 128.0
                }
                Encoding::Pcm16 => {
                    let array: [u8; 2] = sample
                        .try_into()
                        .map_err(|_| audio_error("malformed wav pcm16 sample"))?;
                    f32::from(i16::from_le_bytes(array)) / 32768.0
                }
                Encoding::Pcm24 => {
                    let array: [u8; 3] = sample
                        .try_into()
                        .map_err(|_| audio_error("malformed wav pcm24 sample"))?;
                    let raw = u32::from_le_bytes([array[0], array[1], array[2], 0]);
                    let signed = (raw << 8) as i32 >> 8;
                    signed as f32 / 8_388_608.0
                }
                Encoding::Pcm32 => {
                    let array: [u8; 4] = sample
                        .try_into()
                        .map_err(|_| audio_error("malformed wav pcm32 sample"))?;
                    i32::from_le_bytes(array) as f32 / 2_147_483_648.0
                }
                Encoding::Float32 => {
                    let array: [u8; 4] = sample
                        .try_into()
                        .map_err(|_| audio_error("malformed wav float32 sample"))?;
                    sanitize(f32::from_le_bytes(array))
                }
            };
            out.push(sanitize(value));
        }
    }
    Ok(())
}
