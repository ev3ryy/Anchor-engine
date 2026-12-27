use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use runtime::edit::{EditCommand, EditError};
use runtime::{PlaybackState, Runtime, scene_io};
use scene::{Quat, Vec3};

fn temp_project(name: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "anchor-editor-{name}-{}-{unique}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("scenes/materials")).unwrap();
    fs::create_dir_all(root.join("scripts")).unwrap();
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(
        root.join("scenes/materials/white.mat.ron"),
        r#"(guid: "99999999-9999-4999-8999-999999999999", color: (1.0, 1.0, 1.0, 1.0))"#,
    )
    .unwrap();
    fs::write(
        root.join("project.ron"),
        r#"(version: 1, name: "editor-test", start_scene: "scenes/main.ron",
            scripts: "scripts", assets: "assets",
            rust: (package: "", bin: ""),
            game: Some((scripts_enabled: true, max_step_ms: 8.0, memory_limit_mb: 64, seed: 1)),
            editor: "editor.ron", engine: "engine.ron")"#,
    )
    .unwrap();
    fs::write(
        root.join("scenes/main.ron"),
        r#"(
            guid: "00000000-0000-4000-8000-000000000123",
            materials: {
                "99999999-9999-4999-8999-999999999999": "materials/white.mat.ron",
            },
            nodes: [
                (id: 0, name: Some("Ground"),
                 transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (10.0, 1.0, 10.0)),
                 mesh: Some((primitive: cube, material: "99999999-9999-4999-8999-999999999999")),
                 collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: world)),
                 rigid_body: Some((motion: static))),
                (id: 1, name: Some("Prop"),
                 transform: (translation: (0.0, 4.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
                 mesh: Some((primitive: cube, material: "99999999-9999-4999-8999-999999999999")),
                 collider: Some((shape: box(half_extent: (0.5, 0.5, 0.5)), layer: prop)),
                 rigid_body: Some((motion: dynamic))),
            ],
        )"#,
    )
    .unwrap();
    fs::write(
        root.join("scripts/game.luau"),
        "local Game = {}\nfunction Game.update(world, dt) end\nreturn Game\n",
    )
    .unwrap();
    root
}

#[test]
fn editor_edits_are_transactional_and_undoable() {
    let root = temp_project("edits");
    let mut runtime = Runtime::in_process(game::Empty, false).unwrap();
    runtime.init_project().unwrap();
    runtime.open_project_file(&root).unwrap();
    let model = runtime.scene_model();
    let revision = model.revision;
    let world = model.world;
    let prop = runtime.scene.find_named("Prop").unwrap();

    let outcome = runtime
        .apply_edit_commands(
            revision,
            &[
                EditCommand::Spawn {
                    parent: None,
                    name: Some("Spawned".to_string()),
                    translation: Vec3::new(1.0, 2.0, 3.0),
                    rotation: Quat::IDENTITY,
                    scale: Vec3::ONE,
                },
                EditCommand::SetTransform {
                    entity: prop,
                    translation: Vec3::new(5.0, 4.0, 0.0),
                    rotation: Quat::IDENTITY,
                    scale: Vec3::ONE,
                },
                EditCommand::SetName {
                    entity: prop,
                    name: "Moved".to_string(),
                },
            ],
        )
        .unwrap();
    assert!(outcome.changed);
    assert_eq!(outcome.created.len(), 1);
    assert_eq!(outcome.revision, revision + 1);
    assert_eq!(outcome.world, world);
    assert_eq!(runtime.scene.local(prop).unwrap().translation.x, 5.0);
    assert!(runtime.scene.find_named("Spawned").is_some());
    assert!(runtime.scene.find_named("Moved").is_some());

    let changes = runtime.scene_changes(revision);
    assert!(!changes.reset);
    assert_eq!(changes.revision, outcome.revision);
    assert_eq!(changes.removed.len(), 0);
    assert_eq!(changes.upserts.len(), 2);

    let stale = runtime.apply_edit_commands(
        revision,
        &[EditCommand::Despawn {
            entity: outcome.created[0],
        }],
    );
    assert!(matches!(stale, Err(EditError::RevisionMismatch { .. })));
    assert!(runtime.scene.find_named("Spawned").is_some());

    let undone = runtime
        .apply_edit_commands(
            outcome.revision,
            &[EditCommand::RestoreSnapshot {
                token: outcome.undo_token,
            }],
        )
        .unwrap();
    assert!(undone.changed);
    assert_eq!(runtime.scene.local(prop).unwrap().translation.x, 0.0);
    assert!(runtime.scene.find_named("Spawned").is_none());
    assert!(runtime.scene.find_named("Prop").is_some());

    let redone = runtime
        .apply_edit_commands(
            undone.revision,
            &[EditCommand::RestoreSnapshot {
                token: undone.undo_token,
            }],
        )
        .unwrap();
    assert!(redone.changed);
    assert_eq!(runtime.scene.local(prop).unwrap().translation.x, 5.0);

    // A command that fails mid-transaction rolls the earlier commands back.
    let revision = runtime.scene_model().revision;
    let failed = runtime.apply_edit_commands(
        revision,
        &[
            EditCommand::SetName {
                entity: prop,
                name: "ShouldRollBack".to_string(),
            },
            EditCommand::SetField {
                entity: prop,
                component: "name".to_string(),
                field: "missing".to_string(),
                value: scene::FieldValue::String("x".to_string()),
            },
        ],
    );
    assert!(matches!(failed, Err(EditError::UnknownField(_))));
    assert_eq!(runtime.scene_model().revision, revision);
    assert!(runtime.scene.find_named("Moved").is_some());
    assert!(runtime.scene.find_named("ShouldRollBack").is_none());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn play_stop_restores_edits_and_changes_world_identity() {
    let root = temp_project("playstop");
    let mut runtime = Runtime::in_process(game::Empty, false).unwrap();
    runtime.init_project().unwrap();
    runtime.open_project_file(&root).unwrap();
    let model = runtime.scene_model();
    let prop = runtime.scene.find_named("Prop").unwrap();
    let edited = runtime
        .apply_edit_commands(
            model.revision,
            &[EditCommand::SetTransform {
                entity: prop,
                translation: Vec3::new(2.0, 4.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            }],
        )
        .unwrap();
    let world_before = edited.world;

    runtime.set_playback(PlaybackState::Playing, game::Capture::default());
    runtime.scene.set_local_position(prop, Vec3::new(9.0, 9.0, 9.0)).unwrap();
    runtime.scene.spawn();
    runtime.scene.update();
    runtime.set_playback(PlaybackState::Stopped, game::Capture::default());

    let restored = runtime.scene_model();
    assert_eq!(restored.world, world_before + 1);
    assert_eq!(runtime.scene.local(prop).unwrap().translation.x, 2.0);
    assert_eq!(runtime.scene.live_entities().count(), 2);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn picking_tests_primitive_geometry_and_scene_files_roundtrip() {
    let root = temp_project("pick");
    let mut runtime = Runtime::in_process(game::Empty, false).unwrap();
    runtime.init_project().unwrap();
    runtime.open_project_file(&root).unwrap();
    let prop = runtime.scene.find_named("Prop").unwrap();

    let hit = runtime
        .pick_ray(Vec3::new(0.0, 4.0, 10.0), Vec3::new(0.0, 0.0, -1.0), 100.0)
        .expect("ray hits Prop");
    assert_eq!(hit.0, prop);
    assert!((hit.1 - 9.5).abs() < 1.0e-3, "distance {}", hit.1);
    assert!(runtime
        .pick_ray(Vec3::new(0.0, 20.0, 10.0), Vec3::new(0.0, 0.0, -1.0), 10.0)
        .is_none());

    let scene_path = root.join("scenes/main.ron");
    let materials: Vec<_> = runtime
        .material_paths
        .iter()
        .map(|(id, path)| (*id, path.clone()))
        .collect();
    let meshes: Vec<_> = runtime
        .mesh_paths
        .iter()
        .map(|(id, path)| (*id, path.clone()))
        .collect();
    scene_io::write(
        &runtime.scene,
        &runtime.scene_guid,
        &scene_path,
        &materials,
        &meshes,
        &runtime.skyboxes,
        runtime.game_camera,
        runtime.loaded_document.as_ref(),
    )
    .unwrap();
    let reloaded = scene_io::read(Path::new(&scene_path)).unwrap();
    assert!(reloaded.scene.find_named("Prop").is_some());

    // An imported mesh uses CPU geometry from the asset module when present.
    let mesh_id = scene::AssetId::parse("33333333-3333-4333-8333-333333333333").unwrap();
    let cpu = render::primitive::build(scene::Primitive::Cube);
    let vertices = cpu
        .vertices
        .into_iter()
        .map(|vertex| scene::MeshVertex {
            position: vertex.position,
            normal: vertex.normal,
            uv: vertex.uv,
        })
        .collect();
    let mesh = scene::MeshData::from_parts(vertices, cpu.indices).unwrap();
    let mesh_path = root.join("assets/cube.mesh");
    asset::write_mesh(&mesh_path, &mesh).unwrap();
    let entity = runtime.scene.spawn();
    runtime
        .scene
        .set_local_position(entity, Vec3::new(-3.0, 4.0, 0.0))
        .unwrap();
    runtime
        .scene
        .insert(
            entity,
            scene::MeshRenderer {
                model: scene::Model::Mesh(mesh_id),
                material: scene::DEFAULT_MATERIAL,
            },
        )
        .unwrap();
    runtime.mesh_paths.insert(mesh_id, mesh_path);
    runtime.scene.update();
    let hit = runtime
        .pick_ray(Vec3::new(-3.0, 4.0, 10.0), Vec3::new(0.0, 0.0, -1.0), 100.0)
        .expect("ray hits imported mesh");
    assert_eq!(hit.0, entity);

    // Saving after an edit and opening the written file keeps the edit and resets the world.
    let revision = runtime.scene_model().revision;
    let edited = runtime
        .apply_edit_commands(
            revision,
            &[EditCommand::SetTransform {
                entity: prop,
                translation: Vec3::new(0.0, 6.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            }],
        )
        .unwrap();
    let saved_path = root.join("scenes/saved.ron");
    scene_io::write(
        &runtime.scene,
        &runtime.scene_guid,
        &saved_path,
        &runtime
            .material_paths
            .iter()
            .map(|(id, path)| (*id, path.clone()))
            .collect::<Vec<_>>(),
        &runtime
            .mesh_paths
            .iter()
            .map(|(id, path)| (*id, path.clone()))
            .collect::<Vec<_>>(),
        &runtime.skyboxes,
        runtime.game_camera,
        runtime.loaded_document.as_ref(),
    )
    .unwrap();
    runtime.open_scene_at(saved_path).unwrap();
    let reopened = runtime.scene_model();
    assert_eq!(reopened.world, edited.world + 1);
    assert_eq!(runtime.scene.find_named("Prop").unwrap().index(), prop.index());
    assert_eq!(runtime.scene.local(prop).unwrap().translation.y, 6.0);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn imported_model_opens_in_the_runtime_and_picks_through_its_cpu_mesh() {
    let root = temp_project("import");
    let source = root.join("assets/tri.gltf");
    let mut bin = Vec::new();
    for value in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
        bin.extend_from_slice(&value.to_le_bytes());
    }
    for index in [0u16, 1, 2] {
        bin.extend_from_slice(&index.to_le_bytes());
    }
    fs::write(root.join("assets/tri.bin"), bin).unwrap();
    fs::write(
        &source,
        r#"{
  "asset": { "version": "2.0" },
  "scene": 0,
  "scenes": [{ "nodes": [0] }],
  "nodes": [{ "mesh": 0, "name": "Tri" }],
  "meshes": [{ "name": "Tri", "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
  "accessors": [
    { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] },
    { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" }
  ],
  "bufferViews": [
    { "buffer": 0, "byteOffset": 0, "byteLength": 36, "target": 34962 },
    { "buffer": 0, "byteOffset": 36, "byteLength": 6, "target": 34963 }
  ],
  "buffers": [{ "byteLength": 42, "uri": "tri.bin" }]
}"#,
    )
    .unwrap();
    let output = root.join("imported");
    let report = asset::tools::import_model(&source, &output).unwrap();
    assert!(report.scene.is_file());
    let mut runtime = Runtime::in_process(game::Empty, false).unwrap();
    runtime.init_project().unwrap();
    runtime.open_project_file(&root).unwrap();
    runtime.open_scene_at(report.scene.clone()).unwrap();
    let model = runtime.scene_model();
    assert!(model.entities.iter().any(|entity| {
        entity
            .component("mesh")
            .is_some()
            && entity
                .field("mesh", "mesh")
                .is_some_and(|value| matches!(value, scene::FieldValue::Option(Some(inner)) if matches!(inner.as_ref(), scene::FieldValue::AssetId(_))))
    }));
    let entity = runtime.scene.find_named("Tri").expect("imported node");
    let hit = runtime
        .pick_ray(Vec3::new(0.25, 0.25, 10.0), Vec3::new(0.0, 0.0, -1.0), 100.0)
        .expect("ray hits imported triangle");
    assert_eq!(hit.0, entity);
    let _ = fs::remove_dir_all(&root);
}
