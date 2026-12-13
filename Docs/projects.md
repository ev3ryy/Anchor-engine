# Projects

A game is a separate folder built against the engine, not a fork of it. The folder is an ordinary Cargo project with its own `Cargo.toml`, `Cargo.lock` and `target/`; it depends on one path, `crates/anchor`, and implements `game::Project`. The engine never names a concrete project.

## Layout

```
my-game/
  project.ron            # project descriptor, read by the editor and by `--project`
  Cargo.toml             # package, depends on anchor by path
  Cargo.lock
  src/main.rs            # `impl Project`, calls `anchor::app::run`
  scenes/main.ron
  scripts/game.luau      # global module
  scripts/player.luau
  assets/
  editor.ron  engine.ron # created on first open
```

`Cargo.toml` sits at the folder root because Cargo requires a package manifest at the package root; a nested `src/Cargo.toml` would make the project a second workspace inside itself.

## project.ron

| Field | Type | Meaning |
|---|---|---|
| `version` | `u32` | Must be `1`. |
| `name` | `string` | Shown in the status bar. |
| `editor` | `string` | Editor layout file, relative to `project.ron`. |
| `engine` | `string` | Engine settings file, relative to `project.ron`. Default `engine.ron`. |
| `start_scene` | `string` | Scene opened when the project is activated. Empty keeps the current scene. |
| `scripts` | `string` | Root for `Script.module` and `require`. Default `scripts`. |
| `assets` | `string` | Second root for asset paths stored in a scene, tried after the scene's own folder. Default `assets`. |
| `rust.package` | `string` | The project's Cargo package, informational. |
| `rust.bin` | `string` | The project's binary, informational. |
| `game` | `GameSettings?` | Gameplay settings; overrides the `game` section of `engine.ron` when present. |

```ron
(
    version: 1,
    name: "my-game",
    start_scene: "scenes/main.ron",
    scripts: "scripts",
    assets: "assets",
    rust: (package: "my-game", bin: "my-game"),
    game: (seed: 1),
    editor: "editor.ron",
    engine: "engine.ron",
)
```

Every field except `name`, `version` and `editor` has a default, so a minimal file parses.

## Launch

```sh
cargo run -- --project path/to/my-game        # editor, project loaded
cargo run -- --game --project path/to/my-game # game, no editor UI
cargo run -- path/to/my-game                  # bare path is the project
```

A folder argument resolves to its `project.ron`. Without a project the binary is the engine's scene editor, and scripts resolve under `<scene folder>/scripts`.

## Working on a project

The project folder is the build root. `cargo run` there compiles the game binary and starts it; the editor is part of that binary, so the same command opens the editor with the project loaded.

```sh
cd my-game
cargo run                                   # editor, project.ron in this folder
cargo run -- --game                         # game, no editor UI
cargo run --release -- --game               # shipped build
cargo run -- --project other/project.ron    # another project, same binary
```

What Cargo does and what the engine does:

| Concern | Owner |
|---|---|
| Compiling Rust (engine crates, project crate) | Cargo |
| `Cargo.lock`, `target/` | The project's own workspace; the engine's never mix with it |
| Opening the window, Vulkan, the frame loop | The engine, inside the project's binary |
| Loading `project.ron`, the scene, `scripts/`, `assets/` | The engine, at startup and on Play |
| Running Lua, stepping physics | The engine |
| Gameplay state and rules | The project's Rust crate |

The engine never invokes Cargo. `rust.package` and `rust.bin` in `project.ron` are informational; a rebuild is `cargo build` in the project folder.

## The project layer

`game::Project` is the extension point. Every method has a default, so an empty implementation is a valid build.

| Method | When | Use for |
|---|---|---|
| `settings` | once, at startup | Starting `GameSettings`; `project.ron` overrides it. |
| `init` | once, after the window exists | Loading data the project owns. |
| `update` | once per frame, before scripts | Input-driven state, HUD data, draining bridge calls. Not deterministic gameplay. |
| `play` / `stop` | Play pressed / stopped | Resetting project state; the scene snapshot is taken and restored around these. |
| `tick` | once per 64 Hz tick, before the world advances | Deterministic gameplay: weapons, damage, timers. |
| `local_player` | every frame | Which entity local input drives. Default: first `Character` by entity index. |
| `bindings` | every frame | Movement keys and look sensitivity. Default: WASD, Space, Shift, `0.002` rad/px. |
| `bridge` | every frame | The `GameApi` exposed to Luau as `game`. |
| `debug_draw` | every frame | Debug lines. |

### Frame order

1. input is sampled;
2. the project's `update` runs;
3. scripts run and emit commands;
4. commands are applied to the scene;
5. `physics.advance` runs 0..n fixed ticks, calling `Project::tick` inside each one before the world moves;
6. dynamic body poses are written back to the scene.

### Logging

`print` from Luau and `ctx.scripts.log("...")` from Rust both land in the editor's Console tab, in the order they were written. `eprintln!` does not: it goes to stdout, which the editor never shows.

```rust
fn update(&mut self, ctx: &mut Context<'_>, dt: f32) {
    ctx.scripts.log(format!("health {:.1}", self.health));
}
```

`Project::tick` has no `Game` handle, so it cannot log; that is deliberate, the tick path does not allocate.

### Tick versus frame

`tick` is the only place deterministic logic belongs. It receives a `physics::SimView` (tick number, physics queries, the frame's scene snapshot) and writes `physics::BodyCommand`s that land in the same tick. It must not allocate.

`update` runs once per frame with a variable `dt` and may allocate freely. Logic that affects the simulation belongs in `tick`; anything else belongs in `update`.

## Rust → Luau

A project that implements `script::GameApi` gives scripts a `game` table: `game:call(name, ...)` queues a call the project drains in `update`, and `game:state(entity)` reads the project's per-entity snapshot. See [`scripting/game.md`](scripting/game.md).

## Creating a project

`app::scaffold::create(root, name, engine_root)` writes a runnable project; the editor's **File → New Project from Template...** calls it. The generated `src/main.rs` compiles against the engine as written, and its `scripts/player.luau` is bound to the player entity.

## Not in a project

- Custom editor panels and custom scene components; the scene stays engine-owned.
- Hot reload of Rust code.
- Packaging the project into a single archive.
