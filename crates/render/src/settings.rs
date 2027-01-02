use ash::vk;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MsaaSamples {
    #[default]
    Off,
    X2,
    X4,
    X8,
}

impl MsaaSamples {
    pub fn count(self) -> u32 {
        match self {
            Self::Off => 1,
            Self::X2 => 2,
            Self::X4 => 4,
            Self::X8 => 8,
        }
    }

    pub fn as_vk(self) -> vk::SampleCountFlags {
        match self {
            Self::Off => vk::SampleCountFlags::TYPE_1,
            Self::X2 => vk::SampleCountFlags::TYPE_2,
            Self::X4 => vk::SampleCountFlags::TYPE_4,
            Self::X8 => vk::SampleCountFlags::TYPE_8,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::X2 => "2x",
            Self::X4 => "4x",
            Self::X8 => "8x",
        }
    }

    pub fn all() -> [Self; 4] {
        [Self::Off, Self::X2, Self::X4, Self::X8]
    }
}

/// Largest requested count the device can rasterize for both color and depth.
pub fn effective_msaa(requested: MsaaSamples, supported: vk::SampleCountFlags) -> MsaaSamples {
    for candidate in [
        MsaaSamples::X8,
        MsaaSamples::X4,
        MsaaSamples::X2,
        MsaaSamples::Off,
    ] {
        if candidate.count() <= requested.count() && supported.contains(candidate.as_vk()) {
            return candidate;
        }
    }
    MsaaSamples::Off
}

/// Scalar max-Reinhard used by the MSAA resolve. Inverse divides by `1 - max3(t)`.
#[cfg(test)]
pub fn compress_max_reinhard(color: [f32; 3]) -> [f32; 3] {
    let max_channel = color[0].max(color[1]).max(color[2]);
    let scale = 1.0 + max_channel;
    [color[0] / scale, color[1] / scale, color[2] / scale]
}

#[cfg(test)]
pub fn expand_max_reinhard(color: [f32; 3]) -> [f32; 3] {
    let max_channel = color[0].max(color[1]).max(color[2]);
    let scale = (1.0 - max_channel).max(1.0e-4);
    [color[0] / scale, color[1] / scale, color[2] / scale]
}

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
    #[serde(default = "default_texture_streaming")]
    pub texture_streaming: bool,
    /// Hard cap for resident texture images in MiB. `0` derives the budget from available VRAM.
    #[serde(default)]
    pub texture_budget_mb: u32,
    #[serde(default)]
    pub msaa: MsaaSamples,
    #[serde(default)]
    pub fxaa_enabled: bool,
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

fn default_texture_streaming() -> bool {
    true
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            // Matches the previous MAILBOX-preferring present mode (uncapped).
            vsync: false,
            texture_streaming: true,
            texture_budget_mb: 0,
            msaa: MsaaSamples::Off,
            fxaa_enabled: false,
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

    /// `post` draws the selection outline only when `width` is non-zero.
    pub(crate) fn outline_flags(&self, width: u32) -> u32 {
        if width == 0 { 0 } else { 16 }
    }

    /// `post` skips grain when FXAA will apply it on the encoded result.
    pub fn post_flags(&self) -> u32 {
        let mut flags = self.flags();
        if self.fxaa_enabled {
            flags &= !2;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_reinhard_roundtrip_keeps_ratios() {
        let color = [10.0, 5.0, 0.0];
        let expanded = expand_max_reinhard(compress_max_reinhard(color));
        for (got, expected) in expanded.iter().zip(color) {
            assert!((got - expected).abs() < 1.0e-3, "{got} vs {expected}");
        }
    }

    #[test]
    fn effective_msaa_clamps_to_supported() {
        let supported = vk::SampleCountFlags::TYPE_1 | vk::SampleCountFlags::TYPE_4;
        assert_eq!(effective_msaa(MsaaSamples::X8, supported), MsaaSamples::X4);
        assert_eq!(effective_msaa(MsaaSamples::X2, supported), MsaaSamples::Off);
        assert_eq!(
            effective_msaa(MsaaSamples::Off, supported),
            MsaaSamples::Off
        );
    }

    #[test]
    fn post_drops_grain_when_fxaa_is_on() {
        let mut settings = RenderSettings::default();
        settings.grain_enabled = true;
        assert_eq!(settings.flags() & 2, 2);
        settings.fxaa_enabled = true;
        assert_eq!(settings.post_flags() & 2, 0);
        assert_eq!(settings.flags() & 2, 2);
    }
}
