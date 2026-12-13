# Modules

## Loading

A module path comes from the `Script` component on a scene node. The script folder is the project's `scripts` folder, or `<scene folder>/scripts` without a project. Resolution rules:

| Input | Resolves to |
|---|---|
| `door.luau` | `<script folder>/door.luau` |
| `scripts/door.luau` | the same file |
| `../door.luau` | rejected |
| `/abs/door.luau` | rejected |
| `door.txt` | rejected |

Modules are compiled once and cached by path. An empty `module` disables the script.

## Callbacks

```lua
local M = {}

function M.start(world: World, self: any, me: Entity): ()
function M.update(world: World, self: any, dt: number, me: Entity): ()
function M.stop(self: any, me: Entity?): ()

return M
```

| Callback | Called |
|---|---|
| `start` | once, when the instance is created |
| `update` | every frame, after every `start` of that frame |
| `stop` | when the instance is dropped or Play stops |

A module may define any subset. A module that returns no table runs its body once at `start` and never receives `update` or `stop`.

`self` is the returned table, unique per instance. Two entities bound to the same module get separate tables.

## require

```lua
local Util = require("util")
local Part = require("parts/part")
```

Paths resolve under the script folder, with the same validation as a module path. `require` cannot reach outside the script folder and cannot load anything that is not `.luau`.

The module body runs on every `require` call; the engine keeps no require cache. Store the result where it is used, not inside a per-frame loop.

## Global module

`scripts/game.luau` is loaded once when Play starts and updated after every instance.

```lua
local Game = {}

function Game.start(world: World): ()
function Game.update(world: World, dt: number): ()
function Game.stop(): ()

return Game
```

The file is optional; a missing `game.luau` is not an error.

## Lifecycle and Play

| Moment | What happens |
|---|---|
| Play pressed | the global module if present gets `start`; every bound instance is created and gets `start` |
| every frame | instances get `update`, then the global module gets `update` |
| Stop pressed | instances and the global module get `stop`; the scene returns to its pre-Play snapshot |

Entities and components created by scripts during Play disappear on Stop, because Stop restores the snapshot taken when Play started.

## Errors and budgets

- A syntax error in a module disables only the instances bound to it; the error appears once in the status bar.
- A runtime error disables that instance for the rest of the session. Other instances continue.
- A script that exceeds the per-frame step budget or the memory limit is disabled the same way.
- Every failed script stays listed, with its entity name and error, in the Stats panel until Play stops.
- `print` appends a line to the Console tab; the history stays readable and up to 256 lines per frame are kept.

Budgets are set in the editor's Game settings: memory limit in MiB, step budget in milliseconds.

## Console

`print` writes to the editor's Console tab, not stdout, in the same history the project's Rust layer writes to through `Game::log`. Lines appear in the order they were printed, and the tab keeps the history until Clear is pressed or Play restarts.

```lua
print("health", 100, vector.create(1, 2, 3))
```

Arguments are joined with a tab, each converted with `tostring`. A frame that prints more than 256 lines has the rest dropped; the step budget normally stops a runaway loop first.

## Hot reload

While Play is running, editing a `.luau` file under the script folder reloads every instance of the changed module. Each instance gets a fresh table and `start` runs again; the scene is not touched, so component changes made by the previous version stay. Hot reload is a debug-build feature.

## Strict typing

`engine.d.luau` ships with the engine for `luau-analyze --defs`. A module that starts with `--!strict` type-checks against it:

```lua
--!native
--!strict

local Door = {}

export type DoorState = { open: boolean }

function Door.update(world: World, self: DoorState, dt: number, me: Entity): ()
    me:set_position(vector.create(0, 0, 0))
end

return Door
```

`--!native` compiles that module to native code on first load. `--!strict` alone is enough for the analyzer; both together are the recommended default.

```sh
luau-analyze --mode=strict --defs=engine.d.luau door.luau
```
