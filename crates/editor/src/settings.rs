use std::fs;
use std::io;
use std::path::Path;

use egui_dock::DockState;
use serde::{Deserialize, Serialize};

use crate::panels::{Tab, dock_state};

pub const VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EditorSettings {
    version: u32,
    layout: DockState<Tab>,
}

#[derive(Debug)]
pub enum SettingsError {
    Missing,
    Invalid(String),
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "editor settings are missing"),
            Self::Invalid(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for SettingsError {}

impl EditorSettings {
    pub fn fallback() -> Self {
        Self {
            version: VERSION,
            layout: dock_state(),
        }
    }

    pub(crate) fn from_layout(layout: DockState<Tab>) -> Self {
        Self {
            version: VERSION,
            layout,
        }
    }

    pub(crate) fn layout(self) -> DockState<Tab> {
        self.layout
    }
}

pub fn load_settings(path: &Path) -> Result<EditorSettings, SettingsError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(SettingsError::Missing),
        Err(err) => return Err(SettingsError::Invalid(err.to_string())),
    };
    parse(&text)
}

pub fn save_settings(path: &Path, settings: &EditorSettings) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let text = format_settings(settings)?;
    fs::write(path, text).map_err(|err| err.to_string())
}

fn parse(text: &str) -> Result<EditorSettings, SettingsError> {
    let settings: EditorSettings =
        ron::from_str(text).map_err(|err| SettingsError::Invalid(err.to_string()))?;
    if settings.version != VERSION {
        return Err(SettingsError::Invalid(format!(
            "unsupported editor settings version {}",
            settings.version
        )));
    }
    Ok(settings)
}

fn format_settings(settings: &EditorSettings) -> Result<String, String> {
    ron::ser::to_string_pretty(settings, ron::ser::PrettyConfig::default())
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_rejects_other_version() {
        let dir =
            std::env::temp_dir().join(format!("engine-editor-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("editor.ron");

        assert!(matches!(load_settings(&path), Err(SettingsError::Missing)));

        let settings = EditorSettings::fallback();
        save_settings(&path, &settings).unwrap();
        let loaded = load_settings(&path).unwrap();
        assert_eq!(
            format_settings(&loaded).unwrap(),
            format_settings(&settings).unwrap()
        );

        let text = format_settings(&settings).unwrap();
        let replaced = text.replacen("version: 1", "version: 9", 1);
        assert_ne!(text, replaced);
        fs::write(&path, replaced).unwrap();
        match load_settings(&path) {
            Err(SettingsError::Invalid(message)) => assert!(message.contains("version 9")),
            other => panic!("expected invalid settings, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
