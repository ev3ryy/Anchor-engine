//! Game-side reader for `engine.ron`. The editor owns editing and persisting it; game mode only
//! applies the render, physics and gameplay sections a project points at.

use std::path::Path;

use serde::Deserialize;

const VERSION: u32 = 1;

#[derive(Deserialize)]
struct EngineSettingsFile {
    version: u32,
    #[serde(default)]
    render: Option<render::RenderSettings>,
    #[serde(default)]
    physics: Option<physics::PhysicsSettings>,
    #[serde(default)]
    game: Option<game::GameSettings>,
}

pub struct EngineSettings {
    pub render: Option<render::RenderSettings>,
    pub physics: Option<physics::PhysicsSettings>,
    pub game: Option<game::GameSettings>,
}

pub fn load(path: &Path) -> Result<EngineSettings, String> {
    let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    let file: EngineSettingsFile = ron::from_str(&text).map_err(|err| err.to_string())?;
    if file.version != VERSION {
        return Err(format!("unsupported engine settings version {}", file.version));
    }
    Ok(EngineSettings {
        render: file.render,
        physics: file.physics,
        game: file.game,
    })
}
