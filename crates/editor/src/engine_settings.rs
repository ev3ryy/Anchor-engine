use std::fs;
use std::io;
use std::path::Path;

use render::ash::vk;
use render::{MsaaSamples, RenderSettings, TonemapMode};
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineSettings {
    version: u32,
    pub render: RenderSettings,
    /// Defaulted so settings files written before physics existed still load.
    #[serde(default)]
    pub physics: physics::PhysicsSettings,
    /// Defaulted so settings files written before the game layer existed still load.
    #[serde(default)]
    pub game: game::GameSettings,
    /// Defaulted so settings files written before the audio layer existed still load.
    #[serde(default)]
    pub audio: audio::AudioSettings,
}

#[derive(Debug)]
pub enum EngineSettingsError {
    Missing,
    Invalid(String),
}

impl std::fmt::Display for EngineSettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "engine settings are missing"),
            Self::Invalid(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for EngineSettingsError {}

impl EngineSettings {
    pub fn fallback() -> Self {
        Self {
            version: VERSION,
            render: RenderSettings::default(),
            physics: physics::PhysicsSettings::default(),
            game: game::GameSettings::default(),
            audio: audio::AudioSettings::default(),
        }
    }
}

pub fn load_engine_settings(path: &Path) -> Result<EngineSettings, EngineSettingsError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(EngineSettingsError::Missing);
        }
        Err(err) => return Err(EngineSettingsError::Invalid(err.to_string())),
    };
    parse(&text)
}

pub fn save_engine_settings(path: &Path, settings: &EngineSettings) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let text = format_settings(settings)?;
    fs::write(path, text).map_err(|err| err.to_string())
}

fn parse(text: &str) -> Result<EngineSettings, EngineSettingsError> {
    let settings: EngineSettings =
        ron::from_str(text).map_err(|err| EngineSettingsError::Invalid(err.to_string()))?;
    if settings.version != VERSION {
        return Err(EngineSettingsError::Invalid(format!(
            "unsupported engine settings version {}",
            settings.version
        )));
    }
    Ok(settings)
}

fn format_settings(settings: &EngineSettings) -> Result<String, String> {
    ron::ser::to_string_pretty(settings, ron::ser::PrettyConfig::default())
        .map_err(|err| err.to_string())
}

pub(crate) fn show_window(
    ctx: &egui::Context,
    open: &mut bool,
    settings: &mut EngineSettings,
    msaa_supported: vk::SampleCountFlags,
) {
    egui::Window::new("Engine Settings")
        .open(open)
        .default_width(420.0)
        .default_height(520.0)
        .resizable(true)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("Render");
                ui.separator();
                render_section(ui, &mut settings.render, msaa_supported);
                ui.add_space(12.0);
                ui.heading("Physics");
                ui.separator();
                physics_section(ui, &mut settings.physics);
                ui.add_space(12.0);
                ui.heading("Game");
                ui.separator();
                game_section(ui, &mut settings.game);
                ui.add_space(12.0);
                ui.heading("Audio");
                ui.separator();
                audio_section(ui, &mut settings.audio);
            });
        });
}

fn render_section(
    ui: &mut egui::Ui,
    settings: &mut RenderSettings,
    msaa_supported: vk::SampleCountFlags,
) {
    ui.label("Present");
    ui.checkbox(&mut settings.vsync, "VSync");

    ui.add_space(8.0);
    ui.label("Texture streaming");
    ui.checkbox(&mut settings.texture_streaming, "Enabled");
    ui.add_enabled(
        settings.texture_streaming,
        egui::DragValue::new(&mut settings.texture_budget_mb)
            .speed(64.0)
            .range(0..=65536)
            .prefix("Budget MiB (0 = auto): "),
    );

    ui.add_space(8.0);
    ui.label("Anti-aliasing");
    let choices = msaa_choices(msaa_supported, settings.msaa);
    egui::ComboBox::from_id_salt("engine-msaa")
        .selected_text(settings.msaa.label())
        .show_ui(ui, |ui| {
            for mode in choices {
                ui.selectable_value(&mut settings.msaa, mode, mode.label());
            }
        });
    ui.checkbox(&mut settings.fxaa_enabled, "FXAA");

    ui.add_space(8.0);
    ui.label("Tone mapping");
    egui::ComboBox::from_id_salt("engine-tonemap")
        .selected_text(settings.tonemap.label())
        .show_ui(ui, |ui| {
            for mode in [TonemapMode::None, TonemapMode::Aces, TonemapMode::Reinhard] {
                ui.selectable_value(&mut settings.tonemap, mode, mode.label());
            }
        });
    ui.add(
        egui::DragValue::new(&mut settings.exposure)
            .speed(0.01)
            .range(0.0..=16.0)
            .prefix("Exposure: "),
    );
    ui.add(
        egui::DragValue::new(&mut settings.contrast)
            .speed(0.01)
            .range(0.0..=4.0)
            .prefix("Contrast: "),
    );
    ui.add(
        egui::DragValue::new(&mut settings.saturation)
            .speed(0.01)
            .range(0.0..=4.0)
            .prefix("Saturation: "),
    );
    ui.checkbox(&mut settings.gamma_correct, "Gamma correct (1/2.2)");

    ui.add_space(8.0);
    ui.label("Bloom");
    ui.checkbox(&mut settings.bloom_enabled, "Enabled");
    ui.add_enabled_ui(settings.bloom_enabled, |ui| {
        ui.add(
            egui::DragValue::new(&mut settings.bloom_intensity)
                .speed(0.001)
                .range(0.0..=2.0)
                .prefix("Intensity: "),
        );
        ui.add(
            egui::DragValue::new(&mut settings.bloom_threshold)
                .speed(0.01)
                .range(0.0..=10.0)
                .prefix("Threshold: "),
        );
        ui.add(
            egui::DragValue::new(&mut settings.bloom_knee)
                .speed(0.01)
                .range(0.0..=1.0)
                .prefix("Knee: "),
        );
        ui.add(
            egui::DragValue::new(&mut settings.bloom_radius)
                .speed(0.01)
                .range(0.0..=4.0)
                .prefix("Radius: "),
        );
    });

    ui.add_space(8.0);
    ui.label("Vignette");
    ui.checkbox(&mut settings.vignette_enabled, "Enabled");
    ui.add_enabled_ui(settings.vignette_enabled, |ui| {
        ui.add(
            egui::DragValue::new(&mut settings.vignette_intensity)
                .speed(0.01)
                .range(0.0..=1.0)
                .prefix("Intensity: "),
        );
        ui.add(
            egui::DragValue::new(&mut settings.vignette_radius)
                .speed(0.01)
                .range(0.0..=1.5)
                .prefix("Radius: "),
        );
        ui.add(
            egui::DragValue::new(&mut settings.vignette_smoothness)
                .speed(0.01)
                .range(0.01..=1.0)
                .prefix("Smoothness: "),
        );
    });

    ui.add_space(8.0);
    ui.label("Film grain");
    ui.checkbox(&mut settings.grain_enabled, "Enabled");
    ui.add_enabled_ui(settings.grain_enabled, |ui| {
        ui.add(
            egui::DragValue::new(&mut settings.grain_intensity)
                .speed(0.001)
                .range(0.0..=0.5)
                .prefix("Intensity: "),
        );
    });
}

fn physics_section(ui: &mut egui::Ui, settings: &mut physics::PhysicsSettings) {
    ui.checkbox(&mut settings.enabled, "Enabled");
    ui.add_enabled_ui(settings.enabled, |ui| {
        ui.horizontal(|ui| {
            ui.label("Gravity");
            for (axis, value) in ["X", "Y", "Z"].into_iter().zip(settings.gravity.iter_mut()) {
                ui.add(
                    egui::DragValue::new(value)
                        .speed(0.01)
                        .range(-100.0..=100.0)
                        .prefix(format!("{axis} ")),
                );
            }
        });
        ui.add(
            egui::DragValue::new(&mut settings.max_steps_per_frame)
                .range(1..=16)
                .prefix("Max steps per frame: "),
        );
        ui.add(
            egui::DragValue::new(&mut settings.worker_threads)
                .range(1..=64)
                .prefix("Worker threads: "),
        );
    });
}

fn game_section(ui: &mut egui::Ui, settings: &mut game::GameSettings) {
    ui.checkbox(&mut settings.scripts_enabled, "Scripts enabled");
    ui.add_enabled_ui(settings.scripts_enabled, |ui| {
        ui.add(
            egui::DragValue::new(&mut settings.max_step_ms)
                .speed(0.1)
                .range(0.1..=100.0)
                .prefix("Frame budget (ms): "),
        );
        ui.add(
            egui::DragValue::new(&mut settings.memory_limit_mb)
                .range(1..=1024)
                .prefix("Memory limit (MiB): "),
        );
        ui.add(
            egui::DragValue::new(&mut settings.ui_scale)
                .speed(0.05)
                .range(0.5..=4.0)
                .prefix("HUD scale: "),
        );
    });
}

fn audio_section(ui: &mut egui::Ui, settings: &mut audio::AudioSettings) {
    for (label, value) in [
        ("Master volume", &mut settings.master_volume),
        ("Music volume", &mut settings.music_volume),
        ("Sfx volume", &mut settings.sfx_volume),
        ("Ui volume", &mut settings.ui_volume),
    ] {
        ui.add(
            egui::DragValue::new(value)
                .speed(0.01)
                .range(0.0..=audio::MAX_VOLUME)
                .prefix(format!("{label}: ")),
        );
    }
    ui.add(
        egui::DragValue::new(&mut settings.max_voices)
            .range(1..=audio::MAX_VOICES)
            .prefix("Max voices: "),
    );
    ui.add(
        egui::DragValue::new(&mut settings.max_streams)
            .range(1..=audio::MAX_STREAMS)
            .prefix("Max streams: "),
    );
    ui.add(
        egui::DragValue::new(&mut settings.sample_rate)
            .speed(1000)
            .range(audio::MIN_SAMPLE_RATE..=audio::MAX_SAMPLE_RATE)
            .prefix("Preferred sample rate: "),
    );
}

fn msaa_choices(supported: vk::SampleCountFlags, current: MsaaSamples) -> Vec<MsaaSamples> {
    let mut choices = Vec::new();
    for mode in MsaaSamples::all() {
        if mode == MsaaSamples::Off || supported.contains(mode.as_vk()) || mode == current {
            choices.push(mode);
        }
    }
    choices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_rejects_other_version() {
        let dir =
            std::env::temp_dir().join(format!("engine-engine-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("engine.ron");

        assert!(matches!(
            load_engine_settings(&path),
            Err(EngineSettingsError::Missing)
        ));

        let settings = EngineSettings::fallback();
        save_engine_settings(&path, &settings).unwrap();
        let loaded = load_engine_settings(&path).unwrap();
        assert_eq!(
            format_settings(&loaded).unwrap(),
            format_settings(&settings).unwrap()
        );

        let text = format_settings(&settings).unwrap();
        let replaced = text.replacen("version: 1", "version: 9", 1);
        assert_ne!(text, replaced);
        fs::write(&path, replaced).unwrap();
        match load_engine_settings(&path) {
            Err(EngineSettingsError::Invalid(message)) => assert!(message.contains("version 9")),
            other => panic!("expected invalid settings, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
