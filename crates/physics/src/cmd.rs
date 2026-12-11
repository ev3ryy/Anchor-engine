use scene::{Entity, Vec3};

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

/// A change to a body that applies at the start of the next [`Physics::step`](crate::Physics::step),
/// before the solver runs.
///
/// A frame can cover several ticks; a command applies once, in the first of them, because
/// re-applying an impulse every tick would multiply it. Only dynamic bodies take one: a static or
/// kinematic body, or an entity with no body, is skipped without an error.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BodyCommand {
    /// Impulse in N·s at the centre of mass. The velocity changes by `impulse / mass` and the body
    /// wakes.
    Impulse { entity: Entity, impulse: Vec3 },
    /// Impulse in N·s at a world-space point, which also spins the body.
    ImpulseAt {
        entity: Entity,
        impulse: Vec3,
        point: Vec3,
    },
    /// Sets the linear velocity in m/s, replacing whatever the body had.
    SetLinearVelocity { entity: Entity, velocity: Vec3 },
}
