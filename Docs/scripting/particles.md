# particles

`particles` is the global presentation table for visual particle effects. Scripts queue attempts to start or adjust effects; `app` translates them into visual instances in the frame loop. Particle presentation never enters the fixed-tick simulation.

Deterministic effects (`deterministic = true`) are gameplay simulation owned by `Project::tick`; `particles.play` rejects them with a Lua error. Playback state, live counts, budget diagnostics and GPU state are not readable from Lua, and no method here can be used to branch gameplay on presentation.

`effect` is a `.particle.ron` effect `AssetId` (GUID) from the project, never a file path. A malformed GUID, a non-finite number, a deterministic effect, `position` combined with `parent`, a full live-handle list or a full per-frame command queue raises a Lua error on the call. A well-formed GUID whose asset is missing or fails to cook reports a status warning and returns an inert `ParticleEffect` handle whose methods are accepted and do nothing until stopped.

## particles.play

**Signature**

```lua
particles.play(effect: string, opts: ParticlePlayOptions?): ParticleEffect
```

**Returns** a `ParticleEffect` handle for the started visual instance. **Throws** on an invalid effect GUID, a deterministic effect, a non-finite option, `position` combined with `parent`, when 128 `ParticleEffect` handles are already live, or when the per-frame particle command queue is full.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `parent` | `Entity?` | none | Follow the entity's interpolated world position and rotation. Cannot be combined with `position`. |
| `position` | `vector?` | world origin | World position of the emitter. Cannot be combined with `parent`. |
| `tint` | `vector?` | `(1, 1, 1)` | Multiplies linear RGB. Components must be finite. |
| `opacity` | `number?` | `1` | Multiplies alpha, finite, clamped to `0..1`. |
| `rate_scale` | `number?` | `1` | Emission-rate scale, finite, clamped to `0..64`. |
| `time_scale` | `number?` | `1` | Simulation-speed scale, finite, clamped to `0..4`. |
| `size_scale` | `number?` | `1` | Particle size scale, finite, clamped to `0..1024`. |
| `seed` | `number?` | `0` | Non-negative integer seed; not shared with scene emitters. |

```lua
local smoke = particles.play("11111111-1111-4111-8111-111111111111", {
    parent = me,
    tint = vector.create(1.0, 0.8, 0.6),
    opacity = 0.9,
    rate_scale = 1.5,
    seed = 7,
})
```

## particles.stop_all

**Signature**

```lua
particles.stop_all(): ()
```

**Returns** nothing. Stops every script-created particle instance and invalidates every live script `ParticleEffect` handle. Scene `particle_emitter` instances and editor preview instances are not affected.

```lua
particles.stop_all()
```

## ParticleEffect.stop

**Signature**

```lua
effect:stop(): ()
```

**Returns** nothing. **Throws** on a stale handle or when the command queue is full of non-stop commands. Removes the instance immediately for the next frame and invalidates the handle.

```lua
local impact = particles.play("11111111-1111-4111-8111-111111111111", { position = hit.point })
impact:stop()
```

## ParticleEffect.set_parent

**Signature**

```lua
effect:set_parent(parent: Entity?): ()
```

**Returns** nothing. **Throws** on a stale handle or a non-entity argument. With an entity the effect follows its world transform; `nil` keeps the current world position.

```lua
effect:set_parent(me)
effect:set_parent(nil)
```

## ParticleEffect.set_position

**Signature**

```lua
effect:set_position(value: vector): ()
```

**Returns** nothing. **Throws** on a stale handle or a non-finite vector. Sets the world position and detaches the effect from its parent.

```lua
effect:set_position(vector.create(0, 2, 0))
```

## ParticleEffect.set_tint

**Signature**

```lua
effect:set_tint(color: vector, opacity: number?): ()
```

**Returns** nothing. **Throws** on a stale handle or a non-finite `color` or `opacity`. Multiplies linear RGB by `color`; `opacity` defaults to `1` and is clamped to `0..1`.

```lua
effect:set_tint(vector.create(1, 0.5, 0.25), 0.75)
```

## ParticleEffect.set_rate_scale

**Signature**

```lua
effect:set_rate_scale(value: number): ()
```

**Returns** nothing. **Throws** on a stale handle or a non-finite value. Clamps to `0..64`.

```lua
effect:set_rate_scale(2.0)
```

## ParticleEffect.set_time_scale

**Signature**

```lua
effect:set_time_scale(value: number): ()
```

**Returns** nothing. **Throws** on a stale handle or a non-finite value. Clamps to `0..4`.

```lua
effect:set_time_scale(0.5)
```

## ParticleEffect handles

A `ParticleEffect` is a generational token returned by `particles.play`. It becomes stale after `ParticleEffect:stop`, after the instance ends naturally, after `particles.stop_all`, and when Play stops, Play starts again or the scene changes. Calling a method on a stale handle raises a Lua error; the token is never reused for a new instance.

`ParticleEffect` has no `is_alive`, `is_playing`, particle count or position readback.

## ParticleEmitter component

`particle_emitter` is an engine component, readable and writable through `world:get_component` and `Entity:set_component`.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `effect` | `string?` | `nil` | Effect asset GUID; `nil` leaves the component inert. |
| `playing` | `boolean` | `true` | `false` pauses the instance while keeping its particles visible. |
| `seed` | `number` | `0` | Deterministic/visual seed; changing it recreates the instance on the next tick or frame. |
| `tint` | `{ x, y, z, w }` | `(1, 1, 1, 1)` | Linear RGB and alpha multiplier. |
| `rate_scale` | `number` | `1` | Emission rate scale, applied clamped to `0..64`. |
| `time_scale` | `number` | `1` | Simulation time scale, applied clamped to `0..4`. |
| `size_scale` | `number` | `1` | Size scale, applied clamped to `0..1024`. |

```lua
local emitter = world:get_component(me, "particle_emitter")
if emitter ~= nil then
    print(emitter.effect, emitter.playing)
end
me:set_component("particle_emitter", {
    playing = false,
    rate_scale = 2,
    time_scale = 0.5,
})
```

Changing `effect` to a new GUID starts a new instance only if the old one is deactivated or Play restarts; live particles are not migrated between effects or backends. Removing `particle_emitter` or despawning the entity destroys the instance.

## Limits

- At most 128 live script `ParticleEffect` handles; `particles.play` raises a Lua error when the list is full.
- A script frame may queue at most 64 particle commands. Non-critical commands that do not fit are dropped and reported in the status bar; `particles.play` and `stop` calls raise a Lua error instead. `particles.stop_all` always queues and supersedes queued stop commands.
- Script particle instances share the scene budgets: 16 384 CPU slots and 262 144 GPU slots (65 536 on integrated GPUs). An instance that does not fit reports `budget_exhausted`.

## Not exposed to Lua

- Deterministic collision/death events and tick commands (`ParticleCommandBuffer`): those belong to Rust `Project::tick`.
- GPU/CPU live counts, dropped spawns, backend selection and budget diagnostics.
- Starting a deterministic effect through `particles.play`.
