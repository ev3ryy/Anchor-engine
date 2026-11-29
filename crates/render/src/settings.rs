use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TonemapMode {
    None,
    #[default]
    Aces,
    Reinhard,
}

impl TonemapMode {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Aces => 1,
            Self::Reinhard => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Aces => "ACES",
            Self::Reinhard => "Reinhard",
        }
    }
}

/// Runtime / persisted post-process and related render knobs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenderSettings {
    #[serde(default)]
    pub vsync: bool,
    pub exposure: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub tonemap: TonemapMode,
    pub gamma_correct: bool,
    pub bloom_enabled: bool,
    pub bloom_intensity: f32,
    pub bloom_threshold: f32,
    pub bloom_knee: f32,
    pub bloom_radius: f32,
    pub vignette_enabled: bool,
    pub vignette_intensity: f32,
    pub vignette_radius: f32,
    pub vignette_smoothness: f32,
    pub grain_enabled: bool,
    pub grain_intensity: f32,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            // Matches the previous MAILBOX-preferring present mode (uncapped).
            vsync: false,
            exposure: 1.0,
            contrast: 1.0,
            saturation: 1.0,
            tonemap: TonemapMode::Aces,
            gamma_correct: false,
            bloom_enabled: true,
            bloom_intensity: 0.04,
            bloom_threshold: 1.0,
            bloom_knee: 0.5,
            bloom_radius: 1.0,
            vignette_enabled: false,
            vignette_intensity: 0.35,
            vignette_radius: 0.8,
            vignette_smoothness: 0.4,
            grain_enabled: false,
            grain_intensity: 0.04,
        }
    }
}

impl RenderSettings {
    pub fn flags(&self) -> u32 {
        let mut flags = 0;
        if self.vignette_enabled {
            flags |= 1;
        }
        if self.grain_enabled {
            flags |= 2;
        }
        if self.gamma_correct {
            flags |= 4;
        }
        flags
    }

    pub fn effective_bloom_intensity(&self) -> f32 {
        if self.bloom_enabled {
            self.bloom_intensity
        } else {
            0.0
        }
    }
}
