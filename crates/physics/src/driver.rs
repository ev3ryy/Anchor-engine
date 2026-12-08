use crate::TICK_INTERVAL;

/// Longest frame delta fed to the accumulator, so a stall cannot queue hundreds of ticks.
const MAX_FRAME_DT: f32 = 0.25;

/// Turns a variable frame delta into whole fixed ticks.
///
/// The accumulator is the only place a variable delta enters the simulation; [`crate::Physics::step`]
/// always advances by exactly [`TICK_INTERVAL`]. Excess time beyond `max_steps` is dropped rather
/// than queued, so a slow frame cannot spiral.
pub(crate) struct Driver {
    accumulator: f32,
    max_steps: u32,
}

impl Driver {
    pub(crate) fn new(max_steps: u32) -> Self {
        Self {
            accumulator: 0.0,
            max_steps,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.accumulator = 0.0;
    }

    /// Adds a frame delta, clamped so a long stall cannot queue a burst of ticks.
    pub(crate) fn accumulate(&mut self, dt: f32) {
        if dt.is_finite() && dt > 0.0 {
            self.accumulator += dt.min(MAX_FRAME_DT);
        }
    }

    /// True when at least one tick is owed.
    pub(crate) fn pending(&self) -> bool {
        self.accumulator >= TICK_INTERVAL
    }

    /// Consumes one tick's worth of time. Returns false when no tick is owed.
    pub(crate) fn consume(&mut self) -> bool {
        if !self.pending() {
            return false;
        }
        self.accumulator -= TICK_INTERVAL;
        true
    }

    pub(crate) fn max_steps(&self) -> u32 {
        self.max_steps
    }

    pub(crate) fn set_max_steps(&mut self, max_steps: u32) {
        self.max_steps = max_steps.max(1);
    }

    /// Drops leftover time after a frame that hit the step cap.
    pub(crate) fn drop_backlog(&mut self) {
        self.accumulator = 0.0;
    }
}
