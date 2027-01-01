# world

`world` is the read side of the scene. It is valid for one callback; do not store it in module state.

Handles passed in are `Entity` values from `world:find`, `world:spawn`, `world:children`, `world:entities` or the `me` argument. A handle that is not alive raises a Lua error. Two handles to the same entity are equal under `==`.

Physics queries (`raycast`, `overlaps_sphere`, `linear_velocity`, `contacts`) report the last simulated tick, not the scene's current transforms: scripts run before the step, so an entity moved by this frame's commands is not yet where a query finds it.

## Fields

| Field | Type | Meaning |
|---|---|---|
| `world.time` | `number` | Simulated seconds: the physics tick times `1/64`, not the variable frame delta. A frame that runs no fixed step does not advance it. |
| `world.tick` | `number` | Frames since Play started, incremented once per script pass. |
| `world.dt` | `number` | Seconds in the current frame. |

## world.entity

**Signature**

```lua
world:entity(handle: Entity): ()
```

**Returns** nothing. **Throws** if the handle is stale or still pending.

**Example**

```lua
world:entity(me) -- throws if me was despawned
```

## world.alive

**Signature**

```lua
world:alive(handle: Entity): boolean
```

**Returns** whether the entity still exists.

**Example**

```lua
if not world:alive(target) then return end
```

## world.position

**Signature**

```lua
world:position(handle: Entity): vector
```

**Returns** the world position. **Space** world.

**Example**

```lua
local p = world:position(me)
```

## world.rotation

**Signature**

```lua
world:rotation(handle: Entity): (number, number, number, number)
```

**Returns** the world rotation as `x, y, z, w`. **Space** world.

**Example**

```lua
local x, y, z, w = world:rotation(me)
```

## world.scale

**Signature**

```lua
world:scale(handle: Entity): vector
```

**Returns** the local scale. **Space** local: a child keeps its own scale regardless of its parent.

**Example**

```lua
local s = world:scale(me)
```

## world.yaw

**Signature**

```lua
world:yaw(handle: Entity): number
```

**Returns** the yaw in radians, derived from the entity's forward axis. Yaw `0` looks down `-Z`.

**Example**

```lua
local turn = world:yaw(me)
```

## world.name

**Signature**

```lua
world:name(handle: Entity): string?
```

**Returns** the `Name` component, or `nil` if the entity has none.

**Example**

```lua
local label = world:name(me) or "unnamed"
```

## world.find

**Signature**

```lua
world:find(name: string): Entity?
```

**Returns** the first entity whose name matches, or `nil`. **Cost** linear scan over all named entities.

**Example**

```lua
local door = world:find("Door")
```

## world.parent

**Signature**

```lua
world:parent(handle: Entity): Entity?
```

**Returns** the parent handle, or `nil` for a root.

**Example**

```lua
local parent = world:parent(me)
```

## world.children

**Signature**

```lua
world:children(handle: Entity): { Entity }
```

**Returns** the direct children in sibling order. Allocate a new table per call; do not call it per entity in a hot loop.

**Example**

```lua
for _, child in world:children(me) do
    child:set_scale(vector.create(1, 1, 1))
end
```

## world.entities

**Signature**

```lua
world:entities(): { Entity }
```

**Returns** every live entity in ascending slot index. **Cost** one userdata allocation per entity, do not call it every frame for large scenes.

**Example**

```lua
for _, entity in world:entities() do
    if world:has(entity, "collider") then
        -- ...
    end
end
```

## world.has

**Signature**

```lua
world:has(handle: Entity, component: string): boolean
```

`component` is a registered component name: the engine's (`"name"`, `"mesh"`, `"camera"`, `"light"`, `"environment"`, `"collider"`, `"rigid_body"`, `"character"`, `"audio_source"`, `"audio_listener"`, `"particle_emitter"`, `"animator"`, `"joint_attachment"`) or one the project registered. Any other string raises an error.

**Example**

```lua
if world:has(me, "rigid_body") then
    -- ...
end
```

## world.component_names

**Signature**

```lua
world:component_names(): { string }
```

**Returns** every registered component name a script may touch, engine components first. A project component registered in `Project::register_components` is listed, whether or not any entity holds it. `script` is editor-owned and not listed; `camera` and `environment` are listed and follow [`components.md`](components.md#camera-and-environment).

**Example**

```lua
for _, name in world:component_names() do
    print(name)
end
```

## world.get_component

**Signature**

```lua
world:get_component(handle: Entity, component: string): { [string]: any }?
```

**Returns** the component's fields as a table, or `nil` when the entity does not have it. Field values follow the schema kinds: `boolean`, number, `string`, `vector`, `{ x, y, z, w }` for rotations, the variant name for an enum, an `Entity` handle for an entity reference, and `nil` for an absent optional field.

A project component is readable the same way as an engine one. `audio_source` and `audio_listener` fields follow [`components.md`](components.md#audio-components); one-shot playback uses the [`audio`](audio.md) table. `animator` and `joint_attachment` fields follow [`components.md`](components.md#animation-components); playback, additive layers and IK goals use the [`animation`](animation.md) table.

**Example**

```lua
local health = world:get_component(me, "health")
if health and health.current <= 0 then
    me:despawn()
end
```

## world.query

**Signature**

```lua
world:query(components: { string }): { Entity }
```

**Returns** the entities holding every named component, in ascending slot index. An empty list and an unknown name raise an error. **Cost** linear over the live entities; content-time use, not a per-entity hot loop.

**Example**

```lua
for _, enemy in world:query({ "health", "script" }) do
    print(world:name(enemy))
end
```

## world.for_each

**Signature**

```lua
world:for_each(components: { string }, callback: (Entity) -> ()): ()
```

Calls `callback` once per entity holding every named component, in the order [`world.query`](#worldquery) returns them. An error inside the callback stops the pass and is raised to the caller.

**Example**

```lua
world:for_each({ "health" }, function(entity)
    print(world:get_component(entity, "health").current)
end)
```

**Example**

```lua
if world:has(me, "rigid_body") then
    -- ...
end
```

## world.mesh

**Signature**

```lua
world:mesh(handle: Entity): MeshInfo?
```

**Returns** a table describing the mesh, or `nil`. See [components.md](components.md#meshinfo).

**Example**

```lua
local mesh = world:mesh(me)
if mesh and mesh.primitive == "cube" then
    -- ...
end
```

## world.light

**Signature**

```lua
world:light(handle: Entity): LightInfo?
```

**Returns** a table describing the light, or `nil`. See [components.md](components.md#lightinfo).

**Example**

```lua
local light = world:light(me)
```

## world.collider

**Signature**

```lua
world:collider(handle: Entity): ColliderInfo?
```

**Returns** a table describing the collider, or `nil`. See [components.md](components.md#colliderinfo).

**Example**

```lua
local collider = world:collider(me)
```

## world.rigid_body

**Signature**

```lua
world:rigid_body(handle: Entity): RigidBodyInfo?
```

**Returns** a table describing the rigid body, or `nil`. See [components.md](components.md#rigidbodyinfo).

**Example**

```lua
local body = world:rigid_body(me)
```

## world.character

**Signature**

```lua
world:character(handle: Entity): CharacterInfo?
```

**Returns** a table describing the character capsule, or `nil`. See [components.md](components.md#characterinfo).

**Example**

```lua
local character = world:character(me)
```

## world.raycast

**Signature**

```lua
world:raycast(origin: vector, direction: vector, max_distance: number, layer: CollisionLayer?): RayHit?
```

**Returns** the closest hit, or `nil` when nothing is within `max_distance`. `direction` is normalised: only its sign matters, and `max_distance` is the ray's length in metres. Without `layer` the ray tests every collider; character controllers are capsules and are hit when `layer` is `"character"` or absent. **Throws** if `direction` is zero, `max_distance` is not positive, or `layer` is not a `CollisionLayer`.

**Example**

```lua
local hit = world:raycast(world:position(me) + vector.create(0, 1.6, 0), vector.create(0, -1, 0), 10, "world")
if hit then
    print(hit.distance, hit.entity)
end
```

### RayHit

| Field | Type | Meaning |
|---|---|---|
| `entity` | `Entity` | The entity whose collider was hit. |
| `point` | `vector` | Hit point, world space. |
| `normal` | `vector` | Outward surface normal, unit length. |
| `distance` | `number` | Metres from the origin along the ray. |

## world.raycast_all

**Signature**

```lua
world:raycast_all(origin: vector, direction: vector, max_distance: number, layer: CollisionLayer?): { RayHit }
```

**Returns** every body and character capsule along the ray as a list of [`RayHit`](#rayhit) tables, nearest first, one hit per entity. Without `layer` every collider is tested. The arguments follow [`world:raycast`](#worldraycast) and raise the same errors.

**Example**

```lua
for _, hit in world:raycast_all(origin, direction, 50) do
    print(hit.distance, hit.entity)
end
```

## world.shape_cast

**Signature**

```lua
world:shape_cast(shape: ColliderInfo, origin: vector, rotation: { number }?, direction: vector, max_distance: number, layer: CollisionLayer?): RayHit?
```

Sweeps `shape` from `origin` along `direction` for `max_distance` metres and returns the first body it meets, or `nil`. `shape` uses the [collider shape fields](components.md#colliderdescriptor): `shape` plus the size fields that shape takes; `offset`, `sensor`, `layer` and `rotation` inside the table are ignored. `rotation` positions the swept shape and defaults to identity, as `{x, y, z, w}`. `direction` is normalised; `max_distance` is in metres. Character controllers are not swept. **Throws** if the shape is unknown or a plane, `direction` is zero, or `max_distance` is not positive.

**Example**

```lua
local hit = world:shape_cast(
    { shape = "sphere", radius = 0.25 },
    world:position(me) + vector.create(0, 0.5, 0),
    nil,
    vector.create(0, -1, 0),
    2,
    "world"
)
```

## world.overlaps_sphere

**Signature**

```lua
world:overlaps_sphere(center: vector, radius: number, layer: CollisionLayer?): { Entity }
```

**Returns** the entities whose collider overlaps the sphere, in ascending entity index. Character controllers are included under `"character"` or no layer. A body with several colliders appears once. **Throws** if `radius` is not positive or `layer` is not a `CollisionLayer`.

**Example**

```lua
for _, entity in world:overlaps_sphere(world:position(me), 3, "prop") do
    print(world:name(entity))
end
```

## world.linear_velocity

**Signature**

```lua
world:linear_velocity(handle: Entity): vector?
```

**Returns** the entity's velocity in metres per second, or `nil` when it has none: static and kinematic bodies, and entities without a simulated body. A character controller reports its own velocity.

**Example**

```lua
local velocity = world:linear_velocity(me)
local speed = velocity and vector.magnitude(velocity) or 0
```

## world.angular_velocity

**Signature**

```lua
world:angular_velocity(handle: Entity): vector?
```

**Returns** the entity's angular velocity in radians per second, or `nil` when it has no dynamic body.

**Example**

```lua
local spin = world:angular_velocity(me)
if spin and vector.magnitude(spin) > 10 then
    print("spinning")
end
```

## world.character_on_ground

**Signature**

```lua
world:character_on_ground(handle: Entity): boolean?
```

**Returns** whether the entity's character controller stands on a surface, or `nil` when the entity has no character controller. The value is from the last simulated tick.

**Example**

```lua
if world:character_on_ground(me) then
    print("grounded")
end
```

## world.active_camera

**Signature**

```lua
world:active_camera(): Entity?
```

**Returns** the handle of the scene camera the frame renders from, or `nil` when no camera exists. The camera is a scene entity: move it with `Entity:set_position`/`Entity:set_rotation` and change its lens with `set_component("camera", ...)`.

**Example**

```lua
local camera = world:active_camera()
if camera then
    camera:set_position(world:position(me) - vector.create(0, 0, 4))
end
```

## world.animation_finished

**Signature**

```lua
world:animation_finished(handle: Entity): boolean?
```

**Returns** whether the entity's animator has finished its current clip, or `nil` when the entity has no `animator` component or no animation runtime tracks it yet. `true` also holds for a stopped animator. The value is from the last 64 Hz animation tick, not from a command queued this frame.

**Example**

```lua
if world:animation_finished(me) then
    animation.crossfade(me, "22222222-2222-4222-8222-222222222222")
end
```

## world.animation_events

**Signature**

```lua
world:animation_events(handle: Entity): { string }
```

**Returns** the names of the clip events fired for the entity on the last 64 Hz animation tick, in emission order. Empty when no event fired, when the entity has no `animator`, or when no animation runtime tracks it. An event is visible for one frame at most; a frame that ran several ticks reports the events of the last tick.

**Example**

```lua
for _, name in world:animation_events(me) do
    if name == "step" then
        audio.play("11111111-1111-4111-8111-111111111111")
    end
end
```

## world.contacts

**Signature**

```lua
world:contacts(): { Contact }
```

**Returns** the contacts of the last simulated tick: pairs that appeared, and pairs that ended. A contact that merely lasts is not repeated, so a script that wants to react to a touch stores the pair itself. Both sides are world entities; compare with `==` against handles.

A pair ends when the bodies separate, when one falls asleep, or when one is destroyed while still awake. A resting body that falls asleep and is then removed reports nothing.

**Example**

```lua
for _, contact in world:contacts() do
    if contact.began and contact.a == me then
        print("touched", world:name(contact.b))
    end
end
```

### Contact

| Field | Type | Meaning |
|---|---|---|
| `a` | `Entity` | First side, by physics body order — not by script relevance. |
| `b` | `Entity` | Second side. |
| `began` | `boolean` | `true` when the pair appeared in this tick, `false` when it ended. |
| `sensor` | `boolean` | The contact involves a sensor collider, so nothing was pushed apart. |

## Input

Input is sampled once per frame before any script runs, so every script in a frame sees the same sample. A `pressed` or `released` edge is `true` for exactly one frame.

Keys and buttons held or typed into the editor UI are not reported: a script never sees a key being bound, a value being typed into a field, or a click that is adjusting a gizmo. When the editor consumes the keyboard or pointer, the corresponding masks are empty for that frame and the cursor reads zero and outside.

### Key names

| Group | Names |
|---|---|
| Letters | `"a"` … `"z"` |
| Digits | `"0"` … `"9"` |
| Arrows | `"arrow_left"`, `"arrow_right"`, `"arrow_up"`, `"arrow_down"` |
| Modifiers | `"shift_left"`, `"shift_right"`, `"control_left"`, `"control_right"`, `"alt_left"`, `"alt_right"`, `"super_left"`, `"super_right"` |
| Editing | `"backspace"`, `"delete"`, `"home"`, `"end"`, `"enter"`, `"tab"` |
| Other | `"escape"`, `"space"` |

Any other name raises a Lua error.

### Mouse buttons

`"left"`, `"right"`, `"middle"`, `"back"`, `"forward"`. Any other name raises a Lua error.

## world.key_down

**Signature**

```lua
world:key_down(name: Key): boolean
```

**Returns** whether the key is held this frame, repeat included.

**Example**

```lua
if world:key_down("w") then
    -- ...
end
```

## world.key_pressed

**Signature**

```lua
world:key_pressed(name: Key): boolean
```

**Returns** `true` only on the frame the key went down. OS key repeat does not retrigger it.

**Example**

```lua
if world:key_pressed("escape") then
    -- ...
end
```

## world.key_released

**Signature**

```lua
world:key_released(name: Key): boolean
```

**Returns** `true` only on the frame the key went up.

**Example**

```lua
if world:key_released("space") then
    -- ...
end
```

## world.mouse_down

**Signature**

```lua
world:mouse_down(button: MouseButton): boolean
```

**Returns** whether the button is held this frame.

**Example**

```lua
if world:mouse_down("right") then
    -- ...
end
```

## world.mouse_pressed

**Signature**

```lua
world:mouse_pressed(button: MouseButton): boolean
```

**Returns** `true` only on the frame the button went down.

**Example**

```lua
if world:mouse_pressed("left") then
    -- fire
end
```

## world.mouse_released

**Signature**

```lua
world:mouse_released(button: MouseButton): boolean
```

**Returns** `true` only on the frame the button went up.

**Example**

```lua
if world:mouse_released("left") then
    -- ...
end
```

## world.mouse_delta

**Signature**

```lua
world:mouse_delta(): (number, number)
```

**Returns** how far the pointer moved since the previous frame, in pixels, as `x, y`. Zero when the pointer did not move, and while the editor consumes the pointer.

**Example**

```lua
local dx, dy = world:mouse_delta()
```

## world.cursor

**Signature**

```lua
world:cursor(): (number, number)
```

**Returns** the pointer position in window physical pixels as `x, y`, with the origin at the top-left corner of the window. Zero while the pointer is captured or the editor consumes it. In editor Play the position is window-relative, not viewport-relative.

**Example**

```lua
local x, y = world:cursor()
```

## world.cursor_inside

**Signature**

```lua
world:cursor_inside(): boolean
```

**Returns** whether the pointer is over the window. `false` while the pointer is captured or the editor consumes it.

**Example**

```lua
if world:cursor_inside() then
    -- ...
end
```

## world.scroll

**Signature**

```lua
world:scroll(): (number, number)
```

**Returns** wheel movement accumulated this frame, in notches, as `x, y`. Positive `y` is a scroll away from the user. Zero when the wheel was not turned, and while the editor consumes the pointer.

**Example**

```lua
local _, wheel = world:scroll()
```

## world.spawn

**Signature**

```lua
world:spawn(descriptor: SpawnDescriptor?): Entity
```

Creates an entity with the components named in `descriptor` and returns a handle. Writing through it works in the same frame. Reading it raises an error until the command applies, which happens after every script has run; from the next frame on the same handle reads, compares with `==` against `world:find`, and passes to `game:call`.

A spawn without `position` starts at the origin. A spawn without `mesh` is invisible. Missing `parent` makes it a root.

**Example**

```lua
local crate = world:spawn({
    name = "Crate",
    position = vector.create(0, 2, 0),
    mesh = { primitive = "cube" },
    collider = { shape = "box", half_extent = vector.create(0.5, 0.5, 0.5) },
    rigid_body = { motion = "dynamic", mass = 20 },
})
crate:set_position(vector.create(0, 4, 0))
```

## world.spawn_prefab

**Signature**

```lua
world:spawn_prefab(source: string, descriptor: PrefabSpawnDescriptor?): Entity
```

Creates an instance of an authored `.prefab.ron` asset and returns a handle to its root entity. `source` is the file path relative to the project root or the assets folder, for example `"props/crate.prefab.ron"`. An unknown path raises an error before anything is queued.

The prefab's subtree spawns with the root; descendants are reached through `world:children`. Edits to the returned root and its descendants apply to this instance only. The pose composes with the prefab root's local transform. Spawns apply after the scripts have run, like `world:spawn`: writes through the handle work in the same frame and reads start on the next frame.

**Example**

```lua
local crate = world:spawn_prefab("props/crate.prefab.ron", {
    position = vector.create(0, 2, 0),
    parent = world:find("Crates"),
})
```

## world.debug_line

**Signature**

```lua
world:debug_line(a: vector, b: vector, color: vector?): ()
```

Queues a line for this frame's editor overlay. `color` is RGB in `0..1`, alpha is always `1`. Lines are not drawn in a built (non-editor) run.

**Example**

```lua
world:debug_line(vector.create(0, 0, 0), vector.create(0, 5, 0), vector.create(1, 0, 0))
```
