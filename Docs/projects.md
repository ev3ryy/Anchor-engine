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
  editor.ron  engine.ron # created on first open (render, physics, game, audio)
```

The editor's Assets tab indexes `scenes/`, `scripts/` and `assets/` and ignores `src/`, `target/`, `cooked/`, `project.ron`, `Cargo.toml`, `editor.ron` and `engine.ron`. Textures carry an `<name>.import.ron` import-settings file beside them and cook into `cooked/`; the tab edits both. See [`editor.md`](editor.md).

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
cargo run -- --server path/to/my-game         # headless server, fixed 64 Hz ticks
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
| `settings` | once, at startup | Starting `GameSettings` (including `ui_scale`); `project.ron` overrides it. |
| `register_components` | once, before the first scene | The project's component types; ids stay stable for every scene this run. |
| `init` | once, after the window exists | Loading data the project owns. |
| `update` | once per frame, before scripts | Input-driven state, HUD data, draining bridge calls. Not deterministic gameplay. |
| `post_physics` | once per frame, after the write-back | Placing a camera or crosshair on a simulated body, from the pose this frame draws. |
| `play` / `stop` | Play pressed / stopped | Resetting project state; the scene is snapshotted and restored around these. |
| `tick` | once per 64 Hz tick, before the world advances | Deterministic gameplay: movement, weapons, damage, timers. Receives a `TickContext`. |
| `bridge` | every frame | The `GameApi` exposed to Luau as `game`. |
| `debug_draw` | every frame | Debug lines. |

### Shared simulation, client and server

The deterministic simulation contract is `sim::Simulation` in the `sim` crate.
`register_components` registers project components before a scene exists; `build_schedule` returns
a `sim::Schedule` whose fixed `sim::TickPhase` order is `Input`, `Movement`, `Actions`, `PostStep`,
`Rules`. Systems registered with `add_predicted_tick_in` form the client prediction whitelist: the
server runs every system, the client prediction path runs only the whitelist. `sim::SimWorld` owns
an exact headless tick (`step`), exact `Physics::write_back`, `Resources`, deterministic particles
and animation synchronization, `NetId`/`Epoch` identity state, and a replay `state_hash`. The crate
has no script, audio, UI, render or window dependency.

`sim::ServerGame` is the server-only rules layer outside the tick; its `on_tick` receives an
immutable `TickBoundary`. `game::ClientGame` is the client frame layer (`update`, `post_physics`,
`play`, `stop`, `bridge`, `debug_draw`). The legacy `game::Project` remains the temporary combined
wrapper and implements `ClientGame` through a blanket adapter.

Player commands are project-defined too. The engine owns only the envelope: sequence numbers,
packet framing, bounded repetition, ordering and deduplication in `sim::InputPacket` /
`sim::InputQueue`. `Simulation::Command` names the project payload, which implements
`sim::InputCommand` (`encode`, `decode`, `sanitize`, optional view-time hooks). Systems read the
current tick's commands from `sim::TickInput<Command>`. `sim::BaseCommand` is an optional
ready-made payload for humanoid controls with raw `buttons`/`pressed` bits and no engine-defined
key bindings; projects sample their own input and build commands through
`app::online::OnlineSetup::sample_input` / `build_command`. Prediction, replication and the
server runtime are generic over the project command, so adding a new action needs no engine
change. `OwnerMode::Owner` components are filtered out of baselines and snapshots for every
client except their owner, and an attached predictor is seeded from the current authoritative
owner state.

The engine does not name concrete games. A game is its own Cargo project outside the engine
repository; its binary passes `Launch` to `app::run` and can select the headless server mode with
`--server`: `cargo run --release -- "D:/ProjectA/project.ron" --server` runs the project without a
window or frame accumulator, stepping exactly one 64 Hz tick per server tick and writing exact
poses back (`Physics::write_back`). `--ticks N` ends the server after `N` ticks for smoke tests.
The same `sim` contract and `Simulation` interface are used by the project's shared crate when it
is split into client and server targets later. Server mode does not create a window or event loop
at runtime; the project binary still links the engine crates, and a dedicated server target that
excludes client crates remains the later packaging step.

### Frame order

1. input is sampled (the project reads `ctx.input` and `ctx.capture` itself);
2. the project's `update` runs;
3. scripts run and emit commands;
4. commands are applied to the scene;
5. `physics.advance` runs 0..n fixed ticks, calling `Project::tick` inside each one before the world moves;
6. dynamic body and character poses are written back to the scene, blended between the last two ticks;
7. the project's `post_physics` runs. It sees the poses this frame draws; `update` ran before the step and could not;
8. script particle commands are applied to the visual particle runtime and scene emitters are synchronised; the renderer packs CPU particles and GPU instances after the tick step.
9. script audio commands, `AudioSource` components and the active listener (an enabled `AudioListener`, else the game camera) are synchronised from those poses and the audio device is pumped. `ctx.audio` is the presentation mixer for frame methods (`init`, `update`, `post_physics`, `play`, `stop`); `TickContext` has no audio.

Particle presentation commands from Lua are processed in the frame layer; deterministic particle simulation and physics share the fixed 64 Hz tick. `ParticleRuntime::step_tick` runs before `Project::tick`, applying commands due for that tick and producing that tick's events. Visual particle effects never change deterministic state.

Animation also runs in the fixed 64 Hz tick: `App` owns the `animation::Runtime` and `game::AnimationSync`, and `AnimationSync::sync_scene_and_step` syncs scene `Animator` components, applies queued Lua `animation` commands (resolving joint names, converting world-space IK targets with the tick's entity world matrix) and advances every instance before `Project::tick`. `Context::animation` is the interpolated `AnimationFrame` for the frame that draws; `TickContext::animation` and `Project::tick` see the `AnimationTick` of that tick (poses, `joint_world`, events and root-motion delta). Scripted animation commands never change the scene's `Animator` component; root motion is applied by the project through `game::apply_root_motion` or the equivalent body command. The simulation tick allocates nothing after warmup: commands, events, layer pools and caches are preallocated; `Runtime::prepare_render` reuses the render pose/palette buffers across frames and never changes simulation state or the replay hash. Shard order (`Runtime::step_tick_with_plan`/`step_tick_with_order`) is deterministic: the same seed, commands and tick count produce the same animation state hash regardless of shard count or execution order. Tracy zones are `anim.tick`, `anim.sample`, `anim.events`, `anim.blend`, `anim.ik`, `anim.l2m`, `anim.palette`, `anim.prepare_render` with plots `anim.active`, `anim.joints_sampled`, `anim.palette_joints`, `anim.crossfades`, `anim.events_emitted`. `Docs/animation.md` documents the Rust runtime and measured budgets.

### Interpolation

The world ticks at 64 Hz and the loop draws at the display's rate, so a frame usually covers a
fraction of a tick and sometimes no tick at all. `Physics::write_back_interpolated` runs every
playing frame with `Physics::interpolation_alpha()` and writes each dynamic body and character
blended that far from the pose before the last tick to the one it produced, so consecutive frames
are one frame of motion apart instead of a whole tick or nothing. Without it, motion visibly steps
at the tick rate and a camera that follows a character drifts against the world.

A project that follows a simulated body does so in `post_physics`, not in `update`: `update` runs
before the ticks, so the capsule it reads there is a frame or more behind what is drawn. The
weight to blend by arrives as `Context::alpha`, the same value the write-back just used:

```rust
fn post_physics(&mut self, ctx: &mut Context<'_>) {
    let Some(feet) = ctx.physics.as_ref().and_then(|physics| {
        physics.character_pose_interpolated(self.player, ctx.alpha)
    }) else {
        return;
    };
    let _ = ctx.scene.set_world_pose(self.camera, players::eye(feet.position, self.eye_height), rotation);
}
```

`Physics::character_pose` and `Physics::character_velocity` report the last whole tick, which is
what the simulation itself reads; only the frame layer blends.

### Change epochs

The scene's change epoch advances at three boundaries: before `Project::update`, before scripts, and before each fixed tick. A `Mut` write stamps the epoch current when it was taken, so a consumer that records `scene.change_tick()` at its start sees `changed_since` for everything written later, however many ticks pass. Writes made inside one epoch are indistinguishable; a consumer that needs per-write ordering must call `scene.begin_epoch()` between writes.

### HUD and `ctx.ui`

`Project::update` and `Project::post_physics` receive `ctx.ui: ui::Ui<'_>`, the per-frame HUD
builder. `play`, `stop` and `init` also receive it, but `Project::tick` and `TickContext` do not:
UI is presentation-only and its state never enters the replay hash. `ctx.ui` draws into the
scene target (the swapchain in `--game`, the offscreen viewport in editor Play), after the scene's
post process and FXAA.

```rust
fn update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
    let size = ctx.ui.size();
    let bar = ui::Rect::new(24.0, 24.0, size.width.min(320.0), 18.0);
    ctx.ui.painter().fill_rect(bar, ui::Color::from_rgb8(42, 47, 57));
    ctx.ui.painter().fill_rect(
        ui::Rect::new(bar.min.x, bar.min.y, bar.width() * self.health, bar.height()),
        ui::Color::from_rgb8(226, 76, 76),
    );
}
```

Frame layout: interaction runs against the previous frame's hit regions before `Project::update`;
the project draws during `update`, Lua `ui.*` commands replay after the scripts, and
`post_physics` draws last. Layers sort by `order`; within a layer call order is preserved. A
widget first drawn in frame N starts receiving clicks in frame N+1.

Use `ui::Ui::button_in`, `checkbox_in`, `slider_in` and `text_edit_in` for interactive widgets;
their `Response` comes from this frame's interaction snapshot. A standalone game captures the
cursor by default and exposes `ui::PointerMode::Free` through `ui.set_pointer_mode`/Rust
`set_pointer_mode` for menus. Editor Play defaults to a free cursor.

### World markers

`ctx.ui.world_text(position, text, style, options)` and
`ctx.ui.world_rect(position, style, options)` place ordinary HUD elements at a world-space
position `[f32; 3]`. The marker is deferred until frame finalization and projected with the active
camera's `view_proj` for the target extent (the swapchain in `--game`, the viewport in editor
Play), so it matches the pose and camera the scene is drawn with. `WorldMarkerOptions` carries
`offset` in logical points, `clamp`/`margin`, `opacity`, `sort_by_depth` and `fade_distance`.
The marker's top-left corner is anchored at the projected point plus `offset`; font size and rect
size are logical points and do not scale with distance.

```rust
fn post_physics(&mut self, ctx: &mut Context<'_>) {
    let Some(head) = self.player_head(ctx) else { return };
    ctx.ui.world_rect(
        head.to_array(),
        ui::WorldRectStyle::filled(ui::Size::new(48.0, 6.0), ui::Color::from_rgb8(226, 76, 76)),
        ui::WorldMarkerOptions::default()
            .offset(ui::Vec2::new(-24.0, -8.0))
            .clamp(true, 8.0)
            .sort_by_depth(true),
    );
    ctx.ui.world_text(
        head.to_array(),
        "Player",
        &ui::TextStyle::new(14.0),
        ui::WorldMarkerOptions::default()
            .offset(ui::Vec2::new(0.0, -24.0))
            .sort_by_depth(true),
    );
}
```

Markers behind the camera (`w <= 0`) are hidden unless `clamp` is enabled, in which case they are
held at the target edge with `margin`. There is no depth test or occlusion: markers draw over scene
geometry. `sort_by_depth` sorts only marked markers within their layer, far to near and stable;
other layers and ordinary call order are unchanged. `fade_distance` multiplies marker alpha by
`clamp(1 - distance / fade_distance, 0, 1)`. Lua exposes the same functions as
`ui.world_text`/`ui.world_rect`.

The HUD is frozen while playback is paused: no interaction pass or build runs, the last paint list
is drawn (re-tessellated if the target resizes), and drawing through `ctx.ui` in `post_physics` is
discarded. Entering Play, Stop and loading a scene clear HUD widget memory, text layout caches and
loaded HUD images; fonts and the glyph atlas stay resident.

`GameSettings::ui_scale` (default `1.0`, clamped to `0.5..4.0`) multiplies the window scale for
HUD layout and input; it is stored in `engine.ron`/`project.ron` like the other game settings.
Lua HUD images and fonts are resolved by asset GUID from the project's asset folders; missing
assets warn once in the status line and draw a fallback.

### Logging

`print` from Luau and `ctx.scripts.log("...")` from Rust both land in the editor's Console tab, in the order they were written. `eprintln!` does not: it goes to stdout, which the editor never shows.

```rust
fn update(&mut self, ctx: &mut Context<'_>, dt: f32) {
    ctx.scripts.log(format!("health {:.1}", self.health));
}
```

`Project::tick` has no `Game` handle, so it cannot log; that is deliberate, the tick path does not allocate.

### Tick versus frame

`tick` is the only place deterministic logic belongs. It receives a `game::TickContext`:

| Field | Access | Use for |
|---|---|---|
| `tick` | `physics::Tick` | The tick being simulated; events are stamped with it. |
| `physics` | `&Physics` | Reading mid-tick poses, velocities and contacts of moving bodies. |
| `scene` | `scene::TickAccess` | Data components: reads, `get_mut`, `iter`, `iter_mut`, `query`, `for_each_mut`; transforms and names are read-only. |
| `resources` | `&mut game::Resources` | Type-keyed deterministic state shared with `update` and the schedule. |
| `commands` | `&mut scene::CommandBuffer` | Spawn, despawn, insert, remove, reparent and local poses, applied at the end of this tick. |
| `out` | `&mut Vec<BodyCommand>` | Impulses, velocities and character velocities, applied in this tick before the solver. |
| `particles` | `ParticleTick<'_>` | Read-only view of this tick's deterministic particle events (`events`, `events_dropped`), alive count, last tick and instances. |
| `particle_commands` | `&mut ParticleCommandBuffer` | Bounded command queue for deterministic particle start/stop/params/burst/create/remove; commands apply on the next fixed tick. |
| `animation` | `AnimationTick<'_>` | This tick's pose (`local_pose`, `local_transform`), `model_matrix`/`joint_world`, events, status, `root_motion` delta and `root_motion_enabled`. |

`SimView::alpha` is the interpolation weight the frame that contains this tick will draw with,
`0..1`. The scene a hook reads holds poses blended by it; `SimView::character_position` and
`physics.character_pose` report the last whole tick, so deterministic gameplay never has to undo
the blend.

A tick must not allocate: the command buffer, the body-command vector and the resources are created once and reused. `TickAccess` deliberately has no spawn, despawn or transform write — a body's pose belongs to `Physics::write_back` after the last tick, and structural changes go through `commands`, which `step_with` applies, updates and syncs before the world steps. A body spawned that tick collides in it; a despawned one stops colliding in it.

A `scene::Character` is a kinematic capsule. The engine adds no gravity, input or acceleration of its own: each tick it moves the capsule by exactly the `BodyCommand::CharacterVelocity` the project queued for it, and a character with none stands still. Movement, gravity, jumping and the camera are the project's; `ctx.physics` reads the capsule's feet and ground state (through `SimView`, or `Physics::character_pose` after the last tick) so the project can compute the next velocity.

`update` runs once per frame with a variable `dt` and may allocate freely. Logic that affects the simulation belongs in `tick`; anything else belongs in `update`.

### Particle simulation in the tick

`Game` owns a `ParticleRuntime`. Scene `ParticleEmitter` components are mirrored both in the fixed-tick CPU runtime (deterministic effects and visual CPU effects) and in GPU instances uploaded from `ParticleFrame`; deterministic instances are admitted before visual ones. In each fixed tick the runtime applies commands due for that tick, integrates live particles, advances emitters, then appends `collision`/`death` events to the fixed-capacity event buffer (256 events per tick, overflow counted). Events and commands are Rust-only: `TickContext::particles` exposes events, `TickContext::particle_commands` queues commands that apply on the next tick. Replay hashes include only deterministic CPU particle state, never GPU or visual CPU instances.

### Events across ticks

A frame can cover several ticks, so gameplay input that arrives per frame (a `fire` call) is stamped with a tick and applied by a tick system once its tick is reached, not at the frame boundary. Store such events in a resource, and remove each from the queue in the same pass that applies it, so it applies exactly once. An event for a tick not yet simulated stays queued.

### Systems

A project may structure per-frame and per-tick logic as systems in a `game::Schedule`:

```rust
let schedule = game::Schedule::new()
    .add_update(my_update)          // per frame, before commands apply
    .add_post_update(my_cleanup)    // per frame, after the update phase's commands apply
    .add_tick(my_tick_system);      // inside every fixed tick
```

`run_frame` applies the command buffer between `Update` and `PostUpdate` (one `scene.update()` when anything structural was queued); a `Project` calls it from `update`. `run_tick` runs the tick systems in registration order; `Project::tick` calls it with the `TickContext`. Order is registration order, never a `HashMap`'s.

### Prefabs

A system that spawns the same subtree repeatedly builds a `scene::Prefab` once and instantiates it. A prefab node is a local pose plus components; a node's `parent` is an index in the prefab's own list, not a live entity, so one template instantiates any number of times:

```rust
let mut prefab = scene::Prefab::new();
let body = prefab.add(
    scene::PrefabNode::new()
        .pose(Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY)
        .with(Collider::default())
        .with(RigidBody::default()),
);
prefab.add_child(body, scene::PrefabNode::new().with(Health { current: 100.0, max: 100.0 }));

// From a frame system, with the scene in hand:
let entities = prefab.instantiate(scene, None, scene::Transform::default());
// From a tick system: spawn_prefab an immutable clone; the buffer applies it at the tick's end.
ctx.commands.spawn_prefab(prefab.clone(), None, scene::Transform::default());
```

Nodes spawn in list order and `instantiate` returns the entities in that order. A node whose parent is missing or would close a cycle stays a root. The `pose` argument places the prefab's roots and is composed with their local transforms; under a non-uniform scale a rotated root is sheared, the approximation `set_world_pose` documents. An `Some(anchor)` parents every root under that entity.

Instantiating allocates the returned entity list, and `spawn_prefab` clones the template into the buffer; a tick that spawns is a structural tick and allocates, like any `Spawn` it queues.

Prefab assets are `.prefab.ron` scene documents with one root. A scene instance is a node with `prefab: Some((source, overrides))`; loading expands the subtree, composing the instance transform with the prefab root transform and applying whole-node overrides. The editor edits these instances in place and writes them back on Save. Lua spawns them with `world:spawn_prefab(source, descriptor)`; the project's prefabs are compiled to `scene::Prefab` templates when Play starts. Project components in a prefab document remain available on load but are not compiled into the runtime template.

## Components

A component is a cloneable struct stored per entity in the scene. The engine's own components (`name`, `mesh`, `camera`, `light`, `environment`, `collider`, `rigid_body`, `character`, `script`, `audio_source`, `audio_listener`, `particle_emitter`, `animator`, `joint_attachment`) are always registered; a project adds its own through `Project::register_components`, which `app::run` calls before the first scene exists:

```rust
use anchor::scene::{Component, Registry};

#[derive(Clone, anchor::scene::Component)]
#[component(name = "health", version = 1)]
struct Health {
    current: f32,
    max: f32,
}

impl Project for Game {
    fn register_components(&self, registry: &mut Registry) {
        registry.register::<Health>().unwrap();
    }
}
```

Read and write with the typed API; a write through `get_mut` stamps the scene's change epoch:

```rust
let entity = ctx.scene.spawn();
ctx.scene.insert(entity, Health { current: 100.0, max: 100.0 }).unwrap();
if let Some(mut health) = ctx.scene.get_mut::<Health>(entity).unwrap() {
    health.current -= 10.0;
}
```

Multi-component queries take two to six `&T` / `&mut T` accessors:

```rust
for (entity, (health, ammo)) in ctx.scene.query::<(&Health, &Ammo)>() {
    // read-only; iteration follows the `Health` column
}
ctx.scene.for_each_mut::<(&Health, &mut Timer)>(|entity, (health, mut timer)| {
    if health.current <= 0.0 {
        timer.remaining = 0.0;
    }
});
```

`Component` derives `schema()`, so a tool can inspect a component without naming its type. The name is what `.ron` and cooked files write; the numeric id is runtime-only and never saved. Field metadata (`FieldKind`) is not serialized, so adding a field does not change the file format. A field set that changes incompatibly bumps `version` by hand, and a scene written with another version is an explicit error.

A project component is visible to Rust systems and queries and to Luau: scripts read it by name with `world:get_component`, write it with `Entity:set_component`, and query it with `world:query`, exactly like an engine component. Derive with `default = true` when a script may add the component to an entity that does not have it yet:

```rust
#[derive(Clone, anchor::scene::Component, Default)]
#[component(name = "health", version = 1, default = true)]
struct Health {
    current: f32,
    max: f32,
}
```

### Saving and cooking

A project component round-trips through a scene file and its cooked blob; the inspector shows it once its type is registered in the running build.

A `.ron` scene stores one under `Node.extensions`, as component name → field name → value. The values use the field's `FieldKind` shape: numbers for `f32`/`i32`/`u32`, `[x, y, z]` sequences for vectors and quaternions, a string for an enum's variant name, a canonical guid string for `AssetId`, and a node id for `Entity`.

```ron
(
    id: 2,
    name: Some("Player"),
    transform: (translation: (1.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
    extensions: {
        "health": { "current": 42.5, "max": 100.0 },
    },
),
```

A component name the running build has not registered is a warning, not a load failure: the scene keeps every other component, and saving from that build writes the unknown text back unchanged. The status line reports how many components were skipped.

A cooked scene (`cooked/<guid>.scene` next to the document) stores a project component by its stable name, schema version and a hash of its field shape:

| Schema state | What the loader does |
|---|---|
| same version and hash | uses the blob |
| same version, different hash (a field added or retyped) | rebuilds the scene from the `.ron` and replaces the blob, one `eprintln!` line |
| different version | explicit error naming the component and both versions |

Absent fields read as the type's `Default`, so a save written before a field existed still loads. The `.ron` document is the source of truth; a blob is used only while it is no older than the document.

## Rust → Luau

A project that implements `script::GameApi` gives scripts a `game` table: `game:call(name, ...)` queues a call the project drains in `update`, and `game:state(entity)` reads the project's per-entity snapshot. See [`scripting/game.md`](scripting/game.md).

## Creating a project

`app::scaffold::create(root, name, engine_root)` writes a runnable project; the editor's **File → New Project from Template...** calls it. The generated `src/main.rs` compiles against the engine as written, and its `scripts/player.luau` is bound to the player entity.

## Not in a project

- Custom editor panels; the editor UI stays engine-owned.
- Hot reload of Rust code.
- Packaging the project into a single archive.
