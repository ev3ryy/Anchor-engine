use std::path::Path;

use crate::{Error, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClipId {
    pub(crate) index: u32,
    pub(crate) generation: u32,
}

impl ClipId {
    pub fn index(self) -> u32 {
        self.index
    }

    pub fn generation(self) -> u32 {
        self.generation
    }
}

/// Sample-frame range `start..end` (end exclusive) repeated by [`crate::LoopMode::Markers`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipLoop {
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClipMeta {
    pub channels: u8,
    pub sample_rate: u32,
    pub frames: u32,
    pub loop_region: Option<ClipLoop>,
}

#[derive(Clone, Debug)]
pub struct Clip {
    pub(crate) channels: u8,
    pub(crate) sample_rate: u32,
    pub(crate) frames: u32,
    pub(crate) loop_region: Option<ClipLoop>,
    pub(crate) pcm: Vec<f32>,
}

impl ClipMeta {
    pub(crate) fn from_header(header: &asset::SndHeader) -> Self {
        let channels = if header.channels == 2 { 2 } else { 1 };
        let loop_region = match (header.loop_start, header.loop_end) {
            (Some(start), Some(end)) => Some(ClipLoop { start, end }),
            _ => None,
        };
        Self {
            channels,
            sample_rate: header.sample_rate,
            frames: header.frames,
            loop_region,
        }
    }
}

impl Clip {
    /// `pcm` is interleaved normalised float samples (`1.0` is full scale).
    pub fn from_samples(
        channels: u16,
        sample_rate: u32,
        pcm: Vec<f32>,
        loop_region: Option<ClipLoop>,
    ) -> Result<Self, Error> {
        if channels != 1 && channels != 2 {
            return Err(Error::Clip(format!("unsupported channel count {channels}")));
        }
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
            return Err(Error::Clip(format!(
                "sample rate {sample_rate} outside {MIN_SAMPLE_RATE}..={MAX_SAMPLE_RATE}"
            )));
        }
        let channels_usize = channels as usize;
        if pcm.len() % channels_usize != 0 {
            return Err(Error::Clip(
                "pcm length is not a multiple of the channel count".to_string(),
            ));
        }
        let frames = u32::try_from(pcm.len() / channels_usize)
            .map_err(|_| Error::Clip("frame count exceeds u32".to_string()))?;
        if let Some(region) = loop_region
            && (region.start >= region.end || region.end > frames || frames == 0)
        {
            return Err(Error::Clip(format!(
                "invalid loop region {}..{} for {frames} frames",
                region.start, region.end
            )));
        }
        let mut pcm = pcm;
        for sample in &mut pcm {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        Ok(Self {
            channels: channels as u8,
            sample_rate,
            frames,
            loop_region,
            pcm,
        })
    }

    pub fn from_snd(sound: &asset::SndClip) -> Result<Self, Error> {
        if sound.channels != 1 && sound.channels != 2 {
            return Err(Error::Clip(format!(
                "unsupported channel count {}",
                sound.channels
            )));
        }
        let channels = sound.channels as usize;
        let expected = (sound.frames as usize)
            .checked_mul(channels)
            .ok_or_else(|| Error::Clip("SND1 sample count overflow".to_string()))?;
        if sound.pcm.len() != expected {
            return Err(Error::Clip(format!(
                "SND1 pcm length {} does not match {} frames x {} channels",
                sound.pcm.len(),
                sound.frames,
                sound.channels
            )));
        }
        let pcm: Vec<f32> = sound
            .pcm
            .iter()
            .map(|&value| value as f32 / 32768.0)
            .collect();
        let loop_region = match (sound.loop_start, sound.loop_end) {
            (Some(start), Some(end)) => Some(ClipLoop { start, end }),
            _ => None,
        };
        Self::from_samples(sound.channels, sound.sample_rate, pcm, loop_region)
    }

    pub fn load_snd(path: &Path) -> Result<Self, Error> {
        let sound = asset::load_snd(path).map_err(Error::Asset)?;
        Self::from_snd(&sound)
    }

    pub fn channels(&self) -> u16 {
        u16::from(self.channels)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn frames(&self) -> u32 {
        self.frames
    }

    pub fn loop_region(&self) -> Option<ClipLoop> {
        self.loop_region
    }

    pub fn samples(&self) -> &[f32] {
        &self.pcm
    }

    pub(crate) fn meta(&self) -> ClipMeta {
        ClipMeta {
            channels: self.channels,
            sample_rate: self.sample_rate,
            frames: self.frames,
            loop_region: self.loop_region,
        }
    }
}
