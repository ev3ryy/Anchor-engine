//! Lua `ui` table: presentation-only HUD commands plus a read-only interaction snapshot.
//! The script crate never depends on `ui`/`render`; `app` translates the commands into the
//! engine's UI paint list and fills the snapshot from the interaction pass before scripts run.

use std::cell::RefCell;
use std::ops::{Deref, DerefMut, Range};
use std::rc::Rc;

use mlua::{Lua, Table, Value, Vector};
use scene::AssetId;

pub const MAX_UI_COMMANDS: usize = 4096;
pub const MAX_UI_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_UI_STRING_BYTES: usize = 256;
pub const MAX_HUD_IMAGES: usize = 64;

/// Same FNV-1a constants as `ui::memory` so both sides hash ids identically.
pub const UI_HASH_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
pub const UI_HASH_PRIME: u64 = 0x0000_0100_0000_01b3;

pub fn hash_ui_id(text: &str) -> u64 {
    let mut hash = UI_HASH_OFFSET;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(UI_HASH_PRIME);
    }
    hash
}

pub fn hash_ui_id_with(seed: u64, key: u64) -> u64 {
    let mut hash = seed ^ UI_HASH_OFFSET;
    for byte in key.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(UI_HASH_PRIME);
    }
    hash
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UiId(pub u64);

impl UiId {
    pub fn from_name(name: &str) -> Self {
        Self(hash_ui_id(name))
    }

    pub fn with_name(self, name: &str) -> Self {
        Self(hash_ui_id_with(self.0, hash_ui_id(name)))
    }

    pub fn with_index(self, index: usize) -> Self {
        Self(hash_ui_id_with(self.0, index as u64))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiWidgetFlags {
    pub clicked: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub released: bool,
    pub dragged: bool,
    pub changed: bool,
    pub focused: bool,
    pub secondary_clicked: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiWidgetSnapshot {
    pub id: u64,
    pub flags: UiWidgetFlags,
    pub value_f32: f32,
    pub value_i32: i32,
    pub value_u32: u32,
    pub checked: bool,
    pub text: Option<Rc<str>>,
}

impl UiWidgetSnapshot {
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
}

/// Read-only per-frame interaction snapshot handed to scripts before they emit UI commands.
/// Records are sorted by id so lookup is a binary search and iteration order is deterministic.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiSnapshot {
    pub widgets: Vec<UiWidgetSnapshot>,
    pub logical_width: f32,
    pub logical_height: f32,
    pub pointer_x: f32,
    pub pointer_y: f32,
    pub pointer_over_ui: bool,
    pub pointer_down: bool,
    pub scroll_consumed: f32,
    pub capture_pointer: bool,
    pub capture_keyboard: bool,
    pub duplicate_ids: u32,
}

impl UiSnapshot {
    pub fn clear(&mut self) {
        self.widgets.clear();
        self.logical_width = 0.0;
        self.logical_height = 0.0;
        self.pointer_x = 0.0;
        self.pointer_y = 0.0;
        self.pointer_over_ui = false;
        self.pointer_down = false;
        self.scroll_consumed = 0.0;
        self.capture_pointer = false;
        self.capture_keyboard = false;
        self.duplicate_ids = 0;
    }

    /// Replaces the snapshot with records expected in ascending id order; unsorted input is
    /// sorted stably so duplicate ids remain deterministic.
    pub fn set_widgets(&mut self, mut widgets: Vec<UiWidgetSnapshot>) {
        widgets.sort_by_key(|widget| widget.id);
        self.widgets = widgets;
    }

    pub fn get(&self, id: u64) -> Option<&UiWidgetSnapshot> {
        self.widgets
            .binary_search_by_key(&id, |widget| widget.id)
            .ok()
            .and_then(|index| self.widgets.get(index))
    }

    pub fn flags(&self, id: u64) -> UiWidgetFlags {
        self.get(id).map(|widget| widget.flags).unwrap_or_default()
    }

    pub fn clicked(&self, id: u64) -> bool {
        self.flags(id).clicked
    }

    pub fn hovered(&self, id: u64) -> bool {
        self.flags(id).hovered
    }

    pub fn focused(&self, id: u64) -> bool {
        self.flags(id).focused
    }

    pub fn value_f32(&self, id: u64) -> Option<f32> {
        self.get(id).map(|widget| widget.value_f32)
    }

    pub fn value_i32(&self, id: u64) -> Option<i32> {
        self.get(id).map(|widget| widget.value_i32)
    }

    pub fn checked(&self, id: u64) -> Option<bool> {
        self.get(id).map(|widget| widget.checked)
    }

    pub fn text(&self, id: u64) -> Option<&str> {
        self.get(id).and_then(UiWidgetSnapshot::text)
    }
}

/// Range into the per-frame command string arena. Resolve it with
/// [`UiCommandFrame::text`]; the range is invalid for any other frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiText {
    pub start: u32,
    pub end: u32,
}

impl UiText {
    pub const EMPTY: Self = Self { start: 0, end: 0 };

    pub fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiWeight {
    Regular,
    Medium,
    Bold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiPointerMode {
    Captured,
    Free,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiOutline {
    pub width: f32,
    pub color: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiTextShadow {
    pub offset: [f32; 2],
    pub color: [f32; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiWorldMarkerOptions {
    pub offset: [f32; 2],
    pub clamp: bool,
    pub margin: f32,
    pub sort_by_depth: bool,
    pub fade_distance: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UiCommand {
    Rect {
        rect: [f32; 4],
        color: [f32; 4],
        radius: [f32; 4],
        border_width: f32,
        border_color: [f32; 4],
        shadow_blur: f32,
        shadow_offset: [f32; 2],
        shadow_color: [f32; 4],
    },
    Line {
        from: [f32; 2],
        to: [f32; 2],
        width: f32,
        color: [f32; 4],
    },
    Polyline {
        points: Vec<[f32; 2]>,
        width: f32,
        color: [f32; 4],
    },
    Image {
        asset: AssetId,
        rect: [f32; 4],
        uv: [f32; 4],
        tint: [f32; 4],
        nearest: bool,
        slice: [f32; 4],
    },
    Text {
        text: UiText,
        pos: [f32; 2],
        size: f32,
        color: [f32; 4],
        font: Option<AssetId>,
        weight: UiWeight,
        align: UiAlign,
        wrap_width: Option<f32>,
        outline: Option<UiOutline>,
        shadow: Option<UiTextShadow>,
    },
    Button {
        id: u64,
        rect: [f32; 4],
        label: UiText,
        enabled: bool,
    },
    Checkbox {
        id: u64,
        rect: [f32; 4],
        label: UiText,
        checked: bool,
        enabled: bool,
    },
    Slider {
        id: u64,
        rect: [f32; 4],
        value: f32,
        min: f32,
        max: f32,
        enabled: bool,
    },
    TextInput {
        id: u64,
        rect: [f32; 4],
        text: UiText,
        placeholder: UiText,
        max_length: u32,
        enabled: bool,
    },
    Focus {
        id: u64,
    },
    ReleaseFocus,
    SetPointerMode {
        mode: UiPointerMode,
    },
    Layer {
        name: u64,
        order: i32,
    },
    PushClip {
        rect: [f32; 4],
    },
    PopClip,
    WorldText {
        text: UiText,
        position: [f32; 3],
        size: f32,
        color: [f32; 4],
        font: Option<AssetId>,
        weight: UiWeight,
        align: UiAlign,
        wrap_width: Option<f32>,
        outline: Option<UiOutline>,
        shadow: Option<UiTextShadow>,
        marker: UiWorldMarkerOptions,
    },
    WorldRect {
        position: [f32; 3],
        size: [f32; 2],
        color: [f32; 4],
        radius: [f32; 4],
        border_width: f32,
        border_color: [f32; 4],
        shadow_blur: f32,
        shadow_offset: [f32; 2],
        shadow_color: [f32; 4],
        marker: UiWorldMarkerOptions,
    },
}

/// One drained frame of UI commands plus the string arena their [`UiText`] ranges point into.
#[derive(Clone, Debug, Default)]
pub struct UiCommandFrame {
    pub commands: Vec<UiCommand>,
    pub strings: String,
}

impl UiCommandFrame {
    pub fn clear(&mut self) {
        self.commands.clear();
        self.strings.clear();
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    pub fn text(&self, text: UiText) -> &str {
        self.strings.get(text.range()).unwrap_or("")
    }

    pub fn as_slice(&self) -> &[UiCommand] {
        &self.commands
    }

    pub fn iter(&self) -> std::slice::Iter<'_, UiCommand> {
        self.commands.iter()
    }
}

impl Deref for UiCommandFrame {
    type Target = [UiCommand];

    fn deref(&self) -> &Self::Target {
        &self.commands
    }
}

impl DerefMut for UiCommandFrame {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.commands
    }
}

impl<'a> IntoIterator for &'a UiCommandFrame {
    type Item = &'a UiCommand;
    type IntoIter = std::slice::Iter<'a, UiCommand>;

    fn into_iter(self) -> Self::IntoIter {
        self.commands.iter()
    }
}

struct UiState {
    commands: Vec<UiCommand>,
    strings: String,
    overflow: bool,
    clip_depth: u32,
}

pub(crate) struct UiShared {
    state: RefCell<UiState>,
    snapshot: RefCell<UiSnapshot>,
}

impl UiShared {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(UiState {
                commands: Vec::with_capacity(MAX_UI_COMMANDS),
                strings: String::with_capacity(MAX_UI_TEXT_BYTES),
                overflow: false,
                clip_depth: 0,
            }),
            snapshot: RefCell::new(UiSnapshot::default()),
        })
    }

    /// Starts a script frame: installs the interaction snapshot and clears the command queue.
    pub(crate) fn begin_frame(&self, snapshot: UiSnapshot) {
        let mut state = self.state.borrow_mut();
        state.commands.clear();
        state.strings.clear();
        state.overflow = false;
        state.clip_depth = 0;
        *self.snapshot.borrow_mut() = snapshot;
    }

    /// Like [`Self::begin_frame`] but copies into the retained snapshot buffer.
    pub(crate) fn begin_frame_from(&self, snapshot: &UiSnapshot) {
        let mut state = self.state.borrow_mut();
        state.commands.clear();
        state.strings.clear();
        state.overflow = false;
        state.clip_depth = 0;
        let mut target = self.snapshot.borrow_mut();
        target.widgets.clear();
        target.widgets.extend(snapshot.widgets.iter().cloned());
        target.logical_width = snapshot.logical_width;
        target.logical_height = snapshot.logical_height;
        target.pointer_x = snapshot.pointer_x;
        target.pointer_y = snapshot.pointer_y;
        target.pointer_over_ui = snapshot.pointer_over_ui;
        target.pointer_down = snapshot.pointer_down;
        target.scroll_consumed = snapshot.scroll_consumed;
        target.capture_pointer = snapshot.capture_pointer;
        target.capture_keyboard = snapshot.capture_keyboard;
        target.duplicate_ids = snapshot.duplicate_ids;
    }

    pub(crate) fn reset(&self) {
        let mut state = self.state.borrow_mut();
        state.commands.clear();
        state.strings.clear();
        state.overflow = false;
        state.clip_depth = 0;
        *self.snapshot.borrow_mut() = UiSnapshot::default();
    }

    pub(crate) fn drain_into(&self, out: &mut UiCommandFrame) {
        out.clear();
        let mut state = self.state.borrow_mut();
        out.commands.extend(state.commands.drain(..));
        out.strings.push_str(&state.strings);
        state.strings.clear();
    }

    pub(crate) fn take_overflow(&self) -> bool {
        let mut state = self.state.borrow_mut();
        let overflow = state.overflow;
        state.overflow = false;
        overflow
    }

    fn snapshot_with<R>(&self, f: impl FnOnce(&UiSnapshot) -> R) -> R {
        f(&self.snapshot.borrow())
    }

    fn push(&self, command: UiCommand) -> mlua::Result<()> {
        let mut state = self.state.borrow_mut();
        if state.commands.len() >= MAX_UI_COMMANDS {
            state.overflow = true;
            return Err(mlua::Error::runtime("ui: command queue limit reached"));
        }
        state.commands.push(command);
        Ok(())
    }

    fn intern(&self, text: &str, max_bytes: usize) -> mlua::Result<UiText> {
        if text.len() > max_bytes {
            return Err(mlua::Error::runtime(format!(
                "ui: string exceeds {max_bytes} bytes"
            )));
        }
        let mut state = self.state.borrow_mut();
        let Some(end) = state.strings.len().checked_add(text.len()) else {
            return Err(mlua::Error::runtime("ui: text limit reached"));
        };
        if end > MAX_UI_TEXT_BYTES {
            return Err(mlua::Error::runtime("ui: text limit reached"));
        }
        let start = state.strings.len() as u32;
        state.strings.push_str(text);
        Ok(UiText {
            start,
            end: end as u32,
        })
    }

    fn push_clip(&self, rect: [f32; 4]) -> mlua::Result<()> {
        let mut state = self.state.borrow_mut();
        if state.commands.len() >= MAX_UI_COMMANDS {
            state.overflow = true;
            return Err(mlua::Error::runtime("ui: command queue limit reached"));
        }
        state.clip_depth = state.clip_depth.saturating_add(1);
        state.commands.push(UiCommand::PushClip { rect });
        Ok(())
    }

    fn pop_clip(&self) -> mlua::Result<()> {
        let mut state = self.state.borrow_mut();
        if state.clip_depth == 0 {
            return Err(mlua::Error::runtime("ui: pop_clip without push_clip"));
        }
        if state.commands.len() >= MAX_UI_COMMANDS {
            state.overflow = true;
            return Err(mlua::Error::runtime("ui: command queue limit reached"));
        }
        state.clip_depth -= 1;
        state.commands.push(UiCommand::PopClip);
        Ok(())
    }
}

pub(crate) fn install(lua: &Lua, ui: &Rc<UiShared>) -> mlua::Result<()> {
    let table = lua.create_table()?;

    let shared = Rc::clone(ui);
    table.set(
        "size",
        lua.create_function(move |_, ()| {
            Ok(shared.snapshot_with(|snap| (snap.logical_width, snap.logical_height)))
        })?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "rect",
        lua.create_function(move |_, (rect, opts): (Table, Option<Table>)| {
            let rect = read_rect(&rect, "rect")?;
            let opts = UiRectOptions::read(opts.as_ref())?;
            shared.push(UiCommand::Rect {
                rect,
                color: opts.color,
                radius: opts.radius,
                border_width: opts.border_width,
                border_color: opts.border_color,
                shadow_blur: opts.shadow_blur,
                shadow_offset: opts.shadow_offset,
                shadow_color: opts.shadow_color,
            })
        })?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "line",
        lua.create_function(
            move |_, (x1, y1, x2, y2, width, opts): (Value, Value, Value, Value, Value, Option<Table>)| {
                let x1 = read_number(x1, "x1")?;
                let y1 = read_number(y1, "y1")?;
                let x2 = read_number(x2, "x2")?;
                let y2 = read_number(y2, "y2")?;
                let width = read_positive(width, "width")?;
                let opts = UiStrokeOptions::read(opts.as_ref())?;
                shared.push(UiCommand::Line {
                    from: [x1, y1],
                    to: [x2, y2],
                    width,
                    color: opts.color,
                })
            },
        )?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "polyline",
        lua.create_function(move |_, (points, width, opts): (Table, Value, Option<Table>)| {
            let points = read_points(&points)?;
            if points.len() < 2 {
                return Err(mlua::Error::runtime("ui: polyline needs at least 2 points"));
            }
            let width = read_positive(width, "width")?;
            let opts = UiStrokeOptions::read(opts.as_ref())?;
            shared.push(UiCommand::Polyline {
                points,
                width,
                color: opts.color,
            })
        })?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "image",
        lua.create_function(move |_, (asset, rect, opts): (String, Table, Option<Table>)| {
            let asset = AssetId::parse(&asset)
                .ok_or_else(|| mlua::Error::runtime("ui: invalid image id"))?;
            let rect = read_rect(&rect, "rect")?;
            let opts = UiImageOptions::read(opts.as_ref())?;
            shared.push(UiCommand::Image {
                asset,
                rect,
                uv: opts.uv,
                tint: opts.tint,
                nearest: opts.nearest,
                slice: opts.slice,
            })
        })?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "text",
        lua.create_function(move |_, (text, pos, opts): (String, Value, Option<Table>)| {
            let text = shared.intern(&text, MAX_UI_TEXT_BYTES)?;
            let pos = read_point(pos, "pos")?;
            let opts = UiTextOptions::read(opts.as_ref())?;
            shared.push(UiCommand::Text {
                text,
                pos,
                size: opts.size,
                color: opts.color,
                font: opts.font,
                weight: opts.weight,
                align: opts.align,
                wrap_width: opts.wrap_width,
                outline: opts.outline,
                shadow: opts.shadow,
            })
        })?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "world_text",
        lua.create_function(
            move |_, (text, position, opts): (String, Value, Option<Table>)| {
                let position = read_vector(position, "position")?;
                let marker = UiWorldMarkerOptions::read(opts.as_ref())?;
                let opts = UiTextOptions::read(opts.as_ref())?;
                let text = shared.intern(&text, MAX_UI_TEXT_BYTES)?;
                shared.push(UiCommand::WorldText {
                    text,
                    position,
                    size: opts.size,
                    color: opts.color,
                    font: opts.font,
                    weight: opts.weight,
                    align: opts.align,
                    wrap_width: opts.wrap_width,
                    outline: opts.outline,
                    shadow: opts.shadow,
                    marker,
                })
            },
        )?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "world_rect",
        lua.create_function(
            move |_, (position, size, opts): (Value, Value, Option<Table>)| {
                let position = read_vector(position, "position")?;
                let size = read_size(size, "size")?;
                let marker = UiWorldMarkerOptions::read(opts.as_ref())?;
                let opts = UiRectOptions::read(opts.as_ref())?;
                shared.push(UiCommand::WorldRect {
                    position,
                    size,
                    color: opts.color,
                    radius: opts.radius,
                    border_width: opts.border_width,
                    border_color: opts.border_color,
                    shadow_blur: opts.shadow_blur,
                    shadow_offset: opts.shadow_offset,
                    shadow_color: opts.shadow_color,
                    marker,
                })
            },
        )?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "button",
        lua.create_function(
            move |_, (id, rect, label, opts): (String, Table, String, Option<Table>)| {
                let id = read_id(&id)?;
                let rect = read_rect(&rect, "rect")?;
                let label = shared.intern(&label, MAX_UI_STRING_BYTES)?;
                let enabled = read_enabled(opts.as_ref())?;
                shared.push(UiCommand::Button {
                    id,
                    rect,
                    label,
                    enabled,
                })?;
                Ok(shared.snapshot_with(|snap| snap.clicked(id)))
            },
        )?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "checkbox",
        lua.create_function(
            move |_, (id, rect, label, checked, opts): (String, Table, String, bool, Option<Table>)| {
                let id = read_id(&id)?;
                let rect = read_rect(&rect, "rect")?;
                let label = shared.intern(&label, MAX_UI_STRING_BYTES)?;
                let enabled = read_enabled(opts.as_ref())?;
                let checked = shared.snapshot_with(|snap| snap.checked(id)).unwrap_or(checked);
                shared.push(UiCommand::Checkbox {
                    id,
                    rect,
                    label,
                    checked,
                    enabled,
                })?;
                Ok(checked)
            },
        )?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "slider",
        lua.create_function(
            move |_,
                  (id, rect, value, min, max, opts): (
                String,
                Table,
                Value,
                Value,
                Value,
                Option<Table>,
            )| {
                let id = read_id(&id)?;
                let rect = read_rect(&rect, "rect")?;
                let value = read_number(value, "value")?;
                let min = read_number(min, "min")?;
                let max = read_number(max, "max")?;
                if min > max {
                    return Err(mlua::Error::runtime("ui: slider min exceeds max"));
                }
                let enabled = read_enabled(opts.as_ref())?;
                let value = shared
                    .snapshot_with(|snap| snap.value_f32(id))
                    .unwrap_or(value)
                    .clamp(min, max);
                shared.push(UiCommand::Slider {
                    id,
                    rect,
                    value,
                    min,
                    max,
                    enabled,
                })?;
                Ok(value)
            },
        )?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "text_input",
        lua.create_function(
            move |_, (id, rect, text, opts): (String, Table, String, Option<Table>)| {
                let id = read_id(&id)?;
                let rect = read_rect(&rect, "rect")?;
                if text.len() > MAX_UI_TEXT_BYTES {
                    return Err(mlua::Error::runtime("ui: text limit reached"));
                }
                let opts = UiTextInputOptions::read(opts.as_ref())?;
                let text = shared
                    .snapshot_with(|snap| snap.text(id).map(str::to_string))
                    .unwrap_or(text);
                let text_range = shared.intern(&text, MAX_UI_TEXT_BYTES)?;
                let placeholder = shared.intern(&opts.placeholder, MAX_UI_STRING_BYTES)?;
                shared.push(UiCommand::TextInput {
                    id,
                    rect,
                    text: text_range,
                    placeholder,
                    max_length: opts.max_length,
                    enabled: opts.enabled,
                })?;
                Ok(text)
            },
        )?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "hovered",
        lua.create_function(move |_, id: String| {
            let id = read_id(&id)?;
            Ok(shared.snapshot_with(|snap| snap.hovered(id)))
        })?,
    )?;
    let shared = Rc::clone(ui);
    table.set(
        "clicked",
        lua.create_function(move |_, id: String| {
            let id = read_id(&id)?;
            Ok(shared.snapshot_with(|snap| snap.clicked(id)))
        })?,
    )?;
    let shared = Rc::clone(ui);
    table.set(
        "focused",
        lua.create_function(move |_, id: String| {
            let id = read_id(&id)?;
            Ok(shared.snapshot_with(|snap| snap.focused(id)))
        })?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "focus",
        lua.create_function(move |_, id: String| {
            let id = read_id(&id)?;
            shared.push(UiCommand::Focus { id })
        })?,
    )?;
    let shared = Rc::clone(ui);
    table.set(
        "release_focus",
        lua.create_function(move |_, ()| shared.push(UiCommand::ReleaseFocus))?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "set_pointer_mode",
        lua.create_function(move |_, mode: String| {
            let mode = match mode.as_str() {
                "captured" => UiPointerMode::Captured,
                "free" => UiPointerMode::Free,
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "ui: unknown pointer mode: {other}"
                    )));
                }
            };
            shared.push(UiCommand::SetPointerMode { mode })
        })?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "layer",
        lua.create_function(move |_, (name, order): (String, Option<Value>)| {
            check_layer_name(&name)?;
            let order = match order {
                Some(Value::Nil) | None => 0,
                Some(value) => {
                    let value = read_number(value, "order")?;
                    if value < i32::MIN as f32 || value > i32::MAX as f32 {
                        return Err(mlua::Error::runtime("ui: layer order is out of range"));
                    }
                    value.trunc() as i32
                }
            };
            shared.push(UiCommand::Layer {
                name: hash_ui_id(&name),
                order,
            })
        })?,
    )?;

    let shared = Rc::clone(ui);
    table.set(
        "push_clip",
        lua.create_function(move |_, rect: Table| {
            let rect = read_rect(&rect, "rect")?;
            shared.push_clip(rect)
        })?,
    )?;
    let shared = Rc::clone(ui);
    table.set(
        "pop_clip",
        lua.create_function(move |_, ()| shared.pop_clip())?,
    )?;

    lua.globals().set("ui", table)?;
    Ok(())
}

fn read_id(id: &str) -> mlua::Result<u64> {
    if id.is_empty() || id.len() > MAX_UI_STRING_BYTES {
        return Err(mlua::Error::runtime(
            "ui: id must be 1..=256 bytes",
        ));
    }
    Ok(hash_ui_id(id))
}

fn check_layer_name(name: &str) -> mlua::Result<()> {
    if name.is_empty() || name.len() > MAX_UI_STRING_BYTES {
        return Err(mlua::Error::runtime(
            "ui: layer name must be 1..=256 bytes",
        ));
    }
    Ok(())
}

fn read_number(value: Value, field: &str) -> mlua::Result<f32> {
    let number = match value {
        Value::Integer(number) => number as f64,
        Value::Number(number) => number,
        Value::Nil => {
            return Err(mlua::Error::runtime(format!(
                "ui: {field} must be a number"
            )));
        }
        _ => {
            return Err(mlua::Error::runtime(format!(
                "ui: {field} must be a number"
            )));
        }
    };
    let number = number as f32;
    if !number.is_finite() {
        return Err(mlua::Error::runtime(format!(
            "ui: {field} must be finite"
        )));
    }
    Ok(number)
}

fn read_positive(value: Value, field: &str) -> mlua::Result<f32> {
    let number = read_number(value, field)?;
    if number <= 0.0 {
        return Err(mlua::Error::runtime(format!(
            "ui: {field} must be positive"
        )));
    }
    Ok(number)
}

fn read_non_negative(value: Value, field: &str) -> mlua::Result<f32> {
    let number = read_number(value, field)?;
    if number < 0.0 {
        return Err(mlua::Error::runtime(format!(
            "ui: {field} must be non-negative"
        )));
    }
    Ok(number)
}

fn read_bool(value: Value, field: &str) -> mlua::Result<bool> {
    match value {
        Value::Boolean(value) => Ok(value),
        _ => Err(mlua::Error::runtime(format!(
            "ui: {field} must be a boolean"
        ))),
    }
}

fn read_bool_field(table: &Table, field: &str, default: bool) -> mlua::Result<bool> {
    let value: Value = table.get(field)?;
    if value.is_nil() {
        return Ok(default);
    }
    read_bool(value, field)
}

fn read_vector(value: Value, field: &str) -> mlua::Result<[f32; 3]> {
    let Value::Vector(vector) = value else {
        return Err(mlua::Error::runtime(format!(
            "ui: {field} must be a vector"
        )));
    };
    vector_rgb(vector, field)
}

fn vector_rgb(vector: Vector, field: &str) -> mlua::Result<[f32; 3]> {
    let rgb = [
        vector.x() as f32,
        vector.y() as f32,
        vector.z() as f32,
    ];
    if rgb.iter().any(|channel| !channel.is_finite()) {
        return Err(mlua::Error::runtime(format!(
            "ui: {field} must be finite"
        )));
    }
    Ok(rgb)
}

fn read_opacity(table: &Table, key: &str, default: f32) -> mlua::Result<f32> {
    let value: Value = table.get(key)?;
    if !value.is_nil() {
        return Ok(read_number(value, key)?.clamp(0.0, 1.0));
    }
    let value: Value = table.get("alpha")?;
    if !value.is_nil() {
        return Ok(read_number(value, "alpha")?.clamp(0.0, 1.0));
    }
    Ok(default.clamp(0.0, 1.0))
}

fn read_rgba(
    table: &Table,
    color_key: &str,
    opacity_key: &str,
    default_rgb: [f32; 3],
    default_alpha: f32,
) -> mlua::Result<[f32; 4]> {
    let value: Value = table.get(color_key)?;
    let rgb = if value.is_nil() {
        default_rgb
    } else {
        read_vector(value, color_key)?
    };
    let alpha = if opacity_key == "opacity" {
        read_opacity(table, "opacity", default_alpha)?
    } else {
        let value: Value = table.get(opacity_key)?;
        if value.is_nil() {
            default_alpha.clamp(0.0, 1.0)
        } else {
            read_number(value, opacity_key)?.clamp(0.0, 1.0)
        }
    };
    Ok([
        rgb[0].clamp(0.0, 1.0),
        rgb[1].clamp(0.0, 1.0),
        rgb[2].clamp(0.0, 1.0),
        alpha,
    ])
}

fn read_rect(table: &Table, field: &str) -> mlua::Result<[f32; 4]> {
    let x = read_table_number(table, "x", field)?;
    let y = read_table_number(table, "y", field)?;
    let w = read_table_number(table, "w", field)?;
    let h = read_table_number(table, "h", field)?;
    if w < 0.0 || h < 0.0 {
        return Err(mlua::Error::runtime(format!(
            "ui: {field} width and height must be non-negative"
        )));
    }
    Ok([x, y, w, h])
}

fn read_table_number(table: &Table, key: &str, field: &str) -> mlua::Result<f32> {
    let value: Value = table.get(key)?;
    if value.is_nil() {
        return Err(mlua::Error::runtime(format!(
            "ui: {field}.{key} is missing"
        )));
    }
    read_number(value, &format!("{field}.{key}"))
}

fn read_point(value: Value, field: &str) -> mlua::Result<[f32; 2]> {
    match value {
        Value::Vector(vector) => {
            let x = vector.x() as f32;
            let y = vector.y() as f32;
            if !x.is_finite() || !y.is_finite() {
                return Err(mlua::Error::runtime(format!(
                    "ui: {field} must be finite"
                )));
            }
            Ok([x, y])
        }
        Value::Table(table) => {
            let x = read_table_number(&table, "x", field)?;
            let y = read_table_number(&table, "y", field)?;
            Ok([x, y])
        }
        _ => Err(mlua::Error::runtime(format!(
            "ui: {field} must be a table or vector"
        ))),
    }
}

fn read_size(value: Value, field: &str) -> mlua::Result<[f32; 2]> {
    let (w, h) = match value {
        Value::Vector(vector) => {
            let w = vector.x() as f32;
            let h = vector.y() as f32;
            if !w.is_finite() || !h.is_finite() {
                return Err(mlua::Error::runtime(format!(
                    "ui: {field} must be finite"
                )));
            }
            (w, h)
        }
        Value::Table(table) => (
            read_table_number(&table, "w", field)?,
            read_table_number(&table, "h", field)?,
        ),
        _ => {
            return Err(mlua::Error::runtime(format!(
                "ui: {field} must be a table or vector"
            )));
        }
    };
    if w < 0.0 || h < 0.0 {
        return Err(mlua::Error::runtime(format!(
            "ui: {field} width and height must be non-negative"
        )));
    }
    Ok([w, h])
}

impl UiWorldMarkerOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self::default());
        };
        let offset = match table.get::<Value>("offset")? {
            Value::Nil => [0.0, 0.0],
            value => read_point(value, "offset")?,
        };
        let clamp = read_bool_field(table, "clamp", false)?;
        let margin = match table.get::<Value>("margin")? {
            Value::Nil => 0.0,
            value => read_non_negative(value, "margin")?,
        };
        let sort_by_depth = read_bool_field(table, "sort_by_depth", false)?;
        let fade_distance = match table.get::<Value>("fade_distance")? {
            Value::Nil => None,
            value => Some(read_positive(value, "fade_distance")?),
        };
        Ok(Self {
            offset,
            clamp,
            margin,
            sort_by_depth,
            fade_distance,
        })
    }
}

fn read_points(table: &Table) -> mlua::Result<Vec<[f32; 2]>> {
    let mut points = Vec::with_capacity(table.raw_len());
    for value in table.clone().sequence_values::<Value>() {
        points.push(read_point(value?, "point")?);
    }
    Ok(points)
}

fn read_enabled(opts: Option<&Table>) -> mlua::Result<bool> {
    let Some(table) = opts else {
        return Ok(true);
    };
    read_bool_field(table, "enabled", true)
}

fn read_radius(table: &Table) -> mlua::Result<[f32; 4]> {
    let value: Value = table.get("radius")?;
    match value {
        Value::Nil => Ok([0.0; 4]),
        Value::Integer(_) | Value::Number(_) => {
            let radius = read_non_negative(value, "radius")?;
            Ok([radius; 4])
        }
        Value::Table(radius) => {
            let tl = read_optional_corner(&radius, &["tl", "top_left"], 0.0)?;
            let tr = read_optional_corner(&radius, &["tr", "top_right"], 0.0)?;
            let br = read_optional_corner(&radius, &["br", "bottom_right"], 0.0)?;
            let bl = read_optional_corner(&radius, &["bl", "bottom_left"], 0.0)?;
            Ok([tl, tr, br, bl])
        }
        _ => Err(mlua::Error::runtime(
            "ui: radius must be a number or table",
        )),
    }
}

fn read_optional_corner(table: &Table, keys: &[&str], default: f32) -> mlua::Result<f32> {
    for key in keys {
        let value: Value = table.get(*key)?;
        if !value.is_nil() {
            return read_non_negative(value, keys[0]);
        }
    }
    Ok(default)
}

struct UiRectOptions {
    color: [f32; 4],
    radius: [f32; 4],
    border_width: f32,
    border_color: [f32; 4],
    shadow_blur: f32,
    shadow_offset: [f32; 2],
    shadow_color: [f32; 4],
}

impl UiRectOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self {
                color: [1.0; 4],
                radius: [0.0; 4],
                border_width: 0.0,
                border_color: [0.0; 4],
                shadow_blur: 0.0,
                shadow_offset: [0.0; 2],
                shadow_color: [0.0; 4],
            });
        };
        let color = read_rgb_or_alias(table, "color", "fill", [1.0; 3], 1.0)?;
        let radius = read_radius(table)?;
        let border_width = match table.get::<Value>("border_width")? {
            Value::Nil => 0.0,
            value => read_non_negative(value, "border_width")?,
        };
        let border_color = read_rgba(table, "border_color", "border_opacity", [1.0; 3], 1.0)?;
        let mut shadow_blur = 0.0;
        let mut shadow_offset = [0.0; 2];
        let mut shadow_color = [0.0; 4];
        match table.get::<Value>("shadow")? {
            Value::Nil => {}
            Value::Table(shadow) => {
                let blur = match shadow.get::<Value>("blur")? {
                    Value::Nil => 0.0,
                    value => read_non_negative(value, "shadow.blur")?,
                };
                let x = match shadow.get::<Value>("x")? {
                    Value::Nil => 0.0,
                    value => read_number(value, "shadow.x")?,
                };
                let y = match shadow.get::<Value>("y")? {
                    Value::Nil => 0.0,
                    value => read_number(value, "shadow.y")?,
                };
                let color = read_rgba(&shadow, "color", "opacity", [0.0; 3], 0.5)?;
                shadow_blur = blur;
                shadow_offset = [x, y];
                shadow_color = color;
            }
            _ => {
                return Err(mlua::Error::runtime(
                    "ui: shadow must be a table",
                ));
            }
        }
        Ok(Self {
            color,
            radius,
            border_width,
            border_color,
            shadow_blur,
            shadow_offset,
            shadow_color,
        })
    }
}

fn read_rgb_or_alias(
    table: &Table,
    color_key: &str,
    alias_key: &str,
    default_rgb: [f32; 3],
    default_alpha: f32,
) -> mlua::Result<[f32; 4]> {
    let color: Value = table.get(color_key)?;
    if !color.is_nil() {
        let rgb = read_vector(color, color_key)?;
        let alpha = read_opacity(table, "opacity", default_alpha)?;
        return Ok([
            rgb[0].clamp(0.0, 1.0),
            rgb[1].clamp(0.0, 1.0),
            rgb[2].clamp(0.0, 1.0),
            alpha,
        ]);
    }
    let alias: Value = table.get(alias_key)?;
    if !alias.is_nil() {
        let rgb = read_vector(alias, alias_key)?;
        let alpha = read_opacity(table, "opacity", default_alpha)?;
        return Ok([
            rgb[0].clamp(0.0, 1.0),
            rgb[1].clamp(0.0, 1.0),
            rgb[2].clamp(0.0, 1.0),
            alpha,
        ]);
    }
    let alpha = read_opacity(table, "opacity", default_alpha)?;
    Ok([
        default_rgb[0].clamp(0.0, 1.0),
        default_rgb[1].clamp(0.0, 1.0),
        default_rgb[2].clamp(0.0, 1.0),
        alpha,
    ])
}

struct UiStrokeOptions {
    color: [f32; 4],
}

impl UiStrokeOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self { color: [1.0; 4] });
        };
        let color = read_rgb_or_alias(table, "color", "fill", [1.0; 3], 1.0)?;
        Ok(Self { color })
    }
}

struct UiImageOptions {
    uv: [f32; 4],
    tint: [f32; 4],
    nearest: bool,
    slice: [f32; 4],
}

impl UiImageOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self {
                uv: [0.0, 0.0, 1.0, 1.0],
                tint: [1.0; 4],
                nearest: false,
                slice: [0.0; 4],
            });
        };
        let uv = match table.get::<Value>("uv")? {
            Value::Nil => [0.0, 0.0, 1.0, 1.0],
            Value::Table(uv) => {
                if !uv.get::<Value>("u0")?.is_nil() {
                    let u0 = read_table_number(&uv, "u0", "uv")?;
                    let v0 = read_table_number(&uv, "v0", "uv")?;
                    let u1 = read_table_number(&uv, "u1", "uv")?;
                    let v1 = read_table_number(&uv, "v1", "uv")?;
                    [u0, v0, u1, v1]
                } else {
                    let x = read_table_number(&uv, "x", "uv")?;
                    let y = read_table_number(&uv, "y", "uv")?;
                    let w = read_table_number(&uv, "w", "uv")?;
                    let h = read_table_number(&uv, "h", "uv")?;
                    if w < 0.0 || h < 0.0 {
                        return Err(mlua::Error::runtime(
                            "ui: uv width and height must be non-negative",
                        ));
                    }
                    [x, y, x + w, y + h]
                }
            }
            _ => {
                return Err(mlua::Error::runtime("ui: uv must be a table"));
            }
        };
        if uv[2] <= uv[0] || uv[3] <= uv[1] {
            return Err(mlua::Error::runtime("ui: uv rect is empty"));
        }
        let tint = read_rgba(table, "tint", "opacity", [1.0; 3], 1.0)?;
        let nearest = read_bool_field(table, "nearest", false)?;
        let slice = match table.get::<Value>("slice")? {
            Value::Nil => [0.0; 4],
            Value::Integer(_) | Value::Number(_) => {
                let slice = read_non_negative(table.get::<Value>("slice")?, "slice")?;
                [slice; 4]
            }
            Value::Table(slice) => {
                let left = read_optional_slice(&slice, &["left", "l"], 0.0)?;
                let top = read_optional_slice(&slice, &["top", "t"], 0.0)?;
                let right = read_optional_slice(&slice, &["right", "r"], 0.0)?;
                let bottom = read_optional_slice(&slice, &["bottom", "b"], 0.0)?;
                [left, top, right, bottom]
            }
            _ => {
                return Err(mlua::Error::runtime(
                    "ui: slice must be a number or table",
                ));
            }
        };
        Ok(Self {
            uv,
            tint,
            nearest,
            slice,
        })
    }
}

fn read_optional_slice(table: &Table, keys: &[&str], default: f32) -> mlua::Result<f32> {
    for key in keys {
        let value: Value = table.get(*key)?;
        if !value.is_nil() {
            return read_non_negative(value, keys[0]);
        }
    }
    Ok(default)
}

struct UiTextOptions {
    size: f32,
    color: [f32; 4],
    font: Option<AssetId>,
    weight: UiWeight,
    align: UiAlign,
    wrap_width: Option<f32>,
    outline: Option<UiOutline>,
    shadow: Option<UiTextShadow>,
}

impl UiTextOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self {
                size: 16.0,
                color: [1.0; 4],
                font: None,
                weight: UiWeight::Regular,
                align: UiAlign::Left,
                wrap_width: None,
                outline: None,
                shadow: None,
            });
        };
        let size = match table.get::<Value>("size")? {
            Value::Nil => 16.0,
            value => read_positive(value, "size")?,
        };
        let color = read_rgba(table, "color", "opacity", [1.0; 3], 1.0)?;
        let font = match table.get::<Value>("font")? {
            Value::Nil => None,
            Value::String(text) => {
                let text = text.to_string_lossy();
                Some(
                    AssetId::parse(&text)
                        .ok_or_else(|| mlua::Error::runtime("ui: invalid font id"))?,
                )
            }
            _ => {
                return Err(mlua::Error::runtime("ui: font must be a string"));
            }
        };
        let weight = match table.get::<Value>("weight")? {
            Value::Nil => {
                if read_bool_field(table, "bold", false)? {
                    UiWeight::Bold
                } else {
                    UiWeight::Regular
                }
            }
            Value::String(text) => match text.to_string_lossy().as_str() {
                "regular" => UiWeight::Regular,
                "medium" => UiWeight::Medium,
                "bold" => UiWeight::Bold,
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "ui: unknown weight: {other}"
                    )));
                }
            },
            _ => return Err(mlua::Error::runtime("ui: weight must be a string")),
        };
        let align = match table.get::<Value>("align")? {
            Value::Nil => UiAlign::Left,
            Value::String(text) => match text.to_string_lossy().as_str() {
                "left" => UiAlign::Left,
                "center" => UiAlign::Center,
                "right" => UiAlign::Right,
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "ui: unknown align: {other}"
                    )));
                }
            },
            _ => return Err(mlua::Error::runtime("ui: align must be a string")),
        };
        let wrap_width = {
            let value: Value = table.get("wrap_width")?;
            if value.is_nil() {
                None
            } else {
                Some(read_positive(value, "wrap_width")?)
            }
        };
        let outline = match table.get::<Value>("outline")? {
            Value::Nil => None,
            Value::Table(outline) => {
                let width_value: Value = outline.get("width")?;
                if width_value.is_nil() {
                    return Err(mlua::Error::runtime("ui: outline.width is missing"));
                }
                let width = read_positive(width_value, "outline.width")?;
                let color = read_rgba(&outline, "color", "opacity", [0.0; 3], 1.0)?;
                Some(UiOutline { width, color })
            }
            _ => return Err(mlua::Error::runtime("ui: outline must be a table")),
        };
        let shadow = match table.get::<Value>("shadow")? {
            Value::Nil => None,
            Value::Table(shadow) => {
                let x = match shadow.get::<Value>("x")? {
                    Value::Nil => 0.0,
                    value => read_number(value, "shadow.x")?,
                };
                let y = match shadow.get::<Value>("y")? {
                    Value::Nil => 0.0,
                    value => read_number(value, "shadow.y")?,
                };
                let color = read_rgba(&shadow, "color", "opacity", [0.0; 3], 0.5)?;
                Some(UiTextShadow {
                    offset: [x, y],
                    color,
                })
            }
            _ => return Err(mlua::Error::runtime("ui: shadow must be a table")),
        };
        Ok(Self {
            size,
            color,
            font,
            weight,
            align,
            wrap_width,
            outline,
            shadow,
        })
    }
}

struct UiTextInputOptions {
    placeholder: String,
    max_length: u32,
    enabled: bool,
}

impl UiTextInputOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self {
                placeholder: String::new(),
                max_length: 4096,
                enabled: true,
            });
        };
        let placeholder = match table.get::<Value>("placeholder")? {
            Value::Nil => String::new(),
            Value::String(text) => text.to_string_lossy().to_string(),
            _ => {
                return Err(mlua::Error::runtime(
                    "ui: placeholder must be a string",
                ));
            }
        };
        if placeholder.len() > MAX_UI_STRING_BYTES {
            return Err(mlua::Error::runtime(format!(
                "ui: placeholder exceeds {MAX_UI_STRING_BYTES} bytes"
            )));
        }
        let max_length = match table.get::<Value>("max_length")? {
            Value::Nil => 4096,
            value => {
                let number = read_number(value, "max_length")?;
                if number < 1.0 || number.fract() != 0.0 {
                    return Err(mlua::Error::runtime(
                        "ui: max_length must be a positive integer",
                    ));
                }
                (number as u32).min(4096)
            }
        };
        let enabled = read_bool_field(table, "enabled", true)?;
        Ok(Self {
            placeholder,
            max_length,
            enabled,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_shared_fnv_contract() {
        // FNV-1a 64 of "play".
        assert_eq!(hash_ui_id("play"), 0xa5e8_570d_b713_b763_u64);
        assert_ne!(UiId::from_name("play"), UiId::from_name("pause"));
        let base = UiId::from_name("hud");
        assert_eq!(base.with_index(1), UiId(base.0).with_index(1));
        assert_ne!(base.with_index(1), base.with_index(2));
    }

    #[test]
    fn snapshot_lookup_is_sorted_binary_search() {
        let mut snapshot = UiSnapshot::default();
        let mut low = UiWidgetSnapshot::default();
        low.id = 10;
        low.flags.clicked = true;
        low.value_f32 = 0.5;
        let mut high = UiWidgetSnapshot::default();
        high.id = 20;
        high.text = Some(Rc::from("hello"));
        snapshot.set_widgets(vec![high, low]);
        assert!(snapshot.clicked(10));
        assert_eq!(snapshot.value_f32(10), Some(0.5));
        assert_eq!(snapshot.text(20), Some("hello"));
        assert!(!snapshot.hovered(20));
        assert_eq!(snapshot.get(15), None);
        snapshot.clear();
        assert!(snapshot.widgets.is_empty());
    }
}
