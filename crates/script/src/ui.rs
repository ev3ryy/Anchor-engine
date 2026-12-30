//! Stage-4 snapshot types for the future Lua `ui` table. The script crate never depends on
//! `ui`/`render`; `game`/`app` fill these plain values from the UI interaction snapshot.

use std::rc::Rc;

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
