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
        game.update(
            scene,
            None,
            &input::Input::default(),
            Capture::default(),
            1.0 / 64.0,
        )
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
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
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
            game.update(
                &mut scene,
                None,
                &input::Input::default(),
                Capture::default(),
                1.0 / 64.0,
            )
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
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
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
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            Capture::default(),
            1.0 / 64.0,
        )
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
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    assert_eq!(game.failed_scripts().len(), 1);
    assert!(
        game.take_status().is_none(),
        "start failures are per-entity"
    );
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
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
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
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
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
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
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
    scene
        .set_local_position(child, Vec3::new(1.0, 0.0, 0.0))
        .unwrap();
    scene.update();
    assert_eq!(
        scene.world(child).unwrap().w_axis.truncate(),
        Vec3::new(2.0, 0.0, 0.0)
    );

    play(&folder, &mut scene, 1);

    let door = scene
        .iter::<scene::Name>()
        .find(|(_, name)| name.as_str() == "Door")
        .map(|(entity, _)| entity)
        .unwrap();
    assert_eq!(
        scene.world(door).unwrap().w_axis.truncate(),
        Vec3::new(0.0, 10.0, 0.0)
    );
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
    assert_eq!(
        scene.world(part).unwrap().w_axis.truncate(),
        Vec3::new(0.0, 2.0, 0.0)
    );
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
    game.update(
        &mut scene,
        Some(&physics),
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    assert!(
        game.failed_scripts().is_empty(),
        "{:?}",
        game.failed_scripts()
    );

    // The ray starts 5 m above the floor's top face at y = 0.
    let y = scene.local(entity).unwrap().translation.y;
    assert!(
        (y - 5.0).abs() < 0.01,
        "raycast reported the wrong distance: {y}"
    );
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
    scene
        .set_local_position(prop, Vec3::new(0.0, 10.0, 0.0))
        .unwrap();
    scene.update();

    let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
    physics.sync(&scene);

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(
        &mut scene,
        Some(&physics),
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    assert!(
        game.failed_scripts().is_empty(),
        "{:?}",
        game.failed_scripts()
    );
    assert_eq!(
        game.body_commands().len(),
        1,
        "the impulse must reach the game queue"
    );

    physics.queue_body_commands(game.body_commands());
    physics.step().unwrap();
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
    if world:cursor_inside() then parts[#parts + 1] = "cursor" end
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
    device.set_cursor(120.0, 80.0);
    device.set_cursor_inside(true);

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(&mut scene, None, &device, Capture::default(), 1.0 / 64.0)
        .unwrap();

    assert_eq!(
        reported_input(&scene, entity),
        "w,space,left,move,wheel,cursor"
    );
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
    game.update(&mut scene, None, &device, capture, 1.0 / 64.0)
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
    device.set_cursor(120.0, 80.0);
    device.set_cursor_inside(true);

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    let capture = Capture {
        keyboard: false,
        pointer: true,
    };
    game.update(&mut scene, None, &device, capture, 1.0 / 64.0)
        .unwrap();

    assert_eq!(reported_input(&scene, entity), "");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn active_camera_reaches_a_script() {
    let (folder, mut scene, entity) = temp_scene(
        "active-camera",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local camera = world:active_camera()
    if camera == nil then
        me:set_name("none")
    elseif camera == me then
        me:set_name("camera")
    else
        me:set_name("wrong")
    end
end
return M
"#,
    );
    let device = input::Input::default();
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.set_active_camera(Some(entity));
    game.update(&mut scene, None, &device, Capture::default(), 1.0 / 64.0)
        .unwrap();
    assert_eq!(reported_input(&scene, entity), "camera");

    game.set_active_camera(None);
    game.update(&mut scene, None, &device, Capture::default(), 1.0 / 64.0)
        .unwrap();
    assert_eq!(reported_input(&scene, entity), "none");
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
    let game = play(&folder, &mut scene, 1);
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
    let folder =
        std::env::temp_dir().join(format!("engine-game-{}-two-movers", std::process::id()));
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
fn a_prefab_spawn_resolves_its_root_handle_on_the_next_frame() {
    let (folder, mut scene, _) = temp_scene(
        "prefab-spawn",
        r#"
local M = { crate = nil, frame = 0 }
function M.start(world, self)
    self.crate = world:spawn_prefab("props/crate.prefab.ron", {
        position = vector.create(3, 0, 0),
    })
end
function M.update(world, self, dt)
    self.frame += 1
    if self.frame == 1 then
        return
    end
    local found = world:find("Crate")
    if self.crate ~= found then
        error("prefab handle is not equal to the found root")
    end
    local p = world:position(self.crate)
    if math.abs(p.x - 3.0) > 0.001 then
        error("prefab root has the wrong position")
    end
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    let mut prefab = scene::Prefab::new();
    prefab.add(scene::PrefabNode::new().with(scene::Name::new("Crate")));
    let mut prefabs = std::collections::HashMap::new();
    prefabs.insert("props/crate.prefab.ron".to_string(), prefab);
    game.set_prefabs(prefabs);
    game.set_playing(true);
    for _ in 0..2 {
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
    }
    let status = game.take_status();
    assert!(status.is_none(), "{status:?}");
    let crate_entity = scene.find_named("Crate").expect("prefab root spawned");
    assert_eq!(
        scene.local(crate_entity).unwrap().translation,
        Vec3::new(3.0, 0.0, 0.0)
    );
    let _ = std::fs::remove_dir_all(&folder);
}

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
    let folder =
        std::env::temp_dir().join(format!("engine-game-{}-global-order", std::process::id()));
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
        status
            .as_deref()
            .is_some_and(|text| text.contains("parent")),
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
        status
            .as_deref()
            .is_some_and(|text| text.contains("parent")),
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
    game.update(
        &mut scene,
        Some(&physics),
        &input::Input::default(),
        Capture::default(),
        step,
    )
    .unwrap();
    physics.advance(step).unwrap();
    game.update(
        &mut scene,
        Some(&physics),
        &input::Input::default(),
        Capture::default(),
        step,
    )
    .unwrap();
    physics.advance(step).unwrap();
    game.update(
        &mut scene,
        Some(&physics),
        &input::Input::default(),
        Capture::default(),
        step,
    )
    .unwrap();

    // A frame with a dt too small for a tick must not move the clock.
    game.update(
        &mut scene,
        Some(&physics),
        &input::Input::default(),
        Capture::default(),
        0.001,
    )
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
    assert!(
        (times[1] - 2.0 * physics::TICK_INTERVAL).abs() < 1.0e-6,
        "{times:?}"
    );
    assert!(
        (times[2] - 4.0 * physics::TICK_INTERVAL).abs() < 1.0e-6,
        "{times:?}"
    );
    assert!(
        (times[3] - 4.0 * physics::TICK_INTERVAL).abs() < 1.0e-6,
        "{times:?}"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

/// Phase-2 systems: a frame schedule with deferred commands and a tick phase with data writes.
mod systems {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use scene::{Collider, ColliderShape, CommandBuffer, MotionType, RigidBody, Scene, Vec3};

    use crate::{Project, ProjectHook, Resources, Schedule, SystemContext, TickContext};

    #[derive(Clone, Debug, PartialEq, scene::Component)]
    #[component(name = "system_health")]
    struct Health {
        current: f32,
    }

    fn register() {
        scene::with_registry_mut(|registry| {
            registry.register::<Health>().unwrap();
        });
    }

    fn floor_scene() -> Scene {
        register();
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
        scene.update();
        scene
    }

    static UPDATES: AtomicUsize = AtomicUsize::new(0);
    static POST_UPDATES: AtomicUsize = AtomicUsize::new(0);

    fn first_update(ctx: &mut SystemContext<'_>) {
        UPDATES.fetch_add(1, Ordering::Relaxed);
        ctx.commands.spawn(
            scene::Spawn::new()
                .pose(Vec3::new(0.0, 2.0, 0.0), scene::Quat::IDENTITY)
                .with(Health { current: 5.0 }),
        );
    }

    fn after_commands(ctx: &mut SystemContext<'_>) {
        POST_UPDATES.fetch_add(1, Ordering::Relaxed);
        assert_eq!(
            ctx.scene.iter::<Health>().count(),
            1,
            "the buffer applied between the phases"
        );
    }

    #[test]
    fn a_frame_schedule_applies_commands_between_update_and_post_update() {
        UPDATES.store(0, Ordering::Relaxed);
        POST_UPDATES.store(0, Ordering::Relaxed);
        let mut scene = floor_scene();
        let mut resources = Resources::new();
        let mut commands = CommandBuffer::new();
        let schedule = Schedule::new()
            .add_update(first_update)
            .add_post_update(after_commands);
        schedule.run_frame(&mut scene, None, &mut resources, &mut commands, 0.0, 0, 0);
        assert_eq!(UPDATES.load(Ordering::Relaxed), 1);
        assert_eq!(POST_UPDATES.load(Ordering::Relaxed), 1);
        assert!(commands.is_empty(), "the buffer was applied and cleared");
        assert_eq!(scene.iter::<Health>().count(), 1);
    }

    /// Spawns a cube through the command buffer on the first tick and damages every `Health`
    /// every tick, using a resource for the damage carried over from the previous frame.
    fn start_of_tick(ctx: &mut TickContext<'_>) {
        let spawned = ctx.resources.get_or_insert_with(|| Spawned(false));
        if !spawned.0 {
            spawned.0 = true;
            ctx.commands.spawn(
                scene::Spawn::new()
                    .pose(Vec3::new(0.0, 4.0, 0.0), scene::Quat::IDENTITY)
                    .with(Collider::default())
                    .with(RigidBody::default())
                    .with(Health { current: 100.0 }),
            );
        }
        let damage = ctx.resources.get_or_insert_with(|| Damage(10.0)).0;
        for (_, mut health) in ctx.scene.iter_mut::<Health>() {
            health.current -= damage;
        }
    }

    struct Damage(f32);
    struct Spawned(bool);

    struct Suite {
        schedule: Schedule,
    }

    impl Project for Suite {
        fn register_components(&self, registry: &mut scene::Registry) {
            registry.register::<Health>().unwrap();
        }

        fn tick(&mut self, ctx: &mut TickContext<'_>) {
            self.schedule.run_tick(ctx);
        }
    }

    #[test]
    fn a_tick_system_writes_components_and_spawns_that_collide() {
        let mut scene = floor_scene();
        let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
        physics.sync(&scene);
        let mut resources = Resources::new();
        let mut particles = crate::ParticleRuntime::new();
        let mut animation = ::animation::Runtime::new();
        let mut animation_sync = crate::AnimationSync::new();
        let mut suite = Suite {
            schedule: Schedule::new().add_tick(start_of_tick),
        };
        let mut hook = ProjectHook {
            project: &mut suite,
            resources: &mut resources,
            particles: &mut particles,
            animation: &mut animation,
            animation_sync: &mut animation_sync,
        };
        for _ in 0..2 {
            physics
                .advance_with(physics::TICK_INTERVAL, Some(&mut scene), Some(&mut hook))
                .unwrap();
            physics.write_back(&mut scene);
            scene.update();
        }
        assert_eq!(
            physics.body_count(),
            2,
            "the cube spawned in the first tick is a body in that tick"
        );
        let health = scene
            .iter::<Health>()
            .next()
            .map(|(_, health)| health.current)
            .expect("the spawned entity has Health");
        // Spawned mid-tick, the entity first exists after the buffer applies, so it takes the
        // damage of the second tick only: 90, not 80.
        assert_eq!(health, 90.0, "one tick of ten damage after the spawn");
    }
}

/// A `fire` event is stamped with the tick it should apply on and applied by the tick system once
/// its tick is reached; the queue lives in a resource and is never cleared at a frame boundary.
#[derive(Clone, Copy, Debug)]
struct FireEvent {
    tick: u64,
    target: scene::Entity,
}

#[derive(Default)]
struct FireQueue {
    events: Vec<FireEvent>,
}

mod replay {
    use physics::Physics;
    use scene::{Collider, Scene};

    use crate::{Project, ProjectHook, Resources, Schedule, TickContext};

    use super::{FireEvent, FireQueue};

    #[derive(Clone, Debug, PartialEq, scene::Component)]
    #[component(name = "replay_health")]
    struct Health {
        current: f32,
    }

    /// A falling body plus one entity with `Health`, so the physics hash moves too.
    fn scene() -> (Scene, scene::Entity, scene::Entity) {
        scene::with_registry_mut(|registry| {
            registry.register::<Health>().unwrap();
        });
        let mut scene = Scene::new();
        let floor = scene.spawn();
        scene.insert(floor, Collider::default()).unwrap();
        scene
            .insert(floor, scene::RigidBody::new(scene::MotionType::Static))
            .unwrap();
        scene
            .set_local_position(floor, scene::Vec3::new(0.0, -0.5, 0.0))
            .unwrap();
        scene
            .set_local_scale(floor, scene::Vec3::new(20.0, 1.0, 20.0))
            .unwrap();
        let falling = scene.spawn();
        scene.insert(falling, Collider::default()).unwrap();
        scene.insert(falling, scene::RigidBody::default()).unwrap();
        scene
            .set_local_position(falling, scene::Vec3::new(0.0, 6.0, 0.0))
            .unwrap();
        let hero = scene.spawn();
        scene.insert(hero, Health { current: 100.0 }).unwrap();
        scene.update();
        (scene, falling, hero)
    }

    /// Applies queued `fire` events whose tick has been reached, removing each at once, then
    /// lets the `Health` value recover by one point per tick.
    fn tick_system(ctx: &mut TickContext<'_>) {
        let tick = ctx.tick.0;
        let mut hit = Vec::new();
        if let Some(queue) = ctx.resources.get_mut::<FireQueue>() {
            let mut index = 0;
            while index < queue.events.len() {
                if queue.events[index].tick <= tick {
                    hit.push(queue.events.remove(index));
                } else {
                    index += 1;
                }
            }
        }
        for event in hit {
            if let Some(mut health) = ctx.scene.get_mut::<Health>(event.target).ok().flatten() {
                health.current -= 10.0;
            }
        }
        for (_, mut health) in ctx.scene.iter_mut::<Health>() {
            health.current = (health.current + 0.25).min(100.0);
        }
        // The hash is taken here, inside the tick, so it does not depend on how many ticks a
        // frame runs. Physics state is hashed at frame boundaries by the driver below.
        let mut hash = tick ^ 0xcbf2_9ce4_8422_2325;
        for (_, health) in ctx.scene.iter::<Health>() {
            for byte in health.current.to_bits().to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100_0000_01b3);
            }
        }
        let queued = ctx
            .resources
            .get::<FireQueue>()
            .map_or(0, |queue| queue.events.len());
        hash ^= queued as u64;
        if let Some(log) = ctx.resources.get_mut::<TickLog>() {
            log.0.push(hash);
        }
    }

    #[derive(Default)]
    struct TickLog(Vec<u64>);

    struct Suite {
        schedule: Schedule,
    }

    impl Project for Suite {
        fn register_components(&self, registry: &mut scene::Registry) {
            registry.register::<Health>().unwrap();
        }

        fn tick(&mut self, ctx: &mut TickContext<'_>) {
            self.schedule.run_tick(ctx);
        }
    }

    /// Advances whole `per_frame` ticks each frame, with a zero-tick frame every third one, and
    /// returns the per-tick hash the tick system logged.
    fn run_stressed(per_frame: u32) -> Vec<u64> {
        let (mut scene, falling, hero) = scene();
        let mut physics = Physics::new(&physics::PhysicsSettings::default()).unwrap();
        physics.sync(&scene);
        let mut resources = Resources::new();
        resources.insert(FireQueue {
            events: vec![
                FireEvent {
                    tick: 0,
                    target: hero,
                },
                FireEvent {
                    tick: 3,
                    target: hero,
                },
                FireEvent {
                    tick: 7,
                    target: falling,
                },
                FireEvent {
                    tick: 8,
                    target: hero,
                },
            ],
        });
        resources.insert(TickLog::default());
        let mut particles = crate::ParticleRuntime::new();
        let mut animation = ::animation::Runtime::new();
        let mut animation_sync = crate::AnimationSync::new();
        let mut suite = Suite {
            schedule: Schedule::new().add_tick(tick_system),
        };
        let mut tick = 0u64;
        let mut frame = 0;
        while tick < 12 {
            let ticks = if frame % 3 == 0 { per_frame } else { 0 }.min((12 - tick) as u32);
            let dt = ticks as f32 * physics::TICK_INTERVAL;
            let mut hook = ProjectHook {
                project: &mut suite,
                resources: &mut resources,
                particles: &mut particles,
                animation: &mut animation,
                animation_sync: &mut animation_sync,
            };
            let before = physics.tick().0;
            physics
                .advance_with(dt, Some(&mut scene), Some(&mut hook))
                .unwrap();
            physics.write_back(&mut scene);
            scene.update();
            tick += physics.tick().0 - before;
            frame += 1;
        }
        resources
            .get::<TickLog>()
            .map(|log| log.0.clone())
            .unwrap_or_default()
    }

    #[test]
    fn a_ticked_fire_event_replays_identically_at_any_frame_batching() {
        // One tick per frame against four ticks per frame with zero-tick frames between them:
        // the per-tick hash the tick system logs must match at every tick.
        let many = run_stressed(1);
        let four = run_stressed(4);
        assert_eq!(
            many.len(),
            four.len(),
            "different number of simulated ticks"
        );
        assert_eq!(many, four, "ticked state depends on frame batching");
        assert_eq!(many, run_stressed(1), "the same batching is not stable");
    }

    #[test]
    fn an_event_future_to_the_processed_range_is_not_dropped() {
        // One tick, but the event is stamped at tick 5: it must survive and apply later.
        let (mut scene, _, hero) = scene();
        let mut physics = Physics::new(&physics::PhysicsSettings::default()).unwrap();
        physics.sync(&scene);
        let mut resources = Resources::new();
        resources.insert(FireQueue {
            events: vec![FireEvent {
                tick: 5,
                target: hero,
            }],
        });
        let mut particles = crate::ParticleRuntime::new();
        let mut animation = ::animation::Runtime::new();
        let mut animation_sync = crate::AnimationSync::new();
        let mut suite = Suite {
            schedule: Schedule::new().add_tick(tick_system),
        };
        {
            let mut hook = ProjectHook {
                project: &mut suite,
                resources: &mut resources,
                particles: &mut particles,
                animation: &mut animation,
                animation_sync: &mut animation_sync,
            };
            physics
                .advance_with(physics::TICK_INTERVAL, Some(&mut scene), Some(&mut hook))
                .unwrap();
        }
        assert_eq!(resources.get::<FireQueue>().unwrap().events.len(), 1);
        let mut hook = ProjectHook {
            project: &mut suite,
            resources: &mut resources,
            particles: &mut particles,
            animation: &mut animation,
            animation_sync: &mut animation_sync,
        };
        // Ticks 1..=5; the event applied on tick 5 and left the queue then.
        for _ in 0..5 {
            physics
                .advance_with(physics::TICK_INTERVAL, Some(&mut scene), Some(&mut hook))
                .unwrap();
        }
        drop(hook);
        assert!(resources.get::<FireQueue>().unwrap().events.is_empty());
    }
}

/// A consumer that takes the epoch at its start sees everything written after it, across frame
/// and tick boundaries; a write inside one epoch is invisible before the next boundary.
mod epochs {
    use scene::Scene;

    #[derive(Clone, Debug, PartialEq, scene::Component)]
    #[component(name = "epoch_health")]
    struct Health {
        current: f32,
    }

    #[test]
    fn a_write_after_the_boundary_is_visible_to_a_consumer_that_started_before_it() {
        scene::with_registry_mut(|registry| {
            registry.register::<Health>().unwrap();
        });
        let mut scene = Scene::new();
        let hero = scene.spawn();
        scene.insert(hero, Health { current: 10.0 }).unwrap();
        scene.update();

        // The frame-phase boundary `app` opens before `Project::update`.
        scene.begin_epoch();
        let consumer_start = scene.change_tick();

        // No write yet: nothing changed since the consumer started.
        assert!(!scene.changed_since::<Health>(hero, consumer_start).unwrap());

        // A tick opens its own epoch and writes: the consumer sees it.
        scene.begin_epoch();
        scene.get_mut::<Health>(hero).unwrap().unwrap().current -= 1.0;
        assert!(scene.changed_since::<Health>(hero, consumer_start).unwrap());

        // A consumer that starts after that write does not.
        scene.begin_epoch();
        assert!(
            !scene
                .changed_since::<Health>(hero, scene.change_tick())
                .unwrap()
        );
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, scene::Component)]
#[component(name = "game_test_stamina", default = true)]
struct Stamina {
    value: f32,
}

/// A script writes a project component by name; the game applies it into the scene, and a
/// character on the `Character` layer is hit by `world:raycast` without a layer filter.
#[test]
fn scripts_write_project_components_and_raycast_through_characters() {
    let folder = std::env::temp_dir()
        .join(format!("engine-game-{}", std::process::id()))
        .join("component");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(folder.join("scripts")).unwrap();
    std::fs::write(
        folder.join("scripts/player.luau"),
        r#"
local M = { once = false }
function M.update(world, self, dt, me)
    if self.once then return end
    self.once = true
    me:set_component("game_test_stamina", { value = 3.5 })
    local hit = world:raycast(vector.create(5, 0.9, 0), vector.create(-1, 0, 0), 10)
    if hit == nil or hit.entity ~= me then
        error("the character capsule must be hit")
    end
end
return M
"#,
    )
    .unwrap();

    let mut scene = Scene::new();
    let player = scene.spawn();
    scene
        .insert(
            player,
            scene::Script {
                module: "player.luau".to_string(),
            },
        )
        .unwrap();
    scene.insert(player, scene::Character::default()).unwrap();
    scene.set_local_position(player, Vec3::ZERO).unwrap();
    scene.update();
    scene::with_registry_mut(|registry| {
        registry.register::<Stamina>().unwrap();
    });

    let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
    physics.sync(&scene);
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(
        &mut scene,
        Some(&physics),
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    assert!(
        game.failed_scripts().is_empty(),
        "{:?}",
        game.failed_scripts()
    );
    assert_eq!(
        scene.get::<Stamina>(player).unwrap(),
        Some(&Stamina { value: 3.5 })
    );
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn script_audio_commands_stay_out_of_the_scene_and_reach_the_frame_queue() {
    let (folder, mut scene, entity) = temp_scene(
        "audio-queue",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local sound = audio.play("11111111-1111-4111-8111-111111111111")
    sound:set_volume(0.5)
    me:play_audio()
    audio.set_bus_volume("sfx", 0.25)
end
return M
"#,
    );
    let before = scene.local(entity).unwrap();
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    let commands = game.take_audio_commands();
    assert_eq!(
        commands.len(),
        4,
        "expected play, set_volume, play_audio and set_bus_volume: {commands:?}"
    );
    assert!(matches!(&commands[0], script::AudioCommand::Play { .. }));
    assert!(
        matches!(&commands[1], script::AudioCommand::SetVolume { volume, .. } if *volume == 0.5)
    );
    assert!(matches!(
        &commands[2],
        script::AudioCommand::EntityPlay {
            target: script::Target::Entity(target)
        } if *target == entity
    ));
    assert!(matches!(
        &commands[3],
        script::AudioCommand::SetBusVolume { bus: scene::AudioBus::Sfx, volume }
            if *volume == 0.25
    ));
    assert!(game.take_audio_commands().is_empty());
    assert_eq!(scene.local(entity).unwrap(), before);
    assert_eq!(game.tick(), 1);
    assert!(game.failed_scripts().is_empty());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_finished_sound_handle_becomes_stale_for_lua() {
    let (folder, mut scene, _) = temp_scene(
        "audio-finished",
        r#"
local M = { sound = nil }
function M.start(world, self)
    self.sound = audio.play("11111111-1111-4111-8111-111111111111")
end
function M.update(world, self, dt)
    if world.tick > 0 then
        self.sound:set_volume(0.5)
    end
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    let commands = game.take_audio_commands();
    let sound = match commands[0] {
        script::AudioCommand::Play { sound, .. } => sound,
        ref other => panic!("expected play, got {other:?}"),
    };
    game.audio_finished(sound);
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    let status = game.take_status().expect("stale handle must report");
    assert!(status.contains("stale sound handle"), "{status}");
    assert!(game.failed_scripts().len() == 1);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn audio_stop_all_invalidates_stored_handles_and_emits_stop_all() {
    let (folder, mut scene, _) = temp_scene(
        "audio-stop-all",
        r#"
local M = { sound = nil }
function M.start(world, self)
    self.sound = audio.play("11111111-1111-4111-8111-111111111111")
end
function M.update(world, self, dt)
    if world.tick > 0 then
        audio.stop_all()
        self.sound:set_pitch(1.5)
    end
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    let first = game.take_audio_commands();
    assert!(matches!(
        first.as_slice(),
        [script::AudioCommand::Play { .. }]
    ));
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    let second = game.take_audio_commands();
    assert!(
        matches!(second.as_slice(), [script::AudioCommand::StopAll]),
        "{second:?}"
    );
    let status = game.take_status().expect("stale handle after stop_all");
    assert!(status.contains("stale sound handle"), "{status}");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn audio_command_overflow_is_reported_in_the_status_line() {
    let (folder, mut scene, _) = temp_scene(
        "audio-overflow",
        r#"
local M = {}
function M.update(world, self, dt)
    for i = 1, 100 do
        audio.set_bus_volume("sfx", 0.5)
    end
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    assert_eq!(game.take_audio_commands().len(), 64);
    let status = game.take_status().expect("overflow warning");
    assert!(status.contains("audio command queue limit"), "{status}");
    let _ = std::fs::remove_dir_all(&folder);
}

fn audio_determinism_hash(with_audio: bool) -> (u64, usize) {
    let folder = std::env::temp_dir().join(format!(
        "engine-game-{}-audio-determinism-{with_audio}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    let scripts = folder.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let audio_lines = if with_audio {
        r#"
    audio.play("11111111-1111-4111-8111-111111111111", { loop = true })
    me:play_audio()
"#
    } else {
        ""
    };
    let text = format!(
        r#"
local M = {{ t = 0 }}
function M.update(world, self, dt, me)
    self.t += dt
    me:set_position(vector.create(math.sin(self.t) * 2, self.t, 0))
{audio_lines}
end
return M
"#
    );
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
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    let mut commands = 0;
    for _ in 0..60 {
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        commands += game.take_audio_commands().len();
    }
    let hash = state_hash(&scene);
    let _ = std::fs::remove_dir_all(&folder);
    (hash, commands)
}

#[test]
fn audio_commands_do_not_change_the_simulation_hash() {
    let (without, no_commands) = audio_determinism_hash(false);
    let (with, commands) = audio_determinism_hash(true);
    assert_eq!(no_commands, 0);
    assert_eq!(commands, 120);
    assert_eq!(without, with);
}

#[test]
fn audio_commands_from_start_callbacks_reach_the_frame_queue() {
    let (folder, mut scene, _) = temp_scene(
        "audio-start",
        r#"
local M = {}
function M.start(world, self)
    audio.play("11111111-1111-4111-8111-111111111111")
end
function M.update(world, self, dt)
    audio.set_bus_volume("sfx", 0.5)
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.start(&mut scene, None).unwrap();
    let start = game.take_audio_commands();
    assert!(matches!(
        start.as_slice(),
        [script::AudioCommand::Play { .. }]
    ));
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    let update = game.take_audio_commands();
    assert!(matches!(
        update.as_slice(),
        [script::AudioCommand::SetBusVolume { .. }]
    ));

    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    game.start(&mut scene, None).unwrap();
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    let combined = game.take_audio_commands();
    assert_eq!(combined.len(), 2, "{combined:?}");
    assert!(matches!(&combined[0], script::AudioCommand::Play { .. }));
    assert!(matches!(
        &combined[1],
        script::AudioCommand::SetBusVolume { .. }
    ));
    let _ = std::fs::remove_dir_all(&folder);
}

mod particle_replay {
    use std::sync::Arc;

    use particles::{CpuInstanceDesc, ParticleCommand, cook_text};
    use scene::{Collider, ColliderShape, Quat, Scene, Vec3};

    use crate::{ParticleRuntime, Project, ProjectHook, Resources, TickContext};

    const RON: &str = r#"(
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111",
        simulation: cpu,
        deterministic: true,
        budget: (priority: 0),
        blend: alpha,
        render: billboard,
        lighting: unlit,
        texture: "textures/smoke.png",
        atlas: (columns: 1, rows: 1, count: 1),
        soft_distance: 0.0,
        collision_layers: [world],
        emitters: [(
            name: "smoke",
            max_particles: 64,
            spawn: (rate: 35.0, bursts: [(time: 0.0, count: 6)], duration: 2.0, loop: true, delay: 0.0),
            shape: (kind: sphere, radius: 0.2, surface: false),
            velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 30.0, speed: [0.5, 1.5]),
            lifetime: (0.2, 0.5),
            size: [(0.0, 0.2), (1.0, 0.1)],
            color: [(0.0, [1.0, 1.0, 1.0, 1.0]), (1.0, [0.2, 0.2, 0.2, 0.0])],
            rotation: (0.0, 1.0),
            frame: random,
            modules: [gravity(scale: 0.5), drag(linear: 0.2), collision(mode: bounce, restitution: 0.2, friction: 0.1, max_contacts: 2)],
            events: [collision, death]
        )]
    )"#;

    struct ParticleProject {
        per_tick_events: Vec<u32>,
    }

    impl Project for ParticleProject {
        fn tick(&mut self, ctx: &mut TickContext<'_>) {
            self.per_tick_events
                .push(ctx.particles.events().len() as u32);
            if ctx.tick.0 == 2 {
                let _ = ctx.particle_commands.push(ParticleCommand::Burst {
                    instance: 1,
                    emitter: 0,
                    count: 5,
                });
                let _ = ctx.particle_commands.push(ParticleCommand::SetParams {
                    instance: 1,
                    params: particles::InstanceParams {
                        playing: true,
                        tint: [0.8, 0.6, 0.4, 1.0],
                        rate_scale: 1.5,
                        time_scale: 1.0,
                        size_scale: 1.2,
                    },
                });
            }
        }
    }

    fn run(per_frame: u32, seed: u32) -> (u64, Vec<u32>, Vec<u32>) {
        let mut scene = Scene::new();
        let floor = scene.spawn();
        scene
            .insert(
                floor,
                Collider {
                    shape: ColliderShape::Plane {
                        normal: Vec3::Y,
                        constant: 0.0,
                    },
                    rotation: Quat::IDENTITY,
                    ..Collider::default()
                },
            )
            .unwrap();
        scene.update();
        let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
        physics.sync(&scene);
        let mut resources = Resources::new();
        let mut particles = ParticleRuntime::new();
        let mut animation = ::animation::Runtime::new();
        let mut animation_sync = crate::AnimationSync::new();
        let mut desc = CpuInstanceDesc::new(Arc::new(cook_text(RON).unwrap()));
        desc.seed = seed;
        desc.component_seed = seed;
        desc.stable_order = 1;
        let instance = particles.activate(desc).unwrap();
        assert_eq!(instance, 1);
        let mut project = ParticleProject {
            per_tick_events: Vec::new(),
        };
        let mut tick = 0u64;
        let mut frame = 0u32;
        while tick < 10 {
            let ticks = if per_frame == 1 || frame % 3 == 0 {
                per_frame.min((10 - tick) as u32)
            } else {
                0
            };
            let dt = ticks as f32 * physics::TICK_INTERVAL;
            let mut hook = ProjectHook {
                project: &mut project,
                resources: &mut resources,
                particles: &mut particles,
                animation: &mut animation,
                animation_sync: &mut animation_sync,
            };
            let before = physics.tick().0;
            physics
                .advance_with(dt, Some(&mut scene), Some(&mut hook))
                .unwrap();
            physics.write_back(&mut scene);
            scene.update();
            tick += physics.tick().0 - before;
            frame += 1;
        }
        (
            particles.state_hash(),
            project.per_tick_events,
            particles
                .commands
                .pending()
                .map(|queued| queued.tick as u32)
                .collect(),
        )
    }

    #[test]
    fn particle_simulation_replays_identically_at_any_frame_batching() {
        let one = run(1, 7);
        let four = run(4, 7);
        assert_eq!(one.0, four.0, "hash depends on frame batching");
        assert_eq!(one.1, four.1, "events differ across frame batching");
        assert_eq!(one.0, run(1, 7).0, "same batching is not stable");

        let other_seed = run(1, 8);
        assert_ne!(one.0, other_seed.0, "a different seed must change the hash");
        assert!(!one.1.is_empty());
    }
}

mod script_particles {
    use super::*;
    use crate::Capture;

    fn particle_scene(name: &str, text: &str) -> (std::path::PathBuf, Scene, scene::Entity) {
        let folder = std::env::temp_dir().join(format!("engine-game-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let scripts = folder.join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(scripts.join("effects.luau"), text).unwrap();
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene.insert(entity, scene::Name::new("Root")).unwrap();
        scene
            .insert(
                entity,
                scene::Script {
                    module: "effects.luau".to_string(),
                },
            )
            .unwrap();
        scene.update();
        (folder, scene, entity)
    }

    #[test]
    fn script_particle_commands_reach_the_frame_queue() {
        let (folder, mut scene, _) = particle_scene(
            "particles-queue",
            r#"
local M = {}
function M.update(world, self, dt, me)
    local effect = particles.play("11111111-1111-4111-8111-111111111111", { parent = me, seed = 3 })
    effect:set_tint(vector.create(1, 0.5, 0.25), 0.5)
    effect:set_rate_scale(2)
    effect:set_time_scale(0.5)
    particles.stop_all()
end
return M
"#,
        );
        let mut game = Game::new(&settings()).unwrap();
        game.set_script_root(&folder.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let commands = game.take_particle_commands();
        assert_eq!(commands.len(), 5, "{commands:?}");
        assert!(matches!(&commands[0], script::ParticleCommand::Play { .. }));
        assert!(matches!(&commands[1], script::ParticleCommand::SetTint { .. }));
        assert!(matches!(&commands[2], script::ParticleCommand::SetRateScale { .. }));
        assert!(matches!(&commands[3], script::ParticleCommand::SetTimeScale { .. }));
        assert!(matches!(&commands[4], script::ParticleCommand::StopAll));
        assert!(game.take_particle_commands().is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn script_particle_handle_becomes_stale_after_finish() {
        let (folder, mut scene, _) = particle_scene(
            "particles-finished",
            r#"
local M = { effect = nil }
function M.start(world, self, dt)
    self.effect = particles.play("11111111-1111-4111-8111-111111111111")
end
function M.update(world, self, dt)
    self.effect:set_rate_scale(2)
end
return M
"#,
        );
        let mut game = Game::new(&settings()).unwrap();
        game.set_script_root(&folder.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        game.start(&mut scene, None).unwrap();
        let commands = game.take_particle_commands();
        let effect = match commands.as_slice() {
            [script::ParticleCommand::Play { effect, .. }] => *effect,
            other => panic!("expected one play, got {other:?}"),
        };
        game.particle_finished(effect);
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let status = game.take_status().expect("stale handle reported");
        assert!(status.contains("stale particle effect handle"), "{status}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn deterministic_particle_effect_rejected_through_game_catalog() {
        const RON: &str = r#"(
            version: 1,
            guid: "11111111-1111-4111-8111-111111111111",
            simulation: cpu,
            deterministic: true,
            budget: (priority: 0),
            blend: alpha,
            render: billboard,
            lighting: unlit,
            texture: "textures/smoke.png",
            atlas: (columns: 1, rows: 1, count: 1),
            soft_distance: 0.0,
            collision_layers: [],
            emitters: [(
                name: "smoke",
                max_particles: 16,
                spawn: (rate: 0.0, bursts: [], duration: 1.0, loop: false, delay: 0.0),
                shape: (kind: point),
                velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 0.0, speed: [1.0, 1.0]),
                lifetime: (1.0, 1.0),
                size: [(0.0, 0.5)],
                color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
                rotation: (0.0, 0.0),
                frame: random,
                modules: [],
                events: []
            )]
        )"#;
        let (folder, mut scene, _) = particle_scene(
            "particles-deterministic",
            r#"
local M = {}
function M.update(world, self, dt)
    particles.play("11111111-1111-4111-8111-111111111111")
end
return M
"#,
        );
        let mut game = Game::new(&settings()).unwrap();
        let id = scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        game.particles_mut()
            .register_effect(id, std::sync::Arc::new(particles::cook_text(RON).unwrap()));
        game.set_script_root(&folder.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        let status = game.take_status().expect("script failure reported");
        assert!(status.contains("deterministic"), "{status}");
        assert!(game.take_particle_commands().is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn particle_command_overflow_is_reported_in_the_status_line() {
        let (folder, mut scene, _) = particle_scene(
            "particles-overflow",
            r#"
local M = {}
function M.update(world, self, dt)
    local effect = particles.play("11111111-1111-4111-8111-111111111111")
    for i = 1, 100 do
        effect:set_rate_scale(0.5)
    end
end
return M
"#,
        );
        let mut game = Game::new(&settings()).unwrap();
        game.set_script_root(&folder.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        game.update(
            &mut scene,
            None,
            &input::Input::default(),
            Capture::default(),
            1.0 / 64.0,
        )
        .unwrap();
        assert_eq!(game.take_particle_commands().len(), 64);
        let status = game.take_status().expect("overflow reported");
        assert!(status.contains("particle command queue limit"), "{status}");
        let _ = std::fs::remove_dir_all(&folder);
    }
}

#[test]
fn script_ui_commands_are_drained_with_snapshot_values() {
    let (folder, mut scene, entity) = temp_scene(
        "ui-commands",
        r#"
local M = {}
function M.update(world, self, dt)
    local clicked = ui.button("go", { x = 10, y = 10, w = 80, h = 24 }, "Go")
    if clicked then
        world:find("Door"):set_position(vector.create(3, 0, 0))
    end
    ui.rect({ x = 0, y = 0, w = 10, h = 10 }, { color = vector.create(1, 0, 0) })
end
return M
"#,
    );
    let mut game = Game::new(&settings()).unwrap();
    game.set_script_root(&folder.join(script::DEFAULT_ROOT));
    game.set_playing(true);
    let mut snapshot = script::UiSnapshot {
        logical_width: 800.0,
        logical_height: 600.0,
        ..script::UiSnapshot::default()
    };
    let mut button = script::UiWidgetSnapshot::default();
    button.id = script::hash_ui_id("go");
    button.flags.clicked = true;
    snapshot.set_widgets(vec![button]);
    game.set_ui_snapshot(snapshot);
    game.update(
        &mut scene,
        None,
        &input::Input::default(),
        Capture::default(),
        1.0 / 64.0,
    )
    .unwrap();
    assert!(scene.local(entity).unwrap().translation.x > 2.9);
    let ui_frame = game.take_ui_commands();
    assert_eq!(ui_frame.commands.len(), 2, "{:?}", ui_frame.commands);
    assert!(matches!(ui_frame.commands[0], script::UiCommand::Button { .. }));
    assert!(matches!(ui_frame.commands[1], script::UiCommand::Rect { .. }));
    game.recycle_ui_commands(ui_frame);
    game.stop(&mut scene);
    assert!(game.take_ui_commands().is_empty());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn ui_drawing_does_not_change_replay_hash() {
    let source_without_ui = r#"
local M = { t = 0 }
function M.update(world, self, dt)
    self.t += dt
    world:find("Door"):set_position(vector.create(math.sin(self.t), self.t, 0))
end
return M
"#;
    let source_with_ui = r#"
local M = { t = 0 }
function M.update(world, self, dt)
    self.t += dt
    world:find("Door"):set_position(vector.create(math.sin(self.t), self.t, 0))
    ui.layer("hud", 1)
    ui.rect({ x = 0, y = 0, w = 100, h = 20 }, { color = vector.create(0.1, 0.2, 0.3) })
    ui.text("health", { x = 8, y = 4 }, { size = 14 })
    ui.button("go", { x = 8, y = 24, w = 80, h = 24 }, "Go")
    ui.world_text("Player", vector.create(0, 2, 0), { size = 12, sort_by_depth = true })
    ui.world_rect(vector.create(0, 2, 0), { w = 40, h = 4 }, {
        color = vector.create(0.2, 0.9, 0.3),
        offset = { x = -20, y = -8 },
        clamp = true,
        margin = 8,
        sort_by_depth = true,
        fade_distance = 50,
    })
end
return M
"#;
    let run = |name: &str, source: &str| {
        let (folder, mut scene, _) = temp_scene(name, source);
        let mut game = Game::new(&settings()).unwrap();
        game.set_script_root(&folder.join(script::DEFAULT_ROOT));
        game.set_playing(true);
        for _ in 0..120 {
            game.set_ui_snapshot(script::UiSnapshot::default());
            game.update(
                &mut scene,
                None,
                &input::Input::default(),
                Capture::default(),
                1.0 / 64.0,
            )
            .unwrap();
            let frame = game.take_ui_commands();
            game.recycle_ui_commands(frame);
        }
        let hash = state_hash(&scene);
        let _ = std::fs::remove_dir_all(&folder);
        hash
    };
    assert_eq!(run("ui-replay-a", source_without_ui), run("ui-replay-b", source_with_ui));
}

#[test]
fn game_settings_ui_scale_is_clamped_and_serialized() {
    let mut tune = settings();
    assert_eq!(tune.effective_ui_scale(), 1.0);
    tune.ui_scale = 10.0;
    assert_eq!(tune.effective_ui_scale(), 4.0);
    tune.ui_scale = 0.1;
    assert_eq!(tune.effective_ui_scale(), 0.5);
    tune.ui_scale = f32::NAN;
    assert_eq!(tune.effective_ui_scale(), 1.0);
    tune.ui_scale = 1.5;
    assert_eq!(tune.effective_ui_scale(), 1.5);
}

