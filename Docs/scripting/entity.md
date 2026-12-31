# Entity

An `Entity` handle is the write side of the scene. Handles come from `world:find`, `world:spawn`, `world:children`, `world:entities` and the `me` argument of `start` and `update`.

Writes are queued, not immediate. They apply after every script in the frame has run, so a write is not visible to other scripts until the next frame. A write to a despawned entity is dropped; `world:alive` tells you whether the handle still works.

Two handles to the same entity are equal under `==`. A handle that has not been resolved yet (a spawn in this frame) is not equal to any entity handle.

All methods return nothing.

## Space

| Method | Space |
|---|---|
| `set_position`, `set_rotation`, `set_yaw` | world |
| `set_scale`, reads of scale in `world:scale` | local |

## Entity.set_position

**Signature**

```lua
handle:set_position(value: vector): ()
```

Moves the entity to a world position. Keeps its scale. Under a scaled parent the local transform is recomputed so the world position is exactly `value`.

**Example**

```lua
me:set_position(vector.create(0, 3, 0))
```

## Entity.set_rotation

**Signature**

```lua
handle:set_rotation(x: number, y: number, z: number, w: number): ()
```

Sets the world rotation as a quaternion. Throws on a non-finite or zero-length quaternion.

**Example**

```lua
local half = math.rad(45) / 2
me:set_rotation(0, math.sin(half), 0, math.cos(half))
```

## Entity.set_yaw

**Signature**

```lua
handle:set_yaw(radians: number): ()
```

Sets the world rotation to a rotation of `radians` around `+Y`. Useful for objects that only turn.

**Example**

```lua
me:set_yaw(world:yaw(me) + dt)
```

## Entity.set_scale

**Signature**

```lua
handle:set_scale(value: vector): ()
```

Sets the local scale. Every component must be finite and greater than `1e-6`; a zero scale would make the entity's matrix singular and is rejected.

**Example**

```lua
me:set_scale(vector.create(2, 2, 2))
```

## Entity.set_name

**Signature**

```lua
handle:set_name(name: string): ()
```

Adds or replaces the `Name` component.

**Example**

```lua
me:set_name("Door")
```

## Entity.set_parent

**Signature**

```lua
handle:set_parent(parent: Entity?): ()
```

Reparents the entity, keeping its **local** transform. `nil` makes it a root. Throws when the parent would create a cycle.

Because positions are applied after structural changes, this pair always lands where you expect:

```lua
me:set_parent(holder)          -- applied first
me:set_position(vector.create(0, 1, 0))  -- world, resolved against holder
```

## Entity.set_mesh

**Signature**

```lua
handle:set_mesh(mesh: MeshDescriptor): ()
```

Adds or updates the mesh. Only the fields you pass change; omitted fields keep their current value, or a cube with the default material when the component is new. Give either `primitive` or an imported `mesh` GUID, never both; both raises an error. See [components.md](components.md#meshdescriptor).

**Example**

```lua
me:set_mesh({ primitive = "sphere" })
me:set_mesh({ mesh = "33333333-3333-4333-8333-333333333333" })
```

## Entity.set_light

**Signature**

```lua
handle:set_light(light: LightDescriptor): ()
```

Adds or updates a light. See [components.md](components.md#lightdescriptor).

**Example**

```lua
me:set_light({ kind = "point", color = vector.create(1, 0.5, 0), range = 12 })
```

## Entity.set_collider

**Signature**

```lua
handle:set_collider(collider: ColliderDescriptor): ()
```

Adds or updates a collider. See [components.md](components.md#colliderdescriptor).

**Example**

```lua
me:set_collider({ shape = "sphere", radius = 0.75, layer = "prop" })
```

## Entity.set_rigid_body

**Signature**

```lua
handle:set_rigid_body(rigid_body: RigidBodyDescriptor): ()
```

Adds or updates a rigid body. See [components.md](components.md#rigidbodydescriptor).

Changing a body's motion, mass, friction or restitution rebuilds it in the physics backend on the next frame, which resets its velocity.

**Example**

```lua
me:set_rigid_body({ motion = "dynamic", mass = 5, restitution = 0.4 })
```

## Entity.set_character

**Signature**

```lua
handle:set_character(character: CharacterDescriptor): ()
```

Adds or updates the character capsule. See [components.md](components.md#characterdescriptor).

**Example**

```lua
me:set_character({ height = 1.8, radius = 0.35 })
```

## Entity.set_component

**Signature**

```lua
handle:set_component(component: string, fields: { [string]: any }): ()
```

Adds or updates a component by its registered name and writes the named fields; a field not in `fields` keeps its current value, or the type's default when the entity lacks the component. This is how a project component is written from Lua; the typed `set_mesh` and siblings are the equivalent for the engine's own. `animator` and `joint_attachment` fields are listed in [`components.md`](components.md#animation-components); animation playback commands use the [`animation`](animation.md) table.

Field values follow the schema kinds, the same forms [`world:get_component`](world.md#worldget_component) returns. An enum takes its variant name. A component whose type has no default cannot be added this way; the write is dropped on apply. Add it through the typed `set_*` instead. `camera` and `environment` are writable on an entity that already holds them (see [`components.md`](components.md#camera-and-environment)); `script` is editor-owned and raises an error. An unknown component or field name raises an error.

**Example**

```lua
me:set_component("health", { current = 50, max = 100 })
me:set_component("inventory", { slots = 4 })
```

## Entity.remove

**Signature**

```lua
handle:remove(component: string): ()
```

Removes a component by its registered name, engine or project. Removing a component the entity does not have does nothing. An unknown name, or the editor-owned `script` component, raises an error.

**Example**

```lua
me:remove("rigid_body")
```

## Entity.play_audio

**Signature**

```lua
handle:play_audio(): ()
```

Restarts the entity's `AudioSource` from the beginning. It has no effect when the entity lacks an `audio_source` component. A missing or failed clip leaves silence and reports a warning in the status bar.

**Example**

```lua
me:play_audio()
```

## Entity.stop_audio

**Signature**

```lua
handle:stop_audio(): ()
```

Stops the entity's currently playing `AudioSource` voice with a short fade. Autoplay does not restart it until the next Play or `play_audio` call. **Throws** when the per-frame audio command queue is full of stop commands.

**Example**

```lua
me:stop_audio()
```

## Entity.despawn

**Signature**

```lua
handle:despawn(): ()
```

Destroys the entity and its children at the end of the frame. Handles to it become stale; later writes are dropped and later reads raise an error.

**Example**

```lua
me:despawn()
```

## Entity.apply_impulse

**Signature**

```lua
handle:apply_impulse(impulse: vector): ()
```

Queues an impulse in newton-seconds at the body's centre of mass. The velocity changes by `impulse / mass`; the body wakes. Applies at the first physics tick after the frame, once, even when the frame covers several ticks. A static or kinematic body, or an entity without one, ignores it.

**Example**

```lua
me:apply_impulse(vector.create(0, 5, 0))
```

## Entity.apply_impulse_at

**Signature**

```lua
handle:apply_impulse_at(point: vector, impulse: vector): ()
```

Queues an impulse in newton-seconds at a world-space point, which also spins the body: the off-centre part of the impulse becomes angular velocity. Same timing and rules as [apply_impulse](#entityapply_impulse).

**Example**

```lua
local hit = world:raycast(eye, forward, 50)
if hit then
    world:find("Crate"):apply_impulse_at(hit.point, forward * 20)
end
```

## Entity.set_linear_velocity

**Signature**

```lua
handle:set_linear_velocity(velocity: vector): ()
```

Replaces the body's linear velocity in metres per second, instead of adding to it. Same timing and rules as [apply_impulse](#entityapply_impulse). This targets rigid bodies only; a character capsule is moved by the project through the fixed tick, not from a script.

**Example**

```lua
me:set_linear_velocity(vector.create(0, 0, 0))
```
