# Scripting

Gameplay is written in Luau. Scripts are files on disk next to the scene, not data inside it: the scene only stores a module path.

The script folder is the project's `scripts` folder (`project.ron`), or `<scene folder>/scripts` when no project is open.

## Where a script lives

A scene node carries a `Script` component with a module path relative to the scene file, or relative to the script folder:

```ron
(id: 5, name: Some("Door"), script: Some((module: "door.luau")))
```

`door.luau` and `scripts/door.luau` name the same file when the script folder is `scripts/`.

Modules are resolved only under the script folder. An absolute path, `..`, or a file that is not `.luau` is rejected before anything runs.

## Module shape

A module returns a table. All callbacks are optional.

```lua
--!strict
local Door = {}

export type DoorState = { open: boolean, timer: number }

function Door.start(world: World, self: DoorState, me: Entity): ()
    self.open = false
    self.timer = 0
end

function Door.update(world: World, self: DoorState, dt: number, me: Entity): ()
    self.timer += dt
end

return Door
```

| Callback | When | Arguments |
|---|---|---|
| `start` | when the instance is created | `world`, `self`, `me` |
| `update` | every frame | `world`, `self`, `dt`, `me` |
| `stop` | when the instance is dropped or Play stops | `self`, `me` |

`self` is the table the module returned, unique per instance: two entities with the same module do not share state. `me` is an `Entity` handle to the entity the script is bound to. A module that returns no table runs once at `start` and never gets `update`.

Any `error(...)` inside a callback disables that instance for the rest of the session; other instances keep running. Every failed script is listed with its error in the editor's Stats panel, and the first failure is reported in the status bar.

## Global module

`scripts/game.luau` is optional and runs once per frame, after every instance:

```lua
local Game = {}

function Game.update(world: World, dt: number): ()
    -- world:time, world:entities() are available here
end

return Game
```

A missing file is not an error.

## Frame model

Scripts run once per frame before the physics step. Order, for one frame:

1. local input is sampled;
2. `scene.update()` — world matrices are current;
3. every instance's `update` in ascending entity order, then the global module's `update`;
4. commands are applied to the scene (structural changes first, then positions and rotations);
5. `physics.sync`, then the fixed-rate physics step.

Consequences:

- All scripts in a frame read the same scene state and the same input sample. A write made by one script is not visible to another until the next frame.
- A write is applied after all scripts have run. Two scripts writing the same field: the later one in emission order wins.
- Scripts are authoritative, not predicted. They may spawn, despawn, teleport and configure; continuous player movement stays with the fixed-tick simulation.

## Coordinates

Positions, rotations and colors use Luau's built-in `vector` type:

```lua
local p = vector.create(1, 2, 3)
local q = p * 2 + vector.create(0, 1, 0)
print(vector.magnitude(q))
```

**Positions and rotations are world-space. Scale is local.** Reading and writing use the same space, so a read after a write returns what was written.

## Commands, not direct writes

Scripts never hold `&mut Scene`; they queue commands. A command that targets an entity that no longer exists is dropped at apply time. Use `world:alive(handle)` before relying on a handle across frames; a read on a dead handle raises a Lua error instead of returning stale data.

The global [`audio`](audio.md) table queues presentation commands the same way. Scripts never observe playback state, so audio cannot make deterministic gameplay depend on the sound device; audio is applied after physics and pumped before rendering. `Entity:play_audio` and `Entity:stop_audio` control an entity's `AudioSource`.

The global [`particles`](particles.md) table starts and adjusts visual particle effects. Deterministic particle effects and their collision/death events stay in Rust `Project::tick`; scripts cannot start them or read particle state.

The global [`animation`](animation.md) table queues clip playback, additive layers and IK goals for scene `animator` components. Commands apply on the next fixed animation tick; the script frame is capped at 64 animation commands, and scripts cannot read poses, joint matrices, clip events, root motion or playback state.

The global [`ui`](ui.md) table queues HUD primitives, interactive widgets and world-space markers projected with the active game camera. Commands are replayed into the engine UI paint list after the scripts run and drawn after the scene's post process; widgets read the interaction snapshot taken before the scripts. UI is presentation-only: it never enters the fixed tick or replay hash.

## Sandbox

- `os`, `io`, `dofile`, `loadfile` are unavailable.
- `require` resolves only under `scripts/`.
- `math.random` is seeded from the engine settings. `math.randomseed` is removed.
- Memory and per-frame step budgets come from the editor's Game settings; a script that exceeds them is disabled.
- `print` writes to the editor's Console tab, not stdout; the history stays until Clear is pressed.

## Where the API docs are

- [`world.md`](world.md) — reads: transforms, hierarchy, components, time.
- [`entity.md`](entity.md) — writes: handles returned by `world:find`, `world:spawn`, `world:children`.
- [`components.md`](components.md) — component descriptor tables and which fields each accepts.
- [`audio.md`](audio.md) — sounds, `Sound` handles and audio buses.
- [`particles.md`](particles.md) — visual particle effects, `ParticleEffect` handles and the `particle_emitter` fields.
- [`animation.md`](animation.md) — clip playback, additive layers, IK goals and the `animator`/`joint_attachment` fields.
- [`ui.md`](ui.md) - HUD primitives, widgets, interaction snapshot, layers, clipping and world-space markers.
- [`modules.md`](modules.md) — module contract details, `require`, lifecycle and errors.
- `crates/script/defs/engine.d.luau` — the same types, checked by `luau-analyze --defs` in strict mode.

Not exposed to scripts: audio/particle/animation playback state, animation poses, deterministic particle events or tick commands, budget diagnostics, and the Script component. The camera and environment are scriptable components; `world:active_camera` names the render camera, `world:animation_finished` and `world:animation_events` read the last animation tick, pointer position and inside state are `world:cursor`/`world:cursor_inside`, and HUD widgets still expose interaction through ids and `ui.hovered`/`ui.clicked`/`ui.focused`.

A project's components are part of the scripting surface: register them with `Project::register_components`, derive `Component` with `default = true` when a script may create them, and they are readable and writable by name exactly like the engine's own. Deterministic gameplay still belongs in a Rust tick system, not in a script; Lua is the content layer.
