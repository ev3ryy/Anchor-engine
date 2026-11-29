use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
pub const DEFAULT_EDITOR: &str = "editor.ron";
pub const DEFAULT_ENGINE: &str = "engine.ron";

fn default_engine() -> String {
    DEFAULT_ENGINE.to_string()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    pub name: String,
    pub version: u32,
    pub editor: String,
    #[serde(default = "default_engine")]
    pub engine: String,
    /// Scene opened when the workspace is activated. Relative to the `.anchor` file
    /// (or absolute). Empty means keep the current scene.
    #[serde(default)]
    pub start_scene: String,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub anchor_path: PathBuf,
    pub editor_path: PathBuf,
    pub engine_path: PathBuf,
    pub persist_editor: bool,
    pub persist_engine: bool,
}

pub fn parse(text: &str) -> Result<Anchor, String> {
    let anchor: Anchor = ron::from_str(text).map_err(|err| err.to_string())?;
    if anchor.version != VERSION {
        return Err(format!("unsupported workspace version {}", anchor.version));
    }
    if anchor.editor.is_empty() {
        return Err("editor settings path is empty".to_string());
    }
    if anchor.engine.is_empty() {
        return Err("engine settings path is empty".to_string());
    }
    Ok(anchor)
}

pub fn format_anchor(anchor: &Anchor) -> Result<String, String> {
    ron::ser::to_string_pretty(anchor, ron::ser::PrettyConfig::default())
        .map_err(|err| err.to_string())
}

pub fn load(path: &Path) -> Result<Anchor, String> {
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    parse(&text)
}

pub fn save(path: &Path, anchor: &Anchor) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let text = format_anchor(anchor)?;
    fs::write(path, text).map_err(|err| err.to_string())
}

/// Resolves a path stored in the anchor against the directory that contains
/// `anchor_file`. An absolute path is kept as written.
pub fn resolve_path(anchor_file: &Path, stored: &str) -> PathBuf {
    let path = PathBuf::from(stored);
    if path.is_absolute() {
        path
    } else {
        anchor_file
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(path)
    }
}

/// Resolves `editor` against the directory that contains `anchor_file`.
pub fn editor_path(anchor_file: &Path, editor: &str) -> PathBuf {
    resolve_path(anchor_file, editor)
}

/// Resolves `engine` against the directory that contains `anchor_file`.
pub fn engine_path(anchor_file: &Path, engine: &str) -> PathBuf {
    resolve_path(anchor_file, engine)
}

/// Resolves `start_scene` against the directory that contains `anchor_file`.
pub fn start_scene_path(anchor_file: &Path, start_scene: &str) -> PathBuf {
    resolve_path(anchor_file, start_scene)
}

pub fn ensure_anchor(path: PathBuf) -> PathBuf {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("anchor"))
    {
        path
    } else {
        path.with_extension("anchor")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let anchor = Anchor {
            name: "demo".to_string(),
            version: VERSION,
            editor: DEFAULT_EDITOR.to_string(),
            engine: DEFAULT_ENGINE.to_string(),
            start_scene: "scenes/main.ron".to_string(),
        };
        let text = format_anchor(&anchor).unwrap();
        assert_eq!(parse(&text).unwrap(), anchor);
    }

    #[test]
    fn start_scene_defaults_when_missing() {
        let text = "(name: \"demo\", version: 1, editor: \"editor.ron\")";
        let anchor = parse(text).unwrap();
        assert!(anchor.start_scene.is_empty());
        assert_eq!(anchor.engine, DEFAULT_ENGINE);
    }

    #[test]
    fn rejects_other_version() {
        let text = "(name: \"demo\", version: 2, editor: \"editor.ron\")";
        assert!(parse(text).unwrap_err().contains("version 2"));
    }

    #[test]
    fn editor_path_is_relative_to_the_anchor_file() {
        let anchor = Path::new("C:/work/demo.anchor");
        assert_eq!(
            editor_path(anchor, "editor.ron"),
            PathBuf::from("C:/work/editor.ron")
        );
        let absolute = std::env::temp_dir().join("editor.ron");
        let stored = absolute.to_str().expect("temp path is utf-8");
        assert_eq!(editor_path(anchor, stored), absolute);
    }

    #[test]
    fn engine_path_is_relative_to_the_anchor_file() {
        let anchor = Path::new("C:/work/demo.anchor");
        assert_eq!(
            engine_path(anchor, "engine.ron"),
            PathBuf::from("C:/work/engine.ron")
        );
    }

    #[test]
    fn start_scene_path_is_relative_to_the_anchor_file() {
        let anchor = Path::new("C:/work/demo.anchor");
        assert_eq!(
            start_scene_path(anchor, "scenes/main.ron"),
            PathBuf::from("C:/work/scenes/main.ron")
        );
    }
}
