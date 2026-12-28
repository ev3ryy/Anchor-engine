mod audio;
mod backend;
mod bus;
mod clip;
mod command;
#[cfg(any(feature = "device", test))]
mod convert;
mod dsp;
mod limiter;
mod mixer;
mod resample;
mod settings;
mod spatial;
mod stats;
mod stream;
mod transport;
mod voice;

#[cfg(test)]
mod tests;

pub use audio::Audio;
pub use clip::{Clip, ClipId, ClipLoop};
pub use command::{LoopMode, VoiceGroup, VoiceId, VoiceParams};
pub use resample::{MAX_PITCH, MIN_PITCH};
pub use settings::{AudioSettings, DEFAULT_SAMPLE_RATE};
pub use spatial::{Listener, SpatialParams};
pub use stats::AudioStats;

pub const MIN_SAMPLE_RATE: u32 = 1_000;
pub const MAX_SAMPLE_RATE: u32 = 384_000;
pub const DEFAULT_MAX_VOICES: usize = 64;
pub const DEFAULT_MAX_CLIPS: usize = 256;
pub const DEFAULT_MAX_STREAMS: usize = 4;
pub const MAX_VOICES: usize = 4096;
pub const MAX_CLIPS: usize = 16_384;
pub const MAX_STREAMS: usize = 64;
pub const MAX_VOLUME: f32 = 4.0;

#[derive(Clone, Debug, PartialEq)]
pub struct AudioConfig {
    pub max_voices: usize,
    pub max_clips: usize,
    /// Maximum number of concurrent streamed voices (`SND1` readers).
    pub max_streams: usize,
    pub sample_rate: u32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            max_voices: DEFAULT_MAX_VOICES,
            max_clips: DEFAULT_MAX_CLIPS,
            max_streams: DEFAULT_MAX_STREAMS,
            sample_rate: 48_000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputStatus {
    Offline,
    Running,
    Silent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioEvent {
    VoiceStarted { voice: VoiceId },
    VoiceEnded { voice: VoiceId },
    ClipRetired { clip: ClipId },
    StreamError { clip: ClipId, voice: VoiceId },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidConfig(String),
    Clip(String),
    ClipLimit,
    StaleClip,
    StaleVoice,
    VoiceCapacity,
    QueueFull,
    NonFinite,
    NotOffline,
    InvalidBuffer,
    Stream(String),
    StreamCapacity,
    ClipFailed(String),
    Device(String),
    Asset(asset::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "audio: invalid config: {message}"),
            Self::Clip(message) => write!(f, "audio: {message}"),
            Self::ClipLimit => write!(f, "audio: clip table is full"),
            Self::StaleClip => write!(f, "audio: stale clip handle"),
            Self::StaleVoice => write!(f, "audio: stale voice handle"),
            Self::VoiceCapacity => {
                write!(f, "audio: all voices are held by higher priority sounds")
            }
            Self::QueueFull => write!(f, "audio: command queue is full"),
            Self::NonFinite => write!(f, "audio: non-finite value"),
            Self::NotOffline => write!(f, "audio: output is not offline"),
            Self::InvalidBuffer => write!(f, "audio: buffer length must be a multiple of two"),
            Self::Stream(message) => write!(f, "audio: stream: {message}"),
            Self::StreamCapacity => write!(f, "audio: stream slots are full"),
            Self::ClipFailed(message) => write!(f, "audio: clip failed: {message}"),
            Self::Device(message) => write!(f, "audio: device: {message}"),
            Self::Asset(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<asset::Error> for Error {
    fn from(value: asset::Error) -> Self {
        Self::Asset(value)
    }
}

pub(crate) fn validate_config(config: &AudioConfig) -> Result<(), Error> {
    if config.max_voices == 0 || config.max_voices > MAX_VOICES {
        return Err(Error::InvalidConfig(format!(
            "max_voices {} outside 1..={MAX_VOICES}",
            config.max_voices
        )));
    }
    if config.max_clips == 0 || config.max_clips > MAX_CLIPS {
        return Err(Error::InvalidConfig(format!(
            "max_clips {} outside 1..={MAX_CLIPS}",
            config.max_clips
        )));
    }
    if config.max_streams == 0 || config.max_streams > MAX_STREAMS {
        return Err(Error::InvalidConfig(format!(
            "max_streams {} outside 1..={MAX_STREAMS}",
            config.max_streams
        )));
    }
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&config.sample_rate) {
        return Err(Error::InvalidConfig(format!(
            "sample_rate {} outside {MIN_SAMPLE_RATE}..={MAX_SAMPLE_RATE}",
            config.sample_rate
        )));
    }
    Ok(())
}
