mod ogg;
mod snd;
mod wav;

#[cfg(test)]
mod tests;

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Error;
use scene::AssetId;

pub use snd::{
    HEADER_SIZE as SND_HEADER_SIZE, SndClip, SndHeader, load as load_snd, parse as parse_snd,
    parse_header as parse_snd_header, read_header as read_snd_header,
};

pub const MAX_CHANNELS: u16 = 2;
pub const MIN_SAMPLE_RATE: u32 = 1_000;
pub const MAX_SAMPLE_RATE: u32 = 384_000;
pub const MAX_DURATION_SECONDS: u64 = 900;
pub const MAX_PCM_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_FRAMES: u32 = (MAX_PCM_BYTES / (MAX_CHANNELS as usize * 2)) as u32;
pub const MAX_WAVEFORM_BUCKETS: usize = 4_096;
const MAX_SIDECAR_BYTES: u64 = 64 * 1024;

/// Bump when the cooked `SND1` layout or sample conversion changes so fresh files are rebuilt.
const COOK_REVISION: &str = "snd1-pcm16-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookedAudio {
    pub id: AssetId,
    pub snd: PathBuf,
    pub rebuilt: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AudioImportSettings {
    pub guid: String,
    #[serde(default)]
    pub normalize: bool,
    #[serde(default)]
    pub loop_start: Option<u32>,
    #[serde(default)]
    pub loop_end: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub max_channels: u16,
    pub min_sample_rate: u32,
    pub max_sample_rate: u32,
    pub max_frames: u64,
    pub max_duration_seconds: u64,
}

pub(crate) const DEFAULT_LIMITS: Limits = Limits {
    max_channels: MAX_CHANNELS,
    min_sample_rate: MIN_SAMPLE_RATE,
    max_sample_rate: MAX_SAMPLE_RATE,
    max_frames: MAX_FRAMES as u64,
    max_duration_seconds: MAX_DURATION_SECONDS,
};

impl Limits {
    pub(crate) fn max_frames_for_rate(self, sample_rate: u32) -> u64 {
        self.max_frames
            .min(u64::from(sample_rate).saturating_mul(self.max_duration_seconds))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    pub channels: u16,
    pub sample_rate: u32,
}

pub(crate) trait Sink {
    fn begin(&mut self, format: Format) -> Result<(), Error>;
    fn samples(&mut self, samples: &[f32]) -> Result<(), Error>;
    /// The sink already has all the input it needs; the decoder stops before the next chunk.
    fn done(&self) -> bool {
        false
    }
}

/// Decoded format and length of an imported audio asset's cooked `SND1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioMetadata {
    pub channels: u16,
    pub sample_rate: u32,
    pub frames: u64,
}

impl AudioMetadata {
    pub fn duration_seconds(self) -> f64 {
        self.frames as f64 / f64::from(self.sample_rate.max(1))
    }
}

/// Downsampled peak envelope of a source audio file for UI previews.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioWaveform {
    pub channels: u16,
    pub sample_rate: u32,
    pub decoded_frames: u64,
    pub truncated: bool,
    pub peaks: Vec<f32>,
}

pub(crate) fn audio_error(message: impl Into<String>) -> Error {
    Error::Audio(message.into())
}

pub(crate) fn validate_format(limits: &Limits, channels: u16, sample_rate: u32) -> Result<(), Error> {
    if channels == 0 || channels > limits.max_channels {
        return Err(audio_error(format!(
            "unsupported channel count {channels} (max {})",
            limits.max_channels
        )));
    }
    if sample_rate < limits.min_sample_rate || sample_rate > limits.max_sample_rate {
        return Err(audio_error(format!(
            "sample rate {sample_rate} outside {}..={}",
            limits.min_sample_rate, limits.max_sample_rate
        )));
    }
    Ok(())
}

pub(crate) fn check_frames(
    limits: &Limits,
    sample_rate: u32,
    frames: u64,
) -> Result<(), Error> {
    let max = limits.max_frames_for_rate(sample_rate);
    if frames > max {
        return Err(audio_error(format!(
            "audio length {frames} frames exceeds limit {max}"
        )));
    }
    Ok(())
}

pub(crate) fn sanitize(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceKind {
    Wav,
    Ogg,
}

pub(crate) fn source_kind(source: &Path) -> Result<SourceKind, Error> {
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("");
    if extension.eq_ignore_ascii_case("wav") {
        Ok(SourceKind::Wav)
    } else if extension.eq_ignore_ascii_case("ogg") {
        Ok(SourceKind::Ogg)
    } else {
        Err(audio_error(format!(
            "unsupported audio source {}: expected .wav or .ogg",
            source.display()
        )))
    }
}

fn decode_audio(
    source: &Path,
    limits: &Limits,
    sink: &mut dyn Sink,
) -> Result<(Format, u64), Error> {
    match source_kind(source)? {
        SourceKind::Wav => wav::decode(source, limits, sink),
        SourceKind::Ogg => ogg::decode(source, limits, sink),
    }
}

pub fn import_path(source: &Path) -> PathBuf {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("audio");
    source.with_file_name(format!("{name}.import.ron"))
}

pub fn parse_import_settings(text: &str) -> Result<AudioImportSettings, Error> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(text)
        .map_err(|err| Error::Audio(err.to_string()))
}

pub fn format_import_settings(settings: &AudioImportSettings) -> Result<String, Error> {
    ron::ser::to_string_pretty(settings, ron::ser::PrettyConfig::default())
        .map_err(|err| Error::Audio(err.to_string()))
}

/// `None` when the source has no sidecar: it was never imported as an asset.
pub fn read_import_settings(source: &Path) -> Result<Option<AudioImportSettings>, Error> {
    let path = import_path(source);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(audio_error(format!("{}: {err}", path.display()))),
    };
    let text = read_sidecar_text(file, &path)?;
    parse_import_settings(&text).map(Some)
}

fn read_sidecar_text(mut file: File, path: &Path) -> Result<String, Error> {
    let len = file
        .metadata()
        .map_err(|err| audio_error(format!("{}: {err}", path.display())))?
        .len();
    if len > MAX_SIDECAR_BYTES {
        return Err(audio_error(format!(
            "{}: sidecar exceeds {MAX_SIDECAR_BYTES} bytes",
            path.display()
        )));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    let mut limited = io::Read::take(&mut file, MAX_SIDECAR_BYTES + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|err| audio_error(format!("{}: {err}", path.display())))?;
    if bytes.len() as u64 > MAX_SIDECAR_BYTES {
        return Err(audio_error(format!(
            "{}: sidecar exceeds {MAX_SIDECAR_BYTES} bytes",
            path.display()
        )));
    }
    String::from_utf8(bytes)
        .map_err(|err| audio_error(format!("{}: {err}", path.display())))
}

pub fn write_import_settings(
    source: &Path,
    settings: &AudioImportSettings,
) -> Result<(), Error> {
    let path = import_path(source);
    let text = format_import_settings(settings)?;
    crate::write_atomic(&path, text.as_bytes())
        .map_err(|err| Error::Audio(format!("{}: {err}", path.display())))
}

/// Returns the sidecar settings, writing a default sidecar when the source has none.
pub fn ensure_import_settings(source: &Path) -> Result<AudioImportSettings, Error> {
    source_kind(source)?;
    if let Some(settings) = read_import_settings(source)? {
        return Ok(settings);
    }
    let settings = AudioImportSettings {
        guid: crate::fresh_guid(),
        normalize: false,
        loop_start: None,
        loop_end: None,
    };
    write_import_settings(source, &settings)?;
    Ok(settings)
}

/// Writes an import sidecar when the source has none, then cooks it.
pub fn prepare_audio(source: &Path) -> Result<CookedAudio, Error> {
    ensure_import_settings(source)?;
    ensure_cooked(source)
}

/// Reads the cooked header's format and total frame count without decoding the source.
pub fn metadata(source: &Path) -> Result<AudioMetadata, Error> {
    let settings = read_import_settings(source)?
        .ok_or_else(|| audio_error("missing import settings"))?;
    let id = AssetId::parse(&settings.guid).ok_or_else(|| Error::Guid(settings.guid.clone()))?;
    let directory = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let header = snd::read_header(&directory.join(format!("{}.snd", id.canonical())))?;
    Ok(AudioMetadata {
        channels: header.channels,
        sample_rate: header.sample_rate,
        frames: u64::from(header.frames),
    })
}

/// Decodes at most `max_frames` frames and reduces their peak amplitude into `buckets` bars.
pub fn waveform(source: &Path, buckets: usize, max_frames: u64) -> Result<AudioWaveform, Error> {
    if buckets == 0 || buckets > MAX_WAVEFORM_BUCKETS {
        return Err(audio_error(format!(
            "waveform bucket count {buckets} outside 1..={MAX_WAVEFORM_BUCKETS}"
        )));
    }
    let mut sink = WaveformSink::new(buckets, max_frames);
    let (format, _) = decode_audio(source, &DEFAULT_LIMITS, &mut sink)?;
    let decoded_frames = sink.frames;
    let truncated = sink.truncated;
    Ok(AudioWaveform {
        channels: format.channels,
        sample_rate: format.sample_rate,
        decoded_frames,
        truncated,
        peaks: sink.finish(),
    })
}

struct WaveformSink {
    buckets: usize,
    max_frames: u64,
    channels: usize,
    peaks: Vec<f32>,
    group_size: u64,
    group_frames: u64,
    group_peak: f32,
    frames: u64,
    truncated: bool,
}

impl WaveformSink {
    fn new(buckets: usize, max_frames: u64) -> Self {
        Self {
            buckets,
            max_frames,
            channels: 1,
            peaks: Vec::new(),
            group_size: 1,
            group_frames: 0,
            group_peak: 0.0,
            frames: 0,
            truncated: false,
        }
    }

    fn push_peak(&mut self) {
        self.peaks.push(self.group_peak.clamp(0.0, 1.0));
        self.group_peak = 0.0;
        self.group_frames = 0;
        let limit = self.buckets.saturating_mul(2).max(2);
        if self.peaks.len() >= limit {
            let mut merged = Vec::with_capacity(self.peaks.len().div_ceil(2));
            for pair in self.peaks.chunks(2) {
                let peak = pair[0].max(pair.get(1).copied().unwrap_or(0.0));
                merged.push(peak);
            }
            self.peaks = merged;
            self.group_size = self.group_size.saturating_mul(2);
        }
    }

    fn finish(mut self) -> Vec<f32> {
        if self.group_frames > 0 {
            self.peaks.push(self.group_peak.clamp(0.0, 1.0));
        }
        let mut out = vec![0.0f32; self.buckets];
        let len = self.peaks.len();
        if len == 0 {
            return out;
        }
        if len >= self.buckets {
            for (index, slot) in out.iter_mut().enumerate() {
                let start = index * len / self.buckets;
                let mut end = (index + 1) * len / self.buckets;
                if end <= start {
                    end = start + 1;
                }
                let end = end.min(len);
                *slot = self
                    .peaks
                    .get(start..end)
                    .map(|slice| slice.iter().copied().fold(0.0f32, f32::max))
                    .unwrap_or(0.0);
            }
        } else {
            for (index, slot) in out.iter_mut().enumerate() {
                let source = index * len / self.buckets;
                *slot = self.peaks.get(source).copied().unwrap_or(0.0);
            }
        }
        out
    }
}

impl Sink for WaveformSink {
    fn begin(&mut self, format: Format) -> Result<(), Error> {
        self.channels = usize::from(format.channels).max(1);
        Ok(())
    }

    fn samples(&mut self, samples: &[f32]) -> Result<(), Error> {
        for frame in samples.chunks_exact(self.channels) {
            if self.frames >= self.max_frames {
                self.truncated = true;
                break;
            }
            let peak = frame
                .iter()
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
            self.group_peak = self.group_peak.max(peak);
            self.group_frames += 1;
            self.frames += 1;
            if self.group_frames >= self.group_size {
                self.push_peak();
            }
        }
        Ok(())
    }

    fn done(&self) -> bool {
        self.frames >= self.max_frames
    }
}

pub fn ensure_cooked(source: &Path) -> Result<CookedAudio, Error> {
    let _frame = profile::frame!("cook");
    let settings = read_settings(source)?;
    let id = AssetId::parse(&settings.guid).ok_or_else(|| Error::Guid(settings.guid.clone()))?;
    let directory = source
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("cooked");
    let stem = id.canonical();
    let snd = directory.join(format!("{stem}.snd"));
    let revision = directory.join(format!("{stem}.rev"));
    let inputs = [source.to_path_buf(), import_path(source)];
    let rebuilt = stale(&snd, &inputs)? || revision_stale(&revision)?;
    if rebuilt {
        profile::message(&source.display().to_string());
        fs::create_dir_all(&directory).map_err(|err| Error::Audio(err.to_string()))?;
        cook_to(source, &settings, &DEFAULT_LIMITS, &snd)?;
        crate::write_atomic(&revision, COOK_REVISION.as_bytes())
            .map_err(|err| Error::Audio(err.to_string()))?;
    }
    Ok(CookedAudio { id, snd, rebuilt })
}

fn read_settings(source: &Path) -> Result<AudioImportSettings, Error> {
    read_import_settings(source)?.ok_or_else(|| {
        audio_error(format!(
            "missing import settings for {}",
            source.display()
        ))
    })
}

fn revision_stale(path: &Path) -> Result<bool, Error> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.trim() != COOK_REVISION),
        Err(_) => Ok(true),
    }
}

fn stale(output: &Path, inputs: &[PathBuf]) -> Result<bool, Error> {
    let Ok(metadata) = fs::metadata(output) else {
        return Ok(true);
    };
    let cooked = metadata
        .modified()
        .map_err(|err| Error::Audio(err.to_string()))?;
    for input in inputs {
        let modified = fs::metadata(input)
            .and_then(|metadata| metadata.modified())
            .map_err(|err| Error::Audio(err.to_string()))?;
        if modified > cooked {
            return Ok(true);
        }
    }
    Ok(false)
}

fn cook_to(
    source: &Path,
    settings: &AudioImportSettings,
    limits: &Limits,
    output: &Path,
) -> Result<(), Error> {
    let gain = if settings.normalize {
        let mut peak = PeakSink::default();
        decode_audio(source, limits, &mut peak)?;
        if peak.peak > 0.0 && peak.peak.is_finite() {
            1.0 / f64::from(peak.peak)
        } else {
            1.0
        }
    } else {
        1.0
    };
    let mut failure = None;
    let result = crate::atomic::write_atomic_stream(output, |file| {
        if let Err(err) = write_snd_stream(source, settings, limits, gain, file) {
            failure = Some(err);
            return Err(io::Error::other("audio cook failed"));
        }
        Ok(())
    });
    if let Some(err) = failure {
        return Err(err);
    }
    result.map_err(|err| Error::Audio(format!("write {}: {err}", output.display())))
}

fn write_snd_stream(
    source: &Path,
    settings: &AudioImportSettings,
    limits: &Limits,
    gain: f64,
    file: &mut File,
) -> Result<(), Error> {
    let io_error = |context: &str, err: io::Error| Error::Audio(format!("{context}: {err}"));
    file.write_all(&[0u8; snd::HEADER_SIZE])
        .map_err(|err| io_error("write snd header", err))?;
    let (format, frames) = {
        let mut sink = PcmSink::new(file, gain);
        let decoded = decode_audio(source, limits, &mut sink)?;
        sink.flush()
            .map_err(|err| io_error("write snd pcm", err))?;
        decoded
    };
    let frames = u32::try_from(frames)
        .map_err(|_| audio_error(format!("frame count {frames} exceeds SND1 limit")))?;
    let (loop_start, loop_end) = resolve_loop(settings, frames)?;
    let header = snd::encode_header(format, frames, loop_start, loop_end)?;
    file.seek(SeekFrom::Start(0))
        .map_err(|err| io_error("seek snd header", err))?;
    file.write_all(&header)
        .map_err(|err| io_error("rewrite snd header", err))?;
    Ok(())
}

fn resolve_loop(
    settings: &AudioImportSettings,
    frames: u32,
) -> Result<(u32, u32), Error> {
    match (settings.loop_start, settings.loop_end) {
        (None, None) => Ok((snd::NO_LOOP, snd::NO_LOOP)),
        (start, end) => {
            let start = start.unwrap_or(0);
            let end = end.unwrap_or(frames);
            if frames == 0 || start >= end || end > frames {
                return Err(audio_error(format!(
                    "invalid loop markers {start}..{end} for {frames} frames"
                )));
            }
            Ok((start, end))
        }
    }
}

#[derive(Default)]
struct PeakSink {
    peak: f32,
}

impl Sink for PeakSink {
    fn begin(&mut self, _format: Format) -> Result<(), Error> {
        Ok(())
    }

    fn samples(&mut self, samples: &[f32]) -> Result<(), Error> {
        for &sample in samples {
            let magnitude = sample.abs();
            if magnitude > self.peak {
                self.peak = magnitude;
            }
        }
        Ok(())
    }
}

struct Tpdf {
    state: u64,
}

impl Tpdf {
    fn new() -> Self {
        Self {
            state: 0x9E37_79B9_7F4A_7C15,
        }
    }

    fn next_unit(&mut self) -> f32 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        let bits = x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40;
        (bits as f32) * (1.0 / 16_777_216.0)
    }

    /// Triangular noise in `(-1, 1)` LSB: the difference of two uniform samples.
    fn tpdf(&mut self) -> f32 {
        self.next_unit() - self.next_unit()
    }
}

fn quantize(sample: f32, gain: f64, rng: &mut Tpdf) -> i16 {
    let dither = rng.tpdf();
    let value = if sample.is_finite() {
        f64::from(sample) * gain * 32768.0 + f64::from(dither)
    } else {
        f64::from(dither)
    };
    value.round().clamp(-32768.0, 32767.0) as i16
}

struct PcmSink<'a> {
    writer: BufWriter<&'a mut File>,
    gain: f64,
    rng: Tpdf,
    scratch: Vec<u8>,
}

impl<'a> PcmSink<'a> {
    fn new(file: &'a mut File, gain: f64) -> Self {
        Self {
            writer: BufWriter::new(file),
            gain,
            rng: Tpdf::new(),
            scratch: Vec::with_capacity(8192),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.scratch.is_empty() {
            self.writer.write_all(&self.scratch)?;
            self.scratch.clear();
        }
        self.writer.flush()
    }
}

impl Sink for PcmSink<'_> {
    fn begin(&mut self, _format: Format) -> Result<(), Error> {
        Ok(())
    }

    fn samples(&mut self, samples: &[f32]) -> Result<(), Error> {
        for &sample in samples {
            let value = quantize(sample, self.gain, &mut self.rng);
            self.scratch.extend_from_slice(&value.to_le_bytes());
            if self.scratch.len() >= 8192 {
                self.writer
                    .write_all(&self.scratch)
                    .map_err(|err| Error::Audio(format!("write snd pcm: {err}")))?;
                self.scratch.clear();
            }
        }
        Ok(())
    }
}
