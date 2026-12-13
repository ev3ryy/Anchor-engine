use scene::{Collider, ColliderShape, MotionType, RigidBody, Scene, Vec3};

use crate::{Capture, Game, GameSettings};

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
    game.update(&mut scene, None, &input, Capture::default(), false, 1.0 / 64.0)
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
    game.update(&mut scene, Some(&physics), &input, Capture::default(), true, 1.0 / 64.0).unwrap();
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
    game.update(&mut scene, None, &input, Capture::default(), false, 1.0 / 64.0).unwrap();
    game.set_playing(false);
    assert!(game.commands().is_empty());
}

#[test]
fn stale_local_player_is_re_resolved_after_despawn() {
    let (mut scene, entity) = scene_with_character();
    let mut game = Game::new(&settings()).unwrap();
    let input = input::Input::default();
    game.set_playing(true);
    game.update(&mut scene, None, &input, Capture::default(), false, 1.0 / 64.0).unwrap();
    assert_eq!(game.local_player(), Some(entity));

    scene.despawn(entity).unwrap();
    game.update(&mut scene, None, &input, Capture::default(), false, 1.0 / 64.0).unwrap();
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
    game.update(&mut scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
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

fn play(folder: &std::path::Path, scene: &mut Scene, frames: usize) -> Game {
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    for _ in 0..frames {
        game.update(scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
            .unwrap();
    }
    game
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
    world:find("Door"):set_position(vector.create(0, self.t, 0))
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(&mut scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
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
    world:find("Door"):set_position(vector.create(x, self.t, 0))
end
return M
"#;
    let run = || {
        let (folder, mut scene, _) = temp_scene("replay", source);
        let mut game = Game::new(&settings()).unwrap();
        game.set_script_root(&folder.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        for _ in 0..120 {
            game.update(&mut scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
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
        world:spawn({ position = vector.create(5, 0, 0) })
    end
end
return M
"#,
    );
    let before = scene.len();
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(&mut scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
        .unwrap();
    assert_eq!(scene.len(), before + 1);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn print_lines_reach_the_console_once_per_frame() {
    let (folder, mut scene, _) = temp_scene(
        "console",
        r#"
local M = { frame = 0 }
function M.update(world, self, dt)
    self.frame += 1
    print("frame", self.frame)
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    let mut lines = Vec::new();
    for _ in 0..2 {
        game.update(&mut scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
            .unwrap();
        game.take_console(&mut lines);
    }
    assert_eq!(lines, ["frame\t1", "frame\t2"]);
    assert!(game.take_status().is_none(), "prints are not failures");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn failing_script_is_quarantined_and_reported_once() {
    let (folder, mut scene, _) = temp_scene("fail", "error('boom')");
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(&mut scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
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
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(&mut scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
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
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(&mut scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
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
    game.update(&mut scene, None, &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
        .unwrap();

    let name = scene
        .get::<scene::Name>(entity)
        .unwrap()
        .map(|name| name.as_str().to_string());
    assert_eq!(name.as_deref(), Some("After"));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn world_position_is_world_space_under_a_scaled_parent() {
    let (folder, mut scene, _) = temp_scene(
        "world-space",
        r#"
local M = {}
function M.update(world, self, dt)
    local parent = world:find("Parent")
    local child = world:children(parent)[1]
    world:find("Door"):set_position(vector.create(0, 10, 0))
end
return M
"#,
    );
    let parent = scene.spawn();
    scene.insert(parent, scene::Name::new("Parent")).unwrap();
    scene.set_local_scale(parent, Vec3::splat(2.0)).unwrap();
    let child = scene.spawn_child(parent).unwrap();
    scene.set_local_position(child, Vec3::new(1.0, 0.0, 0.0)).unwrap();
    scene.update();
    assert_eq!(scene.world(child).unwrap().w_axis.truncate(), Vec3::new(2.0, 0.0, 0.0));

    play(&folder, &mut scene, 1);

    let door = scene
        .iter::<scene::Name>()
        .find(|(_, name)| name.as_str() == "Door")
        .map(|(entity, _)| entity)
        .unwrap();
    assert_eq!(scene.world(door).unwrap().w_axis.truncate(), Vec3::new(0.0, 10.0, 0.0));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_token_from_start_can_be_written_in_update() {
    let (folder, mut scene, _) = temp_scene(
        "token-session",
        r#"
local M = { part = nil }
function M.start(world, self)
    self.part = world:spawn({ name = "Part" })
end
function M.update(world, self, dt)
    self.part:set_position(vector.create(0, self.n or 3, 0))
    self.n = (self.n or 3) - 1
end
return M
"#,
    );
    play(&folder, &mut scene, 2);

    let part = scene
        .iter::<scene::Name>()
        .find(|(_, name)| name.as_str() == "Part")
        .map(|(entity, _)| entity)
        .expect("the part spawned in start must exist");
    assert_eq!(scene.world(part).unwrap().w_axis.truncate(), Vec3::new(0.0, 2.0, 0.0));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn set_parent_and_set_position_in_one_drain_use_the_new_parent() {
    let (folder, mut scene, entity) = temp_scene(
        "reparent",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local parent = world:spawn({ name = "Holder", position = vector.create(0, 5, 0) })
    me:set_parent(parent)
    me:set_position(vector.create(1, 0, 0))
end
return M
"#,
    );
    play(&folder, &mut scene, 1);

    assert_eq!(
        scene.local(entity).unwrap().translation,
        Vec3::new(1.0, -5.0, 0.0),
        "the world position must resolve against the new parent"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn spawn_with_a_collider_and_rigid_body_gets_both_components() {
    let (folder, mut scene, _) = temp_scene(
        "spawn-prop",
        r#"
local M = { once = false }
function M.update(world, self, dt)
    if self.once then return end
    self.once = true
    world:spawn({
        name = "Crate",
        mesh = { primitive = "cube" },
        collider = { shape = "box", half_extent = vector.create(0.5, 1, 0.5) },
        rigid_body = { motion = "dynamic", mass = 12 },
    })
end
return M
"#,
    );
    play(&folder, &mut scene, 1);

    let crate_entity = scene
        .iter::<scene::Name>()
        .find(|(_, name)| name.as_str() == "Crate")
        .map(|(entity, _)| entity)
        .expect("the crate must exist");
    assert!(scene.has::<scene::MeshRenderer>(crate_entity).unwrap());
    assert!(scene.has::<Collider>(crate_entity).unwrap());
    let body = scene.get::<RigidBody>(crate_entity).unwrap().unwrap();
    assert_eq!(body.motion, MotionType::Dynamic);
    assert_eq!(body.mass, Some(12.0));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn despawn_of_a_spawn_from_the_same_drain_removes_it() {
    let (folder, mut scene, _) = temp_scene(
        "spawn-despawn",
        r#"
local M = { once = false }
function M.update(world, self, dt)
    if self.once then return end
    self.once = true
    local temp = world:spawn({ name = "Temp" })
    temp:despawn()
end
return M
"#,
    );
    let before = scene.len();
    play(&folder, &mut scene, 1);
    assert_eq!(scene.len(), before);
    assert!(
        scene
            .iter::<scene::Name>()
            .all(|(_, name)| name.as_str() != "Temp")
    );
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn scripts_raycast_into_the_physics_world() {
    let (folder, mut scene, entity) = temp_scene(
        "raycast",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local hit = world:raycast(vector.create(0, 5, 0), vector.create(0, -1, 0), 20)
    if hit == nil then
        error("the ray must hit the floor")
    end
    if world:name(hit.entity) ~= "Floor" then
        error("hit " .. tostring(world:name(hit.entity)))
    end
    me:set_position(vector.create(0, hit.distance, 0))
end
return M
"#,
    );
    let floor = scene.spawn();
    scene.insert(floor, scene::Name::new("Floor")).unwrap();
    scene
        .insert(
            floor,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(10.0, 0.5, 10.0),
                },
                layer: scene::CollisionLayer::World,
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
    scene.update();

    let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
    physics.sync(&scene);

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(&mut scene, Some(&physics), &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
        .unwrap();
    assert!(game.failed_scripts().is_empty(), "{:?}", game.failed_scripts());

    // The ray starts 5 m above the floor's top face at y = 0.
    let y = scene.local(entity).unwrap().translation.y;
    assert!((y - 5.0).abs() < 0.01, "raycast reported the wrong distance: {y}");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_script_impulse_reaches_the_physics_body() {
    let (folder, mut scene, _) = temp_scene(
        "impulse",
        r#"
local M = { once = false }
function M.update(world, self, dt)
    if self.once then return end
    self.once = true
    world:find("Crate"):apply_impulse(vector.create(0, 0, 6))
end
return M
"#,
    );
    let prop = scene.spawn();
    scene.insert(prop, scene::Name::new("Crate")).unwrap();
    scene.insert(prop, Collider::default()).unwrap();
    scene
        .insert(
            prop,
            RigidBody {
                mass: Some(1.0),
                gravity_factor: 0.0,
                allow_sleeping: false,
                ..RigidBody::default()
            },
        )
        .unwrap();
    scene.set_local_position(prop, Vec3::new(0.0, 10.0, 0.0)).unwrap();
    scene.update();

    let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
    physics.sync(&scene);

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(&mut scene, Some(&physics), &input::Input::default(), Capture::default(), false, 1.0 / 64.0)
        .unwrap();
    assert!(game.failed_scripts().is_empty(), "{:?}", game.failed_scripts());
    assert_eq!(game.body_commands().len(), 1, "the impulse must reach the game queue");

    physics.queue_body_commands(game.body_commands());
    physics.step(&[]).unwrap();
    let velocity = physics.linear_velocity(prop).expect("the prop is dynamic");
    assert!((velocity.z - 6.0).abs() < 0.01, "{velocity:?}");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn input_names_match_the_snapshot_layout() {
    let keys: Vec<_> = input::Key::ALL.into_iter().map(input::Key::name).collect();
    assert_eq!(keys, script::KEY_NAMES);
    let buttons: Vec<_> = input::MouseButton::ALL
        .into_iter()
        .map(input::MouseButton::name)
        .collect();
    assert_eq!(buttons, script::MOUSE_NAMES);
}

/// Records what `world` reported for input this frame into the entity's name, so a test can read
/// one string per frame.
const INPUT_PROBE: &str = r#"
local M = {}
function M.update(world, self, dt, me)
    local parts = {}
    if world:key_down("w") then parts[#parts + 1] = "w" end
    if world:key_pressed("space") then parts[#parts + 1] = "space" end
    if world:mouse_pressed("left") then parts[#parts + 1] = "left" end
    local dx, dy = world:mouse_delta()
    if dx ~= 0 or dy ~= 0 then parts[#parts + 1] = "move" end
    local _, wheel = world:scroll()
    if wheel ~= 0 then parts[#parts + 1] = "wheel" end
    me:set_name(table.concat(parts, ","))
end
return M
"#;

fn input_probe(name: &str) -> (std::path::PathBuf, Scene, scene::Entity) {
    temp_scene(name, INPUT_PROBE)
}

fn reported_input(scene: &Scene, entity: scene::Entity) -> String {
    scene
        .get::<scene::Name>(entity)
        .unwrap()
        .map(|name| name.as_str().to_string())
        .unwrap_or_default()
}

#[test]
fn sampled_input_reaches_a_script() {
    let (folder, mut scene, entity) = input_probe("input-sample");
    let mut device = input::Input::default();
    device.set_key(input::Key::W, true, false);
    device.set_key(input::Key::Space, true, false);
    device.set_mouse_button(input::MouseButton::Left, true);
    device.add_mouse_delta(4.0, -2.0);
    device.add_scroll(0.0, 1.0);

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(&mut scene, None, &device, Capture::default(), false, 1.0 / 64.0)
        .unwrap();

    assert_eq!(reported_input(&scene, entity), "w,space,left,move,wheel");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn captured_keyboard_is_hidden_from_scripts() {
    let (folder, mut scene, entity) = input_probe("input-keyboard-capture");
    let mut device = input::Input::default();
    device.set_key(input::Key::W, true, false);
    device.set_key(input::Key::Space, true, false);

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    let capture = Capture {
        keyboard: true,
        pointer: false,
    };
    game.update(&mut scene, None, &device, capture, false, 1.0 / 64.0)
        .unwrap();

    assert_eq!(reported_input(&scene, entity), "");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn captured_pointer_is_hidden_from_scripts() {
    let (folder, mut scene, entity) = input_probe("input-pointer-capture");
    let mut device = input::Input::default();
    device.set_mouse_button(input::MouseButton::Left, true);
    device.add_mouse_delta(4.0, -2.0);
    device.add_scroll(0.0, 1.0);

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    let capture = Capture {
        keyboard: false,
        pointer: true,
    };
    game.update(&mut scene, None, &device, capture, false, 1.0 / 64.0)
        .unwrap();

    assert_eq!(reported_input(&scene, entity), "");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn rust_log_and_lua_print_share_the_console() {
    let (folder, mut scene, _) = temp_scene(
        "log",
        r#"
local M = {}
function M.update(world, self, dt)
    print("from lua")
end
return M
"#,
    );
    let mut game = play(&folder, &mut scene, 1);
    game.log("from rust");
    let mut lines = Vec::new();
    game.take_console(&mut lines);
    assert_eq!(lines, vec!["from lua".to_string(), "from rust".to_string()]);
}

/// Two scripts moving two different entities in one frame must not leave the scene's world
/// matrices dirty between the two writes: in a debug build the second positional write used to
/// hit `debug_assert!(!transforms_dirty)` inside `Scene::world`.
#[test]
fn two_scripts_move_two_entities_in_one_frame() {
    let folder = std::env::temp_dir().join(format!(
        "engine-game-{}-two-movers",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    let scripts = folder.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(
        scripts.join("a.luau"),
        r#"
local M = {}
function M.update(world, self, dt)
    world:find("A"):set_position(vector.create(1, 2, 3))
end
return M
"#,
    )
    .unwrap();
    std::fs::write(
        scripts.join("b.luau"),
        r#"
local M = {}
function M.update(world, self, dt)
    world:find("B"):set_position(vector.create(4, 5, 6))
end
return M
"#,
    )
    .unwrap();

    let mut scene = Scene::new();
    let a = scene.spawn();
    scene.insert(a, scene::Name::new("A")).unwrap();
    scene
        .insert(
            a,
            scene::Script {
                module: "a.luau".to_string(),
            },
        )
        .unwrap();
    let b = scene.spawn();
    scene.insert(b, scene::Name::new("B")).unwrap();
    scene
        .insert(
            b,
            scene::Script {
                module: "b.luau".to_string(),
            },
        )
        .unwrap();
    scene.update();

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        false,
        1.0 / 64.0,
    )
    .unwrap();

    assert_eq!(
        scene.world(a).unwrap().w_axis.truncate(),
        Vec3::new(1.0, 2.0, 3.0)
    );
    assert_eq!(
        scene.world(b).unwrap().w_axis.truncate(),
        Vec3::new(4.0, 5.0, 6.0)
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// A handle returned by `world:spawn` is a token until the command applies. From the next frame
/// on, scripts must be able to read it and compare it with handles from `world:find`.
#[test]
fn a_spawn_handle_resolves_on_the_next_frame() {
    let (folder, mut scene, _) = temp_scene(
        "spawn-handle",
        r#"
local M = { part = nil, frame = 0 }
function M.start(world, self)
    self.part = world:spawn({ name = "Part" })
end
function M.update(world, self, dt)
    self.frame += 1
    if self.frame == 1 then
        return
    end
    local found = world:find("Part")
    if self.part ~= found then
        error("spawn handle is not equal to the found handle")
    end
    local p = world:position(self.part)
    if math.abs(p.x) > 0.001 then
        error("spawn handle has the wrong position")
    end
end
return M
"#,
    );
    let mut game = play(&folder, &mut scene, 2);
    let status = game.take_status();
    assert!(status.is_none(), "{status:?}");
    let _ = std::fs::remove_dir_all(&folder);
}

/// `Docs/scripting/index.md` fixes the frame order: instance scripts run before the global
/// module. Both write the same field; the global module's write must win.
#[test]
fn instance_scripts_run_before_the_global_module() {
    let folder = std::env::temp_dir().join(format!(
        "engine-game-{}-global-order",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    let scripts = folder.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(
        scripts.join("a.luau"),
        r#"
local M = {}
function M.update(world, self, dt)
    world:find("Target"):set_name("instance")
end
return M
"#,
    )
    .unwrap();
    std::fs::write(
        scripts.join("game.luau"),
        r#"
local G = {}
function G.update(world, dt)
    world:find("Target"):set_name("global")
end
return G
"#,
    )
    .unwrap();

    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, scene::Name::new("Target")).unwrap();
    scene
        .insert(
            entity,
            scene::Script {
                module: "a.luau".to_string(),
            },
        )
        .unwrap();
    scene.update();

    play(&folder, &mut scene, 1);

    let name = scene
        .get::<scene::Name>(entity)
        .unwrap()
        .map(|name| name.as_str().to_string());
    assert_eq!(name.as_deref(), Some("global"));
    let _ = std::fs::remove_dir_all(&folder);
}

/// A spawn whose parent token never resolved must not silently become a root: the status line has
/// to say so.
#[test]
fn spawn_with_an_unresolved_parent_is_reported() {
    let (folder, mut scene, _) = temp_scene(
        "bad-parent",
        r#"
local M = { once = false }
function M.update(world, self, dt)
    if self.once then return end
    self.once = true
    local ghost = world:spawn({ name = "Ghost" })
    ghost:despawn()
    world:spawn({ parent = ghost, name = "Orphan" })
end
return M
"#,
    );
    let mut game = play(&folder, &mut scene, 1);
    let status = game.take_status();
    assert!(
        status.as_deref().is_some_and(|text| text.contains("parent")),
        "{status:?}"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// A parent token that never resolved (spawned then despawned on an earlier frame) must be
/// reported, not silently dropped so the child becomes a root.
#[test]
fn spawn_with_a_forgotten_parent_token_is_reported() {
    let (folder, mut scene, _) = temp_scene(
        "forgotten-parent",
        r#"
local M = { gone = nil, frame = 0 }
function M.update(world, self, dt)
    self.frame += 1
    if self.frame == 1 then
        self.gone = world:spawn({ name = "Gone" })
        self.gone:despawn()
        return
    end
    if self.frame == 2 then
        world:spawn({ parent = self.gone, name = "Orphan" })
    end
end
return M
"#,
    );
    let mut game = play(&folder, &mut scene, 3);
    let status = game.take_status();
    assert!(
        status.as_deref().is_some_and(|text| text.contains("parent")),
        "{status:?}"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// `world.time` is simulated time: it advances by whole fixed ticks, not by the variable frame
/// `dt`, so a frame that runs no tick does not move a gameplay timer.
#[test]
fn world_time_follows_the_fixed_tick() {
    let (folder, mut scene, _) = temp_scene(
        "world-time",
        r#"
local M = {}
function M.update(world, self, dt)
    print("time", world.time)
end
return M
"#,
    );
    let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
    physics.sync(&scene);
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);

    // Two fixed ticks in one frame: the first script pass still sees t = 0, because scripts run
    // before the step.
    let step = 2.0 * physics::TICK_INTERVAL;
    game.update(&mut scene, Some(&physics), &input::Input::default(), Capture::default(), false, step)
        .unwrap();
    physics.advance(step, &[]).unwrap();
    game.update(&mut scene, Some(&physics), &input::Input::default(), Capture::default(), false, step)
        .unwrap();
    physics.advance(step, &[]).unwrap();
    game.update(&mut scene, Some(&physics), &input::Input::default(), Capture::default(), false, step)
        .unwrap();

    // A frame with a dt too small for a tick must not move the clock.
    game.update(&mut scene, Some(&physics), &input::Input::default(), Capture::default(), false, 0.001)
        .unwrap();

    let mut lines = Vec::new();
    game.take_console(&mut lines);
    let times: Vec<f32> = lines
        .iter()
        .filter_map(|line| line.strip_prefix("time\t"))
        .filter_map(|value| value.parse::<f32>().ok())
        .collect();
    assert_eq!(times.len(), 4, "{lines:?}");
    assert!(times[0].abs() < 1.0e-6, "{times:?}");
    assert!((times[1] - 2.0 * physics::TICK_INTERVAL).abs() < 1.0e-6, "{times:?}");
    assert!((times[2] - 4.0 * physics::TICK_INTERVAL).abs() < 1.0e-6, "{times:?}");
    assert!((times[3] - 4.0 * physics::TICK_INTERVAL).abs() < 1.0e-6, "{times:?}");
    let _ = std::fs::remove_dir_all(&folder);
}
