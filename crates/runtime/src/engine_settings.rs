//! Game-side reader for `engine.ron`. The editor owns editing and persisting it; game mode only
//! applies the render, physics and gameplay sections a project points at.

use std::path::Path;

use serde::Deserialize;

const VERSION: u32 = 1;

#[derive(Deserialize)]
struct EngineSettingsFile {
    version: u32,
    #[cfg(feature = "render")]
    #[serde(default)]
    render: Option<render::RenderSettings>,
    #[serde(default)]
    physics: Option<physics::PhysicsSettings>,
    #[serde(default)]
    game: Option<game::GameSettings>,
}

pub struct EngineSettings {
    #[cfg(feature = "render")]
    pub render: Option<render::RenderSettings>,
    pub physics: Option<physics::PhysicsSettings>,
    pub game: Option<game::GameSettings>,
}

pub fn parse(text: &str) -> Result<EngineSettings, String> {
    let file: EngineSettingsFile = ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(text)
        .map_err(|err| err.to_string())?;
    if file.version != VERSION {
        return Err(format!("unsupported engine settings version {}", file.version));
    }
    Ok(EngineSettings {
        #[cfg(feature = "render")]
        render: file.render,
        physics: file.physics,
        game: file.game,
    })
}

pub fn load(path: &Path) -> Result<EngineSettings, String> {
    let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    parse(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_concrete_editor_format_and_elided_options() {
        let text = r#"(
            version: 1,
            render: (
                vsync: false,
                msaa: off,
                fxaa_enabled: false,
                exposure: 1.0,
                contrast: 1.0,
                saturation: 1.0,
                tonemap: aces,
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
            ),
            physics: (
                enabled: true,
                gravity: (0.0, -9.81, 0.0),
                max_steps_per_frame: 4,
                worker_threads: 1,
            ),
            game: (
                scripts_enabled: true,
                max_step_ms: 8.0,
                memory_limit_mb: 64,
                seed: 1,
            ),
        )"#;
        let parsed = parse(text).expect("editor engine settings");
        #[cfg(feature = "render")]
        assert!(parsed.render.is_some());
        assert!(parsed.physics.is_some());
        assert!(parsed.game.is_some());
        let elided = parse("(version: 1, render: None, physics: None, game: None)").unwrap();
        #[cfg(feature = "render")]
        assert!(elided.render.is_none());
    }
}
