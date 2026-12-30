use std::collections::HashMap;
use std::time::Duration;

use crate::input::{FrameEvent, Key, MouseButton};
use crate::layout::{Axis, StackLayout};
use crate::memory::{DragNumber, HitRegion, Id, InteractionRecord, ScrollRegion, WidgetKind};
use crate::paint::TextPaint;
use crate::{
    DrawStats, InputState, InteractionSnapshot, Memory, Painter, Point, Rect, Size, Tessellator,
    TextEngine, TextureDeltas, TextureRegistry, TextStyle, Theme, UiDrawData, Vec2,
    WorldMarkerOptions, WorldProjection, WorldRectStyle,
};

pub const REPAINT_REASON_TOOLTIP: u32 = 1 << 0;
pub const REPAINT_REASON_TEXT: u32 = 1 << 1;
pub const REPAINT_REASON_OTHER: u32 = 1 << 2;

pub const POPUP_LAYER: i32 = 1_000_000;
pub const TOOLTIP_LAYER: i32 = 2_000_000;
pub const MODAL_LAYER: i32 = 3_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capture {
    pub pointer: bool,
    pub keyboard: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PointerMode {
    #[default]
    Captured,
    Free,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorIcon {
    #[default]
    Default,
    Pointer,
    Text,
    Grabbing,
    ResizeHorizontal,
    ResizeVertical,
    NotAllowed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardRequest {
    Copy(String),
    Cut(String),
    Paste,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiDiagnostics {
    pub duplicate_ids: u32,
    pub text_errors: u32,
    pub ignored_events: u32,
    pub clip_errors: u32,
}

#[derive(Clone, Debug)]
pub struct UiOutput {
    pub paint: UiDrawData,
    pub textures: TextureDeltas,
    pub capture: Capture,
    pub cursor_icon: Option<CursorIcon>,
    pub clipboard: Option<ClipboardRequest>,
    pub pointer_mode: PointerMode,
    pub wants_repaint_after: Option<Duration>,
    pub repaint_reason: u32,
    pub ime_allowed: bool,
    pub diagnostics: UiDiagnostics,
    pub stats: DrawStats,
}

impl Default for UiOutput {
    fn default() -> Self {
        Self {
            paint: UiDrawData::default(),
            textures: TextureDeltas::new(),
            capture: Capture::default(),
            cursor_icon: None,
            clipboard: None,
            pointer_mode: PointerMode::Captured,
            wants_repaint_after: None,
            repaint_reason: 0,
            ime_allowed: false,
            diagnostics: UiDiagnostics::default(),
            stats: DrawStats::default(),
        }
    }
}

impl UiOutput {
    pub fn clear_frame_metadata(&mut self) {
        self.textures.clear();
        self.capture = Capture::default();
        self.cursor_icon = None;
        self.clipboard = None;
        self.wants_repaint_after = None;
        self.repaint_reason = 0;
        self.ime_allowed = false;
        self.diagnostics = UiDiagnostics::default();
        self.stats = DrawStats::default();
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct IdFlags {
    pub(crate) clicked: bool,
    pub(crate) hovered: bool,
    pub(crate) pressed: bool,
    pub(crate) released: bool,
    pub(crate) dragged: bool,
    pub(crate) changed: bool,
    pub(crate) focused: bool,
    pub(crate) secondary_clicked: bool,
}

pub(crate) struct UiLayout {
    pub(crate) stack: StackLayout,
    pub(crate) rect: Rect,
}

impl UiLayout {
    pub(crate) fn new(rect: Rect) -> Self {
        Self {
            stack: StackLayout::vertical(rect),
            rect,
        }
    }
}

pub struct Context {
    pub memory: Memory,
    pub theme: Theme,
    pub(crate) paint: crate::PaintList,
    pub(crate) text: TextEngine,
    pub(crate) texture_registry: TextureRegistry,
    pub(crate) output: UiOutput,
    pub(crate) tessellator: Tessellator,
    pub(crate) snapshot: InteractionSnapshot,
    pointer_mode: PointerMode,
    viewport_px: [u32; 2],
    pub(crate) ppp: f32,
    logical_size: Size,
    pub(crate) frame_flags: HashMap<Id, IdFlags>,
    duplicate_ids_frame: u32,
    pub(crate) pointer_point: Point,
    pub(crate) pointer_inside: bool,
    pub(crate) pointer_down: bool,
    pub(crate) frame_time: f64,
    pub(crate) scroll_delta: Vec2,
    pub(crate) frame_modifiers: crate::input::Modifiers,
    pub(crate) rect_scratch: Vec<Rect>,
    frame_focused: bool,
    frame_begun: bool,
    frame_finished: bool,
    pub(crate) drag_started: bool,
    world_projection: Option<WorldProjection>,
}

impl Default for Context {
    fn default() -> Self {
        Self::new()
    }
}

impl Context {
    pub fn new() -> Self {
        Self {
            memory: Memory::new(),
            theme: Theme::dark(),
            paint: crate::PaintList::new(),
            text: TextEngine::new(),
            texture_registry: TextureRegistry::new(),
            output: UiOutput::default(),
            tessellator: Tessellator::new(),
            snapshot: InteractionSnapshot::default(),
            pointer_mode: PointerMode::Captured,
            viewport_px: [0, 0],
            ppp: 1.0,
            logical_size: Size::ZERO,
            frame_flags: HashMap::new(),
            duplicate_ids_frame: 0,
            pointer_point: Point::ZERO,
            pointer_inside: false,
            pointer_down: false,
            frame_time: 0.0,
            scroll_delta: Vec2::ZERO,
            frame_modifiers: crate::input::Modifiers::NONE,
            rect_scratch: Vec::new(),
            frame_focused: true,
            frame_begun: false,
            frame_finished: false,
            drag_started: false,
            world_projection: None,
        }
    }

    pub fn with_pointer_mode(mut self, mode: PointerMode) -> Self {
        self.pointer_mode = mode;
        self
    }

    pub fn set_pointer_mode(&mut self, mode: PointerMode) {
        self.pointer_mode = mode;
        self.output.pointer_mode = mode;
    }

    pub fn pointer_mode(&self) -> PointerMode {
        self.pointer_mode
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    pub fn memory_mut(&mut self) -> &mut Memory {
        &mut self.memory
    }

    pub fn snapshot(&self) -> &InteractionSnapshot {
        &self.snapshot
    }

    pub fn output(&self) -> &UiOutput {
        &self.output
    }

    pub fn output_mut(&mut self) -> &mut UiOutput {
        &mut self.output
    }

    pub fn textures(&self) -> &TextureRegistry {
        &self.texture_registry
    }

    pub fn textures_mut(&mut self) -> &mut TextureRegistry {
        &mut self.texture_registry
    }

    pub fn text(&self) -> &TextEngine {
        &self.text
    }

    pub fn text_mut(&mut self) -> &mut TextEngine {
        &mut self.text
    }

    pub fn deltas(&self) -> &TextureDeltas {
        &self.output.textures
    }

    pub fn deltas_mut(&mut self) -> &mut TextureDeltas {
        &mut self.output.textures
    }

    /// Sets the world-to-screen projection used when the frame finalizes and resolves deferred
    /// world markers. The host installs the active frame camera's matrix after `post_physics`.
    pub fn set_world_projection(&mut self, projection: Option<WorldProjection>) {
        self.world_projection = projection;
    }

    pub fn world_projection(&self) -> Option<WorldProjection> {
        self.world_projection
    }

    pub fn set_surface(&mut self, size_px: [u32; 2], pixels_per_point: f32) {
        self.viewport_px = size_px;
        self.ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };
        self.logical_size = Size::new(
            size_px[0] as f32 / self.ppp,
            size_px[1] as f32 / self.ppp,
        );
    }

    pub fn size_px(&self) -> [u32; 2] {
        self.viewport_px
    }

    pub fn pixels_per_point(&self) -> f32 {
        self.ppp
    }

    pub fn logical_size(&self) -> Size {
        self.logical_size
    }

    pub fn scroll_offset(&self, id: Id) -> (f32, f32) {
        self.memory.scroll_offset(id)
    }

    pub fn reset(&mut self) {
        self.memory.reset();
        self.text.clear_retained();
    }

    pub fn painter(&mut self) -> Painter<'_> {
        let ppp = self.ppp;
        let Self {
            paint,
            text,
            texture_registry,
            output,
            ..
        } = self;
        Painter::with_text(
            paint,
            TextPaint {
                engine: text,
                textures: texture_registry,
                deltas: &mut output.textures,
                ppp,
            },
        )
    }

    pub fn begin_frame(
        &mut self,
        input: &InputState,
        size_px: [u32; 2],
        pixels_per_point: f32,
    ) {
        self.begin_frame_inner(input, size_px, pixels_per_point);
    }

    fn begin_frame_inner(
        &mut self,
        input: &InputState,
        size_px: [u32; 2],
        pixels_per_point: f32,
    ) {
        let _span = profile::span!("ui.interact", profile::COLOR_UI);
        self.frame_begun = true;
        self.frame_finished = false;
        self.viewport_px = size_px;
        self.ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };
        self.logical_size = Size::new(
            size_px[0] as f32 / self.ppp,
            size_px[1] as f32 / self.ppp,
        );
        self.output.paint.clear();
        self.output.clear_frame_metadata();
        self.paint.clear();
        self.world_projection = None;
        let ppp = self.ppp;
        self.text.begin_frame(ppp);
        self.duplicate_ids_frame = 0;
        self.frame_time = input.time();
        self.scroll_delta = input.scroll();
        self.frame_modifiers = input.modifiers();
        self.frame_focused = input.focused();
        self.pointer_inside = input.focused() && input.cursor_inside();
        self.pointer_point = input.cursor();
        self.pointer_down = input.any_button_down();
        self.snapshot.clear();
        self.memory.begin_build();

        if !input.focused() {
            self.memory.active = None;
            self.memory.active_button = None;
            self.memory.hovered = None;
            self.memory.last_pointer = self.pointer_point;
            self.memory.drag_payload = None;
            self.clear_preedit(self.memory.focus);
        }

        let pointer = self.pointer_point;
        let hovered_region = if self.pointer_inside {
            self.memory.hit_test(pointer)
        } else {
            None
        };
        let hovered_id = hovered_region.map(|region| region.id);
        if hovered_id != self.memory.hovered {
            self.memory.hovered = hovered_id;
            self.memory.hovered_started = self.frame_time;
        }

        self.frame_flags.clear();
        for region in &self.memory.hit_last {
            self.frame_flags.entry(region.id).or_default();
        }
        if let Some(focus) = self.memory.focus {
            if let Some(flags) = self.frame_flags.get_mut(&focus) {
                flags.focused = true;
            }
        }
        if let Some(id) = hovered_id
            && let Some(flags) = self.frame_flags.get_mut(&id)
        {
            flags.hovered = true;
        }

        self.apply_pointer(input, hovered_region);
        self.apply_text_events(input);

        // Scroll wheel goes to the topmost scroll container under the pointer.
        let mut scroll_consumed = 0.0;
        if self.pointer_inside && self.scroll_delta.y != 0.0 {
            if let Some(region) = self.memory.scroll_test(pointer) {
                let widget = self.memory.widget_mut(region.id);
                let max = (widget.scroll_content.height - widget.scroll_viewport.height).max(0.0);
                let next = (widget.scroll_y - self.scroll_delta.y * 48.0).clamp(0.0, max);
                if (next - widget.scroll_y).abs() > 0.0001 {
                    widget.scroll_y = next;
                    if let Some(flags) = self.frame_flags.get_mut(&region.id) {
                        flags.changed = true;
                    }
                }
                scroll_consumed = self.scroll_delta.y;
            }
        }
        self.snapshot.scroll_consumed = scroll_consumed;
        self.snapshot.pointer = pointer;
        self.snapshot.pointer_down = self.pointer_down;
        let pointer_over_ui = hovered_id.is_some()
            || self.memory.active.is_some()
            || (self.pointer_inside && self.memory.scroll_test(pointer).is_some());
        self.snapshot.pointer_over_ui = pointer_over_ui;
        self.snapshot.duplicate_ids = self.duplicate_ids_frame;

        let focused_text = self.frame_focused && self.focused_text_region().is_some();
        self.output.capture = Capture {
            pointer: pointer_over_ui,
            keyboard: focused_text,
        };
        self.output.pointer_mode = self.pointer_mode;
        self.output.ime_allowed = focused_text;

        self.build_snapshot();
        self.memory.last_pointer = pointer;
    }

    fn focused_text_region(&self) -> Option<HitRegion> {
        let focus = self.memory.focus?;
        self.memory
            .hit_last
            .iter()
            .rev()
            .find(|region| region.id == focus && matches!(region.kind, WidgetKind::TextEdit { .. }))
            .copied()
    }

    fn apply_pointer(&mut self, input: &InputState, hovered_region: Option<HitRegion>) {
        let pointer = self.pointer_point;
        let left_pressed = input.focused() && input.button_pressed(MouseButton::Left);
        let right_pressed = input.focused() && input.button_pressed(MouseButton::Right);

        if left_pressed || right_pressed {
            let button = if left_pressed {
                MouseButton::Left
            } else {
                MouseButton::Right
            };
            if self.memory.active.is_none() {
                if let Some(region) = hovered_region {
                    self.memory.active = Some(region.id);
                    self.memory.active_button = Some(button);
                    self.memory.last_pointer = pointer;
                    if let Some(flags) = self.frame_flags.get_mut(&region.id) {
                        flags.pressed = true;
                    }
                    if button == MouseButton::Left {
                        match region.kind {
                            WidgetKind::TextEdit { .. } => {
                                if self.memory.focus != Some(region.id) {
                                    self.clear_preedit(self.memory.focus);
                                    self.memory.focus = Some(region.id);
                                    self.snapshot.had_focus_change = true;
                                    if let Some(flags) =
                                        self.frame_flags.get_mut(&region.id)
                                    {
                                        flags.focused = true;
                                    }
                                }
                            }
                            _ => {
                                if let Some(previous) = self.memory.focus.take() {
                                    self.clear_preedit(Some(previous));
                                    if let Some(flags) = self.frame_flags.get_mut(&previous) {
                                        flags.focused = false;
                                    }
                                    self.snapshot.had_focus_change = true;
                                }
                            }
                        }
                    }
                    // Sliders respond to the initial press position immediately.
                    if button == MouseButton::Left {
                        match region.kind {
                            WidgetKind::Slider { axis, min, max } => {
                                let value = slider_from_pointer(region.rect, axis, min, max, pointer);
                                let widget = self.memory.widget_mut(region.id);
                                if (widget.value_f32 - value).abs() > 1e-6 {
                                    widget.value_f32 = value;
                                    if let Some(flags) = self.frame_flags.get_mut(&region.id) {
                                        flags.changed = true;
                                        flags.dragged = true;
                                    }
                                }
                            }
                            WidgetKind::DragValue { number, .. } => {
                                if let Some(widget) = self.memory.widgets.get_mut(&region.id) {
                                    widget.drag_accum = 0.0;
                                }
                                let _ = number;
                            }
                            _ => {}
                        }
                    }
                } else if left_pressed
                    && let Some(previous) = self.memory.focus.take()
                {
                    self.clear_preedit(Some(previous));
                    if let Some(flags) = self.frame_flags.get_mut(&previous) {
                        flags.focused = false;
                    }
                    self.snapshot.had_focus_change = true;
                }
            }
        }

        let active = self.memory.active;
        let active_button = self.memory.active_button;
        let mut release_click = false;
        let mut release_secondary = false;
        let mut released_id = None;

        if let (Some(active_id), Some(button)) = (active, active_button) {
            let active_region = self
                .memory
                .hit_last
                .iter()
                .rev()
                .find(|region| region.id == active_id)
                .copied();
            let delta = pointer - self.memory.last_pointer;
            let still_down = input.button_down(button);
            if still_down && (delta.x != 0.0 || delta.y != 0.0) {
                if let Some(region) = active_region {
                    match region.kind {
                        WidgetKind::Slider { axis, min, max } => {
                            let value = slider_from_pointer(region.rect, axis, min, max, pointer);
                            let widget = self.memory.widget_mut(active_id);
                            if (widget.value_f32 - value).abs() > 1e-6 {
                                widget.value_f32 = value;
                                if let Some(flags) = self.frame_flags.get_mut(&active_id) {
                                    flags.changed = true;
                                }
                            }
                            if let Some(flags) = self.frame_flags.get_mut(&active_id) {
                                flags.dragged = true;
                            }
                        }
                        WidgetKind::DragValue {
                            speed,
                            min,
                            max,
                            number,
                        } => {
                            let widget = self.memory.widget_mut(active_id);
                            let mut changed = false;
                            match number {
                                DragNumber::F32 => {
                                    let old = widget.value_f32;
                                    let next =
                                        (old + delta.x * speed).clamp(min, max);
                                    if (next - old).abs() > f32::EPSILON {
                                        widget.value_f32 = next;
                                        changed = true;
                                    }
                                }
                                DragNumber::I32 => {
                                    widget.drag_accum += delta.x * speed;
                                    let whole = widget.drag_accum.trunc();
                                    if whole != 0.0 {
                                        widget.drag_accum -= whole;
                                        let old = widget.value_i32 as i64;
                                        let next = (old + whole as i64)
                                            .clamp(min as i64, max as i64)
                                            as i32;
                                        if next != widget.value_i32 {
                                            widget.value_i32 = next;
                                            changed = true;
                                        }
                                    }
                                }
                                DragNumber::U32 => {
                                    widget.drag_accum += delta.x * speed;
                                    let whole = widget.drag_accum.trunc();
                                    if whole != 0.0 {
                                        widget.drag_accum -= whole;
                                        let old = widget.value_u32 as i64;
                                        let next = (old + whole as i64)
                                            .clamp(min as i64, max as i64)
                                            as u32;
                                        if next != widget.value_u32 {
                                            widget.value_u32 = next;
                                            changed = true;
                                        }
                                    }
                                }
                            }
                            if let Some(flags) = self.frame_flags.get_mut(&active_id) {
                                flags.dragged = true;
                                flags.changed |= changed;
                                if changed {
                                    flags.changed = true;
                                }
                            }
                        }
                        WidgetKind::Scrollbar {
                            area,
                            axis,
                            track,
                            max_scroll,
                        } => {
                            if track > 0.0 {
                                let delta_main = match axis {
                                    Axis::Horizontal => delta.x,
                                    Axis::Vertical => delta.y,
                                };
                                let widget = self.memory.widget_mut(area);
                                let next = (widget.scroll_y
                                    + delta_main * max_scroll / track)
                                    .clamp(0.0, max_scroll);
                                widget.scroll_y = next;
                                if let Some(flags) = self.frame_flags.get_mut(&area) {
                                    flags.changed = true;
                                }
                            }
                            if let Some(flags) = self.frame_flags.get_mut(&active_id) {
                                flags.dragged = true;
                            }
                        }
                        WidgetKind::DragHandle { payload } => {
                            if let Some(flags) = self.frame_flags.get_mut(&active_id) {
                                flags.dragged = true;
                            }
                            self.memory.drag_payload = Some(payload);
                            self.drag_started = true;
                        }
                        _ => {
                            if let Some(flags) = self.frame_flags.get_mut(&active_id) {
                                flags.dragged = true;
                            }
                        }
                    }
                }
            }
            if input.focused() && input.button_released(button) {
                released_id = Some(active_id);
                if let Some(flags) = self.frame_flags.get_mut(&active_id) {
                    flags.released = true;
                }
                let over_active = hovered_region.is_some_and(|region| region.id == active_id);
                if over_active && button == MouseButton::Left {
                    release_click = true;
                }
                if over_active && button == MouseButton::Right {
                    release_secondary = true;
                }
                self.memory.active = None;
                self.memory.active_button = None;
                self.memory.drag_payload = None;
            }
        }

        if release_click && let Some(id) = released_id {
            if let Some(flags) = self.frame_flags.get_mut(&id) {
                flags.clicked = true;
            }
            let kind = self
                .memory
                .hit_last
                .iter()
                .rev()
                .find(|region| region.id == id)
                .map(|region| region.kind);
            match kind {
                Some(WidgetKind::Checkbox) => {
                    let widget = self.memory.widget_mut(id);
                    widget.checked = !widget.checked;
                    if let Some(flags) = self.frame_flags.get_mut(&id) {
                        flags.changed = true;
                    }
                }
                Some(WidgetKind::ComboHeader) => {
                    let widget = self.memory.widget_mut(id);
                    widget.open = !widget.open;
                    if let Some(flags) = self.frame_flags.get_mut(&id) {
                        flags.changed = true;
                    }
                }
                Some(WidgetKind::CollapsingHeader) => {
                    let widget = self.memory.widget_mut(id);
                    widget.collapsed = !widget.collapsed;
                    if let Some(flags) = self.frame_flags.get_mut(&id) {
                        flags.changed = true;
                    }
                }
                _ => {}
            }
        }
        if release_secondary && let Some(id) = released_id {
            if let Some(flags) = self.frame_flags.get_mut(&id) {
                flags.secondary_clicked = true;
            }
            let widget = self.memory.widget_mut(id);
            widget.context_menu_open = true;
            widget.context_menu_pos = pointer;
        }
    }

    fn clear_preedit(&mut self, id: Option<Id>) {
        if let Some(id) = id
            && let Some(widget) = self.memory.widgets.get_mut(&id)
        {
            widget.text.preedit.clear();
        }
    }

    fn apply_text_events(&mut self, input: &InputState) {
        let Some(region) = self.focused_text_region() else {
            // Clipboard/text events without a focused field are ignored silently.
            if !input.events_is_empty() {
                self.output.diagnostics.ignored_events += 1;
            }
            return;
        };
        let focus = region.id;
        let WidgetKind::TextEdit { max_chars } = region.kind else {
            return;
        };
        let max_chars = max_chars.max(1);
        let mut changed = false;
        let modifiers = input.modifiers();

        if let Some(paste) = input.paste_text() {
            let text = sanitize_single_line(paste);
            let widget = self.memory.widget_mut(focus);
            widget.text.insert(&text, max_chars);
            changed |= widget.text.take_changed();
        }

        for event in input.events() {
            match event {
                FrameEvent::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                } => {
                    if !pressed {
                        continue;
                    }
                    let _ = repeat;
                    if *key == Key::Escape {
                        let widget = self.memory.widget_mut(focus);
                        if !widget.text.preedit.is_empty() {
                            widget.text.preedit.clear();
                        } else if widget.text.has_selection() {
                            widget.text.selection_anchor = None;
                        }
                        continue;
                    }
                    if modifiers.control || modifiers.super_key {
                        match key {
                            Key::A => self.memory.widget_mut(focus).text.select_all(),
                            Key::C => {
                                if let Some(selected) = self
                                    .memory
                                    .widget_mut(focus)
                                    .text
                                    .selected_text()
                                    .map(str::to_string)
                                {
                                    self.output.clipboard = Some(ClipboardRequest::Copy(selected));
                                }
                            }
                            Key::X => {
                                if let Some(selected) = self
                                    .memory
                                    .widget_mut(focus)
                                    .text
                                    .selected_text()
                                    .map(str::to_string)
                                {
                                    self.output.clipboard = Some(ClipboardRequest::Cut(selected));
                                    let widget = self.memory.widget_mut(focus);
                                    widget.text.delete_selection();
                                    changed |= widget.text.take_changed();
                                }
                            }
                            Key::V => {
                                self.output.clipboard = Some(ClipboardRequest::Paste);
                            }
                            Key::Z => {
                                let widget = self.memory.widget_mut(focus);
                                let did = if modifiers.shift {
                                    widget.text.redo()
                                } else {
                                    widget.text.undo()
                                };
                                if did {
                                    changed = true;
                                    widget.text.changed_this_frame = false;
                                }
                            }
                            Key::Y => {
                                let widget = self.memory.widget_mut(focus);
                                if widget.text.redo() {
                                    changed = true;
                                    widget.text.changed_this_frame = false;
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                    match key {
                        Key::Backspace => {
                            let widget = self.memory.widget_mut(focus);
                            if modifiers.alt {
                                let _ = &mut widget.text;
                            }
                            widget.text.backspace();
                            changed |= widget.text.take_changed();
                        }
                        Key::Delete => {
                            let widget = self.memory.widget_mut(focus);
                            widget.text.delete();
                            changed |= widget.text.take_changed();
                        }
                        Key::ArrowLeft => {
                            self.memory.widget_mut(focus).text.move_cursor(
                                -1,
                                modifiers.shift,
                                modifiers.control,
                            );
                        }
                        Key::ArrowRight => {
                            self.memory.widget_mut(focus).text.move_cursor(
                                1,
                                modifiers.shift,
                                modifiers.control,
                            );
                        }
                        Key::Home => {
                            self.memory
                                .widget_mut(focus)
                                .text
                                .move_cursor(-1, modifiers.shift, true);
                        }
                        Key::End => {
                            self.memory
                                .widget_mut(focus)
                                .text
                                .move_cursor(1, modifiers.shift, true);
                        }
                        _ => {}
                    }
                }
                FrameEvent::Text(text) => {
                    let cleaned = sanitize_single_line(text);
                    if !cleaned.is_empty() {
                        let widget = self.memory.widget_mut(focus);
                        widget.text.insert(&cleaned, max_chars);
                        changed |= widget.text.take_changed();
                    }
                }
                FrameEvent::Ime(ime) => match ime {
                    crate::ImeEvent::Preedit(text) => {
                        let widget = self.memory.widget_mut(focus);
                        widget.text.preedit = text.clone();
                    }
                    crate::ImeEvent::Commit(text) => {
                        let cleaned = sanitize_single_line(text);
                        let widget = self.memory.widget_mut(focus);
                        widget.text.preedit.clear();
                        widget.text.insert(&cleaned, max_chars);
                        changed |= widget.text.take_changed();
                    }
                    crate::ImeEvent::Cancel => {
                        self.memory.widget_mut(focus).text.preedit.clear();
                    }
                },
            }
        }
        let _ = modifiers;
        if changed {
            if let Some(flags) = self.frame_flags.get_mut(&focus) {
                flags.changed = true;
            }
            self.output.repaint_reason |= REPAINT_REASON_TEXT;
        }
    }

    fn build_snapshot(&mut self) {
        self.snapshot.records.clear();
        let mut records = std::mem::take(&mut self.snapshot.records);
        records.clear();
        for (&id, flags) in &self.frame_flags {
            let Some(widget) = self.memory.widgets.get(&id) else {
                records.push(InteractionRecord {
                    id,
                    clicked: flags.clicked,
                    hovered: flags.hovered,
                    pressed: flags.pressed,
                    released: flags.released,
                    dragged: flags.dragged,
                    changed: flags.changed,
                    focused: flags.focused,
                    secondary_clicked: flags.secondary_clicked,
                    value_f32: 0.0,
                    value_i32: 0,
                    value_u32: 0,
                    checked: false,
                    text: None,
                });
                continue;
            };
            records.push(InteractionRecord {
                id,
                clicked: flags.clicked,
                hovered: flags.hovered,
                pressed: flags.pressed,
                released: flags.released,
                dragged: flags.dragged,
                changed: flags.changed,
                focused: flags.focused,
                secondary_clicked: flags.secondary_clicked,
                value_f32: widget.value_f32,
                value_i32: widget.value_i32,
                value_u32: widget.value_u32,
                checked: widget.checked,
                text: if widget.text.initialized {
                    Some(widget.text.snapshot_text())
                } else {
                    None
                },
            });
        }
        records.sort_by_key(|record| record.id);
        records.dedup_by_key(|record| record.id);
        self.snapshot.records = records;
    }

    pub fn ui(&mut self) -> Ui<'_> {
        self.memory.begin_build();
        self.ui_continue()
    }

    /// Opens another build phase in the same frame without clearing the hit regions registered by
    /// earlier phases. `app` uses this to draw `update`, replay Lua commands and draw
    /// `post_physics` into one paint list.
    pub fn ui_continue(&mut self) -> Ui<'_> {
        let rect = Rect::new(0.0, 0.0, self.logical_size.width, self.logical_size.height);
        Ui {
            ctx: self,
            layout: UiLayout::new(rect),
            finished: false,
        }
    }

    /// Updates the target surface without discarding the current paint list, re-tessellating the
    /// frozen frame at the new physical size. Used while playback is paused.
    pub fn resize_preserving_paint(&mut self, size_px: [u32; 2], pixels_per_point: f32) {
        self.set_surface(size_px, pixels_per_point);
        self.output.stats = self.tessellator.tessellate(
            &self.paint,
            self.viewport_px,
            self.ppp,
            &mut self.output.paint,
        );
    }

    pub(crate) fn finish_build(&mut self) {
        let _span = profile::span!("ui.paint", profile::COLOR_UI);
        self.output.diagnostics.duplicate_ids = self.duplicate_ids_frame;
        let projection = self.world_projection;
        self.paint.resolve_world(
            projection.as_ref(),
            &mut self.text,
            &mut self.texture_registry,
            &mut self.output.textures,
            self.ppp,
            &mut self.output.diagnostics,
        );
        self.output.stats = self.tessellator.tessellate(
            &self.paint,
            self.viewport_px,
            self.ppp,
            &mut self.output.paint,
        );
        self.output.pointer_mode = self.pointer_mode;
        self.memory.finish_build();
        self.output.capture.keyboard =
            self.frame_focused && self.focused_text_region().is_some();
        self.output.ime_allowed = self.output.capture.keyboard;
        self.snapshot.duplicate_ids = self.duplicate_ids_frame;
        self.frame_finished = true;
    }

    pub(crate) fn register_hit(
        &mut self,
        id: Id,
        rect: Rect,
        enabled: bool,
        kind: WidgetKind,
    ) {
        if !rect.is_finite() || rect.is_empty() {
            return;
        }
        let clip = self.paint.current_clip();
        let order = self.paint.current_layer_order();
        let fresh = self.memory.register_hit(HitRegion {
            id,
            rect,
            clip,
            order,
            enabled,
            interactive: true,
            kind,
        });
        if !fresh {
            self.duplicate_ids_frame = self.duplicate_ids_frame.saturating_add(1);
        }
    }

    pub(crate) fn register_scroll(&mut self, id: Id, rect: Rect) {
        if !rect.is_finite() || rect.is_empty() {
            return;
        }
        self.memory.register_scroll(ScrollRegion {
            id,
            rect,
            clip: self.paint.current_clip(),
            order: self.paint.current_layer_order(),
        });
    }

    pub(crate) fn request_repaint(&mut self, after: Duration, reason: u32) {
        self.output.repaint_reason |= reason;
        self.output.wants_repaint_after = Some(match self.output.wants_repaint_after {
            Some(current) => current.min(after),
            None => after,
        });
    }

    pub(crate) fn set_cursor_icon(&mut self, icon: CursorIcon) {
        self.output.cursor_icon = Some(icon);
    }

    pub fn paint_stats(&self) -> DrawStats {
        self.output.stats
    }

    pub fn draw_data(&self) -> &UiDrawData {
        &self.output.paint
    }

    pub fn deltas_ref(&self) -> &TextureDeltas {
        &self.output.textures
    }
}

pub struct Ui<'a> {
    pub(crate) ctx: &'a mut Context,
    pub(crate) layout: UiLayout,
    finished: bool,
}

impl<'a> Ui<'a> {
    pub fn size(&self) -> Size {
        self.ctx.logical_size
    }

    pub fn pixels_per_point(&self) -> f32 {
        self.ctx.ppp
    }

    pub fn size_px(&self) -> [u32; 2] {
        self.ctx.viewport_px
    }

    pub fn theme(&self) -> &Theme {
        &self.ctx.theme
    }

    pub fn theme_mut(&mut self) -> &mut Theme {
        &mut self.ctx.theme
    }

    pub fn snapshot(&self) -> &InteractionSnapshot {
        &self.ctx.snapshot
    }

    pub fn response(&self, id: Id) -> crate::Response {
        self.ctx.snapshot.response(id)
    }

    pub fn clicked(&self, id: Id) -> bool {
        self.ctx.snapshot.clicked(id)
    }

    pub fn hovered(&self, id: Id) -> bool {
        self.ctx.snapshot.hovered(id)
    }

    pub fn focused(&self, id: Id) -> bool {
        self.ctx.snapshot.focused(id)
    }

    pub fn focus(&mut self, id: Id) {
        if self.ctx.memory.focus != Some(id) {
            if let Some(previous) = self.ctx.memory.focus {
                if let Some(widget) = self.ctx.memory.widgets.get_mut(&previous) {
                    widget.text.preedit.clear();
                }
            }
            self.ctx.memory.focus = Some(id);
        }
    }

    pub fn release_focus(&mut self) {
        if let Some(previous) = self.ctx.memory.focus.take()
            && let Some(widget) = self.ctx.memory.widgets.get_mut(&previous)
        {
            widget.text.preedit.clear();
        }
    }

    pub fn focused_id(&self) -> Option<Id> {
        self.ctx.memory.focus
    }

    pub fn pointer_mode(&self) -> PointerMode {
        self.ctx.pointer_mode
    }

    pub fn set_pointer_mode(&mut self, mode: PointerMode) {
        self.ctx.set_pointer_mode(mode);
    }

    pub fn set_cursor_icon(&mut self, icon: CursorIcon) {
        self.ctx.set_cursor_icon(icon);
    }

    pub fn request_repaint_after(&mut self, after: Duration) {
        self.ctx
            .request_repaint(after, REPAINT_REASON_OTHER);
    }

    pub fn request_repaint_after_with_reason(
        &mut self,
        after: Duration,
        reason: u32,
    ) {
        self.ctx.request_repaint(after, reason);
    }

    pub fn painter(&mut self) -> Painter<'_> {
        self.ctx.painter()
    }

    pub fn textures(&self) -> &crate::TextureRegistry {
        self.ctx.textures()
    }

    pub fn textures_mut(&mut self) -> &mut crate::TextureRegistry {
        self.ctx.textures_mut()
    }

    pub fn deltas(&self) -> &crate::TextureDeltas {
        self.ctx.deltas()
    }

    pub fn deltas_mut(&mut self) -> &mut crate::TextureDeltas {
        self.ctx.deltas_mut()
    }

    pub fn add_font_bytes(&mut self, bytes: Vec<u8>) -> crate::Result<crate::FontId> {
        self.ctx.text.add_font_bytes(bytes)
    }

    pub fn layer(&mut self, order: i32) {
        let mut painter = self.ctx.painter();
        painter.layer(order);
    }

    pub fn layer_order(&self) -> i32 {
        self.ctx.paint.current_layer_order()
    }

    pub fn push_clip(&mut self, rect: Rect) {
        let mut painter = self.ctx.painter();
        painter.push_clip(rect);
    }

    pub fn pop_clip(&mut self) {
        let mut painter = self.ctx.painter();
        painter.pop_clip();
    }

    pub fn clip(&self) -> Option<Rect> {
        self.ctx.paint.current_clip()
    }

    pub fn with_clip<R>(&mut self, rect: Rect, add: impl FnOnce(&mut Ui<'_>) -> R) -> R {
        self.push_clip(rect);
        let result = add(self);
        self.pop_clip();
        result
    }

    pub fn allocate(&mut self, size: Size) -> Rect {
        self.layout.stack.place(size)
    }

    pub fn allocate_space(&mut self, size: Size) -> Rect {
        self.allocate(size)
    }

    pub fn remaining_rect(&self) -> Rect {
        let rect = self.layout.rect;
        let axis = self.layout.stack.axis();
        let main = self.layout.stack.cursor_main();
        let cross = self.layout.stack.line_cross();
        match axis {
            Axis::Vertical => Rect::from_min_max(
                Point::new(rect.min.x, rect.min.y + main),
                Point::new(rect.max.x, rect.max.y),
            ),
            Axis::Horizontal => Rect::from_min_max(
                Point::new(rect.min.x + main, rect.min.y + cross),
                Point::new(rect.max.x, rect.max.y),
            ),
        }
    }

    pub fn horizontal<R>(&mut self, spacing: f32, add: impl FnOnce(&mut Ui<'_>) -> R) -> R {
        self.with_stack(Axis::Horizontal, spacing, add)
    }

    pub fn vertical<R>(&mut self, spacing: f32, add: impl FnOnce(&mut Ui<'_>) -> R) -> R {
        self.with_stack(Axis::Vertical, spacing, add)
    }

    pub fn with_stack<R>(
        &mut self,
        axis: Axis,
        spacing: f32,
        add: impl FnOnce(&mut Ui<'_>) -> R,
    ) -> R {
        let remaining = self.remaining_rect();
        let child_layout = UiLayout {
            stack: StackLayout::new(remaining, axis).with_spacing(spacing),
            rect: remaining,
        };
        let parent = std::mem::replace(&mut self.layout, child_layout);
        let result = add(self);
        let used = self.layout.stack.used_size();
        self.layout = parent;
        let _ = self.allocate(used);
        result
    }

    pub fn with_rect<R>(
        &mut self,
        rect: Rect,
        axis: Axis,
        spacing: f32,
        add: impl FnOnce(&mut Ui<'_>) -> R,
    ) -> R {
        let parent = std::mem::replace(
            &mut self.layout,
            UiLayout {
                stack: StackLayout::new(rect, axis).with_spacing(spacing),
                rect,
            },
        );
        let result = add(self);
        self.layout = parent;
        result
    }

    pub fn measure_text(&mut self, text: &str, style: &TextStyle) -> Size {
        match self.ctx.text.measure(text, style, self.ctx.ppp) {
            Ok(size) => size,
            Err(_) => {
                self.ctx.output.diagnostics.text_errors = self
                    .ctx
                    .output
                    .diagnostics
                    .text_errors
                    .saturating_add(1);
                Size::ZERO
            }
        }
    }

    pub fn label(&mut self, text: &str) -> crate::Response {
        let style = self.ctx.theme.text_style(self.ctx.theme.font_size);
        let size = self.measure_text(text, &style);
        let rect = self.allocate(size);
        self.draw_text_at(text, rect.min, &style);
        crate::Response::default()
    }

    pub fn label_with(&mut self, text: &str, style: &TextStyle) -> Size {
        let size = self.measure_text(text, style);
        let rect = self.allocate(size);
        self.draw_text_at(text, rect.min, style);
        size
    }

    pub fn draw_text_at(&mut self, text: &str, pos: Point, style: &TextStyle) -> Size {
        let mut painter = self.ctx.painter();
        match painter.text(text, pos, style) {
            Ok(size) => size,
            Err(_) => {
                self.ctx.output.diagnostics.text_errors = self
                    .ctx
                    .output
                    .diagnostics
                    .text_errors
                    .saturating_add(1);
                Size::ZERO
            }
        }
    }

    pub fn draw_text_retained(&mut self, id: Id, text: &str, pos: Point, style: &TextStyle) -> Size {
        let mut painter = self.ctx.painter();
        match painter.text_retained(id.value(), text, pos, style) {
            Ok(size) => size,
            Err(_) => {
                self.ctx.output.diagnostics.text_errors = self
                    .ctx
                    .output
                    .diagnostics
                    .text_errors
                    .saturating_add(1);
                Size::ZERO
            }
        }
    }

    /// Defers a world-space text marker; projection resolves it at frame finalization with the
    /// active camera. `text` sits with its top-left corner at the projected point plus
    /// `options.offset`; size and font stay in logical points and are not scaled by distance.
    pub fn world_text(
        &mut self,
        position: [f32; 3],
        text: &str,
        style: &TextStyle,
        options: WorldMarkerOptions,
    ) {
        self.ctx.paint.push_world_text(position, text, style, options);
    }

    /// Defers a world-space rect marker; projection resolves it at frame finalization with the
    /// active camera. The rect's top-left corner sits at the projected point plus
    /// `options.offset`; it is not scaled by distance.
    pub fn world_rect(
        &mut self,
        position: [f32; 3],
        style: WorldRectStyle,
        options: WorldMarkerOptions,
    ) {
        self.ctx.paint.push_world_rect(position, style, options);
    }

    pub fn end(mut self) -> &'a UiOutput {
        self.finished = true;
        self.ctx.finish_build();
        let ctx: &'a Context = self.ctx;
        &ctx.output
    }
}


pub(crate) fn slider_from_pointer(
    rect: Rect,
    axis: Axis,
    min: f32,
    max: f32,
    pointer: Point,
) -> f32 {
    let (start, extent, coordinate) = match axis {
        Axis::Horizontal => (rect.min.x, rect.width(), pointer.x),
        Axis::Vertical => (rect.min.y, rect.height(), pointer.y),
    };
    let t = if extent > 0.0 {
        ((coordinate - start) / extent).clamp(0.0, 1.0)
    } else {
        0.0
    };
    min + (max - min) * t
}

pub(crate) fn sanitize_single_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            continue;
        }
        if ch == '\t' {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}
