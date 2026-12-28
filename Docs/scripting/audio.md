# audio

`audio` is the global presentation mixer. Scripts queue sound commands; the engine applies them after the physics step and pumps the audio device before rendering.

Audio never affects the simulation. A replay with the same inputs and scene produces the same world state whether sound plays or not, and a script must not branch gameplay on whether a sound is playing. Playback state (`is_playing`, `is_finished`, position) is deliberately not readable from Lua.

`clip` is an audio `AssetId` (GUID) from the project's audio assets, never a file path. A malformed GUID, an unknown bus or a non-finite number raises a Lua error on the call. A well-formed GUID whose asset is missing raises a warning in the status bar and returns an inert `Sound` handle.

## audio.play

**Signature**

```lua
audio.play(clip: string, opts: AudioPlayOptions?): Sound
```

**Returns** a `Sound` handle for the started voice. **Throws** on an invalid clip GUID, an unknown bus, a non-finite number, `position` combined with `parent`, when 128 `Sound` handles are already live, or when the per-frame audio command queue is full.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `bus` | `AudioBus?` | `"sfx"` | Mixer bus: `"master"`, `"music"`, `"sfx"` or `"ui"`. |
| `volume` | `number?` | `1` | Linear volume, finite, clamped to `0..4`. |
| `pitch` | `number?` | `1` | Playback rate, finite, clamped to `0.25..4`. |
| `loop` | `boolean?` | `false` | Repeat the whole clip until stopped. |
| `spatial` | `boolean?` | `false` | Play as a positional 3D source. |
| `position` | `vector?` | origin | World position of the source. Cannot be combined with `parent`. |
| `parent` | `Entity?` | none | Follow the entity's interpolated world position. Cannot be combined with `position`. |
| `min_distance` | `number?` | `1` | Distance with no attenuation, finite, clamped to `0..100000`. |
| `max_distance` | `number?` | `50` | Distance where attenuation reaches zero, finite, clamped and kept above `min_distance`. |
| `priority` | `number?` | `0` | Non-negative integer; higher priorities survive voice stealing. |

With `spatial = true` and no active listener the voice starts silent and gains its spatial volume once a listener exists.

A missing asset, a failed cook or an expired load request logs a warning and leaves the returned handle inert: its methods are accepted and do nothing until stopped or invalidated.

```lua
local hit = audio.play("11111111-1111-4111-8111-111111111111", {
    bus = "sfx",
    volume = 0.8,
    position = world:position(me),
    spatial = true,
    max_distance = 25,
})
```

## audio.set_bus_volume

**Signature**

```lua
audio.set_bus_volume(bus: AudioBus, volume: number): ()
```

**Returns** nothing. **Throws** on an unknown bus or a non-finite `volume`. `volume` is clamped to `0..4`.

Setting a bus affects voices already playing immediately. Play resets buses to the engine settings.

```lua
audio.set_bus_volume("music", 0.4)
audio.set_bus_volume("sfx", 1.0)
```

## audio.stop_all

**Signature**

```lua
audio.stop_all(): ()
```

**Returns** nothing. Stops every game voice with a short fade, clears pending script sounds and invalidates every live `Sound` handle. Editor preview voices are not affected.

```lua
audio.stop_all()
```

## Sound.stop

**Signature**

```lua
sound:stop(): ()
```

**Returns** nothing. **Throws** if the handle is stale or the per-frame audio command queue is full of stop commands. Fades out the voice and invalidates the handle immediately.

```lua
local beep = audio.play("11111111-1111-4111-8111-111111111111")
beep:stop()
```

## Sound.set_volume

**Signature**

```lua
sound:set_volume(volume: number): ()
```

**Returns** nothing. **Throws** on a stale handle or a non-finite `volume`; `volume` is clamped to `0..4`.

```lua
local beep = audio.play("11111111-1111-4111-8111-111111111111")
beep:set_volume(0.25)
```

## Sound.set_pitch

**Signature**

```lua
sound:set_pitch(pitch: number): ()
```

**Returns** nothing. **Throws** on a stale handle or a non-finite `pitch`; `pitch` is clamped to `0.25..4`.

```lua
local beep = audio.play("11111111-1111-4111-8111-111111111111")
beep:set_pitch(1.5)
```

## Sound.set_position

**Signature**

```lua
sound:set_position(value: vector): ()
```

**Returns** nothing. **Throws** on a stale handle or a non-finite vector. Sets the world position and detaches the sound from its parent entity.

```lua
local beep = audio.play("11111111-1111-4111-8111-111111111111", { spatial = true })
beep:set_position(vector.create(0, 2, 0))
```

## Sound.set_parent

**Signature**

```lua
sound:set_parent(parent: Entity?): ()
```

**Returns** nothing. **Throws** on a stale handle or a non-entity argument. With an entity the sound follows that entity's world position; `nil` keeps the current position.

```lua
local beep = audio.play("11111111-1111-4111-8111-111111111111", { spatial = true })
beep:set_parent(me)
beep:set_parent(nil)
```

## Sound handles

A `Sound` is a generational token returned by `audio.play`. It becomes stale after `Sound:stop`, after the voice ends naturally, after `audio.stop_all`, and when the engine stops or restarts Play. Calling a method on a stale handle raises a Lua error; the token is never reused for another voice.

`Sound` has no `is_playing`, `is_finished` or position readback. A Rust project can inspect `audio::Audio` directly for a debug HUD without making Lua gameplay depend on non-deterministic output.

## Types

| Type | Values |
|---|---|
| `AudioBus` | `"master"`, `"music"`, `"sfx"`, `"ui"` |

## Limits and loading

- Clips load and cook in the background. A `Sound` whose clip is still loading waits in the pending queue; when the clip is ready the voice starts from the beginning.
- The pending queue holds at most 16 sounds; each waits at most 5 seconds. A stopped sound is removed from the queue and never starts.
- A script frame may queue at most 64 audio commands. Non-critical commands that do not fit are dropped and reported in the status bar; `audio.play` and stop calls raise a Lua error instead. `audio.stop_all` always queues and supersedes queued stop commands.
- At most 128 `Sound` handles may be live at once; `audio.play` raises a Lua error when the handle list is full.

## Entity audio

`Entity:play_audio()` restarts an `AudioSource` from the beginning and `Entity:stop_audio()` stops it. See [`entity.md`](entity.md#entityplay_audio) and [`components.md`](components.md#audio-components).
