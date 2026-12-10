use scene::{Collider, ColliderShape, MotionType, RigidBody, Scene, Vec3};

use crate::{Game, GameSettings};

fn settings() -> GameSettings {
    GameSettings::default()
}

fn scene_with_character() -> (Scene, scene::Entity) {
    let mut scene = Scene::new();
    let floor = scene.spawn();
    scene
        .insert(
            floor,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(20.0, 0.5, 20.0),
                },
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(floor, RigidBody::new(MotionType::Static))
        .unwrap();
    scene
        .set_local_position(floor, Vec3::new(0.0, -0.5, 0.0))
        .unwrap();
    let entity = scene.spawn();
    scene.insert(entity, scene::Character::default()).unwrap();
    scene
        .set_local_position(entity, Vec3::new(0.0, 0.1, 0.0))
        .unwrap();
    scene.update();
    (scene, entity)
}

#[test]
fn idle_input_is_an_empty_command() {
    let (mut scene, _) = scene_with_character();
    let input = input::Input::default();
    let mut game = Game::new(&settings()).unwrap();
    let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
    physics.sync(&scene);

    game.set_playing(true);
    game.update(&mut scene, &input, false, false, 1.0 / 64.0)
        .unwrap();
    game.write_commands(Some(&physics));

    let cmd = *game.commands().first().expect("one character slot");
    assert_eq!(cmd.view, [0.0, 0.0]);
    assert_eq!(cmd.move_axis, [0.0, 0.0]);
    assert_eq!(cmd.buttons, physics::Buttons::NONE);
}

#[test]
fn moving_the_mouse_and_pressing_w_samples_a_forward_command() {
    let (mut scene, _) = scene_with_character();
    let mut input = input::Input::default();
    input.add_mouse_delta(10.0, 0.0);
    input.set_key(input::Key::W, true, false);
    input.set_key(input::Key::Space, true, false);

    let mut game = Game::new(&settings()).unwrap();
    let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
    physics.sync(&scene);
    game.set_playing(true);
    game.update(&mut scene, &input, true, false, 1.0 / 64.0).unwrap();
    game.write_commands(Some(&physics));

    let cmd = *game.commands().first().expect("one character slot");
    assert!(cmd.view[0] > 0.0, "mouse right must turn right");
    assert_eq!(cmd.move_axis, [0.0, 1.0]);
    assert!(cmd.buttons.contains(physics::Buttons::JUMP));
}

#[test]
fn pausing_clears_the_sampled_command() {
    let (mut scene, _) = scene_with_character();
    let mut game = Game::new(&settings()).unwrap();
    let mut input = input::Input::default();
    input.set_key(input::Key::W, true, false);
    game.set_playing(true);
    game.update(&mut scene, &input, false, false, 1.0 / 64.0).unwrap();
    game.set_playing(false);
    assert!(game.commands().is_empty());
}

#[test]
fn stale_local_player_is_re_resolved_after_despawn() {
    let (mut scene, entity) = scene_with_character();
    let mut game = Game::new(&settings()).unwrap();
    let input = input::Input::default();
    game.set_playing(true);
    game.update(&mut scene, &input, false, false, 1.0 / 64.0).unwrap();
    assert_eq!(game.local_player(), Some(entity));

    scene.despawn(entity).unwrap();
    game.update(&mut scene, &input, false, false, 1.0 / 64.0).unwrap();
    assert_eq!(game.local_player(), None);
}

#[test]
fn commands_are_laid_out_per_character_slot() {
    let (mut scene, first) = scene_with_character();
    let second = scene.spawn();
    scene.insert(second, scene::Character::default()).unwrap();
    scene.update();

    let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.character_count(), 2);

    let mut game = Game::new(&settings()).unwrap();
    game.set_playing(true);
    game.update(&mut scene, &input::Input::default(), false, false, 1.0 / 64.0)
        .unwrap();
    game.write_commands(Some(&physics));

    assert_eq!(game.commands().len(), 2);
    let first_slot = physics.character_slot(first).unwrap() as usize;
    let other_slot = physics.character_slot(second).unwrap() as usize;
    assert_ne!(first_slot, other_slot);
}

fn temp_scene(name: &str, text: &str) -> (std::path::PathBuf, Scene, scene::Entity) {
    let folder = std::env::temp_dir().join(format!("engine-game-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let scripts = folder.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(scripts.join("door.luau"), text).unwrap();

    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, scene::Name::new("Door")).unwrap();
    scene
        .insert(
            entity,
            scene::Script {
                module: "door.luau".to_string(),
            },
        )
        .unwrap();
    scene.update();
    (folder, scene, entity)
}

fn state_hash(scene: &Scene) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut entities: Vec<_> = scene
        .iter::<scene::Script>()
        .map(|(entity, _)| entity)
        .collect();
    entities.sort_unstable_by_key(|entity| entity.index());
    for entity in entities {
        let Ok(local) = scene.local(entity) else {
            continue;
        };
        for value in [
            local.translation.x,
            local.translation.y,
            local.translation.z,
        ] {
            for byte in value.to_bits().to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100_0000_01b3);
            }
        }
    }
    hash ^ (scene.len() as u64)
}

#[test]
fn script_moves_its_entity_during_play() {
    let (folder, mut scene, entity) = temp_scene(
        "moves",
        r#"
local M = { t = 0 }
function M.update(world, self, dt)
    self.t += dt
    world:find("Door"):set_position(0, self.t, 0)
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_scene_root(&folder);
    game.set_playing(true);
    game.update(&mut scene, &input::Input::default(), false, false, 1.0 / 64.0)
        .unwrap();
    assert!(scene.local(entity).unwrap().translation.y > 0.0);

    game.stop(&mut scene);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn replaying_the_same_scene_gives_the_same_hash() {
    let source = r#"
local M = { t = 0 }
function M.update(world, self, dt)
    self.t += dt
    local x = math.sin(self.t) * 3
    world:find("Door"):set_position(x, self.t, 0)
end
return M
"#;
    let run = || {
        let (folder, mut scene, _) = temp_scene("replay", source);
        let mut game = Game::new(&settings()).unwrap();
        game.set_scene_root(&folder);
        game.set_playing(true);
        for _ in 0..120 {
            game.update(&mut scene, &input::Input::default(), false, false, 1.0 / 64.0)
                .unwrap();
        }
        let hash = state_hash(&scene);
        let _ = std::fs::remove_dir_all(&folder);
        hash
    };
    assert_eq!(run(), run());
}

#[test]
fn script_spawns_an_entity() {
    let (folder, mut scene, _) = temp_scene(
        "spawn",
        r#"
local M = { spawned = false }
function M.update(world, self, dt)
    if not self.spawned then
        self.spawned = true
        world:spawn(nil, 5, 0, 0)
    end
end
return M
"#,
    );
    let before = scene.len();
    let mut game = Game::new(&settings()).unwrap();
    game.set_scene_root(&folder);
    game.set_playing(true);
    game.update(&mut scene, &input::Input::default(), false, false, 1.0 / 64.0)
        .unwrap();
    assert_eq!(scene.len(), before + 1);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn failing_script_is_quarantined_and_reported_once() {
    let (folder, mut scene, _) = temp_scene("fail", "error('boom')");
    let mut game = Game::new(&settings()).unwrap();
    game.set_scene_root(&folder);
    game.set_playing(true);
    game.update(&mut scene, &input::Input::default(), false, false, 1.0 / 64.0)
        .unwrap();
    assert_eq!(game.failed_scripts().len(), 1);
    assert!(game.take_status().is_none(), "start failures are per-entity");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn disabled_scripts_never_start() {
    let (folder, mut scene, _) = temp_scene("off", "error('must not run')");
    let mut settings = settings();
    settings.scripts_enabled = false;
    let mut game = Game::new(&settings).unwrap();
    game.set_scene_root(&folder);
    game.set_playing(true);
    game.update(&mut scene, &input::Input::default(), false, false, 1.0 / 64.0)
        .unwrap();
    assert!(game.failed_scripts().is_empty());
    let _ = std::fs::remove_dir_all(&folder);
}

#[cfg(debug_assertions)]
#[test]
fn hot_reload_replaces_the_module_without_touching_the_scene() {
    let (folder, mut scene, entity) = temp_scene(
        "reload",
        r#"
local M = {}
function M.update(world, self, dt, me)
    me:set_name("Before")
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_scene_root(&folder);
    game.set_playing(true);
    game.update(&mut scene, &input::Input::default(), false, false, 1.0 / 64.0)
        .unwrap();

    std::fs::write(
        folder.join("scripts/door.luau"),
        r#"
local M = {}
function M.update(world, self, dt, me)
    me:set_name("After")
end
return M
"#,
    )
    .unwrap();
    game.reload_scripts(&scene);
    game.update(&mut scene, &input::Input::default(), false, false, 1.0 / 64.0)
        .unwrap();

    let name = scene
        .get::<scene::Name>(entity)
        .unwrap()
        .map(|name| name.as_str().to_string());
    assert_eq!(name.as_deref(), Some("After"));
    let _ = std::fs::remove_dir_all(&folder);
}
