use std::fs;
use std::path::Path;

use crate::workspace::{self, Project, Rust};

/// Writes a runnable project into `root`: manifest, `project.ron`, a `main.rs` that implements
/// [`game::Project`], one script and one scene.
///
/// The manifest points at this engine checkout, so `cargo run` inside the folder builds the game
/// against the engine that created it. Existing files are never overwritten.
pub fn create(root: &Path, name: &str, engine_root: &str) -> Result<(), String> {
    let project = Project {
        name: name.to_string(),
        version: workspace::VERSION,
        editor: workspace::DEFAULT_EDITOR.to_string(),
        engine: workspace::DEFAULT_ENGINE.to_string(),
        start_scene: workspace::DEFAULT_SCENE.to_string(),
        scripts: workspace::DEFAULT_SCRIPTS.to_string(),
        assets: workspace::DEFAULT_ASSETS.to_string(),
        rust: Rust {
            package: name.to_string(),
            bin: name.to_string(),
        },
        game: None,
    };
    write_new(&root.join("project.ron"), &workspace::format(&project)?)?;
    write_new(&root.join("Cargo.toml"), &manifest(name, engine_root))?;
    write_new(&root.join("src/main.rs"), MAIN)?;
    write_new(&root.join("scripts/game.luau"), GAME_LUA)?;
    write_new(&root.join("scripts/player.luau"), PLAYER_LUA)?;
    write_new(&root.join("scenes/main.ron"), SCENE)?;
    write_new(&root.join("assets/.gitkeep"), "")?;
    Ok(())
}

fn write_new(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    fs::write(path, text).map_err(|err| err.to_string())
}

fn manifest(name: &str, engine_root: &str) -> String {
    let engine = Path::new(engine_root).join("crates/anchor");
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[features]
tracy = ["anchor/tracy"]

[dependencies]
anchor = {{ path = "{}" }}

# A project is its own workspace: the engine's lockfile and target/ never mix with the game's.
[workspace]
"#,
        engine.display().to_string().replace('\\', "/")
    )
}

const MAIN: &str = r#"//! The game binary: the engine's editor and game loop, with this project's Rust layer attached.

#[cfg(feature = "tracy")]
#[global_allocator]
static GLOBAL: anchor::profile::ProfiledAllocator<std::alloc::System> =
    anchor::profile::ProfiledAllocator::new(std::alloc::System, 16);

use anchor::game::{Context, Project, TickContext};
use anchor::scene::{Component, Entity};
use anchor::script::BridgeValue;

/// A per-entity component stored in the scene: Rust systems read it through queries, Luau reads
/// and writes it by name, and the inspector can show it once project components reach the editor.
/// `default = true` lets a script add it with `set_component` on an entity that lacks it.
#[derive(Clone, anchor::scene::Component, Default)]
#[component(name = "health", version = 1, default = true, crate = anchor::scene)]
struct Health {
    current: f32,
    max: f32,
}

/// Project-owned state the scene does not hold.
#[derive(Default)]
struct Game {
    damage: Vec<(Entity, f32)>,
}

/// Tick-phase state: written by the tick system, read by the frame layer.
struct Shield {
    points: u32,
}

impl Project for Game {
    fn register_components(&self, registry: &mut anchor::scene::Registry) {
        registry.register::<Health>().expect("project component registration");
    }

    fn play(&mut self, ctx: &mut Context<'_>) {
        self.damage.clear();
        let characters: Vec<Entity> = ctx
            .scene
            .iter::<anchor::scene::Character>()
            .map(|(entity, _)| entity)
            .collect();
        for entity in characters {
            let _ = ctx
                .scene
                .insert(entity, Health { current: 100.0, max: 100.0 });
        }
    }

    fn update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        for call in ctx.calls {
            if call.call != FIRE {
                continue;
            }
            // `game:call("fire", me, origin)` from Luau: queue damage for the next tick.
            let (Some(BridgeValue::Entity(shooter)), Some(BridgeValue::Vector(_origin))) =
                (call.args.first(), call.args.get(1))
            else {
                continue;
            };
            self.damage.push((*shooter, 10.0));
        }
    }

    /// Deterministic gameplay: runs at 64 Hz, before the world advances. Write data components
    /// through `ctx.scene`, queue body changes in `ctx.out`, and spawn or despawn through
    /// `ctx.commands`, which applies at the end of this tick.
    /// Deterministic gameplay: runs at 64 Hz, before the world advances. Write data components
    /// through `ctx.scene`, queue body changes in `ctx.out`, and spawn or despawn through
    /// `ctx.commands`, which applies at the end of this tick.
    fn tick(&mut self, ctx: &mut TickContext<'_>) {
        // A `Health` at zero loses a point of a resource's shield, once per tick.
        for (entity, health) in ctx.scene.iter::<Health>() {
            if health.current > 0.0 {
                continue;
            }
            let shield = ctx.resources.get_or_insert_with(|| Shield { points: 5 });
            shield.points = shield.points.saturating_sub(1);
            let _ = entity;
        }
    }

    fn local_player(&self, scene: &anchor::scene::Scene) -> Option<Entity> {
        scene
            .iter::<anchor::scene::Character>()
            .map(|(entity, _)| entity)
            .min_by_key(|entity| entity.index())
    }

    /// Without this the Lua `game` table does not exist, whatever `GameApi` says.
    fn bridge(&self) -> Option<&dyn anchor::script::GameApi> {
        Some(self)
    }
}

/// Index of `"fire"` in [`Game::calls`].
const FIRE: u32 = 0;

impl anchor::script::GameApi for Game {
    fn calls(&self) -> &'static [&'static str] {
        &["fire"]
    }

    fn snapshot(
        &self,
        scene: &anchor::scene::Scene,
        out: &mut Vec<(Entity, &'static str, anchor::script::BridgeValue)>,
    ) {
        for (entity, health) in scene.iter::<Health>() {
            out.push((
                entity,
                "health",
                anchor::script::BridgeValue::Number(f64::from(health.current)),
            ));
        }
    }
}

fn main() {
    anchor::profile::start();
    anchor::app::run(Game::default(), anchor::app::Launch::from_args()).expect("event loop error");
}
"#;

const GAME_LUA: &str = r#"--!native
--!strict
-- Runs once per frame after every entity script.
local Game = {}

function Game.update(world: World, dt: number): ()
end

return Game
"#;

const PLAYER_LUA: &str = r#"--!native
--!strict
-- Bound to the Player entity. Local movement is the engine's; this script owns what the project
-- layer answers through `game`.
local Player = {}

export type PlayerState = {
    shots: number,
}

function Player.start(world: World, self: PlayerState, me: Entity): ()
    self.shots = 0
end

function Player.update(world: World, self: PlayerState, dt: number, me: Entity): ()
    if game == nil then
        return
    end
    local state = game:state(me)
    local health = state.health
    if type(health) == "number" and health <= 0 then
        return
    end
    if world:mouse_pressed("left") then
        self.shots += 1
        game:call("fire", me, world:position(me))
    end
end

return Player
"#;

const SCENE: &str = r#"(
    guid: "00000000-0000-4000-8000-000000000000",
    nodes: [
        (
            id: 0,
            name: Some("Ground"),
            transform: (translation: (0.0, -0.5, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
            collider: Some((shape: box(half_extent: (20.0, 0.5, 20.0)), layer: world)),
            rigid_body: Some((motion: static)),
        ),
        (
            id: 1,
            name: Some("Player"),
            transform: (translation: (0.0, 1.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
            collider: Some((shape: capsule(half_height: 0.9, radius: 0.35), layer: character)),
            character: Some(()),
            script: Some((module: "player.luau")),
        ),
    ],
)
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaffold_writes_a_project_that_parses() {
        let root = std::env::temp_dir().join(format!("anchor-scaffold-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        create(&root, "demo", "C:/engine").unwrap();
        let project = workspace::load(&root.join("project.ron")).unwrap();
        assert_eq!(project.name, "demo");
        assert_eq!(project.scripts, "scripts");
        for path in [
            "Cargo.toml",
            "src/main.rs",
            "scripts/game.luau",
            "scripts/player.luau",
            "scenes/main.ron",
        ] {
            assert!(root.join(path).is_file(), "{path}");
        }
        let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(manifest.contains("path = \"C:/engine/crates/anchor\""), "{manifest}");
        // The scene must load through the same parser the editor uses, not just look like RON.
        let text = fs::read_to_string(root.join("scenes/main.ron")).unwrap();
        let document = asset::parse_document(&text).unwrap();
        assert_eq!(document.nodes.len(), 2);
        // A second run must not overwrite a project the game has since edited.
        assert!(create(&root, "demo", "C:/engine").is_err());
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod compile_tests {
    use super::*;

    /// The scaffolded `main.rs` must build against the real engine API, not just exist.
    #[test]
    fn scaffolded_project_compiles_against_the_engine() {
        let root = std::env::temp_dir().join(format!("anchor-scaffold-build-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let engine = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .display()
            .to_string();
        create(&root, "demo", &engine).unwrap();
        // Offline resolution needs pinned versions; a real project resolves online on first run.
        let lock = Path::new(&engine).join("Cargo.lock");
        fs::copy(&lock, root.join("Cargo.lock")).unwrap();
        let status = std::process::Command::new(env!("CARGO"))
            .current_dir(&root)
            .args(["check", "--offline", "--quiet"])
            .env("CARGO_TARGET_DIR", root.join("target"))
            .status();
        let result = status.map(|status| status.success()).unwrap_or(false);
        if result {
            let _ = fs::remove_dir_all(&root);
        }
        assert!(result, "scaffolded project failed to build; left in {}", root.display());
    }
}
