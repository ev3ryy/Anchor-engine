use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use runtime::{PlaybackState, Runtime, TICK_INTERVAL_NS};

fn temp_project(name: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "anchor-runtime-{name}-{}-{unique}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("scenes")).unwrap();
    fs::create_dir_all(root.join("scripts")).unwrap();
    fs::write(
        root.join("project.ron"),
        r#"(
            version: 1,
            name: "headless-test",
            start_scene: "scenes/main.ron",
            scripts: "scripts",
            assets: "assets",
            rust: (package: "", bin: ""),
            game: Some((scripts_enabled: true, max_step_ms: 8.0, memory_limit_mb: 64, seed: 1)),
            editor: "editor.ron",
            engine: "engine.ron",
        )"#,
    )
    .unwrap();
    fs::write(
        root.join("scenes/main.ron"),
        r#"(
            guid: "00000000-0000-4000-8000-000000000123",
            nodes: [
                (
                    id: 0,
                    name: Some("Ground"),
                    transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (10.0, 1.0, 10.0)),
                    collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)),
                    rigid_body: Some((motion: static)),
                ),
                (
                    id: 1,
                    name: Some("Prop"),
                    transform: (translation: (0.0, 4.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
                    collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
                    rigid_body: Some((motion: dynamic)),
                ),
                (
                    id: 2,
                    name: Some("Mover"),
                    transform: (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
                    script: Some((module: "mover.luau")),
                ),
            ],
        )"#,
    )
    .unwrap();
    fs::write(
        root.join("scripts/game.luau"),
        "local Game = {}\nfunction Game.update(world, dt) end\nreturn Game\n",
    )
    .unwrap();
    fs::write(
        root.join("scripts/mover.luau"),
        "local Mover = {}\nfunction Mover.start(world, self, me) self.ran = true end\nfunction Mover.update(world, self, dt, me) me:set_position(vector.create(0, 2, 0)) end\nreturn Mover\n",
    )
    .unwrap();
    root
}

#[test]
fn project_descriptor_runs_headless_with_scripts_and_fixed_ticks() {
    let root = temp_project("project");
    let mut runtime = Runtime::in_process(game::Empty, true).unwrap();
    runtime.init_project().unwrap();
    let activated = runtime.open_project_file(&root).unwrap();
    assert_eq!(activated.name, "headless-test");
    assert_eq!(runtime.scene.live_entities().count(), 3);

    runtime.set_playback(PlaybackState::Playing, game::Capture::default());
    let report = runtime.simulate_frame(TICK_INTERVAL_NS, game::Capture::default());
    runtime.end_input_frame();
    assert_eq!(report.ticks, 1);
    assert!(report.messages.is_empty(), "{:?}", report.messages);

    let mover = runtime.scene.find_named("Mover").expect("scripted entity");
    assert_eq!(runtime.scene.local(mover).unwrap().translation.y, 2.0);

    // At an exact tick boundary alpha is zero, so a frame shows the pose one tick behind; the
    // next tick's pose appears after the following frame.
    let second = runtime.simulate_frame(TICK_INTERVAL_NS, game::Capture::default());
    runtime.end_input_frame();
    assert_eq!(second.ticks, 1);
    assert!(second.messages.is_empty(), "{:?}", second.messages);
    let prop = runtime.scene.find_named("Prop").expect("dynamic body");
    assert!(runtime.scene.local(prop).unwrap().translation.y < 4.0);

    runtime.set_playback(PlaybackState::Stopped, game::Capture::default());
    let prop = runtime.scene.find_named("Prop").expect("restored body");
    assert_eq!(runtime.scene.local(prop).unwrap().translation.y, 4.0);
    let mover = runtime.scene.find_named("Mover").expect("restored mover");
    assert_eq!(runtime.scene.local(mover).unwrap().translation.y, 0.0);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn content_only_empty_runtime_rejects_a_rust_package_descriptor() {
    let root = temp_project("rust-package");
    let project = root.join("project.ron");
    let text = fs::read_to_string(&project).unwrap().replace(
        "rust: (package: \"\", bin: \"\"),",
        "rust: (package: \"headless-test\", bin: \"headless-test\"),",
    );
    fs::write(&project, text).unwrap();
    let mut runtime = Runtime::without_physics(game::Empty, false);
    let error = match runtime.open_project_file(&root) {
        Ok(_) => panic!("content-only runtime accepted a rust.package project"),
        Err(error) => error,
    };
    assert!(error.contains("project-linked runtime"), "{error}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn invalid_project_file_is_reported_without_panicking() {
    let root = temp_project("invalid");
    fs::write(root.join("project.ron"), "(version: 99)").unwrap();
    let mut runtime = Runtime::in_process(game::Empty, false).unwrap();
    assert!(runtime.open_project_file(&root).is_err());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scene_path_is_relative_to_the_project_descriptor() {
    let root = temp_project("relative");
    let descriptor = root.join("project.ron");
    assert_eq!(
        runtime::workspace::start_scene_path(Path::new(&descriptor), "scenes/main.ron"),
        root.join("scenes/main.ron")
    );
    let _ = fs::remove_dir_all(&root);
}
