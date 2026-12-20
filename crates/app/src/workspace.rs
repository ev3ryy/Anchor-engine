pub use runtime::workspace::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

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
