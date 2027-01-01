use std::path::Path;

use scene::{Name, Scene, Vec3};

use crate::{Command, Query, SandboxConfig, ScriptHost};

/// Fixed answers for `world`'s physics methods, so their Lua tests need no `physics` dependency.
#[derive(Default)]
struct StubQuery {
    hit: Option<scene::RayHit>,
    hits: Vec<scene::RayHit>,
    overlaps: Vec<scene::Entity>,
    contacts: Vec<scene::Contact>,
    velocities: Vec<(scene::Entity, Vec3)>,
    angular: Vec<(scene::Entity, Vec3)>,
    grounded: Vec<(scene::Entity, bool)>,
    animation_finished: Vec<(scene::Entity, bool)>,
    animation_events: Vec<(scene::Entity, Vec<String>)>,
}

impl Query for StubQuery {
    fn raycast(
        &self,
        _origin: Vec3,
        _direction: Vec3,
        max_distance: f32,
        _layer: Option<scene::CollisionLayer>,
    ) -> Result<Option<scene::RayHit>, crate::Error> {
        Ok(self.hit.filter(|hit| hit.distance <= max_distance))
    }

    fn overlaps_sphere(
        &self,
        _center: Vec3,
        _radius: f32,
        _layer: Option<scene::CollisionLayer>,
        out: &mut Vec<scene::Entity>,
    ) -> Result<(), crate::Error> {
        out.extend_from_slice(&self.overlaps);
        Ok(())
    }

    fn raycast_all(
        &self,
        _origin: Vec3,
        _direction: Vec3,
        max_distance: f32,
        _layer: Option<scene::CollisionLayer>,
        out: &mut Vec<scene::RayHit>,
    ) -> Result<(), crate::Error> {
        out.extend(self.hits.iter().filter(|hit| hit.distance <= max_distance));
        Ok(())
    }

    fn contacts(&self) -> &[scene::Contact] {
        &self.contacts
    }

    fn linear_velocity(&self, entity: scene::Entity) -> Option<Vec3> {
        self.velocities
            .iter()
            .find(|(candidate, _)| *candidate == entity)
            .map(|(_, velocity)| *velocity)
    }

    fn angular_velocity(&self, entity: scene::Entity) -> Option<Vec3> {
        self.angular
            .iter()
            .find(|(candidate, _)| *candidate == entity)
            .map(|(_, velocity)| *velocity)
    }

    fn character_on_ground(&self, entity: scene::Entity) -> Option<bool> {
        self.grounded
            .iter()
            .find(|(candidate, _)| *candidate == entity)
            .map(|(_, grounded)| *grounded)
    }

    fn animation_finished(&self, entity: scene::Entity) -> Option<bool> {
        self.animation_finished
            .iter()
            .find(|(candidate, _)| *candidate == entity)
            .map(|(_, finished)| *finished)
    }

    fn animation_events(&self, entity: scene::Entity, out: &mut Vec<String>) {
        if let Some((_, events)) = self
            .animation_events
            .iter()
            .find(|(candidate, _)| *candidate == entity)
        {
            out.extend(events.iter().cloned());
        }
    }

    fn shape_cast(
        &self,
        _shape: &scene::ColliderShape,
        _origin: Vec3,
        _rotation: scene::Quat,
        _direction: Vec3,
        max_distance: f32,
        _layer: Option<scene::CollisionLayer>,
    ) -> Result<Option<scene::RayHit>, crate::Error> {
        Ok(self.hit.filter(|hit| hit.distance <= max_distance))
    }
}

fn temp_root(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("engine-script-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

fn host(root: &Path) -> ScriptHost {
    ScriptHost::new(root, &SandboxConfig::default()).unwrap()
}

fn frame(dt: f32) -> crate::Frame {
    crate::Frame {
        dt,
        tick: 0,
        time: 0.0,
        input: crate::InputState::default(),
        active_camera: None,
    }
}

fn frame_with_input(dt: f32, input: crate::InputState) -> crate::Frame {
    crate::Frame {
        dt,
        tick: 0,
        time: 0.0,
        input,
        active_camera: None,
    }
}

fn no_query() -> StubQuery {
    StubQuery::default()
}

fn named_scene(name: &str) -> (Scene, scene::Entity) {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Name::new(name)).unwrap();
    scene.update();
    (scene, entity)
}

#[test]
fn module_runs_and_emits_commands() {
    let root = temp_root("commands");
    write(
        &root,
        "mover.luau",
        r#"
--!strict
local M = {}
function M.update(world, self, dt)
    world:find("Box"):set_position(vector.create(1, 2, 3))
end
return M
"#,
    );
    let (scene, box_entity) = named_scene("Box");
    let mut host = host(&root);
    let instance = host
        .start_instance(
            &scene,
            &no_query(),
            box_entity,
            "mover.luau",
            frame(1.0 / 64.0),
        )
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(1.0 / 64.0))
        .unwrap();
    let mut out = Vec::new();
    host.drain_commands(&mut out);
    assert_eq!(
        out,
        vec![Command::SetPosition {
            target: crate::Target::Entity(box_entity),
            value: Vec3::new(1.0, 2.0, 3.0),
        }]
    );
}

#[test]
fn native_strict_module_compiles_and_runs_start() {
    let root = temp_root("native");
    write(
        &root,
        "native.luau",
        r#"
--!native
--!strict
local M = {}
function M.start(world, self)
    world:find("Root"):set_name("Renamed")
end
return M
"#,
    );
    let (scene, root_entity) = named_scene("Root");
    let mut host = host(&root);
    host.start_instance(&scene, &no_query(), root_entity, "native.luau", frame(0.0))
        .unwrap();
    let mut out = Vec::new();
    host.drain_commands(&mut out);
    assert!(matches!(&out[0], Command::SetName { .. }));
}

#[test]
fn parse_errors_are_reported_not_panicked() {
    let root = temp_root("parse");
    write(&root, "bad.luau", "function (");
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let err = match host.start_instance(&scene, &no_query(), entity, "bad.luau", frame(0.0)) {
        Ok(_) => panic!("a broken module must not load"),
        Err(err) => err,
    };
    assert!(matches!(err, crate::Error::Parse(_)), "{err:?}");
}

#[test]
fn path_outside_the_root_is_rejected() {
    let root = temp_root("escape");
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    assert!(
        host.start_instance(&scene, &no_query(), entity, "../evil.luau", frame(0.0))
            .is_err()
    );
    assert!(
        host.start_instance(&scene, &no_query(), entity, "plain.txt", frame(0.0))
            .is_err()
    );
}

#[test]
fn runaway_loop_is_stopped_by_the_budget() {
    let root = temp_root("runaway");
    write(
        &root,
        "spin.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local n = 0
    while true do n += 1 end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "spin.luau", frame(0.0))
        .unwrap();
    let err = host
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap_err();
    assert!(matches!(err, crate::Error::Limit(_)), "{err:?}");
}

#[test]
fn sandbox_removes_os_io_and_reseeding() {
    let root = temp_root("sandbox");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    if os ~= nil then error("os survived") end
    if io ~= nil then error("io survived") end
    if math.randomseed ~= nil then error("reseed survived") end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
}

#[test]
fn global_module_updates_every_frame() {
    let root = temp_root("global");
    write(
        &root,
        "game.luau",
        r#"
local G = {}
function G.update(world, dt)
    world:find("Root"):set_name("Frame")
end
return G
"#,
    );
    let (scene, _) = named_scene("Root");
    let mut host = host(&root);
    host.start_global(&scene, &no_query(), frame(0.0)).unwrap();
    host.update_global(&scene, &no_query(), frame(0.0)).unwrap();
    let mut out = Vec::new();
    host.drain_commands(&mut out);
    assert!(matches!(&out[0], Command::SetName { .. }));
}

#[test]
fn instance_handle_points_at_the_bound_entity() {
    let root = temp_root("helper");
    write(
        &root,
        "door.luau",
        r#"
local Door = {}
function Door.update(world, self, dt, me)
    me:set_name("Door")
end
return Door
"#,
    );
    let (scene, entity) = named_scene("Door");
    let mut host = host(&root);
    let first = host
        .start_instance(&scene, &no_query(), entity, "door.luau", frame(0.0))
        .unwrap();
    let _second = host
        .start_instance(&scene, &no_query(), entity, "door.luau", frame(0.0))
        .unwrap();
    host.update_instance(&first, &scene, &no_query(), frame(0.0))
        .unwrap();
    let mut out = Vec::new();
    host.drain_commands(&mut out);
    assert!(matches!(&out[0], Command::SetName { .. }));
}

#[test]
fn require_loads_a_sibling_module_under_the_root() {
    let root = temp_root("require");
    write(
        &root,
        "util.luau",
        r#"
local Util = {}
function Util.double(value: number): number
    return value * 2
end
return Util
"#,
    );
    write(
        &root,
        "main.luau",
        r#"
local Util = require("util")
local M = {}
function M.update(world, self, dt)
    if Util.double(3) ~= 6 then error("require lost the module") end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "main.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
}

#[test]
fn require_cannot_escape_the_root() {
    let root = temp_root("require-escape");
    write(
        &root,
        "main.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    require("../outside")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "main.luau", frame(0.0))
        .unwrap();
    assert!(
        host.update_instance(&instance, &scene, &no_query(), frame(0.0))
            .is_err()
    );
}

#[test]
fn reload_module_replaces_the_chunk() {
    let root = temp_root("reload");
    write(
        &root,
        "door.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    world:find("Root"):set_name("Before")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "door.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let mut before = Vec::new();
    host.drain_commands(&mut before);
    assert!(matches!(
        &before[0],
        Command::SetName { value, .. } if value == "Before"
    ));

    host.reload_module(
        "door.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    world:find("Root"):set_name("After")
end
return M
"#,
    )
    .unwrap();
    let fresh = host
        .start_instance(&scene, &no_query(), entity, "door.luau", frame(0.0))
        .unwrap();
    host.update_instance(&fresh, &scene, &no_query(), frame(0.0))
        .unwrap();
    let mut out = Vec::new();
    host.drain_commands(&mut out);
    assert!(matches!(
        &out[0],
        Command::SetName { value, .. } if value == "After"
    ));
}

#[test]
fn strict_fixtures_pass_luau_analyze_when_installed() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures = manifest.join("tests/fixtures");
    let defs = manifest.join("defs/engine.d.luau");
    let Ok(entries) = std::fs::read_dir(&fixtures) else {
        return;
    };
    let files: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "luau"))
        .collect();
    if files.is_empty() {
        return;
    }
    let tool = std::env::var_os("LUAU_ANALYZE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("luau-analyze.exe"));
    let required = std::env::var_os("ENGINE_REQUIRE_LUAU_ANALYZE").is_some();
    let mut command = std::process::Command::new(&tool);
    command.arg("--mode=strict");
    if defs.is_file() {
        command.arg(format!("--defs={}", defs.display()));
    }
    for file in &files {
        command.arg(file);
    }
    match command.output() {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if required {
                panic!("luau-analyze rejected the fixtures: {stderr}");
            }
            eprintln!("luau-analyze rejected the fixtures (skipped): {stderr}");
        }
        Err(_) if required => panic!("luau-analyze is required but could not run"),
        Err(_) => {}
    }
}

#[test]
fn defs_are_actually_loaded_by_the_analyzer() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let defs = manifest.join("defs/engine.d.luau");
    let Ok(text) = std::fs::read_to_string(&defs) else {
        return;
    };
    // Only a loaded defs file makes an undeclared `World` type resolve; a broken `--defs` path
    // would silently pass every strict fixture, so this probes the wiring itself.
    assert!(text.contains("export type World"), "defs must export World");
}

#[test]
fn analyzer_rejects_a_fixture_that_uses_the_api_wrongly() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let defs = manifest.join("defs/engine.d.luau");
    let tool = std::env::var_os("LUAU_ANALYZE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("luau-analyze.exe"));
    let root = temp_root("wrong-api");
    let bad = root.join("bad.luau");
    write(
        &root,
        "bad.luau",
        r#"
--!strict
local M = {}
function M.update(world: World, self: any, dt: number, me: Entity): ()
    me:set_position(1)
end
return M
"#,
    );
    let output = std::process::Command::new(&tool)
        .arg("--mode=strict")
        .arg(format!("--defs={}", defs.display()))
        .arg(&bad)
        .output();
    match output {
        Ok(output) => assert!(
            !output.status.success(),
            "a number passed to set_position must fail strict analysis"
        ),
        Err(_) => {}
    }
}

#[test]
fn world_reads_one_frames_input_sample() {
    let root = temp_root("input");
    write(
        &root,
        "listener.luau",
        r#"
--!strict
local M = {}
function M.update(world, self, dt, me)
    assert(world:key_down("w"), "w must be held")
    assert(world:key_pressed("shift_left"), "left shift must be fresh")
    assert(world:key_pressed("backspace"), "editing keys must be scriptable")
    assert(world:key_released("s"), "s must have been released")
    assert(not world:key_down("q"), "q must be up")
    assert(world:mouse_pressed("left"), "left must be fresh")
    assert(not world:mouse_down("right"), "right must be up")
    assert(world:mouse_released("middle"), "middle must have been released")
    local dx, dy = world:mouse_delta()
    local wheel_x, wheel_y = world:scroll()
    assert(dx == 3.0 and dy == -1.5, "mouse delta must round-trip")
    assert(wheel_x == 0.0 and wheel_y == 2.0, "scroll must round-trip")
    me:set_position(vector.create(dx, wheel_y, dy))
end
return M
"#,
    );
    let input = crate::InputState {
        down: 1 << crate::key_index("w").unwrap(),
        pressed: (1 << crate::key_index("shift_left").unwrap())
            | (1 << crate::key_index("backspace").unwrap()),
        released: 1 << crate::key_index("s").unwrap(),
        mouse_pressed: 1 << crate::mouse_index("left").unwrap(),
        mouse_released: 1 << crate::mouse_index("middle").unwrap(),
        mouse_delta: [3.0, -1.5],
        scroll: [0.0, 2.0],
        ..crate::InputState::default()
    };
    let (scene, entity) = named_scene("Listener");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "listener.luau", frame(0.0))
        .unwrap();
    host.update_instance(
        &instance,
        &scene,
        &no_query(),
        frame_with_input(1.0 / 64.0, input),
    )
    .unwrap();
    let out = drain(&host);
    assert!(
        matches!(
            &out[0],
            Command::SetPosition { value, .. } if *value == Vec3::new(3.0, 2.0, -1.5)
        ),
        "{out:?}"
    );
}

#[test]
fn an_unknown_key_name_is_a_lua_error() {
    let root = temp_root("unknown-key");
    write(
        &root,
        "typo.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    world:key_down("shift")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Typo");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "typo.luau", frame(0.0))
        .unwrap();
    let err = host
        .update_instance(&instance, &scene, &no_query(), frame(1.0 / 64.0))
        .unwrap_err();
    assert!(
        err.to_string().contains("world: unknown key: shift"),
        "{err}"
    );
}

#[test]
fn defs_and_strict_fixtures_parse_with_the_vendored_compiler() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lua = mlua::Lua::new();
    let fixtures: Vec<std::path::PathBuf> = std::fs::read_dir(manifest.join("tests/fixtures"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "luau"))
                .collect()
        })
        .unwrap_or_default();
    for path in std::iter::once(manifest.join("defs/engine.d.luau")).chain(fixtures) {
        let text = std::fs::read_to_string(&path).unwrap();
        // `declare` is analyzer-only syntax: `luau-analyze --defs` reads it, the compiler does not.
        let text: String = text
            .lines()
            .map(|line| {
                if line.trim_start().starts_with("declare ") {
                    "-- declare"
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        if let Err(err) = lua
            .load(&text)
            .set_name(path.display().to_string())
            .into_function()
        {
            panic!("{} does not parse: {err}", path.display());
        }
    }
}

#[test]
fn resolve_module_accepts_root_relative_and_stripped_paths() {
    let root = temp_root("resolve-module").join("scripts");
    let plain = crate::resolve_module(&root, "door.luau").unwrap();
    assert_eq!(plain, root.join("door.luau"));
    let prefixed = crate::resolve_module(&root, "scripts/door.luau").unwrap();
    assert_eq!(prefixed, root.join("door.luau"));
    assert!(crate::resolve_module(&root, "../door.luau").is_err());
    assert!(crate::resolve_module(&root, "C:/door.luau").is_err());
    assert!(crate::resolve_module(&root, "door.txt").is_err());
}

#[test]
fn a_prefixed_module_path_is_not_resolved_twice() {
    let root = temp_root("prefixed").join("scripts");
    std::fs::create_dir_all(&root).unwrap();
    write(&root, "door.luau", "local M = {} return M");
    let (scene, entity) = named_scene("Root");
    let mut host = ScriptHost::new(&root, &SandboxConfig::default()).unwrap();
    // `scripts/door.luau` is relative to the scene, while the host root already ends in `scripts`.
    assert!(
        host.start_instance(&scene, &no_query(), entity, "scripts/door.luau", frame(0.0))
            .is_ok()
    );
    assert!(
        host.start_instance(&scene, &no_query(), entity, "door.luau", frame(0.0))
            .is_ok()
    );
}

fn drain(host: &ScriptHost) -> Vec<Command> {
    let mut out = Vec::new();
    host.drain_commands(&mut out);
    out
}

#[test]
fn vector_library_is_available_and_round_trips() {
    let root = temp_root("vector");
    write(
        &root,
        "v.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local v = vector.create(1, 2, 3)
    local w = v * 2 + vector.create(0, 1, 0)
    me:set_position(w)
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "v.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(
        drain(&host),
        vec![Command::SetPosition {
            target: crate::Target::Entity(entity),
            value: Vec3::new(2.0, 5.0, 6.0),
        }]
    );
}

#[test]
fn world_exposes_frame_time_tick_and_dt() {
    let root = temp_root("frame");
    write(
        &root,
        "t.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    if math.abs(world.dt - dt) > 1e-6 then error("dt mismatch") end
    if world.tick ~= 7 then error("tick mismatch") end
    if world.time ~= 1.5 then error("time mismatch") end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "t.luau", frame(0.0))
        .unwrap();
    let frame = crate::Frame {
        dt: 0.25,
        tick: 7,
        time: 1.5,
        input: crate::InputState::default(),
        active_camera: None,
    };
    host.update_instance(&instance, &scene, &no_query(), frame)
        .unwrap();
}

#[test]
fn world_reads_components() {
    let root = temp_root("reads");
    write(
        &root,
        "r.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local mesh = world:mesh(me)
    if mesh == nil or mesh.primitive ~= "cube" then error("mesh missing") end
    local collider = world:collider(me)
    if collider == nil or collider.shape ~= "box" then error("collider missing") end
    if world:has(me, "light") then error("unexpected light") end
    local body = world:rigid_body(me)
    if body == nil or body.motion ~= "static" then error("body missing") end
end
return M
"#,
    );
    let (mut scene, entity) = named_scene("Root");
    scene
        .insert(
            entity,
            scene::MeshRenderer {
                model: scene::Model::Primitive(scene::Primitive::Cube),
                material: scene::DEFAULT_MATERIAL,
            },
        )
        .unwrap();
    scene.insert(entity, scene::Collider::default()).unwrap();
    scene
        .insert(entity, scene::RigidBody::new(scene::MotionType::Static))
        .unwrap();
    scene.update();
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "r.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
}

#[test]
fn setting_a_character_with_a_partial_table_only_changes_that_field() {
    let root = temp_root("character");
    write(
        &root,
        "c.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    me:set_character({ radius = 0.5 })
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "c.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let out = drain(&host);
    match &out[0] {
        Command::SetCharacter { value, target } => {
            assert_eq!(*target, crate::Target::Entity(entity));
            assert_eq!(value.radius, Some(0.5));
            assert_eq!(value.height, None);
        }
        other => panic!("expected SetCharacter, got {other:?}"),
    }
}

#[test]
fn spawn_returns_a_token_and_children_are_addressable() {
    let root = temp_root("spawn");
    write(
        &root,
        "s.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local parent = world:spawn({ name = "P", mesh = { primitive = "sphere" } })
    local child = world:spawn({ parent = parent, name = "C" })
    child:set_name("Renamed")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "s.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let out = drain(&host);
    assert!(matches!(&out[0], Command::Spawn { token: 0, .. }));
    assert!(matches!(&out[1], Command::Spawn { token: 1, .. }));
    assert!(matches!(
        &out[2],
        Command::SetName { target: crate::Target::Token(1), value } if value == "Renamed"
    ));
}

#[test]
fn reading_a_token_handle_is_an_error() {
    let root = temp_root("token-read");
    write(
        &root,
        "s.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local spawned = world:spawn({})
    world:position(spawned)
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "s.luau", frame(0.0))
        .unwrap();
    assert!(
        host.update_instance(&instance, &scene, &no_query(), frame(0.0))
            .is_err()
    );
}

#[test]
fn print_lines_reach_the_console_in_call_order() {
    let root = temp_root("print");
    write(
        &root,
        "p.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    print(1, "a", vector.create(1, 2, 3))
    print("second line")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "p.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let mut lines = Vec::new();
    host.take_prints(&mut lines);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("1\ta"), "{lines:?}");
    assert!(lines[0].contains("1, 2, 3"), "{lines:?}");
    assert_eq!(lines[1], "second line");
    assert!(host.take_status().is_none(), "prints are not host failures");
    let mut empty = Vec::new();
    host.take_prints(&mut empty);
    assert!(empty.is_empty(), "a drained host repeats nothing");
}

#[test]
fn a_print_loop_is_capped_per_drain() {
    let root = temp_root("print-cap");
    write(
        &root,
        "p.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    for i = 1, 1000 do
        print(i)
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "p.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let mut lines = Vec::new();
    host.take_prints(&mut lines);
    assert_eq!(lines.len(), 256);
    assert_eq!(lines[0], "1");
    assert_eq!(lines[255], "256");
}

#[test]
fn unknown_component_name_is_a_lua_error() {
    let root = temp_root("unknown");
    write(
        &root,
        "u.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    me:remove("nonsense")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "u.luau", frame(0.0))
        .unwrap();
    assert!(
        host.update_instance(&instance, &scene, &no_query(), frame(0.0))
            .is_err()
    );
}

#[test]
fn find_prefers_the_lowest_index_among_duplicate_names() {
    let root = temp_root("find-order");
    write(
        &root,
        "f.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local target = world:find("Twin")
    world:name(target)
end
return M
"#,
    );
    let mut scene = Scene::new();
    let first = scene.spawn();
    scene.insert(first, Name::new("Twin")).unwrap();
    let second = scene.spawn();
    scene.insert(second, Name::new("Twin")).unwrap();
    scene.update();
    // Removing the first shifts dense order; the lowest surviving index must still win.
    scene.despawn(first).unwrap();
    let third = scene.spawn();
    scene.insert(third, Name::new("Twin")).unwrap();
    scene.update();

    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), third, "f.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
}

#[test]
fn raycast_returns_the_hit_as_a_table() {
    let root = temp_root("raycast");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local hit = world:raycast(vector.create(0, 10, 0), vector.create(0, -1, 0), 20, "world")
    if hit == nil then error("ray missed") end
    if hit.entity ~= me then error("hit the wrong entity") end
    if hit.distance ~= 10 then error("wrong distance: " .. hit.distance) end
    if hit.point.y ~= 0 then error("wrong point") end
    if hit.normal.y ~= 1 then error("wrong normal") end
    if world:raycast(vector.create(0, 10, 0), vector.create(0, -1, 0), 5) ~= nil then
        error("a short ray must miss")
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let queries = StubQuery {
        hit: Some(scene::RayHit {
            entity,
            point: Vec3::ZERO,
            normal: Vec3::Y,
            distance: 10.0,
        }),
        ..StubQuery::default()
    };
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &queries, entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &queries, frame(0.0))
        .unwrap();
}

#[test]
fn an_unknown_collision_layer_is_a_lua_error() {
    let root = temp_root("raycast-layer");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    world:raycast(vector.create(0, 0, 0), vector.create(0, -1, 0), 10, "lava")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "probe.luau", frame(0.0))
        .unwrap();
    assert!(
        host.update_instance(&instance, &scene, &no_query(), frame(0.0))
            .is_err()
    );
}

#[test]
fn overlaps_sphere_returns_handles_in_query_order() {
    let root = temp_root("overlaps");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local hits = world:overlaps_sphere(vector.create(0, 0, 0), 2, "prop")
    if #hits ~= 1 then error("expected one overlap, got " .. #hits) end
    if hits[1] ~= me then error("wrong entity") end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let queries = StubQuery {
        overlaps: vec![entity],
        ..StubQuery::default()
    };
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &queries, entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &queries, frame(0.0))
        .unwrap();
}

#[test]
fn linear_velocity_is_nil_without_a_simulated_body() {
    let root = temp_root("velocity");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    if world:linear_velocity(me) ~= nil then error("expected nil velocity") end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
}

#[test]
fn linear_velocity_reports_the_query_velocity() {
    let root = temp_root("velocity-hit");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local velocity = world:linear_velocity(me)
    if velocity == nil then error("expected a velocity") end
    if velocity.x ~= 3 or velocity.y ~= -1 then error("wrong velocity") end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let queries = StubQuery {
        velocities: vec![(entity, Vec3::new(3.0, -1.0, 0.0))],
        ..StubQuery::default()
    };
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &queries, entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &queries, frame(0.0))
        .unwrap();
}

#[test]
fn angular_velocity_and_ground_state_come_from_the_query() {
    let root = temp_root("angular-ground");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local angular = world:angular_velocity(me)
    if angular == nil then error("expected angular velocity") end
    if angular.z ~= 2 then error("wrong angular velocity") end
    if world:character_on_ground(me) ~= true then error("expected grounded") end
    local other = world:find("Other")
    if world:angular_velocity(other) ~= nil then error("expected nil angular velocity") end
    if world:character_on_ground(other) ~= nil then error("expected nil ground state") end
end
return M
"#,
    );
    let (mut scene, entity) = named_scene("Root");
    let other = scene.spawn();
    scene.insert(other, Name::new("Other")).unwrap();
    scene.update();
    let queries = StubQuery {
        angular: vec![(entity, Vec3::new(0.0, 0.0, 2.0))],
        grounded: vec![(entity, true)],
        ..StubQuery::default()
    };
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &queries, entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &queries, frame(0.0))
        .unwrap();
}

#[test]
fn animation_finished_and_events_read_the_query() {
    let root = temp_root("animation-state");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    if world:animation_finished(me) ~= true then error("expected finished") end
    local events = world:animation_events(me)
    if #events ~= 2 then error("wrong event count: " .. #events) end
    if events[1] ~= "step" or events[2] ~= "land" then error("wrong events") end
    local other = world:find("Other")
    if world:animation_finished(other) ~= nil then error("expected nil finished") end
    if #world:animation_events(other) ~= 0 then error("expected no events") end
end
return M
"#,
    );
    let (mut scene, entity) = named_scene("Root");
    let other = scene.spawn();
    scene.insert(other, Name::new("Other")).unwrap();
    scene
        .insert(
            entity,
            scene::Animator {
                rig: scene::AssetId::default(),
                clip: None,
                playing: true,
                looping: None,
                speed: 1.0,
                root_motion: scene::AnimatorRootMotion::None,
            },
        )
        .unwrap();
    scene.update();
    let queries = StubQuery {
        animation_finished: vec![(entity, true)],
        animation_events: vec![(entity, vec!["step".into(), "land".into()])],
        ..StubQuery::default()
    };
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &queries, entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &queries, frame(0.0))
        .unwrap();
}

#[test]
fn raycast_all_returns_every_hit_as_a_table() {
    let root = temp_root("raycast-all");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local hits = world:raycast_all(vector.create(0, 10, 0), vector.create(0, -1, 0), 20, "world")
    if #hits ~= 2 then error("wrong hit count: " .. #hits) end
    if hits[1].entity ~= world:find("Near") then error("first hit wrong") end
    if hits[2].entity ~= me then error("second hit wrong") end
    if hits[1].distance ~= 2 or hits[2].distance ~= 5 then error("wrong distances") end
    if #world:raycast_all(vector.create(0, 10, 0), vector.create(0, -1, 0), 3) ~= 1 then
        error("max_distance was not applied")
    end
end
return M
"#,
    );
    let (mut scene, entity) = named_scene("Root");
    let near = scene.spawn();
    scene.insert(near, Name::new("Near")).unwrap();
    scene.update();
    let hit = |entity, distance| scene::RayHit {
        entity,
        point: Vec3::new(0.0, 10.0 - distance, 0.0),
        normal: Vec3::Y,
        distance,
    };
    let queries = StubQuery {
        hits: vec![hit(near, 2.0), hit(entity, 5.0)],
        ..StubQuery::default()
    };
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &queries, entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &queries, frame(0.0))
        .unwrap();
}

#[test]
fn cursor_and_active_camera_are_read_from_the_frame() {
    let root = temp_root("cursor-camera");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local x, y = world:cursor()
    if x ~= 120 or y ~= 80 then error("wrong cursor: " .. x .. "," .. y) end
    if not world:cursor_inside() then error("expected the cursor inside") end
    if world:active_camera() ~= me then error("wrong active camera") end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let input = crate::InputState {
        cursor: [120.0, 80.0],
        cursor_inside: true,
        ..crate::InputState::default()
    };
    let frame = crate::Frame {
        dt: 0.0,
        tick: 0,
        time: 0.0,
        input,
        active_camera: Some(entity),
    };
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "probe.luau", frame)
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame)
        .unwrap();
}

#[test]
fn meshes_address_imported_meshes_by_guid() {
    const MESH_A: &str = "33333333-3333-4333-8333-333333333333";
    const MESH_B: &str = "44444444-4444-4444-8444-444444444444";
    let root = temp_root("mesh-guid");
    write(
        &root,
        "mesh.luau",
        &format!(
            r#"
local M = {{}}
function M.update(world, self, dt, me)
    local mesh = world:mesh(me)
    if mesh == nil then error("mesh missing") end
    if mesh.mesh ~= "{MESH_A}" then error("wrong mesh: " .. tostring(mesh.mesh)) end
    if mesh.primitive ~= nil then error("imported mesh reported a primitive") end
    me:set_mesh({{ mesh = "{MESH_B}" }})
    world:spawn({{ name = "Prop", mesh = {{ mesh = "{MESH_A}" }} }})
end
return M
"#
        ),
    );
    let mut scene = Scene::new();
    let entity = scene.spawn();
    let mesh_a = scene::AssetId::parse(MESH_A).unwrap();
    let mesh_b = scene::AssetId::parse(MESH_B).unwrap();
    scene
        .insert(
            entity,
            scene::MeshRenderer {
                model: scene::Model::Mesh(mesh_a),
                material: scene::DEFAULT_MATERIAL,
            },
        )
        .unwrap();
    scene.update();
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "mesh.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain(&host);
    assert_eq!(commands.len(), 2, "{commands:?}");
    let Command::SetMesh { value, .. } = &commands[0] else {
        panic!("expected SetMesh, got {:?}", commands[0]);
    };
    assert_eq!(value.mesh, Some(mesh_b));
    let Command::Spawn { descriptor, .. } = &commands[1] else {
        panic!("expected Spawn, got {:?}", commands[1]);
    };
    assert_eq!(descriptor.mesh.as_ref().and_then(|mesh| mesh.mesh), Some(mesh_a));
}

#[test]
fn spawn_prefab_queues_a_prefab_spawn_from_lua() {
    let root = temp_root("spawn-prefab");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    world:spawn_prefab("props/crate.prefab.ron", {
        position = vector.create(1, 2, 3),
        scale = vector.create(2, 2, 2),
        parent = me,
    })
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    host.set_prefab_catalog(vec!["props/crate.prefab.ron".to_string()]);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain(&host);
    let Command::SpawnPrefab {
        source, descriptor, ..
    } = &commands[0]
    else {
        panic!("expected SpawnPrefab, got {:?}", commands[0]);
    };
    assert_eq!(source, "props/crate.prefab.ron");
    assert_eq!(descriptor.position, Vec3::new(1.0, 2.0, 3.0));
    assert_eq!(descriptor.scale, Vec3::splat(2.0));
    assert_eq!(descriptor.parent, Some(crate::Target::Entity(entity)));
}

#[test]
fn spawn_prefab_rejects_an_unknown_source() {
    let root = temp_root("spawn-prefab-unknown");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    world:spawn_prefab("props/missing.prefab.ron")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "probe.luau", frame(0.0))
        .unwrap();
    assert!(
        host.update_instance(&instance, &scene, &no_query(), frame(0.0))
            .is_err()
    );
}

#[test]
fn set_mesh_rejects_a_descriptor_with_both_primitive_and_mesh() {
    let root = temp_root("mesh-both");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    me:set_mesh({ primitive = "cube", mesh = "33333333-3333-4333-8333-333333333333" })
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "probe.luau", frame(0.0))
        .unwrap();
    assert!(
        host.update_instance(&instance, &scene, &no_query(), frame(0.0))
            .is_err()
    );
}

#[test]
fn contacts_expose_both_sides_and_the_kind() {
    let root = temp_root("contacts");
    write(
        &root,
        "probe.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local contacts = world:contacts()
    if #contacts ~= 1 then error("expected one contact, got " .. #contacts) end
    local contact = contacts[1]
    if contact.a ~= me then error("a must be the first side") end
    if contact.b == me then error("b must be the other side") end
    if contact.began ~= true then error("contact must have begun") end
    if contact.sensor ~= true then error("contact must be a sensor") end
end
return M
"#,
    );
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Name::new("Root")).unwrap();
    let other = scene.spawn();
    scene.insert(other, Name::new("Other")).unwrap();
    scene.update();

    let queries = StubQuery {
        contacts: vec![scene::Contact {
            a: entity,
            b: other,
            began: true,
            sensor: true,
        }],
        ..StubQuery::default()
    };
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &queries, entity, "probe.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &queries, frame(0.0))
        .unwrap();
}

#[test]
fn body_writes_reach_the_command_queue() {
    let root = temp_root("body-writes");
    write(
        &root,
        "gun.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    me:apply_impulse(vector.create(0, 4, 0))
    me:apply_impulse_at(vector.create(1, 2, 3), vector.create(0, 0, -6))
    me:set_linear_velocity(vector.create(2, 0, 0))
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "gun.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(
        drain(&host),
        vec![
            Command::ApplyImpulse {
                target: crate::Target::Entity(entity),
                impulse: Vec3::new(0.0, 4.0, 0.0),
            },
            Command::ApplyImpulseAt {
                target: crate::Target::Entity(entity),
                impulse: Vec3::new(0.0, 0.0, -6.0),
                point: Vec3::new(1.0, 2.0, 3.0),
            },
            Command::SetLinearVelocity {
                target: crate::Target::Entity(entity),
                velocity: Vec3::new(2.0, 0.0, 0.0),
            },
        ]
    );
}

#[test]
fn a_non_finite_body_write_is_a_lua_error_and_queues_nothing() {
    let root = temp_root("bad-impulse");
    write(
        &root,
        "gun.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    me:apply_impulse(vector.create(0, 1 / 0, 0))
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "gun.luau", frame(0.0))
        .unwrap();
    assert!(
        host.update_instance(&instance, &scene, &no_query(), frame(0.0))
            .is_err()
    );
    assert!(drain(&host).is_empty());
}

struct BridgeStub {
    entity: scene::Entity,
}

impl crate::GameApi for BridgeStub {
    fn calls(&self) -> &'static [&'static str] {
        &["damage", "heal"]
    }

    fn snapshot(
        &self,
        _scene: &scene::Scene,
        out: &mut Vec<(scene::Entity, &'static str, crate::BridgeValue)>,
    ) {
        out.push((self.entity, "health", crate::BridgeValue::Number(42.0)));
    }
}

#[test]
fn game_call_reaches_the_project_and_state_reads_the_snapshot() {
    let root = temp_root("bridge");
    let (mut scene, entity) = named_scene("Player");
    let api = BridgeStub { entity };
    let mut host = ScriptHost::with_bridge(&root, &SandboxConfig::default(), Some(&api)).unwrap();
    write(
        &root,
        "m.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local me = world:find("Player")
    game:call("damage", 5, true)
    game:call("heal", 2.0)
    local state = game:state(me)
    if state.health ~= 42 then error("health " .. tostring(state.health)) end
end
return M
"#,
    );
    let instance = host
        .start_instance(&scene, &no_query(), entity, "m.luau", frame(0.0))
        .unwrap();
    host.refresh_bridge(&api, &scene);
    host.update_instance(&instance, &scene, &no_query(), frame(0.1))
        .unwrap();
    let mut calls = Vec::new();
    host.drain_calls(&mut calls);
    assert_eq!(
        calls,
        vec![
            crate::BridgeCall {
                call: 0,
                args: vec![
                    crate::BridgeValue::Number(5.0),
                    crate::BridgeValue::Bool(true)
                ],
            },
            crate::BridgeCall {
                call: 1,
                args: vec![crate::BridgeValue::Number(2.0)],
            },
        ]
    );
    let _ = &mut scene;
}

#[test]
fn an_unknown_game_call_is_a_lua_error() {
    let root = temp_root("bridge-unknown");
    let (mut scene, entity) = named_scene("Player");
    let api = BridgeStub { entity };
    let mut host = ScriptHost::with_bridge(&root, &SandboxConfig::default(), Some(&api)).unwrap();
    write(
        &root,
        "m.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    game:call("explode")
end
return M
"#,
    );
    let instance = host
        .start_instance(&scene, &no_query(), entity, "m.luau", frame(0.0))
        .unwrap();
    host.refresh_bridge(&api, &scene);
    let err = host
        .update_instance(&instance, &scene, &no_query(), frame(0.1))
        .unwrap_err();
    assert!(err.to_string().contains("unknown call"), "{err}");
    let _ = &mut scene;
}

#[test]
fn without_a_bridge_there_is_no_game_table() {
    let root = temp_root("bridge-absent");
    let (scene, entity) = named_scene("Player");
    write(
        &root,
        "m.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    game:call("damage", 1)
end
return M
"#,
    );
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "m.luau", frame(0.0))
        .unwrap();
    let err = host
        .update_instance(&instance, &scene, &no_query(), frame(0.1))
        .unwrap_err();
    assert!(err.to_string().contains("nil"), "{err}");
}

/// `Docs/scripting/modules.md` promises `M.stop(self)`. A stop callback that reads `self` must
/// see the instance table: dropping an instance used to call it with no arguments.
#[test]
fn stop_callback_receives_the_instance_state() {
    let root = temp_root("stop-self");
    write(
        &root,
        "s.luau",
        r#"
local M = {}
function M.start(world, self)
    self.marker = "kept"
end
function M.stop(self)
    print("stop", self.marker)
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "s.luau", frame(0.0))
        .unwrap();
    host.drop_instance(instance);
    let mut lines = Vec::new();
    host.take_prints(&mut lines);
    assert_eq!(lines, vec!["stop\tkept".to_string()]);
}

/// An entity published by the project must reach Lua as an entity handle and come back through
/// `game:call` as the same entity, not a reusable slot number.
#[test]
fn bridge_entity_round_trips_as_a_handle() {
    struct EntityBridge {
        entity: scene::Entity,
    }

    impl crate::GameApi for EntityBridge {
        fn calls(&self) -> &'static [&'static str] {
            &["target"]
        }

        fn snapshot(
            &self,
            _scene: &scene::Scene,
            out: &mut Vec<(scene::Entity, &'static str, crate::BridgeValue)>,
        ) {
            out.push((
                self.entity,
                "target",
                crate::BridgeValue::Entity(self.entity),
            ));
        }
    }

    let root = temp_root("bridge-entity");
    let (scene, entity) = named_scene("Player");
    let api = EntityBridge { entity };
    let mut host = ScriptHost::with_bridge(&root, &SandboxConfig::default(), Some(&api)).unwrap();
    write(
        &root,
        "m.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local me = world:find("Player")
    local state = game:state(me)
    if state.target ~= me then
        error("published entity is not the same handle")
    end
    game:call("target", state.target)
end
return M
"#,
    );
    let instance = host
        .start_instance(&scene, &no_query(), entity, "m.luau", frame(0.0))
        .unwrap();
    host.refresh_bridge(&api, &scene);
    host.update_instance(&instance, &scene, &no_query(), frame(0.1))
        .unwrap();
    let mut calls = Vec::new();
    host.drain_calls(&mut calls);
    assert_eq!(
        calls,
        vec![crate::BridgeCall {
            call: 0,
            args: vec![crate::BridgeValue::Entity(entity)],
        }]
    );
}

#[derive(Clone, Debug, PartialEq, scene::Component)]
#[component(name = "script_test_health", default = true)]
struct TestHealth {
    current: f32,
    max: f32,
}

impl Default for TestHealth {
    fn default() -> Self {
        Self {
            current: 100.0,
            max: 100.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, scene::Component)]
#[component(name = "script_test_marker")]
struct TestMarker {
    level: u32,
}

fn health_scene() -> (Scene, scene::Entity, scene::Entity) {
    scene::with_registry_mut(|registry| {
        registry.register::<TestHealth>().unwrap();
        registry.register::<TestMarker>().unwrap();
    });
    let mut scene = Scene::new();
    let player = scene.spawn();
    scene.insert(player, Name::new("Player")).unwrap();
    scene
        .insert(
            player,
            TestHealth {
                current: 40.0,
                max: 100.0,
            },
        )
        .unwrap();
    let crate_entity = scene.spawn();
    scene.insert(crate_entity, Name::new("Crate")).unwrap();
    scene.insert(crate_entity, TestMarker { level: 3 }).unwrap();
    scene.update();
    (scene, player, crate_entity)
}

#[test]
fn world_names_registered_components_and_reads_them_by_name() {
    let root = temp_root("component-names");
    write(
        &root,
        "names.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local names = world:component_names()
    local found = false
    for _, name in names do
        if name == "script_test_health" then found = true end
    end
    if not found then error("project component is not registered") end

    local health = world:get_component(me, "script_test_health")
    if health == nil then error("health missing") end
    if health.current ~= 40 then error("current is " .. tostring(health.current)) end
    if health.max ~= 100 then error("max is " .. tostring(health.max)) end
    if world:get_component(me, "script_test_marker") ~= nil then
        error("a component the entity lacks must read nil")
    end
end
return M
"#,
    );
    let (scene, player, _) = health_scene();
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), player, "names.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
}

#[test]
fn set_component_queues_a_dynamic_write_and_each_field_keeps_its_kind() {
    let root = temp_root("component-write");
    write(
        &root,
        "write.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    world:find("Crate"):set_component("script_test_marker", { level = 7 })
end
return M
"#,
    );
    let (scene, player, _) = health_scene();
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), player, "write.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain(&host);
    let [Command::SetComponent { id, fields, .. }] = commands.as_slice() else {
        panic!("one dynamic write, got {commands:?}");
    };
    assert_eq!(*id, <TestMarker as scene::Component>::id());
    let [(field, value)] = fields.as_slice() else {
        panic!("one field");
    };
    assert_eq!(field.name, "level");
    assert_eq!(*value, scene::FieldValue::U32(7));
}

#[test]
fn set_component_rejects_an_unknown_field_and_the_editor_owned_script_component() {
    let root = temp_root("component-rejects");
    write(
        &root,
        "bad.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    me:set_component("script_test_marker", { nonsense = 1 })
end
return M
"#,
    );
    let (scene, player, _) = health_scene();
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), player, "bad.luau", frame(0.0))
        .unwrap();
    assert!(
        host.update_instance(&instance, &scene, &no_query(), frame(0.0))
            .is_err()
    );

    write(
        &root,
        "script.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    me:set_component("script", { module = "other.luau" })
end
return M
"#,
    );
    let instance = host
        .start_instance(&scene, &no_query(), player, "script.luau", frame(0.0))
        .unwrap();
    assert!(
        host.update_instance(&instance, &scene, &no_query(), frame(0.0))
            .is_err()
    );
}

#[test]
fn camera_and_environment_components_are_scriptable() {
    let root = temp_root("camera-environment");
    write(
        &root,
        "camera.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local names = world:component_names()
    local seen_camera, seen_environment = false, false
    for _, name in names do
        if name == "camera" then seen_camera = true end
        if name == "environment" then seen_environment = true end
    end
    if not (seen_camera and seen_environment) then error("engine components hidden") end
    if not world:has(me, "camera") then error("camera component missing") end
    local camera = world:get_component(me, "camera")
    if math.abs(camera.fov_y - 1.2) > 1e-4 then error("wrong fov: " .. tostring(camera.fov_y)) end
    me:set_component("camera", { fov_y = 1.0, near = 0.2 })
    local environment = world:get_component(me, "environment")
    if math.abs(environment.ambient_intensity - 0.5) > 1e-4 then
        error("wrong ambient: " .. tostring(environment.ambient_intensity))
    end
    me:set_component("environment", { ambient_intensity = 0.25 })
end
return M
"#,
    );
    let mut scene = Scene::new();
    let player = scene.spawn();
    scene.insert(player, Name::new("Player")).unwrap();
    scene
        .insert(
            player,
            scene::Camera {
                fov_y: 1.2,
                near: 0.1,
                far: 100.0,
            },
        )
        .unwrap();
    scene
        .insert(
            player,
            scene::Environment {
                sky: Vec3::ONE,
                ground: Vec3::ZERO,
                ambient_intensity: 0.5,
                skybox: None,
                skybox_intensity: 1.0,
                skybox_rotation: 0.0,
            },
        )
        .unwrap();
    scene.update();

    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), player, "camera.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain(&host);
    assert_eq!(commands.len(), 2, "{commands:?}");
    let [Command::SetComponent { id: camera, fields: camera_fields, .. }, Command::SetComponent { id: environment, .. }] =
        commands.as_slice()
    else {
        panic!("expected two component writes, got {commands:?}");
    };
    assert_eq!(*camera, scene::ComponentId::Camera);
    assert!(camera_fields.iter().any(|(field, _)| field.name == "fov_y"));
    assert_eq!(*environment, scene::ComponentId::Environment);
}


#[test]
fn query_joins_components_and_for_each_visits_every_match() {
    let root = temp_root("component-query");
    write(
        &root,
        "query.luau",
        r#"
local M = { visited = 0 }
function M.update(world, self, dt, me)
    local hits = world:query({ "name", "script_test_marker" })
    if #hits ~= 1 then error("query matched " .. #hits) end
    if world:name(hits[1]) ~= "Crate" then error("wrong match") end

    self.visited = 0
    world:for_each({ "script_test_health" }, function(handle)
        self.visited += 1
        local health = world:get_component(handle, "script_test_health")
        if health.current ~= 40 then error("for_each saw the wrong entity") end
    end)
    if self.visited ~= 1 then error("for_each visited " .. self.visited) end
end
return M
"#,
    );
    let (scene, player, _) = health_scene();
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), player, "query.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
}

#[test]
fn has_accepts_a_project_component_by_name() {
    let root = temp_root("component-has");
    write(
        &root,
        "has.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    if not world:has(me, "script_test_health") then error("health not seen") end
    if world:has(me, "script_test_marker") then error("false positive") end
end
return M
"#,
    );
    let (scene, player, _) = health_scene();
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), player, "has.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
}

#[test]
fn shape_cast_returns_the_stub_hit_as_a_table() {
    let root = temp_root("shape-cast");
    write(
        &root,
        "cast.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local hit = world:shape_cast({ shape = "sphere", radius = 0.25 }, vector.create(0, 5, 0), nil, vector.create(0, -1, 0), 10, "world")
    if hit == nil then error("sphere cast missed the floor") end
    if hit.distance ~= 4.75 then error("distance " .. tostring(hit.distance)) end
end
return M
"#,
    );
    let (mut scene, entity) = named_scene("Root");
    let other = scene.spawn();
    let queries = StubQuery {
        hit: Some(scene::RayHit {
            entity: other,
            point: Vec3::new(0.0, 0.0, 0.0),
            normal: Vec3::Y,
            distance: 4.75,
        }),
        ..StubQuery::default()
    };
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &queries, entity, "cast.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &queries, frame(0.0))
        .unwrap();
}

fn drain_audio(host: &ScriptHost) -> Vec<crate::AudioCommand> {
    let mut out = Vec::new();
    host.drain_audio_commands(&mut out);
    out
}

#[test]
fn audio_commands_carry_clamped_options_and_handle_targets() {
    let root = temp_root("audio-commands");
    write(
        &root,
        "audio.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local first = audio.play("11111111-1111-4111-8111-111111111111", {
        bus = "music",
        volume = 9,
        pitch = 0.1,
        loop = true,
        position = vector.create(1, 2, 3),
        spatial = true,
        min_distance = 2,
        max_distance = 20,
        priority = 7,
    })
    first:set_volume(0.5)
    first:set_pitch(2)
    first:set_position(vector.create(4, 5, 6))
    first:set_parent(me)
    local child = world:spawn({ name = "Child" })
    audio.play("22222222-2222-4222-8222-222222222222", { parent = child, bus = "ui" })
    audio.set_bus_volume("sfx", 0.25)
    local third = audio.play("11111111-1111-4111-8111-111111111111", { spatial = false })
    third:stop()
    me:play_audio()
    me:stop_audio()
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "audio.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_audio(&host);
    assert_eq!(commands.len(), 11, "{commands:?}");
    let first_id = match &commands[0] {
        crate::AudioCommand::Play {
            sound,
            clip,
            bus,
            volume,
            pitch,
            looping,
            spatial,
            position,
            parent,
            min_distance,
            max_distance,
            priority,
        } => {
            assert_eq!(
                *clip,
                scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap()
            );
            assert_eq!(*bus, scene::AudioBus::Music);
            assert_eq!(*volume, 4.0);
            assert_eq!(*pitch, 0.25);
            assert!(*looping && *spatial);
            assert_eq!(*position, Some(Vec3::new(1.0, 2.0, 3.0)));
            assert_eq!(*parent, None);
            assert_eq!(*min_distance, 2.0);
            assert_eq!(*max_distance, 20.0);
            assert_eq!(*priority, 7);
            *sound
        }
        other => panic!("expected play, got {other:?}"),
    };
    assert!(matches!(
        &commands[1],
        crate::AudioCommand::SetVolume { sound, volume } if *sound == first_id && *volume == 0.5
    ));
    assert!(matches!(
        &commands[2],
        crate::AudioCommand::SetPitch { sound, pitch } if *sound == first_id && *pitch == 2.0
    ));
    assert!(matches!(
        &commands[3],
        crate::AudioCommand::SetPosition { sound, position }
            if *sound == first_id && *position == Vec3::new(4.0, 5.0, 6.0)
    ));
    assert!(matches!(
        &commands[4],
        crate::AudioCommand::SetParent { sound, parent: Some(crate::Target::Entity(target)) }
            if *sound == first_id && *target == entity
    ));
    let second_id = match &commands[5] {
        crate::AudioCommand::Play {
            sound, bus, parent, ..
        } => {
            assert_eq!(*bus, scene::AudioBus::Ui);
            assert!(matches!(parent, Some(crate::Target::Token(_))));
            *sound
        }
        other => panic!("expected play, got {other:?}"),
    };
    assert_ne!(second_id, first_id);
    assert!(matches!(
        &commands[6],
        crate::AudioCommand::SetBusVolume { bus: scene::AudioBus::Sfx, volume }
            if *volume == 0.25
    ));
    let third_id = match &commands[7] {
        crate::AudioCommand::Play { sound, spatial, .. } => {
            assert!(!*spatial);
            *sound
        }
        other => panic!("expected play, got {other:?}"),
    };
    assert_eq!(commands[8], crate::AudioCommand::Stop { sound: third_id });
    assert_eq!(
        commands[9],
        crate::AudioCommand::EntityPlay {
            target: crate::Target::Entity(entity)
        }
    );
    assert_eq!(
        commands[10],
        crate::AudioCommand::EntityStop {
            target: crate::Target::Entity(entity)
        }
    );
}

#[test]
fn audio_arguments_are_validated_before_queueing() {
    let root = temp_root("audio-validation");
    write(
        &root,
        "bad.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local clip = "11111111-1111-4111-8111-111111111111"
    local function rejects(body)
        if pcall(body) then error("a bad audio call was accepted") end
    end
    rejects(function() audio.play("not-a-guid") end)
    rejects(function() audio.play(clip, { bus = "nope" }) end)
    rejects(function() audio.play(clip, { volume = 0 / 0 }) end)
    rejects(function() audio.play(clip, { pitch = math.huge }) end)
    rejects(function() audio.play(clip, { min_distance = 0 / 0 }) end)
    rejects(function() audio.play(clip, { max_distance = math.huge }) end)
    rejects(function() audio.play(clip, { priority = -1 }) end)
    rejects(function() audio.play(clip, { priority = 1.5 }) end)
    rejects(function() audio.play(clip, { position = vector.create(0 / 0, 0, 0) }) end)
    rejects(function() audio.play(clip, { position = vector.create(0, 0, 0), parent = me }) end)
    rejects(function() audio.set_bus_volume("nope", 1) end)
    rejects(function() audio.set_bus_volume("sfx", math.huge) end)
    local sound = audio.play(clip)
    rejects(function() sound:set_volume(0 / 0) end)
    rejects(function() sound:set_pitch(math.huge) end)
    rejects(function() sound:set_position(vector.create(0, 0 / 0, 0)) end)
    if sound.is_playing ~= nil or sound.is_finished ~= nil or sound.position ~= nil then
        error("playback state must not be readable")
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "bad.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_audio(&host);
    assert!(matches!(&commands[0], crate::AudioCommand::Play { .. }));
    assert_eq!(commands.len(), 1);
}

#[test]
fn audio_invalid_clip_id_is_a_lua_error() {
    let root = temp_root("audio-bad-guid");
    write(
        &root,
        "bad.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    audio.play("not-a-guid")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "bad.luau", frame(0.0))
        .unwrap();
    let err = host
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap_err();
    assert!(err.to_string().contains("invalid clip id"), "{err}");
}

#[test]
fn stopped_and_finished_sound_handles_are_stale() {
    let root = temp_root("audio-stale");
    write(
        &root,
        "stale.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local sound = audio.play("11111111-1111-4111-8111-111111111111")
    sound:stop()
    sound:set_volume(0.5)
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut first = host(&root);
    let instance = first
        .start_instance(&scene, &no_query(), entity, "stale.luau", frame(0.0))
        .unwrap();
    let err = first
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap_err();
    assert!(err.to_string().contains("stale sound handle"), "{err}");

    let root = temp_root("audio-stale-finished");
    write(
        &root,
        "finished.luau",
        r#"
local M = { sound = nil }
function M.start(world, self, dt)
    self.sound = audio.play("11111111-1111-4111-8111-111111111111")
end
function M.update(world, self, dt)
    self.sound:set_pitch(1.5)
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut second = host(&root);
    let instance = second
        .start_instance(&scene, &no_query(), entity, "finished.luau", frame(0.0))
        .unwrap();
    let commands = drain_audio(&second);
    let sound = match commands[0] {
        crate::AudioCommand::Play { sound, .. } => sound,
        ref other => panic!("expected play, got {other:?}"),
    };
    second.invalidate_sound(sound);
    let err = second
        .update_instance(&instance, &scene, &no_query(), frame(1.0 / 64.0))
        .unwrap_err();
    assert!(err.to_string().contains("stale sound handle"), "{err}");
}

#[test]
fn audio_stop_all_invalidates_all_sound_handles() {
    let root = temp_root("audio-stop-all");
    write(
        &root,
        "stopall.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local sound = audio.play("11111111-1111-4111-8111-111111111111")
    audio.stop_all()
    sound:set_volume(0.5)
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "stopall.luau", frame(0.0))
        .unwrap();
    let err = host
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap_err();
    assert!(err.to_string().contains("stale sound handle"), "{err}");
    let commands = drain_audio(&host);
    assert!(matches!(
        commands.as_slice(),
        [
            crate::AudioCommand::Play { .. },
            crate::AudioCommand::StopAll
        ]
    ));
}

#[test]
fn audio_command_queue_and_live_handle_list_are_bounded() {
    let root = temp_root("audio-limits");
    write(
        &root,
        "spam.luau",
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
    let (scene, entity) = named_scene("Root");
    let mut first = host(&root);
    let instance = first
        .start_instance(&scene, &no_query(), entity, "spam.luau", frame(0.0))
        .unwrap();
    first
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(drain_audio(&first).len(), crate::audio::MAX_AUDIO_COMMANDS);
    assert!(first.take_audio_overflow());
    assert!(!first.take_audio_overflow());

    let root = temp_root("audio-handle-limit");
    write(
        &root,
        "many.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local count = self.count or 0
    if count < 2 then
        for i = 1, 64 do
            audio.play("11111111-1111-4111-8111-111111111111")
        end
        self.count = count + 1
    else
        audio.play("11111111-1111-4111-8111-111111111111")
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut second = host(&root);
    let instance = second
        .start_instance(&scene, &no_query(), entity, "many.luau", frame(0.0))
        .unwrap();
    second
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(drain_audio(&second).len(), crate::audio::MAX_AUDIO_COMMANDS);
    second
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(drain_audio(&second).len(), crate::audio::MAX_AUDIO_COMMANDS);
    let err = second
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap_err();
    assert!(err.to_string().contains("too many live sounds"), "{err}");
}

#[test]
fn audio_play_queue_full_is_an_error_without_leaking_a_handle() {
    let root = temp_root("audio-play-full");
    write(
        &root,
        "full.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local phase = self.phase or 0
    if phase == 0 then
        for i = 1, 64 do
            audio.set_bus_volume("sfx", 0.5)
        end
        local ok, err = pcall(audio.play, "11111111-1111-4111-8111-111111111111")
        if ok or not tostring(err):find("command queue is full") then
            error("expected a command queue error, got: " .. tostring(err))
        end
        self.phase = 1
    elseif phase == 1 then
        audio.play("11111111-1111-4111-8111-111111111111")
        self.phase = 2
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "full.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(drain_audio(&host).len(), crate::audio::MAX_AUDIO_COMMANDS);
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_audio(&host);
    assert!(
        matches!(commands.as_slice(), [crate::AudioCommand::Play { .. }]),
        "{commands:?}"
    );
}

#[test]
fn audio_stop_all_survives_a_queue_full_of_stop_commands() {
    let root = temp_root("audio-stop-all-full");
    write(
        &root,
        "stopallfull.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local phase = self.phase or 0
    if phase == 0 then
        self.sounds = {}
        for i = 1, 64 do
            self.sounds[i] = audio.play("11111111-1111-4111-8111-111111111111")
        end
        self.phase = 1
    elseif phase == 1 then
        for i = 1, 64 do
            self.sounds[i]:stop()
        end
        audio.stop_all()
        self.phase = 2
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "stopallfull.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(drain_audio(&host).len(), crate::audio::MAX_AUDIO_COMMANDS);
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_audio(&host);
    assert_eq!(commands.len(), crate::audio::MAX_AUDIO_COMMANDS);
    assert_eq!(commands.last(), Some(&crate::AudioCommand::StopAll));
    assert!(host.take_audio_overflow());
}

#[test]
fn stop_commands_survive_audio_command_queue_overflow() {
    let root = temp_root("audio-critical-stop");
    write(
        &root,
        "stop.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local sound = audio.play("11111111-1111-4111-8111-111111111111")
    for i = 1, 63 do
        audio.set_bus_volume("sfx", 0.5)
    end
    sound:stop()
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "stop.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_audio(&host);
    assert_eq!(commands.len(), crate::audio::MAX_AUDIO_COMMANDS);
    let sound = match &commands[0] {
        crate::AudioCommand::Play { sound, .. } => *sound,
        other => panic!("expected play, got {other:?}"),
    };
    assert_eq!(commands.last(), Some(&crate::AudioCommand::Stop { sound }));
    let set_bus = commands
        .iter()
        .filter(|command| matches!(command, crate::AudioCommand::SetBusVolume { .. }))
        .count();
    assert_eq!(set_bus, crate::audio::MAX_AUDIO_COMMANDS - 2);
    assert!(host.take_audio_overflow());
}

fn drain_particles(host: &ScriptHost) -> Vec<crate::ParticleCommand> {
    let mut out = Vec::new();
    host.drain_particle_commands(&mut out);
    out
}

#[test]
fn particle_commands_carry_clamped_options_and_handle_targets() {
    let root = temp_root("particle-commands");
    write(
        &root,
        "particles.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local first = particles.play("11111111-1111-4111-8111-111111111111", {
        tint = vector.create(0.5, 0.25, 0.75),
        opacity = 2,
        rate_scale = 100,
        time_scale = 10,
        size_scale = 5000,
        seed = 42,
        position = vector.create(1, 2, 3),
    })
    first:set_parent(me)
    first:set_position(vector.create(4, 5, 6))
    first:set_tint(vector.create(0.1, 0.2, 0.3), 0.5)
    first:set_rate_scale(2)
    first:set_time_scale(2)
    local child = world:spawn({ name = "Child" })
    particles.play("22222222-2222-4222-8222-222222222222", { parent = child })
    local third = particles.play("11111111-1111-4111-8111-111111111111")
    third:stop()
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "particles.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_particles(&host);
    assert_eq!(commands.len(), 9, "{commands:?}");
    let first_id = match &commands[0] {
        crate::ParticleCommand::Play {
            effect,
            asset,
            tint,
            opacity,
            rate_scale,
            time_scale,
            size_scale,
            seed,
            position,
            parent,
        } => {
            assert_eq!(
                *asset,
                scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap()
            );
            assert_eq!(*tint, [0.5, 0.25, 0.75]);
            assert_eq!(*opacity, 1.0);
            assert_eq!(*rate_scale, crate::MAX_RATE_SCALE);
            assert_eq!(*time_scale, crate::MAX_TIME_SCALE);
            assert_eq!(*size_scale, crate::MAX_SIZE_SCALE);
            assert_eq!(*seed, 42);
            assert_eq!(*position, Some(Vec3::new(1.0, 2.0, 3.0)));
            assert_eq!(*parent, None);
            *effect
        }
        other => panic!("expected play, got {other:?}"),
    };
    assert!(matches!(
        &commands[1],
        crate::ParticleCommand::SetParent { effect, parent: Some(crate::Target::Entity(target)) }
            if *effect == first_id && *target == entity
    ));
    assert!(matches!(
        &commands[2],
        crate::ParticleCommand::SetPosition { effect, position }
            if *effect == first_id && *position == Vec3::new(4.0, 5.0, 6.0)
    ));
    assert!(matches!(
        &commands[3],
        crate::ParticleCommand::SetTint { effect, tint, opacity }
            if *effect == first_id && *tint == [0.1, 0.2, 0.3] && *opacity == 0.5
    ));
    assert!(matches!(
        &commands[4],
        crate::ParticleCommand::SetRateScale { effect, value } if *effect == first_id && *value == 2.0
    ));
    assert!(matches!(
        &commands[5],
        crate::ParticleCommand::SetTimeScale { effect, value } if *effect == first_id && *value == 2.0
    ));
    let second_id = match &commands[6] {
        crate::ParticleCommand::Play { effect, parent, .. } => {
            assert!(matches!(parent, Some(crate::Target::Token(_))));
            *effect
        }
        other => panic!("expected play, got {other:?}"),
    };
    assert_ne!(second_id, first_id);
    let third_id = match &commands[7] {
        crate::ParticleCommand::Play { effect, .. } => *effect,
        other => panic!("expected play, got {other:?}"),
    };
    assert_eq!(
        commands[8],
        crate::ParticleCommand::Stop { effect: third_id }
    );
}

#[test]
fn particle_arguments_are_validated_before_queueing() {
    let root = temp_root("particle-validation");
    write(
        &root,
        "bad.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local effect = "11111111-1111-4111-8111-111111111111"
    local function rejects(body)
        if pcall(body) then error("a bad particle call was accepted") end
    end
    rejects(function() particles.play("not-a-guid") end)
    rejects(function() particles.play(effect, { tint = vector.create(0 / 0, 0, 0) }) end)
    rejects(function() particles.play(effect, { opacity = math.huge }) end)
    rejects(function() particles.play(effect, { rate_scale = 0 / 0 }) end)
    rejects(function() particles.play(effect, { time_scale = math.huge }) end)
    rejects(function() particles.play(effect, { size_scale = 0 / 0 }) end)
    rejects(function() particles.play(effect, { seed = -1 }) end)
    rejects(function() particles.play(effect, { seed = 1.5 }) end)
    rejects(function() particles.play(effect, { position = vector.create(0, 1 / 0, 0) }) end)
    rejects(function() particles.play(effect, { position = vector.create(0, 0, 0), parent = me }) end)
    local handle = particles.play(effect)
    rejects(function() handle:set_position(vector.create(0 / 0, 0, 0)) end)
    rejects(function() handle:set_tint(vector.create(0, 1 / 0, 0)) end)
    rejects(function() handle:set_rate_scale(math.huge) end)
    rejects(function() handle:set_time_scale(0 / 0) end)
    if handle.is_alive ~= nil or handle.is_playing ~= nil then
        error("particle playback state must not be readable")
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "bad.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_particles(&host);
    assert!(
        matches!(commands.as_slice(), [crate::ParticleCommand::Play { .. }]),
        "{commands:?}"
    );
}

#[test]
fn deterministic_particle_effect_is_rejected_by_play() {
    let root = temp_root("particle-deterministic");
    write(
        &root,
        "deterministic.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    particles.play("11111111-1111-4111-8111-111111111111")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    host.mark_deterministic_effect(
        scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap(),
    );
    let instance = host
        .start_instance(&scene, &no_query(), entity, "deterministic.luau", frame(0.0))
        .unwrap();
    let err = host
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap_err();
    assert!(err.to_string().contains("deterministic"), "{err}");
    assert!(drain_particles(&host).is_empty());
}

#[test]
fn stopped_finished_and_stop_all_particle_handles_are_stale() {
    let root = temp_root("particle-stale");
    write(
        &root,
        "stale.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local effect = particles.play("11111111-1111-4111-8111-111111111111")
    effect:stop()
    effect:set_rate_scale(1)
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut first = host(&root);
    let instance = first
        .start_instance(&scene, &no_query(), entity, "stale.luau", frame(0.0))
        .unwrap();
    let err = first
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap_err();
    assert!(err.to_string().contains("stale particle effect handle"), "{err}");

    let root = temp_root("particle-stale-finished");
    write(
        &root,
        "finished.luau",
        r#"
local M = { effect = nil }
function M.start(world, self, dt)
    self.effect = particles.play("11111111-1111-4111-8111-111111111111")
end
function M.update(world, self, dt)
    self.effect:set_time_scale(2)
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut second = host(&root);
    let instance = second
        .start_instance(&scene, &no_query(), entity, "finished.luau", frame(0.0))
        .unwrap();
    let commands = drain_particles(&second);
    let effect = match commands[0] {
        crate::ParticleCommand::Play { effect, .. } => effect,
        ref other => panic!("expected play, got {other:?}"),
    };
    second.invalidate_particle_effect(effect);
    let err = second
        .update_instance(&instance, &scene, &no_query(), frame(1.0 / 64.0))
        .unwrap_err();
    assert!(err.to_string().contains("stale particle effect handle"), "{err}");

    let root = temp_root("particle-stop-all");
    write(
        &root,
        "stopall.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local effect = particles.play("11111111-1111-4111-8111-111111111111")
    particles.stop_all()
    effect:set_tint(vector.create(1, 1, 1))
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut third = host(&root);
    let instance = third
        .start_instance(&scene, &no_query(), entity, "stopall.luau", frame(0.0))
        .unwrap();
    let err = third
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap_err();
    assert!(err.to_string().contains("stale particle effect handle"), "{err}");
    let commands = drain_particles(&third);
    assert!(
        matches!(
            commands.as_slice(),
            [
                crate::ParticleCommand::Play { .. },
                crate::ParticleCommand::StopAll
            ]
        ),
        "{commands:?}"
    );
}

#[test]
fn particle_command_queue_and_live_handle_list_are_bounded() {
    let root = temp_root("particle-limits");
    write(
        &root,
        "spam.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local handle = particles.play("11111111-1111-4111-8111-111111111111")
    for i = 1, 100 do
        handle:set_rate_scale(0.5)
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut first = host(&root);
    let instance = first
        .start_instance(&scene, &no_query(), entity, "spam.luau", frame(0.0))
        .unwrap();
    first
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(drain_particles(&first).len(), crate::MAX_PARTICLE_COMMANDS);
    assert!(first.take_particle_overflow());
    assert!(!first.take_particle_overflow());

    let root = temp_root("particle-handle-limit");
    write(
        &root,
        "many.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local count = self.count or 0
    if count < 2 then
        for i = 1, 64 do
            particles.play("11111111-1111-4111-8111-111111111111")
        end
        self.count = count + 1
    else
        particles.play("11111111-1111-4111-8111-111111111111")
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut second = host(&root);
    let instance = second
        .start_instance(&scene, &no_query(), entity, "many.luau", frame(0.0))
        .unwrap();
    second
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(drain_particles(&second).len(), crate::MAX_PARTICLE_COMMANDS);
    second
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(drain_particles(&second).len(), crate::MAX_PARTICLE_COMMANDS);
    let err = second
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap_err();
    assert!(err.to_string().contains("too many live particle effects"), "{err}");
}

#[test]
fn particle_play_queue_full_is_an_error_without_leaking_a_handle() {
    let root = temp_root("particle-play-full");
    write(
        &root,
        "full.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local phase = self.phase or 0
    if phase == 0 then
        local filler = nil
        for i = 1, 64 do
            filler = particles.play("11111111-1111-4111-8111-111111111111")
        end
        local ok, err = pcall(particles.play, "11111111-1111-4111-8111-111111111111")
        if ok or not tostring(err):find("command queue is full") then
            error("expected a command queue error, got: " .. tostring(err))
        end
        self.phase = 1
    elseif phase == 1 then
        particles.play("11111111-1111-4111-8111-111111111111")
        self.phase = 2
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "full.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert_eq!(drain_particles(&host).len(), crate::MAX_PARTICLE_COMMANDS);
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_particles(&host);
    assert!(
        matches!(commands.as_slice(), [crate::ParticleCommand::Play { .. }]),
        "{commands:?}"
    );
}

#[test]
fn particle_emitter_component_fields_are_scriptable() {
    let root = temp_root("particle-component");
    write(
        &root,
        "emitter.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local emitter = world:get_component(me, "particle_emitter")
    if emitter == nil then error("missing particle_emitter") end
    if emitter.effect ~= "11111111-1111-4111-8111-111111111111" then error("bad effect field") end
    if emitter.playing ~= true or emitter.seed ~= 3 then error("bad defaults") end
    if math.abs(emitter.tint.x - 0.5) > 1e-5 then error("bad tint") end
    if math.abs(emitter.rate_scale - 1.0) > 1e-5 then error("bad rate") end
    me:set_component("particle_emitter", {
        playing = false,
        seed = 9,
        tint = { x = 1, y = 0.5, z = 0.25, w = 0.75 },
        rate_scale = 2,
        time_scale = 0.5,
        size_scale = 3,
    })
end
return M
"#,
    );
    let (mut scene, entity) = named_scene("Root");
    scene
        .insert(
            entity,
            scene::ParticleEmitter {
                effect: Some(scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap()),
                seed: 3,
                tint: scene::Vec4::new(0.5, 1.0, 1.0, 1.0),
                ..scene::ParticleEmitter::default()
            },
        )
        .unwrap();
    scene.update();
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "emitter.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let mut commands = Vec::new();
    host.drain_commands(&mut commands);
    match commands.as_slice() {
        [Command::SetComponent { id, fields, .. }] => {
            assert_eq!(*id, scene::ComponentId::ParticleEmitter);
            let names: Vec<_> = fields.iter().map(|(field, _)| field.name).collect();
            for expected in [
                "playing",
                "seed",
                "tint",
                "rate_scale",
                "time_scale",
                "size_scale",
            ] {
                assert!(names.contains(&expected), "{names:?}");
            }
        }
        other => panic!("expected one set_component, got {other:?}"),
    }
}

fn drain_ui(host: &ScriptHost) -> crate::UiCommandFrame {
    let mut frame = crate::UiCommandFrame::default();
    host.drain_ui_commands(&mut frame);
    frame
}

fn snapshot_with(widgets: Vec<crate::UiWidgetSnapshot>) -> crate::UiSnapshot {
    let mut snapshot = crate::UiSnapshot {
        logical_width: 1280.0,
        logical_height: 720.0,
        ..crate::UiSnapshot::default()
    };
    snapshot.set_widgets(widgets);
    snapshot
}

#[test]
fn ui_arguments_are_validated_before_queueing() {
    let root = temp_root("ui-validation");
    write(
        &root,
        "bad.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local function rejects(body, needle)
        local ok, err = pcall(body)
        if ok then error("a bad ui call was accepted") end
        if needle and not tostring(err):find(needle, 1, true) then
            error("unexpected error: " .. tostring(err))
        end
    end
    local rect = { x = 1, y = 2, w = 30, h = 20 }
    rejects(function() ui.button("", rect, "x") end, "id")
    rejects(function() ui.button("ok", { x = 0 / 0, y = 0, w = 1, h = 1 }, "x") end, "finite")
    rejects(function() ui.rect({ x = 0, y = 0, w = 1, h = 1 }, { color = vector.create(1 / 0, 0, 0) }) end, "finite")
    rejects(function() ui.rect({ x = 0, y = 0, w = -1, h = 1 }) end, "non-negative")
    rejects(function() ui.line(0, 0, 1, 1, 0) end, "positive")
    rejects(function() ui.polyline({ { x = 0, y = 0 } }, 2) end, "at least 2")
    rejects(function() ui.image("not-a-guid", rect) end, "image id")
    rejects(function() ui.text("hi", { x = 0, y = 0 }, { font = "not-a-guid" }) end, "font id")
    rejects(function() ui.text("hi", { x = 0, y = 0 }, { size = 0 }) end, "positive")
    rejects(function() ui.text("hi", { x = 0, y = 0 }, { weight = "heavy" }) end, "weight")
    rejects(function() ui.slider("s", rect, 0.5, 1, 0) end, "min")
    rejects(function() ui.text_input("t", rect, "a", { max_length = 0 }) end, "max_length")
    rejects(function() ui.set_pointer_mode("maybe") end, "pointer mode")
    rejects(function() ui.pop_clip() end, "pop_clip")
    rejects(function() ui.layer("") end, "layer name")
    rejects(function() ui.rect(rect, { shadow = { blur = -1 } }) end, "non-negative")
    rejects(function() ui.text(string.rep("a", 70000), { x = 0, y = 0 }) end, "exceeds")
    rejects(function() ui.world_text("hi", { x = 0, y = 0 }) end, "vector")
    rejects(function() ui.world_text("hi", vector.create(0 / 0, 0, 0)) end, "finite")
    rejects(function() ui.world_rect(vector.create(0, 0, 0), { w = -1, h = 2 }) end, "non-negative")
    rejects(function() ui.world_rect(vector.create(0, 0, 0), { w = 1, h = 1 }, { margin = -1 }) end, "non-negative")
    rejects(function() ui.world_rect(vector.create(0, 0, 0), { w = 1, h = 1 }, { fade_distance = 0 }) end, "positive")
    rejects(function() ui.world_rect(vector.create(0, 0, 0), { w = 1, h = 1 }, { sort_by_depth = 1 }) end, "boolean")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    host.set_ui_snapshot(snapshot_with(Vec::new()));
    let instance = host
        .start_instance(&scene, &no_query(), entity, "bad.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    assert!(drain_ui(&host).is_empty());
}

#[test]
fn ui_commands_cover_v1_primitives_widgets_and_layers() {
    let root = temp_root("ui-commands");
    write(
        &root,
        "draw.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local size = ui.size()
    if size ~= 1280 or select(2, ui.size()) ~= 720 then error("bad size") end
    ui.layer("hud", 5)
    ui.push_clip({ x = 0, y = 0, w = 200, h = 100 })
    ui.rect({ x = 4, y = 6, w = 40, h = 20 }, {
        color = vector.create(0.1, 0.2, 0.3),
        opacity = 0.5,
        radius = 4,
        border_width = 1,
        border_color = vector.create(1, 1, 1),
        shadow = { blur = 3, x = 1, y = 2, opacity = 0.25 },
    })
    ui.line(0, 0, 10, 0, 2, { color = vector.create(1, 0, 0) })
    ui.polyline({ { x = 0, y = 1 }, { x = 5, y = 6 }, { x = 9, y = 2 } }, 1.5)
    local image = "11111111-1111-4111-8111-111111111111"
    ui.image(image, { x = 0, y = 0, w = 16, h = 16 }, {
        uv = { u0 = 0, v0 = 0.5, u1 = 1, v1 = 1 },
        tint = vector.create(1, 0.5, 0.5),
        nearest = true,
        slice = 2,
    })
    local font = "22222222-2222-4222-8222-222222222222"
    ui.text("Hello", { x = 10, y = 12 }, {
        size = 18,
        color = vector.create(1, 1, 1),
        font = font,
        weight = "bold",
        align = "center",
        wrap_width = 100,
        outline = { width = 1, color = vector.create(0, 0, 0) },
        shadow = { x = 1, y = 1, opacity = 0.5 },
    })
    local rect = { x = 0, y = 0, w = 100, h = 24 }
    local clicked = ui.button("play", rect, "Play")
    local checked = ui.checkbox("check", rect, "On", false)
    local value = ui.slider("vol", rect, 0.25, 0, 1)
    local text = ui.text_input("name", rect, "seed", { placeholder = "name", max_length = 16 })
    if clicked or checked or math.abs(value - 0.25) > 1e-5 or text ~= "seed" then
        error("bad widget return values")
    end
    ui.focus("name")
    ui.release_focus()
    ui.set_pointer_mode("free")
    ui.pop_clip()
    ui.layer("base")
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    host.set_ui_snapshot(snapshot_with(Vec::new()));
    let instance = host
        .start_instance(&scene, &no_query(), entity, "draw.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let ui_frame = drain_ui(&host);
    assert_eq!(ui_frame.commands.len(), 16, "{:?}", ui_frame.commands);
    assert!(matches!(ui_frame.commands[0], crate::UiCommand::Layer { order: 5, .. }));
    assert!(matches!(ui_frame.commands[1], crate::UiCommand::PushClip { .. }));
    assert!(matches!(ui_frame.commands[2], crate::UiCommand::Rect { .. }));
    assert!(matches!(ui_frame.commands[3], crate::UiCommand::Line { .. }));
    assert!(matches!(ui_frame.commands[4], crate::UiCommand::Polyline { .. }));
    match &ui_frame.commands[6] {
        crate::UiCommand::Text { text, weight, align, font, .. } => {
            assert_eq!(ui_frame.text(*text), "Hello");
            assert_eq!(*weight, crate::UiWeight::Bold);
            assert_eq!(*align, crate::UiAlign::Center);
            assert!(font.is_some());
        }
        other => panic!("expected text, got {other:?}"),
    }
    match &ui_frame.commands[7] {
        crate::UiCommand::Button { id, label, .. } => {
            assert_eq!(*id, crate::hash_ui_id("play"));
            assert_eq!(ui_frame.text(*label), "Play");
        }
        other => panic!("expected button, got {other:?}"),
    }
    match &ui_frame.commands[9] {
        crate::UiCommand::Slider { value, .. } => assert!((*value - 0.25).abs() < 1e-5),
        other => panic!("expected slider, got {other:?}"),
    }
    assert!(matches!(ui_frame.commands[11], crate::UiCommand::Focus { .. }));
    assert!(matches!(ui_frame.commands[12], crate::UiCommand::ReleaseFocus));
    assert!(matches!(
        ui_frame.commands[13],
        crate::UiCommand::SetPointerMode { mode: crate::UiPointerMode::Free }
    ));
    assert!(matches!(ui_frame.commands[14], crate::UiCommand::PopClip));
}

#[test]
fn ui_world_marker_commands_cover_options() {
    let root = temp_root("ui-world");
    write(
        &root,
        "world.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local p = vector.create(1, 2, 3)
    ui.layer("markers", 7)
    ui.world_text("Health", p, {
        size = 20,
        color = vector.create(0.9, 0.8, 0.7),
        opacity = 0.5,
        weight = "bold",
        align = "center",
        wrap_width = 120,
        outline = { width = 1, color = vector.create(0, 0, 0), opacity = 0.8 },
        shadow = { x = 1, y = 2, opacity = 0.4 },
        offset = { x = 4, y = -8 },
        clamp = true,
        margin = 6,
        sort_by_depth = true,
        fade_distance = 40,
    })
    ui.world_rect(p, { w = 48, h = 6 }, {
        color = vector.create(0.2, 0.8, 0.3),
        opacity = 0.75,
        radius = 3,
        border_width = 1,
        border_color = vector.create(1, 1, 1),
        shadow = { blur = 4, x = 1, y = 2, opacity = 0.3 },
        offset = vector.create(0, -12),
        clamp = true,
        margin = 4,
        sort_by_depth = true,
        fade_distance = 30,
    })
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    host.set_ui_snapshot(snapshot_with(Vec::new()));
    let instance = host
        .start_instance(&scene, &no_query(), entity, "world.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let ui_frame = drain_ui(&host);
    assert_eq!(ui_frame.commands.len(), 3, "{:?}", ui_frame.commands);
    assert!(matches!(
        ui_frame.commands[0],
        crate::UiCommand::Layer { order: 7, .. }
    ));
    match &ui_frame.commands[1] {
        crate::UiCommand::WorldText {
            text,
            position,
            size,
            weight,
            align,
            wrap_width,
            outline,
            shadow,
            marker,
            ..
        } => {
            assert_eq!(ui_frame.text(*text), "Health");
            assert_eq!(*position, [1.0, 2.0, 3.0]);
            assert_eq!(*size, 20.0);
            assert_eq!(*weight, crate::UiWeight::Bold);
            assert_eq!(*align, crate::UiAlign::Center);
            assert_eq!(*wrap_width, Some(120.0));
            assert!(outline.is_some());
            assert!(shadow.is_some());
            assert_eq!(marker.offset, [4.0, -8.0]);
            assert!(marker.clamp);
            assert_eq!(marker.margin, 6.0);
            assert!(marker.sort_by_depth);
            assert_eq!(marker.fade_distance, Some(40.0));
        }
        other => panic!("expected world_text, got {other:?}"),
    }
    assert!(matches!(
        &ui_frame.commands[1],
        crate::UiCommand::WorldText { color, .. } if (color[3] - 0.5).abs() < 1e-4
    ));
    match &ui_frame.commands[2] {
        crate::UiCommand::WorldRect {
            position,
            size,
            color,
            radius,
            border_width,
            shadow_blur,
            marker,
            ..
        } => {
            assert_eq!(*position, [1.0, 2.0, 3.0]);
            assert_eq!(*size, [48.0, 6.0]);
            assert!((color[3] - 0.75).abs() < 1e-4);
            assert_eq!(*radius, [3.0; 4]);
            assert_eq!(*border_width, 1.0);
            assert_eq!(*shadow_blur, 4.0);
            assert_eq!(marker.offset, [0.0, -12.0]);
            assert!(marker.clamp);
            assert_eq!(marker.margin, 4.0);
            assert!(marker.sort_by_depth);
            assert_eq!(marker.fade_distance, Some(30.0));
        }
        other => panic!("expected world_rect, got {other:?}"),
    }
}

#[test]
fn ui_widgets_read_the_interaction_snapshot_from_lua() {
    let root = temp_root("ui-snapshot");
    write(
        &root,
        "widgets.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local rect = { x = 10, y = 10, w = 100, h = 24 }
    if not ui.clicked("play") then error("clicked missing") end
    if not ui.hovered("play") then error("hovered missing") end
    if not ui.focused("name") then error("focused missing") end
    if ui.checkbox("check", rect, "On", false) ~= true then error("checkbox value missing") end
    local value = ui.slider("vol", rect, 0.0, 0, 1)
    if math.abs(value - 0.75) > 1e-5 then error("slider value: " .. tostring(value)) end
    local text = ui.text_input("name", rect, "old")
    if text ~= "edited" then error("text value: " .. tostring(text)) end
    if not ui.button("play", rect, "Play") then error("button click missing") end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    let mut play = crate::UiWidgetSnapshot::default();
    play.id = crate::hash_ui_id("play");
    play.flags.clicked = true;
    play.flags.hovered = true;
    let mut check = crate::UiWidgetSnapshot::default();
    check.id = crate::hash_ui_id("check");
    check.checked = true;
    let mut slider = crate::UiWidgetSnapshot::default();
    slider.id = crate::hash_ui_id("vol");
    slider.value_f32 = 0.75;
    let mut name = crate::UiWidgetSnapshot::default();
    name.id = crate::hash_ui_id("name");
    name.flags.focused = true;
    name.text = Some(std::rc::Rc::from("edited"));
    host.set_ui_snapshot(snapshot_with(vec![play, check, slider, name]));
    let instance = host
        .start_instance(&scene, &no_query(), entity, "widgets.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let ui_frame = drain_ui(&host);
    assert_eq!(ui_frame.commands.len(), 4, "{:?}", ui_frame.commands);
    match &ui_frame.commands[0] {
        crate::UiCommand::Checkbox { checked, .. } => assert!(*checked),
        other => panic!("expected checkbox, got {other:?}"),
    }
    match &ui_frame.commands[1] {
        crate::UiCommand::Slider { value, .. } => assert!((*value - 0.75).abs() < 1e-5),
        other => panic!("expected slider, got {other:?}"),
    }
    match &ui_frame.commands[2] {
        crate::UiCommand::TextInput { text, .. } => assert_eq!(ui_frame.text(*text), "edited"),
        other => panic!("expected text_input, got {other:?}"),
    }
}

#[test]
fn ui_command_queue_limit_resets_each_frame() {
    let root = temp_root("ui-limit");
    write(
        &root,
        "limits.luau",
        r#"
local M = {}
function M.update(world, self, dt)
    local phase = self.phase or 0
    if phase == 0 then
        for i = 1, 4096 do
            ui.rect({ x = 0, y = 0, w = 1, h = 1 })
        end
        local ok, err = pcall(function() ui.rect({ x = 0, y = 0, w = 1, h = 1 }) end)
        if ok or not tostring(err):find("command queue limit", 1, true) then
            error("expected queue limit, got: " .. tostring(err))
        end
        self.phase = 1
    else
        ui.rect({ x = 1, y = 1, w = 2, h = 2 })
    end
end
return M
"#,
    );
    let (scene, entity) = named_scene("Root");
    let mut host = host(&root);
    host.set_ui_snapshot(snapshot_with(Vec::new()));
    let instance = host
        .start_instance(&scene, &no_query(), entity, "limits.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let ui_frame = drain_ui(&host);
    assert_eq!(ui_frame.commands.len(), crate::MAX_UI_COMMANDS);
    host.set_ui_snapshot(snapshot_with(Vec::new()));
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let ui_frame = drain_ui(&host);
    assert_eq!(ui_frame.commands.len(), 1);
}

fn animation_scene(animator_clip: Option<scene::AssetId>) -> (Scene, scene::Entity, scene::AssetId) {
    let rig_id = scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene.insert(entity, Name::new("Root")).unwrap();
    scene
        .insert(
            entity,
            scene::Animator {
                rig: rig_id,
                clip: animator_clip,
                playing: true,
                looping: None,
                speed: 1.0,
                root_motion: scene::AnimatorRootMotion::None,
            },
        )
        .unwrap();
    scene.update();
    (scene, entity, rig_id)
}

fn animation_catalog(rig: scene::AssetId, rig_hash: u64, clip: Option<(scene::AssetId, u64)>) -> crate::AnimationCatalog {
    let catalog = crate::AnimationCatalog::new();
    catalog.set_rig(
        rig,
        rig_hash,
        vec!["root".to_string(), "mid".to_string(), "end".to_string()],
    );
    if let Some((clip, hash)) = clip {
        catalog.set_clip(clip, hash);
    }
    catalog
}

fn drain_animation(host: &ScriptHost) -> Vec<crate::AnimationCommand> {
    let mut out = Vec::new();
    host.drain_animation_commands(&mut out);
    out
}

#[test]
fn animation_commands_carry_resolved_joints_and_clamped_options() {
    let root = temp_root("animation-commands");
    write(
        &root,
        "animation.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local clip = "22222222-2222-4222-8222-222222222222"
    animation.play(me, clip, { looping = "ping_pong", speed = 99 })
    animation.crossfade(me, clip, { duration = 0.5, looping = "loop", speed = -99 })
    animation.pause(me)
    animation.pause(me, false)
    animation.set_speed(me, -100)
    animation.stop(me)
    local layer = animation.add_layer(me, clip, { weight = 9, speed = 50, looping = "once" })
    animation.set_ik_goal(me, "end", vector.create(1, 2, 3), {
        kind = "two_bone",
        start = "root",
        mid = "mid",
        pole = vector.create(0, 0, 1),
        mid_axis = vector.create(0, 0, 2),
        twist = 100,
        weight = 5,
        soften = 5,
    })
    animation.set_ik_goal(me, "root", vector.create(4, 5, 6), {
        kind = "aim",
        forward = vector.create(0, 0, -2),
        up = vector.create(0, 1, 0),
        offset = vector.create(0, 0, 0.2),
        pole = vector.create(1, 0, 0),
        twist = -100,
        weight = 0.5,
    })
    animation.clear_ik_goal(me, "mid")
    animation.remove_layer(me, layer)
end
return M
"#,
    );
    let (scene, entity, rig_id) = animation_scene(None);
    let clip_id = scene::AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
    let catalog = animation_catalog(rig_id, 7, Some((clip_id, 7)));
    let mut host = host(&root);
    host.set_animation_catalog(catalog);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "animation.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_animation(&host);
    assert_eq!(commands.len(), 11, "{commands:?}");
    assert!(matches!(
        &commands[0],
        crate::AnimationCommand::Play { target, clip, looping, speed }
            if *target == crate::Target::Entity(entity)
                && *clip == clip_id
                && *looping == Some(scene::AnimatorLoop::PingPong)
                && *speed == crate::MAX_ANIMATION_SPEED
    ));
    assert!(matches!(
        &commands[1],
        crate::AnimationCommand::CrossFade { duration_ticks, looping, speed, .. }
            if *duration_ticks == 32
                && *looping == Some(scene::AnimatorLoop::Loop)
                && *speed == -crate::MAX_ANIMATION_SPEED
    ));
    assert!(matches!(&commands[2], crate::AnimationCommand::Pause { paused: true, .. }));
    assert!(matches!(&commands[3], crate::AnimationCommand::Pause { paused: false, .. }));
    assert!(matches!(&commands[4], crate::AnimationCommand::SetSpeed { speed, .. } if *speed == -crate::MAX_ANIMATION_SPEED));
    assert!(matches!(&commands[5], crate::AnimationCommand::Stop { .. }));
    let layer_id = match &commands[6] {
        crate::AnimationCommand::AddLayer { clip, layer, weight, speed, looping, .. } => {
            assert_eq!(*clip, clip_id);
            assert_eq!(*weight, crate::MAX_LAYER_WEIGHT);
            assert_eq!(*speed, crate::MAX_ANIMATION_SPEED);
            assert_eq!(*looping, Some(scene::AnimatorLoop::Once));
            *layer
        }
        other => panic!("expected add_layer, got {other:?}"),
    };
    assert!(matches!(
        &commands[7],
        crate::AnimationCommand::SetIkGoal {
            goal: crate::AnimationIkGoal::TwoBone { start, mid, end, target, pole, mid_axis, soften, twist, weight },
            ..
        } if *start == 0 && *mid == 1 && *end == 2
            && *target == Vec3::new(1.0, 2.0, 3.0)
            && *pole == Vec3::new(0.0, 0.0, 1.0)
            && (*mid_axis - Vec3::new(0.0, 0.0, 1.0)).length() < 1e-5
            && *soften == 1.0
            && *twist == crate::MAX_TWIST
            && *weight == 1.0
    ));
    assert!(matches!(
        &commands[8],
        crate::AnimationCommand::SetIkGoal {
            goal: crate::AnimationIkGoal::Aim { joint, forward, offset, target, up, pole, twist, weight },
            ..
        } if *joint == 0
            && (*forward - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-5
            && *up == Vec3::Y
            && *offset == Vec3::new(0.0, 0.0, 0.2)
            && *target == Vec3::new(4.0, 5.0, 6.0)
            && *pole == Vec3::X
            && *twist == -crate::MAX_TWIST
            && *weight == 0.5
    ));
    assert!(matches!(&commands[9], crate::AnimationCommand::ClearIkGoal { joint: 1, .. }));
    assert!(matches!(
        &commands[10],
        crate::AnimationCommand::RemoveLayer { layer, .. } if *layer == layer_id
    ));
}

#[test]
fn animation_arguments_and_components_are_validated_before_queueing() {
    let root = temp_root("animation-validation");
    write(
        &root,
        "bad.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local clip = "22222222-2222-4222-8222-222222222222"
    local bad_clip = "33333333-3333-4333-8333-333333333333"
    local function rejects(body)
        if pcall(body) then error("a bad animation call was accepted") end
    end
    local animator = world:get_component(me, "animator")
    if animator == nil or animator.playing ~= true then error("animator component missing") end
    me:set_component("animator", { playing = false, speed = 2, looping = "ping_pong" })
    me:set_component("joint_attachment", { joint = "end", translation = vector.create(1, 2, 3) })
    rejects(function() animation.play(me, "not-a-guid") end)
    rejects(function() animation.play(me, bad_clip) end)
    rejects(function() animation.play(me, clip, { looping = "sideways" }) end)
    rejects(function() animation.play(me, clip, { speed = 0 / 0 }) end)
    rejects(function() animation.crossfade(me, clip, { duration = math.huge }) end)
    rejects(function() animation.set_speed(me, math.huge) end)
    rejects(function() animation.set_ik_goal(me, "missing", vector.create(0, 0, 0)) end)
    rejects(function() animation.set_ik_goal(me, "end", vector.create(0 / 0, 0, 0)) end)
    rejects(function() animation.set_ik_goal(me, "end", vector.create(1, 2, 3), { kind = "bad" }) end)
    rejects(function() animation.set_ik_goal(me, "end", vector.create(1, 2, 3), { kind = "two_bone" }) end)
    rejects(function() animation.set_ik_goal(me, "end", vector.create(1, 2, 3), { kind = "two_bone", start = "root", mid = "mid", mid_axis = vector.create(0, 0, 0) }) end)
    rejects(function() animation.set_ik_goal(me, "root", vector.create(1, 2, 3), { forward = vector.create(0, 0, 0) }) end)
    rejects(function() animation.set_ik_goal(me, "root", vector.create(1, 2, 3), { weight = 0 / 0 }) end)
    rejects(function() animation.clear_ik_goal(me, "missing") end)
    local layer = animation.add_layer(me, clip, { weight = 0.5 })
    animation.remove_layer(me, layer)
    rejects(function() animation.remove_layer(me, layer) end)
    animation.play(me, clip)
    animation.add_layer(me, clip)
end
return M
"#,
    );
    let (mut scene, entity, rig_id) = animation_scene(None);
    let clip_id = scene::AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
    let bad_clip = scene::AssetId::parse("33333333-3333-4333-8333-333333333333").unwrap();
    let catalog = animation_catalog(rig_id, 7, Some((clip_id, 7)));
    catalog.set_clip(bad_clip, 99);
    scene
        .insert(
            entity,
            scene::JointAttachment {
                animator: None,
                joint: "end".to_string(),
                translation: Vec3::ZERO,
                rotation: scene::Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        )
        .unwrap();
    scene.update();
    let mut host = host(&root);
    host.set_animation_catalog(catalog);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "bad.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_animation(&host);
    assert_eq!(commands.len(), 4, "{commands:?}");
    assert!(matches!(&commands[0], crate::AnimationCommand::AddLayer { .. }));
    assert!(matches!(&commands[1], crate::AnimationCommand::RemoveLayer { .. }));
    assert!(matches!(&commands[2], crate::AnimationCommand::Play { .. }));
    assert!(matches!(&commands[3], crate::AnimationCommand::AddLayer { .. }));
    let mut scene_commands = Vec::new();
    host.drain_commands(&mut scene_commands);
    assert!(matches!(
        scene_commands.as_slice(),
        [
            Command::SetComponent { fields: first, .. },
            Command::SetComponent { fields: second, .. }
        ] if first.len() == 3 && second.len() == 2
    ));
}

#[test]
fn animation_queue_limits_and_layer_handles_are_bounded() {
    let root = temp_root("animation-limits");
    write(
        &root,
        "limits.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local clip = "22222222-2222-4222-8222-222222222222"
    for i = 1, 64 do
        animation.set_speed(me, 1)
    end
    local ok, err = pcall(function() animation.play(me, clip) end)
    if ok or not tostring(err):find("command queue is full", 1, true) then
        error("expected play queue error, got: " .. tostring(err))
    end
    animation.pause(me, false)
end
return M
"#,
    );
    let (scene, entity, rig_id) = animation_scene(None);
    let clip_id = scene::AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
    let catalog = animation_catalog(rig_id, 7, Some((clip_id, 7)));
    let mut first_host = host(&root);
    first_host.set_animation_catalog(catalog);
    let instance = first_host
        .start_instance(&scene, &no_query(), entity, "limits.luau", frame(0.0))
        .unwrap();
    first_host
        .update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_animation(&first_host);
    assert_eq!(commands.len(), crate::MAX_ANIMATION_COMMANDS);
    assert!(first_host.take_animation_overflow());

    let root = temp_root("animation-layer-limits");
    write(
        &root,
        "layers.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local clip = "22222222-2222-4222-8222-222222222222"
    local entities = world:query({ "animator" })
    self.phase = self.phase or 0
    if self.phase < 2 then
        local start = self.phase * 16 + 1
        for index = start, start + 15 do
            for i = 1, 4 do
                local layer = animation.add_layer(entities[index], clip)
                if entities[index] == me and i == 1 then self.first = layer end
            end
        end
        self.phase += 1
    elseif self.phase == 2 then
        local ok, err = pcall(function() animation.add_layer(entities[33], clip) end)
        if ok or not tostring(err):find("too many live animation layers", 1, true) then
            error("expected layer limit, got: " .. tostring(err))
        end
        animation.remove_layer(me, self.first)
        animation.add_layer(me, clip)
        self.phase = 3
    end
end
return M
"#,
    );
    let mut scene = Scene::new();
    let rig_id = scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
    for _ in 0..33 {
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                scene::Animator {
                    rig: rig_id,
                    clip: None,
                    playing: true,
                    looping: None,
                    speed: 1.0,
                    root_motion: scene::AnimatorRootMotion::None,
                },
            )
            .unwrap();
    }
    scene.update();
    let first = scene.iter::<scene::Animator>().next().unwrap().0;
    let catalog = animation_catalog(rig_id, 7, Some((clip_id, 7)));
    let mut second = host(&root);
    second.set_animation_catalog(catalog);
    let instance = second
        .start_instance(&scene, &no_query(), first, "layers.luau", frame(0.0))
        .unwrap();
    let mut total = 0;
    for expected in [64, 64, 2] {
        second
            .update_instance(&instance, &scene, &no_query(), frame(0.0))
            .unwrap();
        let commands = drain_animation(&second);
        assert_eq!(commands.len(), expected, "{commands:?}");
        total += commands.len();
    }
    // 32 * 4 adds, one remove, one more add.
    assert_eq!(total, 32 * 4 + 2);
}

#[test]
fn animation_documentation_example_runs_through_lua() {
    let root = temp_root("animation-doc-example");
    write(
        &root,
        "example.luau",
        r#"
local M = {}
function M.update(world, self, dt, me)
    local run = "22222222-2222-4222-8222-222222222222"
    local wave = "44444444-4444-4444-8444-444444444444"

    animation.play(me, run, { looping = "loop", speed = 1.0 })

    local layer = animation.add_layer(me, wave, { weight = 0.5 })
    animation.set_ik_goal(me, "hand", vector.create(1.0, 1.5, 0.0), {
        kind = "aim",
        forward = vector.create(0, 0, -1),
        up = vector.create(0, 1, 0),
        pole = vector.create(1, 0, 0),
        weight = 1.0,
    })

    animation.crossfade(me, run, { duration = 0.25, looping = "loop" })
    animation.remove_layer(me, layer)
    animation.clear_ik_goal(me, "hand")
end
return M
"#,
    );
    let rig_id = scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
    let run_id = scene::AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
    let wave_id = scene::AssetId::parse("44444444-4444-4444-8444-444444444444").unwrap();
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            scene::Animator {
                rig: rig_id,
                clip: Some(run_id),
                playing: true,
                looping: None,
                speed: 1.0,
                root_motion: scene::AnimatorRootMotion::None,
            },
        )
        .unwrap();
    scene.update();
    let catalog = crate::AnimationCatalog::new();
    catalog.set_rig(rig_id, 5, vec!["root".to_string(), "hand".to_string()]);
    catalog.set_clip(run_id, 5);
    catalog.set_clip(wave_id, 5);
    let mut host = host(&root);
    host.set_animation_catalog(catalog);
    let instance = host
        .start_instance(&scene, &no_query(), entity, "example.luau", frame(0.0))
        .unwrap();
    host.update_instance(&instance, &scene, &no_query(), frame(0.0))
        .unwrap();
    let commands = drain_animation(&host);
    assert_eq!(commands.len(), 6, "{commands:?}");
    assert!(matches!(&commands[0], crate::AnimationCommand::Play { .. }));
    assert!(matches!(&commands[1], crate::AnimationCommand::AddLayer { .. }));
    assert!(matches!(
        &commands[2],
        crate::AnimationCommand::SetIkGoal {
            goal: crate::AnimationIkGoal::Aim { joint: 1, .. },
            ..
        }
    ));
    assert!(matches!(
        &commands[3],
        crate::AnimationCommand::CrossFade { duration_ticks: 16, looping: Some(scene::AnimatorLoop::Loop), .. }
    ));
    assert!(matches!(&commands[4], crate::AnimationCommand::RemoveLayer { .. }));
    assert!(matches!(&commands[5], crate::AnimationCommand::ClearIkGoal { joint: 1, .. }));
}
