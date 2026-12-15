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

    /// How far the accumulator has moved toward the next tick, in `0..1`.
    ///
    /// A frame that draws more often than the world ticks places bodies between the two most
    /// recent tick poses with this weight; without it the picture advances in whole-tick jumps.
    /// The blend is continuous: when a tick is consumed, the newer pose becomes the older one and
    /// the weight drops from one to zero at the same instant.
    pub(crate) fn fraction(&self) -> f32 {
        (self.accumulator / TICK_INTERVAL).clamp(0.0, 1.0)
    }

    /// [`Self::fraction`] as it will be once this frame's `dt` has been advanced and its ticks
    /// run, so a caller that has to place something before the step agrees with what the
    /// write-back after it will blend. A frame capped by `max_steps` drops its backlog, leaving
    /// weight zero.
    pub(crate) fn fraction_after(&self, dt: f32) -> f32 {
        let dt = if dt.is_finite() && dt > 0.0 {
            dt.min(MAX_FRAME_DT)
        } else {
            0.0
        };
        let total = self.accumulator + dt;
        let whole = (total / TICK_INTERVAL).floor();
        if whole >= self.max_steps as f32 {
            return 0.0;
        }
        (total - whole * TICK_INTERVAL) / TICK_INTERVAL
    }

    pub(crate) fn set_max_steps(&mut self, max_steps: u32) {
        self.max_steps = max_steps.max(1);
    }

    /// Drops leftover time after a frame that hit the step cap.
    pub(crate) fn drop_backlog(&mut self) {
        self.accumulator = 0.0;
    }
}
