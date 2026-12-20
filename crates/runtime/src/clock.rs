/// Fixed simulation rate shared with physics.
pub const TICK_HZ: u32 = 64;
pub const TICK_INTERVAL_NS: u64 = 1_000_000_000 / TICK_HZ as u64;
/// Longest frame delta fed to the accumulator, matching the old launch clamp.
pub const MAX_FRAME_DT_NS: u64 = 100_000_000;

/// Integer-nanosecond accumulator that turns a variable frame delta into whole 64 Hz ticks.
///
/// The accumulator is the single source of tick count and interpolation alpha for a runtime.
/// Excess backlog beyond `max_steps` is dropped so a slow frame cannot spiral.
pub struct TickClock {
    accumulator_ns: u64,
    max_steps: u32,
}

impl TickClock {
    pub fn new(max_steps: u32) -> Self {
        Self {
            accumulator_ns: 0,
            max_steps: max_steps.max(1),
        }
    }

    pub fn reset(&mut self) {
        self.accumulator_ns = 0;
    }

    pub fn max_steps(&self) -> u32 {
        self.max_steps
    }

    pub fn set_max_steps(&mut self, max_steps: u32) {
        self.max_steps = max_steps.max(1);
    }

    pub fn pending(&self) -> bool {
        self.accumulator_ns >= TICK_INTERVAL_NS
    }

    pub fn accumulate(&mut self, dt_ns: u64) {
        let dt = dt_ns.min(MAX_FRAME_DT_NS);
        self.accumulator_ns = self.accumulator_ns.saturating_add(dt);
    }

    /// Consumes one tick's worth of time. Returns false when no tick is owed.
    pub fn consume(&mut self) -> bool {
        if !self.pending() {
            return false;
        }
        self.accumulator_ns -= TICK_INTERVAL_NS;
        true
    }

    pub fn drop_backlog(&mut self) {
        self.accumulator_ns = 0;
    }

    /// How far the accumulator has moved toward the next tick, in `0..1`.
    pub fn fraction(&self) -> f32 {
        (self.accumulator_ns as f64 / TICK_INTERVAL_NS as f64).clamp(0.0, 1.0) as f32
    }

    /// [`Self::fraction`] as it will be once `dt_ns` is accumulated and whole ticks are consumed.
    pub fn fraction_after(&self, dt_ns: u64) -> f32 {
        let total = self
            .accumulator_ns
            .saturating_add(dt_ns.min(MAX_FRAME_DT_NS));
        let whole = total / TICK_INTERVAL_NS;
        if whole >= u64::from(self.max_steps) {
            return 0.0;
        }
        ((total - whole * TICK_INTERVAL_NS) as f64 / TICK_INTERVAL_NS as f64).clamp(0.0, 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulator_emits_whole_ticks_and_fraction() {
        let mut clock = TickClock::new(4);
        clock.accumulate(TICK_INTERVAL_NS - 1);
        assert!(!clock.pending());
        assert!(!clock.consume());
        assert!((clock.fraction() - 0.999_999_936).abs() < 1e-5);

        clock.accumulate(2);
        assert!(clock.consume());
        assert!(!clock.pending());
        assert_eq!(clock.accumulator_ns, 1);
    }

    #[test]
    fn fraction_after_matches_the_next_frame_phase() {
        let mut clock = TickClock::new(4);
        clock.accumulate(TICK_INTERVAL_NS / 2);
        assert!((clock.fraction_after(TICK_INTERVAL_NS / 2) - 0.0).abs() < 1e-6);
        assert!((clock.fraction_after(TICK_INTERVAL_NS / 4) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn capped_frames_drop_the_backlog_to_zero_alpha() {
        let mut clock = TickClock::new(2);
        clock.accumulate(MAX_FRAME_DT_NS);
        assert_eq!(clock.fraction_after(MAX_FRAME_DT_NS), 0.0);
        let mut consumed = 0;
        while consumed < clock.max_steps() && clock.consume() {
            consumed += 1;
        }
        assert_eq!(consumed, 2);
        clock.drop_backlog();
        assert!(!clock.pending());
        assert_eq!(clock.fraction(), 0.0);
    }
}
