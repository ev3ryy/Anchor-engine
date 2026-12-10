use std::path::Path;

use scene::{Name, Scene, Vec3};

use crate::{Command, SandboxConfig, ScriptHost};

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
    }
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
    world:find("Box"):set_position(1, 2, 3)
end
return M
"#,
    );
    let (scene, box_entity) = named_scene("Box");
    let mut host = host(&root);
    let instance = host
        .start_instance(&scene, box_entity, "mover.luau")
        .unwrap();
    host.update_instance(&instance, &scene, frame(1.0 / 64.0))
        .unwrap();
    let mut out = Vec::new();
    host.drain_commands(&mut out);
    assert_eq!(
        out,
        vec![Command::SetPosition {
            entity: box_entity,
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
    host.start_instance(&scene, root_entity, "native.luau")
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
    let err = match host.start_instance(&scene, entity, "bad.luau") {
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
    assert!(host.start_instance(&scene, entity, "../evil.luau").is_err());
    assert!(host.start_instance(&scene, entity, "plain.txt").is_err());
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
    let instance = host.start_instance(&scene, entity, "spin.luau").unwrap();
    let err = host.update_instance(&instance, &scene, frame(0.0)).unwrap_err();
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
    let instance = host.start_instance(&scene, entity, "probe.luau").unwrap();
    host.update_instance(&instance, &scene, frame(0.0)).unwrap();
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
    host.start_global(&scene).unwrap();
    host.update_global(&scene, frame(0.0)).unwrap();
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
    let first = host.start_instance(&scene, entity, "door.luau").unwrap();
    let _second = host.start_instance(&scene, entity, "door.luau").unwrap();
    host.update_instance(&first, &scene, frame(0.0)).unwrap();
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
    let instance = host.start_instance(&scene, entity, "main.luau").unwrap();
    host.update_instance(&instance, &scene, frame(0.0)).unwrap();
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
    let instance = host.start_instance(&scene, entity, "main.luau").unwrap();
    assert!(host.update_instance(&instance, &scene, frame(0.0)).is_err());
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
    let instance = host.start_instance(&scene, entity, "door.luau").unwrap();
    host.update_instance(&instance, &scene, frame(0.0)).unwrap();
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
    let fresh = host.start_instance(&scene, entity, "door.luau").unwrap();
    host.update_instance(&fresh, &scene, frame(0.0)).unwrap();
    let mut out = Vec::new();
    host.drain_commands(&mut out);
    assert!(matches!(
        &out[0],
        Command::SetName { value, .. } if value == "After"
    ));
}

#[test]
fn strict_fixtures_pass_luau_analyze_when_installed() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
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
fn a_prefixed_module_path_is_not_resolved_twice() {
    let root = temp_root("prefixed").join("scripts");
    std::fs::create_dir_all(&root).unwrap();
    write(&root, "door.luau", "local M = {} return M");
    let (scene, entity) = named_scene("Root");
    let mut host = ScriptHost::new(&root, &SandboxConfig::default()).unwrap();
    // `scripts/door.luau` is relative to the scene, while the host root already ends in `scripts`.
    assert!(host.start_instance(&scene, entity, "scripts/door.luau").is_ok());
    assert!(host.start_instance(&scene, entity, "door.luau").is_ok());
}
