/// Simulation tick counter. The only representation of time inside simulation code.
///
/// Nothing in the physics crate reads a clock: a tick advances exactly one
/// [`TICK_INTERVAL`](crate::TICK_INTERVAL), and the driver converts a frame delta into a whole
/// number of ticks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tick(pub u64);

impl Tick {
    pub const ZERO: Self = Self(0);

    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

impl std::fmt::Display for Tick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "tick {}", self.0)
    }
}
