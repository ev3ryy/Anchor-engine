use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
pub const DEFAULT_EDITOR: &str = "editor.ron";
pub const DEFAULT_ENGINE: &str = "engine.ron";
pub const DEFAULT_SCRIPTS: &str = "scripts";
pub const DEFAULT_ASSETS: &str = "assets";
pub const DEFAULT_SCENE: &str = "scenes/main.ron";

fn default_engine() -> String {
    DEFAULT_ENGINE.to_string()
}

fn default_scripts() -> String {
    DEFAULT_SCRIPTS.to_string()
}

fn default_assets() -> String {
    DEFAULT_ASSETS.to_string()
}

/// Where the project's Rust crate lives. Informational: the editor shows it and can rebuild it,
/// but the binary is started by Cargo, never by the engine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rust {
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub bin: String,
}

/// One game project. Everything the engine needs to open it is a path relative to this file.
///
/// Version 1 files written before projects existed (`.anchor` with `name`, `editor`, `engine`,
/// `start_scene`) still parse: every field added since is defaulted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub version: u32,
    pub editor: String,
    #[serde(default = "default_engine")]
    pub engine: String,
    /// Scene opened when the project is activated. Relative to the project file (or absolute).
    /// Empty means keep the current scene.
    #[serde(default)]
    pub start_scene: String,
    /// Folder `Script.module` and `require` resolve against. Relative to the project file.
    #[serde(default = "default_scripts")]
    pub scripts: String,
    /// Second root for asset paths stored in a scene, alongside the scene's own folder.
    #[serde(default = "default_assets")]
    pub assets: String,
    #[serde(default)]
    pub rust: Rust,
    /// Gameplay settings owned by the project. Overrides the `game` section of `engine.ron`.
    #[serde(default)]
    pub game: Option<game::GameSettings>,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub project_path: PathBuf,
    pub editor_path: PathBuf,
    pub engine_path: PathBuf,
    pub scripts: PathBuf,
    pub assets: PathBuf,
    pub persist_editor: bool,
    pub persist_engine: bool,
}

pub fn parse(text: &str) -> Result<Project, String> {
    let project: Project = ron::from_str(text).map_err(|err| err.to_string())?;
    if project.version != VERSION {
        return Err(format!("unsupported project version {}", project.version));
    }
    if project.editor.is_empty() {
        return Err("editor settings path is empty".to_string());
    }
    if project.engine.is_empty() {
        return Err("engine settings path is empty".to_string());
    }
    if project.scripts.is_empty() {
        return Err("script folder path is empty".to_string());
    }
    Ok(project)
}

pub fn format(project: &Project) -> Result<String, String> {
    ron::ser::to_string_pretty(project, ron::ser::PrettyConfig::default())
        .map_err(|err| err.to_string())
}

pub fn load(path: &Path) -> Result<Project, String> {
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    parse(&text)
}

pub fn save(path: &Path, project: &Project) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let text = format(project)?;
    fs::write(path, text).map_err(|err| err.to_string())
}

/// Resolves a path stored in the project file against the directory that contains it. An absolute
/// path is kept as written.
pub fn resolve_path(project_file: &Path, stored: &str) -> PathBuf {
    let path = PathBuf::from(stored);
    if path.is_absolute() {
        path
    } else {
        project_file
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(path)
    }
}

pub fn editor_path(project_file: &Path, editor: &str) -> PathBuf {
    resolve_path(project_file, editor)
}

pub fn engine_path(project_file: &Path, engine: &str) -> PathBuf {
    resolve_path(project_file, engine)
}

pub fn start_scene_path(project_file: &Path, start_scene: &str) -> PathBuf {
    resolve_path(project_file, start_scene)
}

/// The project file for `path`: a project file as given, or `project.ron` inside a folder.
///
/// `None` when `path` is a folder without a project file, so the caller can fall back to a bare
/// scene.
pub fn locate(path: &Path) -> Option<PathBuf> {
    if path.is_dir() {
        let candidate = path.join("project.ron");
        return candidate.is_file().then_some(candidate);
    }
    path.is_file().then(|| path.to_path_buf())
}

pub fn ensure_project(path: PathBuf) -> PathBuf {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ron") || ext.eq_ignore_ascii_case("anchor"))
    {
        path
    } else {
        path.with_extension("ron")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> Project {
        Project {
            name: "demo".to_string(),
            version: VERSION,
            editor: DEFAULT_EDITOR.to_string(),
            engine: DEFAULT_ENGINE.to_string(),
            start_scene: DEFAULT_SCENE.to_string(),
            scripts: DEFAULT_SCRIPTS.to_string(),
            assets: DEFAULT_ASSETS.to_string(),
            rust: Rust {
                package: "demo".to_string(),
                bin: "demo".to_string(),
            },
            game: None,
        }
    }

    #[test]
    fn roundtrip() {
        let project = project();
        let text = format(&project).unwrap();
        assert_eq!(parse(&text).unwrap(), project);
    }

    #[test]
    fn defaults_fill_a_minimal_file() {
        let text = "(name: \"demo\", version: 1, editor: \"editor.ron\")";
        let project = parse(text).unwrap();
        assert!(project.start_scene.is_empty());
        assert_eq!(project.engine, DEFAULT_ENGINE);
        assert_eq!(project.scripts, DEFAULT_SCRIPTS);
        assert_eq!(project.assets, DEFAULT_ASSETS);
        assert_eq!(project.rust, Rust::default());
        assert!(project.game.is_none());
    }

    #[test]
    fn rejects_other_version() {
        let text = "(name: \"demo\", version: 2, editor: \"editor.ron\")";
        assert!(parse(text).unwrap_err().contains("version 2"));
    }

    #[test]
    fn rejects_empty_script_folder() {
        let text = "(name: \"demo\", version: 1, editor: \"editor.ron\", scripts: \"\")";
        assert!(parse(text).unwrap_err().contains("script folder"));
    }

    #[test]
    fn game_section_overrides_defaults_per_field() {
        let text = "(name: \"demo\", version: 1, editor: \"editor.ron\", \
                    game: Some((seed: 7)))";
        let game = parse(text).unwrap().game.unwrap();
        assert_eq!(game.seed, 7);
        assert!(game.scripts_enabled);
        assert_eq!(game.memory_limit_mb, 64);
    }

    #[test]
    fn editor_path_is_relative_to_the_project_file() {
        let project = Path::new("C:/work/demo.ron");
        assert_eq!(
            editor_path(project, "editor.ron"),
            PathBuf::from("C:/work/editor.ron")
        );
        let absolute = std::env::temp_dir().join("editor.ron");
        let stored = absolute.to_str().expect("temp path is utf-8");
        assert_eq!(editor_path(project, stored), absolute);
    }

    #[test]
    fn engine_path_is_relative_to_the_project_file() {
        let project = Path::new("C:/work/demo.ron");
        assert_eq!(
            engine_path(project, "engine.ron"),
            PathBuf::from("C:/work/engine.ron")
        );
    }

    #[test]
    fn start_scene_path_is_relative_to_the_project_file() {
        let project = Path::new("C:/work/demo.ron");
        assert_eq!(
            start_scene_path(project, "scenes/main.ron"),
            PathBuf::from("C:/work/scenes/main.ron")
        );
    }

    #[test]
    fn locate_finds_project_ron_in_a_folder() {
        let root = std::env::temp_dir().join("anchor-locate-test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert_eq!(locate(&root), None);
        fs::write(root.join("project.ron"), "(name: \"demo\")").unwrap();
        assert_eq!(locate(&root), Some(root.join("project.ron")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_legacy_anchor_project_file_with_core_fields_loads() {
        let root = std::env::temp_dir().join(format!("anchor-legacy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("legacy.anchor");
        fs::write(&path, "(name: \"legacy\", version: 1, editor: \"editor.ron\")").unwrap();
        assert_eq!(locate(&path), Some(path.clone()));
        let project = load(&path).unwrap();
        assert_eq!(project.name, "legacy");
        assert_eq!(project.scripts, DEFAULT_SCRIPTS);
        assert_eq!(project.assets, DEFAULT_ASSETS);
        assert_eq!(project.engine, DEFAULT_ENGINE);
        let _ = fs::remove_dir_all(&root);
    }
}
