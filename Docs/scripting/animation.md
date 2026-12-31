# animation

`animation` is the global playback table for scene `animator` components. Scripts queue clip playback, additive layers and IK goals; `app` hands the queued values to the fixed 64 Hz animation tick. Commands never carry `&mut Scene` or `&mut Runtime`, and scripts cannot read poses, joint matrices or playback time. `world:animation_finished` and `world:animation_events` read the finished flag and the clip events of the last fixed animation tick.

Clip and rig identifiers are `.anim.ron` and `.rig.ron` `AssetId` GUIDs from the project, never paths. Joint names are resolved at the call against the entity's `animator` rig. IK targets and poles are world-space coordinates; the tick converts them to the animator's model space with that tick's entity world matrix, not the frame's render matrix.

A malformed GUID, a non-finite number or vector, an unknown looping mode or IK kind, an unknown joint name, a live entity without an `animator` component, or a loaded clip whose rig hash does not match the entity's loaded rig raises a Lua error on the call. A well-formed clip GUID that is missing or failed to load is accepted by the call and reported once as a status warning on the tick; the command is ignored and playback stays unchanged.

## animation.play

**Signature**

```lua
animation.play(entity: Entity, clip: string, opts: AnimationPlayOptions?): ()
```

**Returns** nothing. **Throws** on invalid arguments, when the entity has no `animator`, when the clip is incompatible with the entity's rig, or when the per-frame command queue is full.

Restarts `clip` from time 0, unpauses the entity and clears its additive layers and IK goals. It invalidates every live `AnimationLayer` handle for the entity.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `looping` | `("once" \| "loop" \| "ping_pong")?` | clip default | Playback looping mode. |
| `speed` | `number?` | `1` | Playback speed multiplier, finite, clamped to `-16..16`. |

```lua
animation.play(me, "22222222-2222-4222-8222-222222222222", {
    looping = "loop",
    speed = 1.0,
})
```

## animation.crossfade

**Signature**

```lua
animation.crossfade(entity: Entity, clip: string, opts: AnimationCrossFadeOptions?): ()
```

**Returns** nothing. **Throws** on invalid arguments, when the entity has no `animator`, when the clip is incompatible with the entity's rig, or when the per-frame command queue is full.

Fades the active normal layers out and `clip` in. A `duration` of 0 replaces normal playback immediately and clears additive layers; positive durations leave additive layers running.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `duration` | `number?` | `0.2` | Fade length in seconds, finite, clamped to `0..3600`, rounded to fixed 64 Hz ticks. |
| `looping` | `("once" \| "loop" \| "ping_pong")?` | clip default | Playback looping mode. |
| `speed` | `number?` | `1` | Playback speed multiplier, finite, clamped to `-16..16`. |

```lua
animation.crossfade(me, "22222222-2222-4222-8222-222222222222", {
    duration = 0.25,
    looping = "loop",
})
```

## animation.stop

**Signature**

```lua
animation.stop(entity: Entity): ()
```

**Returns** nothing. Stops playback and returns the entity to the rest pose, clearing layers and IK goals. Layer handles for the entity become stale when the command is accepted.

```lua
animation.stop(me)
```

## animation.pause

**Signature**

```lua
animation.pause(entity: Entity, paused: boolean?): ()
```

**Returns** nothing. Pauses playback when `paused` is `true` or omitted, and resumes it when `false`. The last pose stays visible while paused and layer handles stay valid.

```lua
animation.pause(me)
animation.pause(me, false)
```

## animation.set_speed

**Signature**

```lua
animation.set_speed(entity: Entity, speed: number): ()
```

**Returns** nothing. Sets the speed multiplier of every active layer of the entity, finite and clamped to `-16..16`. Negative values play backwards.

```lua
animation.set_speed(me, 0.5)
```

## animation.add_layer

**Signature**

```lua
animation.add_layer(entity: Entity, clip: string, opts: AnimationLayerOptions?): AnimationLayer
```

**Returns** a generational `AnimationLayer` handle for the added additive layer. **Throws** on invalid arguments, when the entity has no `animator`, when the clip is incompatible with the entity's rig, when the entity already has 4 additive layers, when 128 `AnimationLayer` handles are live, or when the per-frame command queue is full.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `weight` | `number?` | `1` | Additive weight, finite, clamped to `-4..4`. |
| `looping` | `("once" \| "loop" \| "ping_pong")?` | clip default | Playback looping mode. |
| `speed` | `number?` | `1` | Playback speed multiplier, finite, clamped to `-16..16`. |

```lua
local layer = animation.add_layer(me, "44444444-4444-4444-8444-444444444444", {
    weight = 0.5,
    looping = "loop",
})
```

## animation.remove_layer

**Signature**

```lua
animation.remove_layer(entity: Entity, layer: AnimationLayer): ()
```

**Returns** nothing. Removes the additive layer owned by `entity`. **Throws** on a stale layer handle, when `layer` belongs to another entity, when the entity has no `animator`, or when the argument is not an `AnimationLayer`. The handle becomes stale when the command is queued; a full command queue drops this non-critical command and reports it in the status bar.

```lua
animation.remove_layer(me, layer)
```

## animation.set_ik_goal

**Signature**

```lua
animation.set_ik_goal(entity: Entity, joint: string, target: vector, opts: AnimationIkOptions?): ()
```

**Returns** nothing. Adds or replaces the IK goal for `joint`. For `kind = "aim"`, `joint` is the joint to rotate; for `kind = "two_bone"`, `joint` is the end joint and `start` and `mid` name the other two joints of the chain. `target` is a world-space position; `pole` is a world-space direction for aim IK and a world-space point for two-bone IK. Replacing a goal with the same joint keeps its slot in the fixed order; a ninth distinct goal on one entity is rejected on the tick.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `kind` | `("aim" \| "two_bone")?` | `"aim"` | Solver. |
| `weight` | `number?` | `1` | Influence, finite, clamped to `0..1`. |
| `twist` | `number?` | `0` | Twist in radians, finite, clamped to `-2π..2π`. |
| `pole` | `vector?` | `(1, 0, 0)` | World-space pole direction (aim) or point (two-bone). |
| `forward` | `vector?` | `(0, 0, -1)` | Aim only: non-zero joint-local forward axis, normalized on the call. |
| `offset` | `vector?` | `(0, 0, 0)` | Aim only: joint-local offset point, such as a muzzle. |
| `up` | `vector?` | `(0, 1, 0)` | Aim only: non-zero joint-local up axis, normalized on the call. |
| `start` | `string?` | required for `two_bone` | Two-bone start joint name. |
| `mid` | `string?` | required for `two_bone` | Two-bone middle joint name. |
| `mid_axis` | `vector?` | `(1, 0, 0)` | Two-bone only: non-zero mid-local bend axis, normalized on the call. |
| `soften` | `number?` | `1` | Two-bone only: softening range, finite, clamped to `0..1`. |

```lua
animation.set_ik_goal(me, "hand", vector.create(1.0, 1.5, 0.0), {
    kind = "aim",
    forward = vector.create(0, 0, -1),
    up = vector.create(0, 1, 0),
    pole = vector.create(1, 0, 0),
    weight = 1.0,
})
```

## animation.clear_ik_goal

**Signature**

```lua
animation.clear_ik_goal(entity: Entity, joint: string): ()
```

**Returns** nothing. Removes the IK goal keyed by `joint`, the aim joint or the two-bone end joint. **Throws** on an unknown joint name, when the entity has no `animator`, or when the entity is still an unresolved spawn.

```lua
animation.clear_ik_goal(me, "hand")
```

## Example

```lua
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
```

## AnimationLayer handles

An `AnimationLayer` is a generational token returned by `animation.add_layer`. It becomes stale after `animation.remove_layer`, after `animation.play` or `animation.stop` for its entity, after `animation.crossfade` with `duration = 0` for its entity, and when Play restarts, stops or the scene changes. A method on a stale handle raises a Lua error; the slot is never reused for a different layer.

`AnimationLayer` has no methods, `is_alive` or readback fields.

## Animator component

`animator` is an engine component, readable and writable through `world:get_component` and `Entity:set_component`.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `rig` | `string` | zero GUID | Rig asset GUID shared by skeletal meshes under the entity. |
| `clip` | `string?` | `nil` | Default clip GUID; `nil` leaves the rig in rest pose. |
| `playing` | `boolean` | `true` | Whether the default clip plays. |
| `looping` | `("once" \| "loop" \| "ping_pong")?` | `nil` | Playback mode override; `nil` uses the clip default. |
| `speed` | `number` | `1` | Playback speed multiplier, clamped to `-16..16` on apply. |
| `root_motion` | `("none" \| "extract")` | `"none"` | Whether the clip's root-motion track is extracted on the tick. |

```lua
local animator = world:get_component(me, "animator")
if animator ~= nil then
    print(animator.rig, animator.playing)
end
me:set_component("animator", {
    clip = "22222222-2222-4222-8222-222222222222",
    playing = true,
    looping = "loop",
    speed = 1.5,
})
```

## JointAttachment component

`joint_attachment` is an engine component, readable and writable through `world:get_component` and `Entity:set_component`. The attachment's world transform is `entity_world * model_joint * offset` on the frame's interpolated pose.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `animator` | `Entity?` | `nil` | Owning animator entity; `nil` uses the nearest ancestor with `animator`. |
| `joint` | `string` | `""` | Joint name in the animator's rig. |
| `translation` | `vector` | `(0, 0, 0)` | Offset translation in the joint's local space. |
| `rotation` | `{ x, y, z, w }` | identity | Offset rotation in the joint's local space, normalized on write. |
| `scale` | `vector` | `(1, 1, 1)` | Offset scale in the joint's local space. |

```lua
me:set_component("joint_attachment", {
    joint = "hand",
    translation = vector.create(0.0, 0.1, 0.0),
})
```

## Limits

- Commands apply on the next fixed 64 Hz animation tick; a command queued while a tick is already running waits for the following tick. At most 64 animation commands per script frame. `animation.play`, `animation.crossfade` and `animation.add_layer` raise a Lua error when the queue is full; the other commands are dropped and reported in the status bar.
- At most 4 additive layers per entity and 128 live `AnimationLayer` handles.
- At most 8 distinct IK goals per entity. A ninth goal is rejected by the runtime.
- Speeds clamp to `-16..16`, additive weights to `-4..4`, IK weights to `0..1`, twist to `-2π..2π`, two-bone softening to `0..1`, and crossfade durations to `0..3600` seconds.
- Missing or failed rig/clip assets leave the `animator` inert, report a status warning and ignore the command; Lua still sees the call succeed.

## Not exposed to Lua

- Pose matrices, joint world transforms, `joint_world` and animation query helpers: deterministic gameplay uses Rust `Project::tick`.
- Root-motion deltas, playback time and runtime rejection counters; clip events and the finished flag are read through [`world`](world.md#worldanimation_finished).
- Adding normal layers or setting layer masks; `animation.add_layer` adds additive layers only.
- Writing IK targets in model space or reading IK results.
