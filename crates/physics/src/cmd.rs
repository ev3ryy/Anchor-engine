use crate::Tick;

/// Buttons held during one tick, packed so the command stays `Copy` and cheap to hash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Buttons(u32);

impl Buttons {
    pub const NONE: Self = Self(0);
    pub const JUMP: Self = Self(1 << 0);
    pub const SPRINT: Self = Self(1 << 1);

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }
}

/// One tick of player input.
///
/// The client and the server run the same command through
/// [`process_user_cmd`](crate::process_user_cmd), so every field must be deterministic: fixed
/// width numbers and bit flags only, no pointers, no clock.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UserCmd {
    pub tick: Tick,
    /// `[yaw, pitch]` in radians, accumulated by the client.
    pub view: [f32; 2],
    /// Movement in the view's local frame: `x` right, `y` forward, each in `-1..=1`.
    pub move_axis: [f32; 2],
    pub buttons: Buttons,
}

impl UserCmd {
    pub const EMPTY: Self = Self {
        tick: Tick::ZERO,
        view: [0.0, 0.0],
        move_axis: [0.0, 0.0],
        buttons: Buttons::NONE,
    };

    /// The same input retargeted at `tick`, so one frame's sample drives every tick it covers.
    pub const fn at(self, tick: Tick) -> Self {
        Self { tick, ..self }
    }
}
