# world

`world` is the read side of the scene. It is valid for one callback; do not store it in module state.

Handles passed in are `Entity` values from `world:find`, `world:spawn`, `world:children`, `world:entities` or the `me` argument. A handle that is not alive raises a Lua error.

## Fields

| Field | Type | Meaning |
|---|---|---|
| `world.time` | `number` | Seconds since Play started. Simulation time, not wall clock. |
| `world.tick` | `number` | Frames since Play started. |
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
world:has(handle: Entity, component: ComponentName): boolean
```

`ComponentName` is one of `"name"`, `"mesh"`, `"light"`, `"collider"`, `"rigid_body"`, `"character"`. Any other string raises an error.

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

**Returns** a table describing the character controller, or `nil`. See [components.md](components.md#characterinfo).

**Example**

```lua
local character = world:character(me)
```

## world.spawn

**Signature**

```lua
world:spawn(descriptor: SpawnDescriptor?): Entity
```

Creates an entity with the components named in `descriptor` and returns a handle. The handle is written to normally; reading it in the same frame raises an error because the entity does not exist until commands apply.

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
