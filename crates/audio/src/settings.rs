use scene::AudioBus;
use serde::{Deserialize, Serialize};

use crate::{Audio, AudioConfig, DEFAULT_MAX_CLIPS, DEFAULT_MAX_STREAMS, DEFAULT_MAX_VOICES};

pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub master_volume: f32,
    pub music_volume: f32,
    pub sfx_volume: f32,
    pub ui_volume: f32,
    pub max_voices: usize,
    pub max_streams: usize,
    pub sample_rate: u32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            master_volume: 1.0,
            music_volume: 1.0,
            sfx_volume: 1.0,
            ui_volume: 1.0,
            max_voices: DEFAULT_MAX_VOICES,
            max_streams: DEFAULT_MAX_STREAMS,
            sample_rate: DEFAULT_SAMPLE_RATE,
        }
    }
}

impl AudioSettings {
    pub fn config(&self) -> AudioConfig {
        AudioConfig {
            max_voices: self.max_voices,
            max_clips: DEFAULT_MAX_CLIPS,
            max_streams: self.max_streams,
            sample_rate: self.sample_rate,
        }
    }

    pub fn bus_volume(&self, bus: AudioBus) -> f32 {
        match bus {
            AudioBus::Master => self.master_volume,
            AudioBus::Music => self.music_volume,
            AudioBus::Sfx => self.sfx_volume,
            AudioBus::Ui => self.ui_volume,
        }
    }

    pub fn apply_bus_volumes(&self, audio: &mut Audio) {
        for bus in AudioBus::ALL {
            let volume = self.bus_volume(bus);
            let volume = if volume.is_finite() {
                volume.clamp(0.0, crate::MAX_VOLUME)
            } else {
                1.0
            };
            let _ = audio.set_bus_volume(bus, volume);
        }
    }
}
