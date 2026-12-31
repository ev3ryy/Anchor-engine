/// One frame's local input, sampled by `game` before scripts run.
///
/// Bit `i` of a mask is `KEY_NAMES[i]` / `MOUSE_NAMES[i]`, which mirror `input::Key`'s and
/// `input::MouseButton`'s declaration order so the packing stays a shift and the unpacking a
/// lookup. Every name has a key: `input` tests that its enums fit these mask widths. Read-only:
/// input is state, not a `Command`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InputState {
    pub down: u64,
    pub pressed: u64,
    pub released: u64,
    pub mouse_down: u8,
    pub mouse_pressed: u8,
    pub mouse_released: u8,
    /// Pixels the pointer moved since the previous frame.
    pub mouse_delta: [f32; 2],
    /// Wheel notches accumulated this frame.
    pub scroll: [f32; 2],
    /// Pointer position in window physical pixels. Zero while the pointer is captured.
    pub cursor: [f32; 2],
    /// Whether the pointer is over the window. False while the pointer is captured.
    pub cursor_inside: bool,
}

/// Key names in `input::Key::ALL` order.
pub const KEY_NAMES: [&str; 56] = [
    "a",
    "b",
    "c",
    "d",
    "e",
    "f",
    "g",
    "h",
    "i",
    "j",
    "k",
    "l",
    "m",
    "n",
    "o",
    "p",
    "q",
    "r",
    "s",
    "t",
    "u",
    "v",
    "w",
    "x",
    "y",
    "z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "arrow_left",
    "arrow_right",
    "arrow_up",
    "arrow_down",
    "shift_left",
    "shift_right",
    "control_left",
    "control_right",
    "alt_left",
    "alt_right",
    "super_left",
    "super_right",
    "escape",
    "space",
    "backspace",
    "delete",
    "home",
    "end",
    "enter",
    "tab",
];

/// Mouse button names in `input::MouseButton::ALL` order.
pub const MOUSE_NAMES: [&str; 5] = ["left", "right", "middle", "back", "forward"];

impl InputState {
    pub fn key_down(&self, name: &str) -> Option<bool> {
        bit(self.down, key_index(name)?)
    }

    pub fn key_pressed(&self, name: &str) -> Option<bool> {
        bit(self.pressed, key_index(name)?)
    }

    pub fn key_released(&self, name: &str) -> Option<bool> {
        bit(self.released, key_index(name)?)
    }

    pub fn mouse_down(&self, name: &str) -> Option<bool> {
        bit(self.mouse_down, mouse_index(name)?)
    }

    pub fn mouse_pressed(&self, name: &str) -> Option<bool> {
        bit(self.mouse_pressed, mouse_index(name)?)
    }

    pub fn mouse_released(&self, name: &str) -> Option<bool> {
        bit(self.mouse_released, mouse_index(name)?)
    }
}

/// Index of `name` in [`KEY_NAMES`], or `None` for an unknown key.
pub fn key_index(name: &str) -> Option<usize> {
    KEY_NAMES.iter().position(|candidate| *candidate == name)
}

/// Index of `name` in [`MOUSE_NAMES`], or `None` for an unknown button.
pub fn mouse_index(name: &str) -> Option<usize> {
    MOUSE_NAMES.iter().position(|candidate| *candidate == name)
}

trait Mask: Copy {
    const BITS: usize;

    fn test(self, index: usize) -> bool;
}

impl Mask for u64 {
    const BITS: usize = 64;

    fn test(self, index: usize) -> bool {
        self & (1_u64 << index) != 0
    }
}

impl Mask for u8 {
    const BITS: usize = 8;

    fn test(self, index: usize) -> bool {
        self & (1_u8 << index) != 0
    }
}

fn bit<M: Mask>(mask: M, index: usize) -> Option<bool> {
    (index < M::BITS).then(|| mask.test(index))
}
