# Components

Scripts read components as tables and write them with descriptor tables. Both use the same names as the scene's `.ron` files. Every descriptor field is optional: an omitted field keeps the component's current value, or its default when the component does not exist yet.

## Value names

| Family | Values |
|---|---|
| primitive | `cube`, `sphere`, `cylinder`, `capsule`, `plane`, `cone`, `wedge` |
| light kind | `directional`, `point`, `spot` |
| collider shape | `box`, `sphere`, `capsule`, `cylinder`, `plane` |
| motion | `static`, `kinematic`, `dynamic` |
| collision layer | `world`, `prop`, `character` |
| audio bus | `master`, `music`, `sfx`, `ui` |
| animation looping | `once`, `loop`, `ping_pong` |
| animation root motion | `none`, `extract` |
| component | any registered name: `name`, `mesh`, `camera`, `light`, `environment`, `collider`, `rigid_body`, `character`, `audio_source`, `audio_listener`, `particle_emitter`, `animator`, `joint_attachment`, and the project's own |

An unknown value raises a Lua error naming the field and the value.

## Project components

A component the project registers through `Project::register_components` is a schema like the engine's: a stable name, a field list and a version. Scripts read it with [`world:get_component`](world.md#worldget_component) and write it with [`Entity:set_component`](entity.md#entityset_component), using the same field names the Rust struct declares. `world:query`, `world:for_each` and `world:has` accept its name too.

Field kinds map to Lua as follows:

| Kind | Lua form |
|---|---|
| `bool` | `boolean` |
| `i32`, `u32` | `number` |
| `f32` | `number` |
| `Vec2` | `{ x: number, y: number }` |
| `Vec3` | `vector` |
| `Vec4`, `Quat` | `{ x, y, z, w }` (rotations are normalised on write) |
| `string` | `string` |
| `AssetId` | `string` (GUID) |
| `entity` | `Entity` |
| `enum` | variant name as `string`, the raw number when the field names no variants |
| `Option<T>` | `T?`, `nil` for absent |

A component with a field type outside this table (`Nested` from `Option` of a non-field, or a custom field kind) is refused on write. A component whose type has no `Default` cannot be created by `set_component`; the write is dropped. Its typed `set_*` adds it. `script` is editor-owned: scripts cannot read or write it. `camera` and `environment` are readable and writable on an entity that holds them; an absent one is not created.

## Camera and environment

`camera` and `environment` are engine components, readable and writable through `world:get_component`, `Entity:set_component` and `world:query`. `world:active_camera` returns the entity the frame renders from; the camera's pose is the entity's transform.

### Camera fields

| Field | Type | Meaning |
|---|---|---|
| `fov_y` | `number` | Vertical field of view, radians. |
| `near` | `number` | Near clip distance, metres. |
| `far` | `number` | Far clip distance, metres. |

### Environment fields

| Field | Type | Meaning |
|---|---|---|
| `sky` | `vector` | Linear sky color. |
| `ground` | `vector` | Linear ground color. |
| `ambient_intensity` | `number` | Ambient intensity. |
| `skybox` | `string?` | Skybox `AssetId` GUID, `nil` for none. |
| `skybox_intensity` | `number` | Skybox intensity. |
| `skybox_rotation` | `number` | Skybox yaw around +Y, radians. |

## Audio components

`audio_source` and `audio_listener` are engine components, readable and writable through `world:get_component` and `Entity:set_component`. The dedicated [`audio`](audio.md) table and `Entity:play_audio` / `Entity:stop_audio` cover one-shot and live-sound control; the component defines a persistent scene source.

### AudioSourceDescriptor

| Field | Type | Default |
|---|---|---|
| `clip` | `string?` | `nil` (AssetId GUID) |
| `bus` | `AudioBus?` | `sfx` |
| `volume` | `number?` | `1` |
| `pitch` | `number?` | `1` |
| `looping` | `boolean?` | `false` |
| `autoplay` | `boolean?` | `false` |
| `spatial` | `boolean?` | `true` |
| `min_distance` | `number?` | `1` |
| `max_distance` | `number?` | `50` |
| `rolloff` | `number?` | `1` |
| `priority` | `u32?` | `0` |

`volume` is linear. Changing `volume`, `pitch`, `bus` or spatial fields updates a playing source; changing `clip` restarts it. `autoplay` starts the source on Play and when the entity appears during play; removing it does not stop a playing voice.

### AudioSourceInfo

Read from `world:get_component(entity, "audio_source")`: the same fields. `clip` is the AssetId GUID, or absent for `nil`.

### AudioListenerInfo

Read from `world:get_component(entity, "audio_listener")`: `enabled` (`boolean`, default `true`). The first enabled listener is the audio listener; without one the active game camera is used, and without either spatial sources stay silent while 2D sounds still play.

A component that a script adds through `set_component` is created on the first write if the type has a default.

## Particle components

`particle_emitter` is an engine component, readable and writable through `world:get_component` and `Entity:set_component`. The dedicated [`particles`](particles.md) table starts one-shot visual instances; the component owns a persistent scene emitter.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `effect` | `string?` | `nil` | Particle effect GUID (AssetId). |
| `playing` | `boolean` | `true` | `false` pauses while keeping particles visible. |
| `seed` | `number` | `0` | Seed; changing it recreates the instance on the next tick/frame. |
| `tint` | `{ x, y, z, w }` | `(1, 1, 1, 1)` | Linear RGB and alpha multiplier. |
| `rate_scale` | `number` | `1` | Emission rate scale, clamped to `0..64` on apply. |
| `time_scale` | `number` | `1` | Time scale, clamped to `0..4` on apply. |
| `size_scale` | `number` | `1` | Size scale, clamped to `0..1024` on apply. |

## Animation components

`animator` and `joint_attachment` are engine components, readable and writable through `world:get_component` and `Entity:set_component`. The dedicated [`animation`](animation.md) table queues playback, additive layers and IK goals for the runtime.

### Animator fields

| Field | Type | Default | Meaning |
|---|---|---|---|
| `rig` | `string` (AssetId GUID) | zero GUID | Rig shared by skeletal meshes under this entity. |
| `clip` | `string?` | `nil` | Default clip; `nil` leaves the rig in rest pose. |
| `playing` | `boolean` | `true` | Whether the default clip plays. |
| `looping` | `AnimationLoop?` | `nil` | Playback mode override; `nil` uses the clip default. |
| `speed` | `number` | `1` | Speed multiplier, clamped to `-16..16` on apply. |
| `root_motion` | `AnimationRootMotion` | `none` | Whether the cooked root-motion track is extracted. |

### JointAttachment fields

| Field | Type | Default | Meaning |
|---|---|---|---|
| `animator` | `Entity?` | `nil` | Owning animator; `nil` uses the nearest ancestor with `animator`. |
| `joint` | `string` | `""` | Joint name in the animator's rig. |
| `translation` | `vector` | `(0, 0, 0)` | Offset translation in the joint's local space. |
| `rotation` | `{ x, y, z, w }` | identity | Offset rotation in the joint's local space, normalized on write. |
| `scale` | `vector` | `(1, 1, 1)` | Offset scale in the joint's local space. |

## MeshDescriptor

| Field | Type | Default |
|---|---|---|
| `primitive` | `Primitive?` | `cube` when neither `primitive` nor `mesh` is given |
| `mesh` | `string?` | none |
| `material` | `string?` | the editor's default material |

`material` is a material GUID from the scene; `mesh` is an imported mesh (`MSH1`) `AssetId` GUID. Give at most one of `primitive` and `mesh`; both together raise an error. Omitting `material` uses the built-in grey material or keeps the current material on a partial update.

### MeshInfo

Read from `world:mesh`.

| Field | Type |
|---|---|
| `primitive` | `Primitive?` (absent for imported meshes) |
| `mesh` | `string?` (present for imported meshes) |
| `material` | `string?` (absent for the default material) |

## LightDescriptor

| Field | Type | Default |
|---|---|---|
| `kind` | `LightKind?` | `directional` |
| `color` | `vector?` | white |
| `intensity` | `number?` | `π` |
| `range` | `number?` | `8` (point and spot only) |
| `inner_cone_cos` | `number?` | `0.9397` (spot only) |
| `outer_cone_cos` | `number?` | `0.8192` (spot only) |

### LightInfo

Read from `world:light`.

| Field | Type |
|---|---|
| `kind` | `LightKind` |
| `color` | `vector` |
| `intensity` | `number` |
| `range` | `number?` (point and spot) |
| `inner_cone_cos` | `number?` (spot) |
| `outer_cone_cos` | `number?` (spot) |

## ColliderDescriptor

| Field | Type | Default |
|---|---|---|
| `shape` | `ColliderShapeKind?` | `box` |
| `half_extent` | `vector?` | `(0.5, 0.5, 0.5)`, box only |
| `radius` | `number?` | `0.5`, sphere / capsule / cylinder |
| `half_height` | `number?` | `0.5`, capsule / cylinder |
| `normal` | `vector?` | `(0, 1, 0)`, plane only |
| `constant` | `number?` | `0`, plane only |
| `rotation` | `{number}?` | identity, as `{x, y, z, w}` |
| `sensor` | `boolean?` | `false` |
| `layer` | `CollisionLayer?` | `prop` |

`rotation` is accepted as a table, not a bare four-value list:

```lua
me:set_collider({ shape = "box", rotation = { 0, 0.38, 0, 0.92 } })
```

The collider info table always carries `shape`, `sensor` and `layer`, plus the size fields that shape uses.

### ColliderInfo

Read from `world:collider`.

| Field | Type |
|---|---|
| `shape` | `ColliderShapeKind` |
| `half_extent` | `vector?` (box) |
| `radius` | `number?` (sphere, capsule, cylinder) |
| `half_height` | `number?` (capsule, cylinder) |
| `normal` | `vector?` (plane) |
| `constant` | `number?` (plane) |
| `sensor` | `boolean` |
| `layer` | `CollisionLayer` |

## RigidBodyDescriptor

| Field | Type | Default |
|---|---|---|
| `motion` | `MotionKind?` | `dynamic` |
| `mass` | `number?` | derived from the collider volume |
| `friction` | `number?` | `0.2` |
| `restitution` | `number?` | `0` |

Damping, gravity factor, sleeping and continuous collision keep the engine defaults; a script cannot change them yet.

### RigidBodyInfo

Read from `world:rigid_body`.

| Field | Type |
|---|---|
| `motion` | `MotionKind` |
| `mass` | `number?` |
| `friction` | `number` |
| `restitution` | `number` |

## CharacterDescriptor

A character is a kinematic capsule moved by the project, not by rigid-body dynamics or an engine controller. Its [collider](#colliderdescriptor) is ignored while the component is present: the shape comes from `height` and `radius`. The engine owns collision, grounding and stairs; each tick the project supplies the capsule's velocity and the engine moves it by exactly that, adding no gravity or acceleration of its own. Removing `character` gives the collider back to rigid-body simulation.

| Field | Type | Default |
|---|---|---|
| `height` | `number?` | `1.8` |
| `radius` | `number?` | `0.3` |

Lengths are metres. The entity's world position is the capsule's feet.

### CharacterInfo

Read from `world:character`.

All of `height`, `radius`, each a `number`.

## SpawnDescriptor

| Field | Type | Default |
|---|---|---|
| `name` | `string?` | none |
| `parent` | `Entity?` | root |
| `position` | `vector?` | origin |
| `rotation` | `{number}?` | identity, as `{x, y, z, w}` |
| `scale` | `vector?` | `(1, 1, 1)` |
| `mesh` | `MeshDescriptor?` | none |
| `light` | `LightDescriptor?` | none |
| `collider` | `ColliderDescriptor?` | none |
| `rigid_body` | `RigidBodyDescriptor?` | none |
| `character` | `CharacterDescriptor?` | none |

`position`, `rotation` and `scale` are local to `parent`, matching how a scene file authors a node.
