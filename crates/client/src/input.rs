//! 64 Hz command generation clock.
//!
//! Rendering runs at an arbitrary rate while commands are generated on the fixed 64 Hz schedule.
//! The clock drops excess catch-up steps instead of bursting them, and can nudge its phase toward
//! the estimated server tick boundary without adding mandatory input delay.
//!
//! The engine knows nothing about bindings, look sensitivity or command layout; projects sample
//! their own input and build their [`sim::InputCommand`] payload for every due step.

pub const TICK_INTERVAL_MS: f64 = 1000.0 / 64.0;
const TICK_MICROS: u64 = 15_625;
/// How early a command targets the server tick boundary: enough for one-way transit, socket
/// polling and scheduling, while the frame lookahead covers frame quantisation on top of it.
const PHASE_LEAD_MS: f64 = 4.0;
const PHASE_GAIN: f64 = 0.1;
const PHASE_NUDGE_LIMIT_US: f64 = 500.0;

/// Fixed 64 Hz command clock driven by virtual milliseconds.
#[derive(Clone, Debug)]
pub struct InputClock {
    next_due_us: u64,
    max_steps: u32,
}

impl InputClock {
    pub fn new(now_ms: u64, max_steps: u32) -> Self {
        Self {
            next_due_us: now_ms.saturating_mul(1000),
            max_steps: max_steps.max(1),
        }
    }

    pub fn reset(&mut self, now_ms: u64) {
        self.next_due_us = now_ms.saturating_mul(1000);
    }

    /// Places the first command deadline ahead of the next server tick boundary, never in the
    /// past, so a fresh session does not start already behind the server clock.
    pub fn align(&mut self, now_ms: u64, estimated_server_tick: f64) {
        let now_us = now_ms.saturating_mul(1000);
        self.next_due_us = now_us;
        if !estimated_server_tick.is_finite() {
            return;
        }
        let ms_to_boundary = (1.0 - estimated_server_tick.rem_euclid(1.0)) * TICK_INTERVAL_MS;
        let lead = (ms_to_boundary - PHASE_LEAD_MS).max(0.0);
        self.next_due_us = now_us.saturating_add((lead * 1000.0) as u64);
    }

    /// Number of command deadlines due by `now_ms`, at most `max_steps`. Excess backlog is dropped
    /// so a slow frame never sends a burst of catch-up commands.
    pub fn take_steps(&mut self, now_ms: u64) -> u32 {
        self.take_steps_until(now_ms, 0)
    }

    /// Generates commands whose deadlines fall before `now_ms + horizon_ms`. A render frame
    /// shorter than a tick can therefore send the next command before its deadline instead of
    /// arriving after the server has already spent an empty tick on it.
    pub fn take_steps_until(&mut self, now_ms: u64, horizon_ms: u64) -> u32 {
        let edge_us = now_ms.saturating_add(horizon_ms).saturating_mul(1000);
        if edge_us < self.next_due_us {
            return 0;
        }
        let due = (edge_us - self.next_due_us) / TICK_MICROS + 1;
        let steps = due.min(u64::from(self.max_steps)) as u32;
        if due > u64::from(self.max_steps) {
            self.next_due_us = edge_us.saturating_add(TICK_MICROS);
        } else {
            self.next_due_us = self
                .next_due_us
                .saturating_add(u64::from(steps) * TICK_MICROS);
        }
        steps
    }

    /// Softly nudges the next command phase toward the next server tick boundary minus the lead.
    /// Called after commands for the current deadline were generated, so the target is the next
    /// deadline one tick later. The nudge is bounded per call.
    pub fn sync_phase(&mut self, now_ms: u64, estimated_server_tick: f64) {
        if !estimated_server_tick.is_finite() {
            return;
        }
        let fraction = estimated_server_tick.rem_euclid(1.0);
        let ms_to_boundary = (1.0 - fraction) * TICK_INTERVAL_MS;
        let ideal_due =
            (now_ms as f64 + ms_to_boundary + TICK_INTERVAL_MS - PHASE_LEAD_MS) * 1000.0;
        // Phase error is periodic: the next deadline may be several whole ticks ahead after a
        // catch-up frame, and only its offset inside the tick matters.
        let tick_us = TICK_MICROS as f64;
        let raw = ideal_due - self.next_due_us as f64;
        let error = (raw + tick_us * 0.5).rem_euclid(tick_us) - tick_us * 0.5;
        let nudge = (error * PHASE_GAIN).clamp(-PHASE_NUDGE_LIMIT_US, PHASE_NUDGE_LIMIT_US) as i64;
        self.next_due_us = self.next_due_us.saturating_add_signed(nudge);
    }

    pub fn next_due_ms(&self) -> f64 {
        self.next_due_us as f64 / 1000.0
    }
}
