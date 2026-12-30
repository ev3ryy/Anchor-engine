use crate::{Point, Vec2};
pub use ::input::{Key, MouseButton};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub super_key: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        shift: false,
        control: false,
        alt: false,
        super_key: false,
    };

    pub const fn shift() -> Self {
        Self {
            shift: true,
            ..Self::NONE
        }
    }

    pub const fn control() -> Self {
        Self {
            control: true,
            ..Self::NONE
        }
    }

    pub const fn is_empty(self) -> bool {
        !self.shift && !self.control && !self.alt && !self.super_key
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ImeEvent {
    Preedit(String),
    Commit(String),
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Physical window pixels; converted to points with `scale`.
    PointerMoved {
        x: f32,
        y: f32,
        scale: f32,
    },
    PointerMovedPoints(Point),
    PointerEntered,
    PointerLeft,
    PointerButton {
        button: MouseButton,
        pressed: bool,
        repeat: bool,
    },
    Wheel {
        x: f32,
        y: f32,
    },
    Key {
        key: Key,
        pressed: bool,
        repeat: bool,
        modifiers: Modifiers,
    },
    ModifiersChanged(Modifiers),
    Text(String),
    Ime(ImeEvent),
    Paste(String),
    Focused(bool),
    ScaleChanged(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FrameEvent {
    Key {
        key: Key,
        pressed: bool,
        repeat: bool,
        modifiers: Modifiers,
    },
    Text(String),
    Ime(ImeEvent),
}

/// Accumulated UI input for one frame. Pointer motion is coalesced to the latest position;
/// keyboard/text events keep their order because text fields observe them sequentially.
#[derive(Clone, Debug)]
pub struct InputState {
    cursor: Point,
    cursor_px: [f32; 2],
    cursor_inside: bool,
    focused: bool,
    scale: f32,
    buttons_down: u8,
    buttons_pressed: u8,
    buttons_released: u8,
    keys_down: u64,
    keys_pressed: u64,
    keys_released: u64,
    modifiers: Modifiers,
    scroll: Vec2,
    events: Vec<FrameEvent>,
    time: f64,
    pasted: Option<String>,
}

impl Default for InputState {
    fn default() -> Self {
        Self::new()
    }
}

impl InputState {
    pub fn new() -> Self {
        Self {
            cursor: Point::ZERO,
            cursor_px: [0.0, 0.0],
            cursor_inside: true,
            focused: true,
            scale: 1.0,
            buttons_down: 0,
            buttons_pressed: 0,
            buttons_released: 0,
            keys_down: 0,
            keys_pressed: 0,
            keys_released: 0,
            modifiers: Modifiers::NONE,
            scroll: Vec2::ZERO,
            events: Vec::with_capacity(32),
            time: 0.0,
            pasted: None,
        }
    }

    pub fn feed(&mut self, event: Event) {
        match event {
            Event::PointerMoved { x, y, scale } => self.set_cursor_px(x, y, scale),
            Event::PointerMovedPoints(point) => {
                if point.is_finite() {
                    self.cursor = point;
                    self.cursor_px = [point.x * self.scale, point.y * self.scale];
                }
            }
            Event::PointerEntered => self.cursor_inside = true,
            Event::PointerLeft => self.cursor_inside = false,
            Event::PointerButton {
                button,
                pressed,
                repeat,
            } => self.set_button(button, pressed, repeat),
            Event::Wheel { x, y } => {
                if x.is_finite() && y.is_finite() {
                    self.scroll.x += x;
                    self.scroll.y += y;
                }
            }
            Event::Key {
                key,
                pressed,
                repeat,
                modifiers,
            } => {
                self.modifiers = modifiers;
                self.set_key(key, pressed, repeat, modifiers);
            }
            Event::ModifiersChanged(modifiers) => self.modifiers = modifiers,
            Event::Text(text) => {
                if !text.is_empty() {
                    self.events.push(FrameEvent::Text(text));
                }
            }
            Event::Ime(ime) => self.events.push(FrameEvent::Ime(ime)),
            Event::Paste(text) => self.pasted = Some(text),
            Event::Focused(focused) => self.set_focused(focused),
            Event::ScaleChanged(scale) => self.set_scale(scale),
        }
    }

    pub fn set_scale(&mut self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.scale = scale;
            self.cursor = Point::new(
                self.cursor_px[0] / scale,
                self.cursor_px[1] / scale,
            );
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn set_cursor_px(&mut self, x: f32, y: f32, scale: f32) {
        if x.is_finite() && y.is_finite() {
            self.cursor_px = [x, y];
            if scale.is_finite() && scale > 0.0 {
                self.scale = scale;
            }
            self.cursor = Point::new(x / self.scale, y / self.scale);
        }
    }

    pub fn set_cursor_points(&mut self, x: f32, y: f32) {
        if x.is_finite() && y.is_finite() {
            self.cursor = Point::new(x, y);
            self.cursor_px = [x * self.scale, y * self.scale];
        }
    }

    pub fn cursor(&self) -> Point {
        self.cursor
    }

    pub fn cursor_px(&self) -> [f32; 2] {
        self.cursor_px
    }

    pub fn cursor_inside(&self) -> bool {
        self.cursor_inside
    }

    pub fn set_cursor_inside(&mut self, inside: bool) {
        self.cursor_inside = inside;
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn set_focused(&mut self, focused: bool) {
        if self.focused == focused {
            return;
        }
        self.focused = focused;
        if !focused {
            self.buttons_down = 0;
            self.keys_down = 0;
            self.buttons_pressed = 0;
            self.buttons_released = 0;
            self.keys_pressed = 0;
            self.keys_released = 0;
            self.events.clear();
            self.scroll = Vec2::ZERO;
            self.pasted = None;
        }
    }

    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    pub fn set_modifiers(&mut self, modifiers: Modifiers) {
        self.modifiers = modifiers;
    }

    pub fn time(&self) -> f64 {
        self.time
    }

    pub fn set_time(&mut self, seconds: f64) {
        if seconds.is_finite() {
            self.time = seconds;
        }
    }

    pub fn set_button(&mut self, button: MouseButton, pressed: bool, repeat: bool) {
        let bit = 1u8 << button as u8;
        if pressed {
            if self.buttons_down & bit == 0 {
                self.buttons_down |= bit;
                if !repeat {
                    self.buttons_pressed |= bit;
                }
            }
        } else if self.buttons_down & bit != 0 {
            self.buttons_down &= !bit;
            self.buttons_released |= bit;
        }
    }

    pub fn set_key(&mut self, key: Key, pressed: bool, repeat: bool, modifiers: Modifiers) {
        let bit = 1u64 << key as u32;
        if pressed {
            if self.keys_down & bit == 0 {
                self.keys_down |= bit;
                if !repeat {
                    self.keys_pressed |= bit;
                }
            }
        } else if self.keys_down & bit != 0 {
            self.keys_down &= !bit;
            self.keys_released |= bit;
        }
        self.events.push(FrameEvent::Key {
            key,
            pressed,
            repeat,
            modifiers,
        });
    }

    pub fn push_text(&mut self, text: &str) {
        if !text.is_empty() {
            self.events.push(FrameEvent::Text(text.to_string()));
        }
    }

    pub fn push_ime(&mut self, event: ImeEvent) {
        self.events.push(FrameEvent::Ime(event));
    }

    pub fn set_pasted(&mut self, text: String) {
        self.pasted = Some(text);
    }

    pub fn add_scroll(&mut self, x: f32, y: f32) {
        if x.is_finite() && y.is_finite() {
            self.scroll.x += x;
            self.scroll.y += y;
        }
    }

    /// Maps the raw physical cursor into a sub-target (viewport) and logical point scale.
    /// `cursor_px` stays in window pixels; `cursor` becomes `(cursor_px - offset_px) / scale`.
    pub fn apply_view(&mut self, offset_px: [f32; 2], scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.scale = scale;
        }
        let x = self.cursor_px[0];
        let y = self.cursor_px[1];
        if x.is_finite() && y.is_finite() {
            let scale = self.scale.max(f32::MIN_POSITIVE);
            self.cursor = Point::new(
                (x - offset_px[0]) / scale,
                (y - offset_px[1]) / scale,
            );
        }
    }

    /// Drops pointer state for a UI context that must not receive pointer events this frame.
    pub fn suppress_pointer(&mut self) {
        self.cursor_inside = false;
        self.buttons_down = 0;
        self.buttons_pressed = 0;
        self.buttons_released = 0;
        self.scroll = Vec2::ZERO;
    }

    /// Drops keyboard, text and IME events for a UI context whose keyboard is owned elsewhere.
    pub fn suppress_keyboard(&mut self) {
        self.keys_down = 0;
        self.keys_pressed = 0;
        self.keys_released = 0;
        self.events.clear();
        self.pasted = None;
    }

    pub fn scroll(&self) -> Vec2 {
        self.scroll
    }

    pub fn key_down(&self, key: Key) -> bool {
        self.keys_down & (1u64 << key as u32) != 0
    }

    pub fn key_pressed(&self, key: Key) -> bool {
        self.keys_pressed & (1u64 << key as u32) != 0
    }

    pub fn key_released(&self, key: Key) -> bool {
        self.keys_released & (1u64 << key as u32) != 0
    }

    pub fn any_key_down(&self) -> bool {
        self.keys_down != 0
    }

    pub fn button_down(&self, button: MouseButton) -> bool {
        self.buttons_down & (1u8 << button as u8) != 0
    }

    pub fn button_pressed(&self, button: MouseButton) -> bool {
        self.buttons_pressed & (1u8 << button as u8) != 0
    }

    pub fn button_released(&self, button: MouseButton) -> bool {
        self.buttons_released & (1u8 << button as u8) != 0
    }

    pub fn any_button_down(&self) -> bool {
        self.buttons_down != 0
    }

    pub fn paste_text(&self) -> Option<&str> {
        self.pasted.as_deref()
    }

    pub(crate) fn events(&self) -> &[FrameEvent] {
        &self.events
    }

    pub(crate) fn events_is_empty(&self) -> bool {
        self.events.is_empty() && self.pasted.is_none()
    }

    /// Clears one-frame edges and text events after the UI interaction pass ran.
    pub fn end_frame(&mut self) {
        self.buttons_pressed = 0;
        self.buttons_released = 0;
        self.keys_pressed = 0;
        self.keys_released = 0;
        self.scroll = Vec2::ZERO;
        self.events.clear();
        self.pasted = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_motion_is_coalesced_and_converted_to_points() {
        let mut input = InputState::new();
        input.feed(Event::PointerMoved {
            x: 100.0,
            y: 50.0,
            scale: 2.0,
        });
        input.feed(Event::PointerMoved {
            x: 140.0,
            y: 90.0,
            scale: 2.0,
        });
        assert_eq!(input.cursor(), Point::new(70.0, 45.0));
        assert_eq!(input.scale(), 2.0);
        assert_eq!(input.cursor_px(), [140.0, 90.0]);
    }

    #[test]
    fn edges_are_one_frame_while_holds_survive_end_frame() {
        let mut input = InputState::new();
        input.feed(Event::Key {
            key: Key::A,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        input.feed(Event::PointerButton {
            button: MouseButton::Left,
            pressed: true,
            repeat: false,
        });
        assert!(input.key_down(Key::A));
        assert!(input.key_pressed(Key::A));
        assert!(input.button_down(MouseButton::Left));
        assert!(input.button_pressed(MouseButton::Left));
        input.end_frame();
        assert!(input.key_down(Key::A));
        assert!(!input.key_pressed(Key::A));
        assert!(input.button_down(MouseButton::Left));
        assert!(!input.button_pressed(MouseButton::Left));
        input.feed(Event::Key {
            key: Key::A,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert!(!input.key_down(Key::A));
        assert!(input.key_released(Key::A));
    }

    #[test]
    fn focus_loss_drops_held_state_and_pending_text() {
        let mut input = InputState::new();
        input.set_key(Key::W, true, false, Modifiers::NONE);
        input.set_button(MouseButton::Left, true, false);
        input.push_text("hidden");
        input.add_scroll(0.0, 3.0);
        input.set_focused(false);
        assert!(!input.key_down(Key::W));
        assert!(!input.button_down(MouseButton::Left));
        assert!(input.events().is_empty());
        assert_eq!(input.scroll(), Vec2::ZERO);
    }

    #[test]
    fn scroll_and_text_events_are_ordered_and_cleared() {
        let mut input = InputState::new();
        input.push_text("a");
        input.add_scroll(0.5, 1.5);
        input.push_ime(ImeEvent::Preedit("ab".into()));
        assert_eq!(input.scroll(), Vec2::new(0.5, 1.5));
        assert_eq!(input.events().len(), 2);
        input.end_frame();
        assert_eq!(input.scroll(), Vec2::ZERO);
        assert!(input.events().is_empty());
    }

    #[test]
    fn repeated_key_does_not_produce_press_edge() {
        let mut input = InputState::new();
        input.set_key(Key::Space, true, true, Modifiers::NONE);
        assert!(input.key_down(Key::Space));
        assert!(!input.key_pressed(Key::Space));
    }
}
