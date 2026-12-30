use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::layout::Axis;
use crate::{MouseButton, Point, Rect, Size};

pub const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
pub const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

pub fn hash_str(text: &str) -> u64 {
    let mut hash = FNV_OFFSET;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

pub fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

pub fn combine_hash(seed: u64, value: u64) -> u64 {
    let mut hash = seed ^ FNV_OFFSET;
    for byte in value.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// Deterministic widget/window id. Hashes are fixed-width FNV-1a so Lua and Rust agree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(pub u64);

impl Id {
    pub const ZERO: Self = Self(0);

    pub const fn from_u64(value: u64) -> Self {
        Self(value)
    }

    pub fn from_str(text: &str) -> Self {
        Self(hash_str(text))
    }

    pub fn from_uuid(value: u128) -> Self {
        Self(combine_hash(value as u64, (value >> 64) as u64))
    }

    pub fn with(self, key: impl AsRef<str>) -> Self {
        Self(combine_hash(self.0, hash_str(key.as_ref())))
    }

    pub fn with_u64(self, key: u64) -> Self {
        Self(combine_hash(self.0, key))
    }

    pub fn with_index(self, index: usize) -> Self {
        Self(combine_hash(self.0, index as u64))
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

impl From<&str> for Id {
    fn from(value: &str) -> Self {
        Self::from_str(value)
    }
}

impl From<String> for Id {
    fn from(value: String) -> Self {
        Self::from_str(&value)
    }
}

impl From<&String> for Id {
    fn from(value: &String) -> Self {
        Self::from_str(value)
    }
}

impl From<u64> for Id {
    fn from(value: u64) -> Self {
        Self::from_u64(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragNumber {
    F32,
    I32,
    U32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WidgetKind {
    Button,
    Checkbox,
    Slider {
        axis: Axis,
        min: f32,
        max: f32,
    },
    DragValue {
        speed: f32,
        min: f32,
        max: f32,
        number: DragNumber,
    },
    TextEdit {
        max_chars: usize,
    },
    Selectable,
    ComboHeader,
    ComboItem {
        owner: Id,
        index: usize,
    },
    Scrollbar {
        area: Id,
        axis: Axis,
        track: f32,
        max_scroll: f32,
    },
    CollapsingHeader,
    DragHandle {
        payload: u64,
    },
    ModalBlocker,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitRegion {
    pub id: Id,
    pub rect: Rect,
    pub clip: Option<Rect>,
    pub order: i32,
    pub enabled: bool,
    pub interactive: bool,
    pub kind: WidgetKind,
}

impl HitRegion {
    pub fn contains(&self, point: Point) -> bool {
        if !self.enabled || !self.rect.contains(point) {
            return false;
        }
        match self.clip {
            Some(clip) => clip.contains(point),
            None => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollRegion {
    pub id: Id,
    pub rect: Rect,
    pub clip: Option<Rect>,
    pub order: i32,
}

impl ScrollRegion {
    pub fn contains(&self, point: Point) -> bool {
        if !self.rect.contains(point) {
            return false;
        }
        match self.clip {
            Some(clip) => clip.contains(point),
            None => true,
        }
    }
}

#[derive(Clone, Debug)]
struct TextSnapshot {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct TextEditState {
    pub text: String,
    /// Byte index on a UTF-8 dark boundary.
    pub cursor: usize,
    pub selection_anchor: Option<usize>,
    pub preedit: String,
    pub scroll_x: f32,
    undo: Vec<TextSnapshot>,
    redo: Vec<TextSnapshot>,
    snapshot: Rc<str>,
    pub(crate) initialized: bool,
    pub changed_this_frame: bool,
}

impl Default for TextEditState {
    fn default() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            selection_anchor: None,
            preedit: String::new(),
            scroll_x: 0.0,
            undo: Vec::new(),
            redo: Vec::new(),
            snapshot: Rc::from(""),
            initialized: false,
            changed_this_frame: false,
        }
    }
}

impl TextEditState {
    pub fn new(text: &str) -> Self {
        let mut state = Self::default();
        state.set_text(text);
        state
    }

    pub fn set_text(&mut self, text: &str) {
        let truncated = truncate_chars(text, usize::MAX);
        if self.text != truncated {
            self.text = truncated;
            self.snapshot = Rc::from(self.text.as_str());
        }
        self.initialized = true;
        self.clamp_cursor();
    }

    pub fn sync_external(&mut self, text: &str) {
        let truncated = truncate_chars(text, usize::MAX);
        if !self.initialized || self.text != truncated {
            self.text = truncated;
            self.snapshot = Rc::from(self.text.as_str());
            self.cursor = self.cursor.min(self.text.len());
            self.selection_anchor = None;
            self.preedit.clear();
            self.initialized = true;
            self.clamp_cursor();
        }
    }

    pub fn snapshot_text(&self) -> Rc<str> {
        Rc::clone(&self.snapshot)
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.selection_anchor?;
        if anchor == self.cursor {
            return None;
        }
        let (start, end) = if anchor <= self.cursor {
            (anchor, self.cursor)
        } else {
            (self.cursor, anchor)
        };
        Some((start.min(self.text.len()), end.min(self.text.len())))
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.selection()?;
        self.text.get(start..end)
    }

    pub fn has_selection(&self) -> bool {
        self.selection().is_some()
    }

    pub fn clamp_cursor(&mut self) {
        self.cursor = clamp_boundary(&self.text, self.cursor);
        if let Some(anchor) = self.selection_anchor {
            self.selection_anchor = Some(clamp_boundary(&self.text, anchor));
        }
    }

    fn capture(&self) -> TextSnapshot {
        TextSnapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.selection_anchor,
        }
    }

    fn push_undo(&mut self) {
        self.undo.push(self.capture());
        if self.undo.len() > 64 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn restore(&mut self, snapshot: TextSnapshot) {
        self.text = snapshot.text;
        self.cursor = clamp_boundary(&self.text, snapshot.cursor);
        self.selection_anchor = snapshot
            .anchor
            .map(|anchor| clamp_boundary(&self.text, anchor));
        self.preedit.clear();
        self.snapshot = Rc::from(self.text.as_str());
        self.changed_this_frame = true;
    }

    pub fn insert(&mut self, text: &str, max_chars: usize) {
        if text.is_empty() {
            return;
        }
        let total_chars = self.text.chars().count();
        let selected_chars = self
            .selection()
            .and_then(|(start, end)| self.text.get(start..end))
            .map(|text| text.chars().count())
            .unwrap_or(0);
        let available = max_chars.saturating_sub(total_chars - selected_chars);
        if available == 0 {
            return;
        }
        let insert = truncate_chars(text, available);
        if insert.is_empty() {
            return;
        }
        self.push_undo();
        self.delete_selection_internal();
        let cursor = clamp_boundary(&self.text, self.cursor);
        self.text.insert_str(cursor, &insert);
        self.cursor = cursor + insert.len();
        self.selection_anchor = None;
        self.snapshot = Rc::from(self.text.as_str());
        self.changed_this_frame = true;
    }

    pub fn insert_raw(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.push_undo();
        self.delete_selection_internal();
        let cursor = clamp_boundary(&self.text, self.cursor);
        self.text.insert_str(cursor, text);
        self.cursor = cursor + text.len();
        self.selection_anchor = None;
        self.preedit.clear();
        self.snapshot = Rc::from(self.text.as_str());
        self.changed_this_frame = true;
    }

    fn delete_selection_internal(&mut self) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        if start < end {
            self.text.replace_range(start..end, "");
            self.cursor = start;
            self.selection_anchor = None;
            self.snapshot = Rc::from(self.text.as_str());
            self.changed_this_frame = true;
            return true;
        }
        false
    }

    pub fn delete_selection(&mut self) {
        if self.has_selection() {
            self.push_undo();
            self.delete_selection_internal();
        }
    }

    pub fn backspace(&mut self) {
        if self.has_selection() {
            self.push_undo();
            self.delete_selection_internal();
            return;
        }
        let cursor = clamp_boundary(&self.text, self.cursor);
        let Some(previous) = prev_boundary(&self.text, cursor) else {
            return;
        };
        self.push_undo();
        self.text.replace_range(previous..cursor, "");
        self.cursor = previous;
        self.snapshot = Rc::from(self.text.as_str());
        self.changed_this_frame = true;
    }

    pub fn delete(&mut self) {
        if self.has_selection() {
            self.push_undo();
            self.delete_selection_internal();
            return;
        }
        let cursor = clamp_boundary(&self.text, self.cursor);
        let Some(next) = next_boundary(&self.text, cursor) else {
            return;
        };
        self.push_undo();
        self.text.replace_range(cursor..next, "");
        self.snapshot = Rc::from(self.text.as_str());
        self.changed_this_frame = true;
    }

    pub fn move_cursor(&mut self, direction: i32, shift: bool, to_line_edge: bool) {
        let cursor = clamp_boundary(&self.text, self.cursor);
        let target = if to_line_edge {
            if direction < 0 { 0 } else { self.text.len() }
        } else if direction < 0 {
            prev_boundary(&self.text, cursor).unwrap_or(0)
        } else {
            next_boundary(&self.text, cursor).unwrap_or(self.text.len())
        };
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(cursor);
            }
            self.cursor = target;
        } else {
            self.selection_anchor = None;
            self.cursor = target;
        }
        self.preedit.clear();
    }

    pub fn select_all(&mut self) {
        self.selection_anchor = Some(0);
        self.cursor = self.text.len();
    }

    pub fn select_range(&mut self, anchor: usize, cursor: usize) {
        self.selection_anchor = Some(clamp_boundary(&self.text, anchor));
        self.cursor = clamp_boundary(&self.text, cursor);
    }

    pub fn undo(&mut self) -> bool {
        let Some(snapshot) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.capture());
        self.restore(snapshot);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.capture());
        self.restore(snapshot);
        true
    }

    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed_this_frame)
    }
}

pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == usize::MAX {
        return text.to_string();
    }
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => text[..index].to_string(),
        None => text.to_string(),
    }
}

pub fn clamp_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

pub fn prev_boundary(text: &str, index: usize) -> Option<usize> {
    let index = clamp_boundary(text, index);
    text[..index].char_indices().next_back().map(|(i, _)| i)
}

pub fn next_boundary(text: &str, index: usize) -> Option<usize> {
    let index = clamp_boundary(text, index);
    text[index..]
        .chars()
        .next()
        .map(|ch| index + ch.len_utf8())
}

#[derive(Clone, Debug, Default)]
pub struct WidgetMemory {
    pub value_f32: f32,
    pub value_i32: i32,
    pub value_u32: u32,
    pub checked: bool,
    pub collapsed: bool,
    pub open: bool,
    pub text: TextEditState,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub scroll_content: Size,
    pub scroll_viewport: Size,
    pub drag_accum: f32,
    pub context_menu_open: bool,
    pub context_menu_pos: Point,
    pub tooltip_last_used: u64,
}

#[derive(Clone, Debug)]
pub struct Memory {
    pub(crate) widgets: HashMap<Id, WidgetMemory>,
    pub focus: Option<Id>,
    pub(crate) active: Option<Id>,
    pub(crate) active_button: Option<MouseButton>,
    pub hovered: Option<Id>,
    pub(crate) hovered_started: f64,
    pub(crate) hit_last: Vec<HitRegion>,
    pub(crate) hit_next: Vec<HitRegion>,
    pub(crate) scroll_last: Vec<ScrollRegion>,
    pub(crate) scroll_next: Vec<ScrollRegion>,
    pub(crate) seen_next: HashSet<Id>,
    pub(crate) scroll_consumed: f32,
    pub(crate) last_pointer: Point,
    pub(crate) drag_payload: Option<u64>,
}

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

impl Memory {
    pub fn new() -> Self {
        Self {
            widgets: HashMap::new(),
            focus: None,
            active: None,
            active_button: None,
            hovered: None,
            hovered_started: 0.0,
            hit_last: Vec::new(),
            hit_next: Vec::new(),
            scroll_last: Vec::new(),
            scroll_next: Vec::new(),
            seen_next: HashSet::new(),
            scroll_consumed: 0.0,
            last_pointer: Point::ZERO,
            drag_payload: None,
        }
    }

    /// Clears transient interaction state (focus, drag, widget values, cached layouts) on
    /// Play/Stop and scene changes. Textures/font atlas live outside memory.
    pub fn reset(&mut self) {
        self.widgets.clear();
        self.focus = None;
        self.active = None;
        self.active_button = None;
        self.hovered = None;
        self.hovered_started = 0.0;
        self.hit_last.clear();
        self.hit_next.clear();
        self.scroll_last.clear();
        self.scroll_next.clear();
        self.seen_next.clear();
        self.scroll_consumed = 0.0;
        self.last_pointer = Point::ZERO;
        self.drag_payload = None;
    }

    pub fn widget(&self, id: Id) -> Option<&WidgetMemory> {
        self.widgets.get(&id)
    }

    pub fn widget_mut(&mut self, id: Id) -> &mut WidgetMemory {
        self.widgets.entry(id).or_default()
    }

    pub fn scroll_offset(&self, id: Id) -> (f32, f32) {
        self.widgets
            .get(&id)
            .map(|widget| (widget.scroll_x, widget.scroll_y))
            .unwrap_or((0.0, 0.0))
    }

    pub fn hit_last(&self) -> &[HitRegion] {
        &self.hit_last
    }

    pub fn focus_id(&self) -> Option<Id> {
        self.focus
    }

    pub(crate) fn begin_build(&mut self) {
        self.hit_next.clear();
        self.scroll_next.clear();
        self.seen_next.clear();
    }

    pub(crate) fn finish_build(&mut self) {
        std::mem::swap(&mut self.hit_last, &mut self.hit_next);
        std::mem::swap(&mut self.scroll_last, &mut self.scroll_next);
        self.hit_next.clear();
        self.scroll_next.clear();
    }

    pub(crate) fn register_hit(&mut self, region: HitRegion) -> bool {
        let fresh = self.seen_next.insert(region.id);
        if region.interactive && region.enabled {
            self.hit_next.push(region);
        }
        fresh
    }

    pub(crate) fn register_scroll(&mut self, region: ScrollRegion) {
        self.scroll_next.push(region);
    }

    pub fn hit_test(&self, point: Point) -> Option<HitRegion> {
        let mut best: Option<HitRegion> = None;
        for region in self.hit_last.iter().rev() {
            if !region.interactive || !region.contains(point) {
                continue;
            }
            match best {
                Some(current) if region.order <= current.order => {}
                _ => best = Some(*region),
            }
        }
        best
    }

    pub(crate) fn scroll_test(&self, point: Point) -> Option<ScrollRegion> {
        let mut best: Option<ScrollRegion> = None;
        for region in self.scroll_last.iter().rev() {
            if !region.contains(point) {
                continue;
            }
            match best {
                Some(current) if region.order <= current.order => {}
                _ => best = Some(*region),
            }
        }
        best
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub id: Id,
    pub clicked: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub released: bool,
    pub dragged: bool,
    pub changed: bool,
    pub focused: bool,
    pub secondary_clicked: bool,
}

impl Response {
    pub fn any_clicked(self) -> bool {
        self.clicked || self.secondary_clicked
    }
}

#[derive(Clone, Debug)]
pub struct InteractionRecord {
    pub id: Id,
    pub clicked: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub released: bool,
    pub dragged: bool,
    pub changed: bool,
    pub focused: bool,
    pub secondary_clicked: bool,
    pub value_f32: f32,
    pub value_i32: i32,
    pub value_u32: u32,
    pub checked: bool,
    pub text: Option<Rc<str>>,
}

impl InteractionRecord {
    pub fn response(&self) -> Response {
        Response {
            id: self.id,
            clicked: self.clicked,
            hovered: self.hovered,
            pressed: self.pressed,
            released: self.released,
            dragged: self.dragged,
            changed: self.changed,
            focused: self.focused,
            secondary_clicked: self.secondary_clicked,
        }
    }

    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
}

/// Immutable per-frame result of the interaction pass. Records are sorted by id; lookup is a
/// binary search so iteration order never affects rendering.
#[derive(Clone, Debug, Default)]
pub struct InteractionSnapshot {
    pub records: Vec<InteractionRecord>,
    pub pointer: Point,
    pub pointer_over_ui: bool,
    pub pointer_down: bool,
    pub scroll_consumed: f32,
    pub duplicate_ids: u32,
    pub had_focus_change: bool,
    pub notes: Vec<String>,
}

impl InteractionSnapshot {
    pub fn clear(&mut self) {
        self.records.clear();
        self.pointer = Point::ZERO;
        self.pointer_over_ui = false;
        self.pointer_down = false;
        self.scroll_consumed = 0.0;
        self.duplicate_ids = 0;
        self.had_focus_change = false;
        self.notes.clear();
    }

    pub fn get(&self, id: Id) -> Option<&InteractionRecord> {
        self.records
            .binary_search_by_key(&id, |record| record.id)
            .ok()
            .and_then(|index| self.records.get(index))
    }

    pub fn response(&self, id: Id) -> Response {
        self.get(id)
            .map(InteractionRecord::response)
            .unwrap_or_else(|| Response {
                id,
                ..Response::default()
            })
    }

    pub fn clicked(&self, id: Id) -> bool {
        self.get(id).is_some_and(|record| record.clicked)
    }

    pub fn hovered(&self, id: Id) -> bool {
        self.get(id).is_some_and(|record| record.hovered)
    }

    pub fn focused(&self, id: Id) -> bool {
        self.get(id).is_some_and(|record| record.focused)
    }

    pub fn value_f32(&self, id: Id) -> Option<f32> {
        self.get(id).map(|record| record.value_f32)
    }

    pub fn value_i32(&self, id: Id) -> Option<i32> {
        self.get(id).map(|record| record.value_i32)
    }

    pub fn value_u32(&self, id: Id) -> Option<u32> {
        self.get(id).map(|record| record.value_u32)
    }

    pub fn checked(&self, id: Id) -> Option<bool> {
        self.get(id).map(|record| record.checked)
    }

    pub fn text(&self, id: Id) -> Option<&str> {
        self.get(id).and_then(InteractionRecord::text)
    }

    pub fn sorted_ids(&self) -> impl Iterator<Item = Id> + '_ {
        self.records.iter().map(|record| record.id)
    }
}

