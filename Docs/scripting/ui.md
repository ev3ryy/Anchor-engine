# ui

`ui` is the global presentation table for the game HUD. Scripts queue drawing and widget commands during `update`; the engine replays them into the UI paint list after every script has run, then draws the result after the scene's post process and FXAA. UI never enters the fixed tick and never changes replay hashes.

Widgets read the interaction snapshot taken at the start of the frame, before `Project::update` and scripts. A widget registered by geometry in frame N starts receiving pointer clicks from frame N+1. Stateful widgets (`slider`, `text_input`) keep their value in engine memory by id, and the return value is that engine value, so feed it back into the next frame's call.

## Coordinates and color

- Coordinates are logical points from the top-left corner of the render target: the window in standalone game mode, the viewport inside the editor in Play.
- Colors are `vector.create(r, g, b)` in sRGB `0..1`. Transparency is a separate `opacity`/`alpha` field; every number must be finite.
- Logical points are scaled by the window scale factor and `GameSettings::ui_scale`.

## ui.size

**Signature**

```lua
ui.size(): (number, number)
```

**Returns** the logical width and height of the target in points.

```lua
local width, height = ui.size()
local panel = { x = 0, y = 0, w = 80, h = 24 }
```

## ui.rect

**Signature**

```lua
ui.rect(rect: Rect, opts: RectOptions?): ()
```

**Returns** nothing. **Throws** on non-finite numbers, negative width/height/radius/border/shadow blur, or a malformed table.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `color` / `fill` | `vector?` | `(1, 1, 1)` | sRGB fill, clamped to `0..1`. |
| `opacity` / `alpha` | `number?` | `1` | Fill alpha, clamped to `0..1`. |
| `radius` | `number?` or `CornerRadius?` | `0` | Corner radius in points, or per-corner table. |
| `border_width` | `number?` | `0` | Border stroke width in points. |
| `border_color` | `vector?` | `(1, 1, 1)` | sRGB border color. |
| `border_opacity` | `number?` | `1` | Border alpha. |
| `shadow` | `ShadowOptions?` | none | Soft drop shadow. |

`CornerRadius` fields are `tl`, `tr`, `br`, `bl` (aliases `top_left`, `top_right`, `bottom_right`, `bottom_left`).

`ShadowOptions` fields are `blur` (non-negative points), `x`, `y` (offset in points), `color` (sRGB, default `(0, 0, 0)`), and `opacity` (default `0.5`).

```lua
ui.rect({ x = 16, y = 16, w = 240, h = 80 }, {
    color = vector.create(0.08, 0.09, 0.12),
    opacity = 0.85,
    radius = 8,
    border_width = 1,
    border_color = vector.create(0.3, 0.34, 0.4),
})
```

## ui.line

**Signature**

```lua
ui.line(x1: number, y1: number, x2: number, y2: number, width: number, opts: StrokeOptions?): ()
```

**Returns** nothing. **Throws** on non-finite coordinates, a width that is not positive, or malformed options. `StrokeOptions` has `color`/`fill` and `opacity`/`alpha` (default white, opaque).

```lua
ui.line(10, 10, 110, 10, 2, { color = vector.create(1, 1, 1), opacity = 0.5 })
```

## ui.polyline

**Signature**

```lua
ui.polyline(points: { Point }, width: number, opts: StrokeOptions?): ()
```

**Returns** nothing. **Throws** on fewer than two points, a width that is not positive, or malformed points. Each point is `{ x = number, y = number }` or a vector.

```lua
ui.polyline({
    { x = 20, y = 20 },
    { x = 60, y = 40 },
    { x = 100, y = 20 },
}, 2, { color = vector.create(0.3, 0.8, 1) })
```

## ui.image

**Signature**

```lua
ui.image(asset: string, rect: Rect, opts: ImageOptions?): ()
```

**Returns** nothing. **Throws** on an invalid asset GUID, non-finite numbers, an empty UV rectangle, or malformed options. A valid GUID whose texture asset is missing warns once in the status line and draws a fallback without blocking the frame. Up to 64 HUD images are cached at once with LRU eviction.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `uv` | `UvRect?` | `(0, 0, 1, 1)` | Sub-rectangle of the texture. |
| `tint` | `vector?` | `(1, 1, 1)` | Multiplied into the texture color. |
| `opacity` / `alpha` | `number?` | `1` | Multiplied alpha, clamped to `0..1`. |
| `nearest` | `boolean?` | `false` | Nearest-neighbor sampling instead of linear. |
| `slice` | `number?` or `Slice?` | `0` | 9-slice border in source texture pixels. |

`UvRect` is `{ u0, v0, u1, v1 }` in normalized `0..1`, or `{ x, y, w, h }`. `Slice` is `{ left, top, right, bottom }` (aliases `l`, `t`, `r`, `b`); a number applies the same inset to all four sides.

```lua
ui.image("11111111-1111-4111-8111-111111111111", { x = 16, y = 16, w = 96, h = 96 }, {
    opacity = 0.9,
    nearest = false,
})
```

## ui.text

**Signature**

```lua
ui.text(text: string, pos: (Point | vector), opts: TextOptions?): ()
```

**Returns** nothing. **Throws** on a non-finite position or number, an invalid font GUID, an unknown weight or alignment, or when the per-frame text arena is full. `pos` is the top-left corner of the text in points. A missing font asset warns once and falls back to the built-in sans font.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `size` | `number?` | `16` | Font size in points, must be positive. |
| `color` | `vector?` | `(1, 1, 1)` | sRGB text color. |
| `opacity` / `alpha` | `number?` | `1` | Text alpha. |
| `font` | `string?` | built-in sans | Font asset GUID from the project. |
| `weight` | `"regular" \| "medium" \| "bold"` | `"regular"` | Font weight. |
| `bold` | `boolean?` | `false` | Shorthand for `weight = "bold"` when `weight` is absent. |
| `align` | `"left" \| "center" \| "right"` | `"left"` | Horizontal alignment. |
| `wrap_width` | `number?` | none | Wrap width in points, must be positive. |
| `outline` | `OutlineOptions?` | none | Cached dilated outline glyph. |
| `shadow` | `TextShadowOptions?` | none | Offset shadow glyph. |

`OutlineOptions` is `{ width = number, color = vector?, opacity = number? }` (`width` required and positive; color defaults to black, opacity to `1`). `TextShadowOptions` is `{ x = number?, y = number?, color = vector?, opacity = number? }` (offset defaults to `0, 0`; color black, opacity `0.5`).

```lua
ui.text("Health 100", { x = 24, y = 24 }, {
    size = 18,
    weight = "bold",
    color = vector.create(0.95, 0.97, 1),
    shadow = { x = 1, y = 1, opacity = 0.6 },
})
```

## ui.world_text

**Signature**

```lua
ui.world_text(text: string, position: vector, opts: WorldTextOptions?): ()
```

**Returns** nothing. **Throws** on a non-vector or non-finite `position`, an invalid font GUID, malformed options, or when the per-frame text arena is full. The marker is projected at frame finalization with the active game camera, the same camera that renders the scene. `position` is a world-space `vector`; the text's top-left corner sits at the projected logical point plus `offset`. Text size, font and wrapping are logical points and are not scaled by camera distance.

`WorldTextOptions` contains every `ui.text` option (`size`, `color`, `opacity`/`alpha`, `font`, `weight`, `bold`, `align`, `wrap_width`, `outline`, `shadow`) plus the marker options:

| Option | Type | Default | Meaning |
|---|---|---|---|
| `offset` | `(Point \| vector)?` | `(0, 0)` | Screen-space offset in logical points added after projection. |
| `clamp` | `boolean?` | `false` | Keep the marker inside the target instead of hiding offscreen/behind-camera markers. |
| `margin` | `number?` | `0` | Non-negative inset in logical points used by `clamp`. |
| `sort_by_depth` | `boolean?` | `false` | Sort this marker with other marked markers in the same layer, far to near. |
| `fade_distance` | `number?` | none | Positive distance in world units; alpha is multiplied by `clamp(1 - distance / fade_distance, 0, 1)`. |

Without `clamp`, a marker whose clip position has `w <= 0` (behind the camera) is not drawn. There is no depth test or occlusion: markers draw over scene geometry. `sort_by_depth` affects only markers that set it in their own layer, stably sorted by distance from the camera; other layers and ordinary painter's order are unchanged. Sizes and fonts are in logical points and do not scale with distance.

```lua
local head = vector.create(4, 2, -6)
ui.world_text("Player", head, {
    size = 14,
    align = "center",
    offset = { x = 0, y = -22 },
    sort_by_depth = true,
    clamp = true,
    margin = 8,
})
```

## ui.world_rect

**Signature**

```lua
ui.world_rect(position: vector, size: Size, opts: WorldRectOptions?): ()
```

**Returns** nothing. **Throws** on a non-vector or non-finite `position`, a malformed or negative `size`, or malformed options. `size` is `{ w = number, h = number }` in logical points. The rect's top-left corner sits at the projected logical point plus `offset`; it is not scaled by camera distance. `WorldRectOptions` contains every `ui.rect` option (`color`/`fill`, `opacity`/`alpha`, `radius`, `border_width`, `border_color`, `border_opacity`, `shadow`) plus the marker options `offset`, `clamp`, `margin`, `sort_by_depth` and `fade_distance` with the same defaults and rules as `ui.world_text`.

```lua
local head = vector.create(4, 2, -6)
ui.world_rect(head, { w = 48, h = 6 }, {
    color = vector.create(0.9, 0.25, 0.25),
    radius = 2,
    offset = { x = -24, y = -8 },
    clamp = true,
    margin = 8,
    sort_by_depth = true,
})
```

## ui.button

**Signature**

```lua
ui.button(id: string, rect: Rect, label: string, opts: WidgetOptions?): boolean
```

**Returns** `true` when the button was clicked in this frame's interaction pass. **Throws** on an empty or oversized id (`1..256` bytes), a malformed rect, or a label over 256 bytes. The button registers `rect` for the next frame's hit test.

`WidgetOptions` has `enabled` (default `true`).

```lua
if ui.button("play", { x = 200, y = 120, w = 160, h = 32 }, "Play") then
    started = true
end
```

## ui.checkbox

**Signature**

```lua
ui.checkbox(id: string, rect: Rect, label: string, checked: boolean, opts: WidgetOptions?): boolean
```

**Returns** the engine's effective checked state: the snapshot value when the checkbox was clicked this frame, otherwise `checked`. Pass the returned value back as `checked` on the next call.

```lua
self.enabled = ui.checkbox("enabled", { x = 20, y = 60, w = 180, h = 24 }, "Enabled", self.enabled)
```

## ui.slider

**Signature**

```lua
ui.slider(id: string, rect: Rect, value: number, min: number, max: number, opts: WidgetOptions?): number
```

**Returns** the effective value in `min..max`: the engine's snapshot value when the slider is being dragged or changed, otherwise `value` clamped to the range. **Throws** on non-finite numbers or `min > max`. Pressing or dragging the slider writes the new value into engine memory before the next frame's scripts run.

```lua
self.volume = ui.slider("volume", { x = 20, y = 96, w = 180, h = 24 }, self.volume, 0, 1)
```

## ui.text_input

**Signature**

```lua
ui.text_input(id: string, rect: Rect, text: string, opts: TextInputOptions?): string
```

**Returns** the effective single-line text: the engine's edited text from the interaction snapshot when a record exists, otherwise `text`. Pass the returned string back as `text` on the next call. **Throws** on an invalid id, malformed rect, or when the per-frame text arena is full.

| Option | Type | Default | Meaning |
|---|---|---|---|
| `placeholder` | `string?` | empty | Muted text shown while empty. |
| `max_length` | `number?` | `4096` | Positive integer input cap, clamped to `4096` characters. |
| `enabled` | `boolean?` | `true` | Disables interaction and dims the field. |

```lua
self.name = ui.text_input("name", { x = 20, y = 140, w = 220, h = 28 }, self.name, {
    placeholder = "Player name",
    max_length = 32,
})
```

Widget state: clicking focuses a text input; keyboard input, selection, clipboard shortcuts and IME composition are handled by the engine. `ui.text_input` edits only while focused.

## ui.hovered / ui.clicked / ui.focused

**Signatures**

```lua
ui.hovered(id: string): boolean
ui.clicked(id: string): boolean
ui.focused(id: string): boolean
```

**Returns** the interaction flag for a widget id from this frame's snapshot. Unknown ids return `false`. **Throws** on an empty or oversized id.

```lua
local hovered = ui.hovered("play")
local clicked = ui.clicked("play")
local typing = ui.focused("name")
```

## ui.focus / ui.release_focus

**Signatures**

```lua
ui.focus(id: string): ()
ui.release_focus(): ()
```

**Returns** nothing. `ui.focus` gives keyboard/text focus to the widget id; `ui.release_focus` clears it. The change applies to the paint pass and is visible in the next frame's snapshot.

```lua
ui.focus("name")
ui.release_focus()
```

## ui.set_pointer_mode

**Signature**

```lua
ui.set_pointer_mode(mode: "captured" | "free"): ()
```

**Returns** nothing. **Throws** on any other string. `"free"` releases and shows the cursor and disables mouse look; `"captured"` hides and grabs it. The mode persists until changed and resets on Play/Stop. Standalone game defaults to `"captured"`; the editor viewport HUD defaults to `"free"`.

```lua
ui.set_pointer_mode(menu_open and "free" or "captured")
```

## ui.layer

**Signature**

```lua
ui.layer(name: string, order: number?): ()
```

**Returns** nothing. **Throws** on an empty or oversized name (1..256 bytes) or a non-finite/out-of-range order. Subsequent commands in the same frame go to layer `order` (default `0`, truncated to an integer). Layers with smaller `order` draw first; within a layer commands keep call order. Layer state resets to `0` at the start of every frame.

```lua
ui.layer("hud", 10)
ui.rect({ x = 0, y = 0, w = 80, h = 24 })
ui.layer("hud", 0)
```

## ui.push_clip / ui.pop_clip

**Signatures**

```lua
ui.push_clip(rect: Rect): ()
ui.pop_clip(): ()
```

**Returns** nothing. `ui.push_clip` intersects the current clip with `rect`; `ui.pop_clip` restores the previous clip. **Throws** on a malformed rect or on `pop_clip` without a matching `push_clip`. The clip stack resets at the start of every frame.

```lua
ui.push_clip({ x = 20, y = 20, w = 200, h = 80 })
ui.text("clipped", { x = 20, y = 20 })
ui.pop_clip()
```

## Types

```lua
export type Rect = { x: number, y: number, w: number, h: number }
export type Point = { x: number, y: number }
export type Size = { w: number, h: number }
export type CornerRadius = { tl: number?, tr: number?, br: number?, bl: number? }
export type ShadowOptions = { blur: number?, x: number?, y: number?, color: vector?, opacity: number? }
export type StrokeOptions = { color: vector?, fill: vector?, opacity: number?, alpha: number? }
export type ImageOptions = {
    uv: { u0: number, v0: number, u1: number, v1: number }?,
    tint: vector?,
    opacity: number?,
    alpha: number?,
    nearest: boolean?,
    slice: (number | { left: number, top: number, right: number, bottom: number })?,
}
export type TextOptions = {
    size: number?,
    color: vector?,
    opacity: number?,
    alpha: number?,
    font: string?,
    weight: ("regular" | "medium" | "bold")?,
    bold: boolean?,
    align: ("left" | "center" | "right")?,
    wrap_width: number?,
    outline: { width: number, color: vector?, opacity: number? }?,
    shadow: { x: number?, y: number?, color: vector?, opacity: number? }?,
}
export type WidgetOptions = { enabled: boolean? }
export type TextInputOptions = { placeholder: string?, max_length: number?, enabled: boolean? }
export type WorldTextOptions = {
    size: number?,
    color: vector?,
    opacity: number?,
    alpha: number?,
    font: string?,
    weight: ("regular" | "medium" | "bold")?,
    bold: boolean?,
    align: ("left" | "center" | "right")?,
    wrap_width: number?,
    outline: { width: number, color: vector?, opacity: number? }?,
    shadow: { x: number?, y: number?, color: vector?, opacity: number? }?,
    offset: (Point | vector)?,
    clamp: boolean?,
    margin: number?,
    sort_by_depth: boolean?,
    fade_distance: number?,
}
export type WorldRectOptions = {
    color: vector?,
    fill: vector?,
    opacity: number?,
    alpha: number?,
    radius: (number | CornerRadius)?,
    border_width: number?,
    border_color: vector?,
    border_opacity: number?,
    shadow: ShadowOptions?,
    offset: (Point | vector)?,
    clamp: boolean?,
    margin: number?,
    sort_by_depth: boolean?,
    fade_distance: number?,
}
```

All coordinates are logical points; world marker `position` arguments are world-space `vector` values and are projected with the active game camera. Every number must be finite; colors are sRGB `0..1` and are clamped. A frame accepts at most 4096 UI commands, 64 KiB of text arena, 256-byte ids/labels/layer names/placeholders, and 64 KiB per text string. Exceeding a limit or passing an invalid argument raises a Lua error on the call instead of silently dropping the command. Missing image/font assets warn once in the status line and draw a fallback. World markers have no depth test or occlusion and draw over scene geometry.

## Not exposed

The `ui` table does not expose raw cursor position, mouse buttons or scroll; use widget ids and `ui.hovered`/`ui.clicked`/`ui.focused`. Gameplay scripts read the pointer through [`world:cursor`](world.md#worldcursor) and [`world:cursor_inside`](world.md#worldcursor_inside).
