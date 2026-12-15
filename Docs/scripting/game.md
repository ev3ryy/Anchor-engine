# game

`game` is the bridge from a project's Rust layer into Luau. It exists only when the binary embeds a project that implements `script::GameApi`; an engine-only build has no `game` global, and calling it raises a Lua error. A script that may run under both checks for it first:

```lua
if game == nil then
    return
end
```

`game` is valid for one callback, like `world`. It carries no scene access: reads go through `world`, and the project answers through its snapshot and call names. The project's `GameApi::snapshot` receives the scene, so state kept in a component is reported without a parallel copy.

## Fields

None.

## game.call

**Signature**

```lua
game:call(name: string, ...: any): ()
```

**Returns** nothing. **Throws** when `name` is not in the project's call list, or an argument is not a `boolean`, `number`, `string`, `vector` or `Entity`.

Calls are queued and delivered to the project on its next frame, in call order. The script does not see the effect in the same callback.

**Arguments** accepted per position: `nil`, `boolean`, `number`, `string`, `vector`, `Entity`.

**Example**

```lua
game:call("fire", me, world:position(me) + vector.create(0, 1.6, 0))
```

## game.state

**Signature**

```lua
game:state(handle: Entity): { [string]: any }
```

**Returns** a table of the fields the project published for that entity this frame. An entity the project published nothing for yields an empty table.

**Fields** are project-defined; the engine fixes no names. Values are `boolean`, `number`, `string`, `vector` or an `Entity` handle. A published entity is the same handle a script gets from `world:find`: compare it with `==`, read it through `world`, or pass it back to `game:call`.

**Example**

```lua
local state = game:state(me)
if type(state.health) == "number" and state.health <= 0 then
    return
end
```

## Contract for the project

The project's `script::GameApi` supplies two things:

| Method | Meaning |
|---|---|
| `calls` | `&'static [&'static str]`, indexed by the number `game:call` queues. `game:call("fire", ...)` finds `"fire"` in this list. |
| `snapshot` | Fills `(entity, field, value)` rows from the scene once per frame, before scripts run. `game:state` reads the rows for one entity. |

An empty `calls` list makes every `game:call` an error; an empty snapshot makes every `game:state` return an empty table. A project without a bridge is not required to implement either.

## Implementing in Rust

```rust
impl anchor::script::GameApi for Game {
    fn calls(&self) -> &'static [&'static str] {
        &["fire"]
    }

    fn snapshot(
        &self,
        scene: &anchor::scene::Scene,
        out: &mut Vec<(Entity, &'static str, BridgeValue)>,
    ) {
        for (entity, health) in scene.iter::<Health>() {
            out.push((entity, "health", BridgeValue::Number(f64::from(health.current))));
        }
    }
}
```

`snapshot` runs once per frame before scripts, with the scene's world matrices valid. Keep the published fields small: every row is rebuilt and crossed into Lua each frame.
