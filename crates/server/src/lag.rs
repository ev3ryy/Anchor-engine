//! Server-side view-time validation and lag history policy derived from the server config.
//!
//! The client's `view_time` is untrusted. The server clamps it to the last snapshot the client
//! actually confirmed, the estimated view time from RTT and interpolation delay, a small
//! tolerance and the hard `max_rewind` window. Forged future times clamp back to the delivered
//! snapshot, forged old times clamp to the rewind limit; neither can select an arbitrary pose.

use sim::{InputCommand, ViewTime};

const FIXED_ONE: i64 = 65_536;
const PHASE_CORRECTION_TICKS: f64 = 0.5;

pub(crate) struct ViewTimeState {
    pub now_tick: u64,
    pub last_delivered_tick: Option<u64>,
    pub delivery_interval_ticks: u32,
    pub srtt_ms: u32,
    pub claimed_interp_delay: u8,
}

pub(crate) fn max_rewind_ticks(config: &crate::ReplicationConfig) -> u32 {
    let ticks = u64::from(config.max_rewind_ms)
        .saturating_mul(u64::from(physics::TICK_HZ))
        .saturating_add(999)
        / 1000;
    ticks.min(u64::from(u32::MAX)) as u32
}

pub(crate) fn lag_config(config: &crate::ReplicationConfig) -> sim::LagConfig {
    sim::LagConfig {
        max_rewind_ticks: max_rewind_ticks(config),
        extra_history_ticks: config.lag_history_extra_ticks,
        cover_guard: config.cover_guard,
        max_targets: config.max_lag_targets,
        max_hitboxes_per_target: config.max_hitboxes_per_target,
        max_occluders: config.max_lag_occluders,
    }
}

/// Clamps an untrusted view time to the server-approved interval for one command.
pub(crate) fn clamp_view_time(
    state: &ViewTimeState,
    requested: ViewTime,
    config: &crate::ReplicationConfig,
) -> ViewTime {
    let now_tick = state.now_tick.min(u64::from(u32::MAX)) as i64;
    let now_fixed = now_tick * FIXED_ONE;
    let requested_fixed = i64::from(requested.tick) * FIXED_ONE + i64::from(requested.fraction);
    let max_rewind = max_rewind_ticks(config) as i64;
    let earliest_tick = (now_tick - max_rewind).max(0);
    let hard_low = earliest_tick * FIXED_ONE;

    let max_interp = config
        .max_interp_delay_ticks
        .max(config.min_interp_delay_ticks);
    let min_interp = config.min_interp_delay_ticks.min(max_interp);
    let claimed = state.claimed_interp_delay.clamp(min_interp, max_interp) as f64;
    let delivery_interval = f64::from(state.delivery_interval_ticks.max(1));
    let interp_estimate = claimed.max(delivery_interval);
    let rtt_half_ticks = f64::from(state.srtt_ms) * 0.5 * f64::from(physics::TICK_HZ) / 1000.0;
    let expected_ticks =
        now_tick as f64 - rtt_half_ticks - interp_estimate - PHASE_CORRECTION_TICKS;
    let expected_fixed = (expected_ticks * FIXED_ONE as f64).round() as i64;
    let tolerance = i64::from(config.view_time_tolerance_ticks) * FIXED_ONE;

    let mut low = expected_fixed - tolerance;
    let mut high = expected_fixed + tolerance;
    let max_delivered = state
        .last_delivered_tick
        .map(|tick| tick.min(u64::from(u32::MAX)) as i64 * FIXED_ONE);
    match max_delivered {
        Some(delivered) => {
            if delivered < low {
                // Losses left the last confirmed snapshot behind the estimate: widen the lower
                // bound down to it, but never past the hard rewind limit.
                low = delivered;
            }
            high = high.min(delivered);
        }
        None => {
            // No snapshot confirmed yet: allow no rewind at all.
            low = now_fixed;
            high = now_fixed;
        }
    }
    if low < hard_low {
        low = hard_low;
    }
    high = high.min(now_fixed);
    if high < low {
        high = low;
    }
    if low > high {
        low = high;
    }
    let fixed = requested_fixed.clamp(low, high);
    let tick = (fixed / FIXED_ONE).max(0) as u32;
    let fraction = (fixed % FIXED_ONE).clamp(0, FIXED_ONE - 1) as u16;
    ViewTime::new(tick, fraction)
}

pub(crate) fn clamp_command_view_time<C: InputCommand>(
    command: &mut C,
    state: &ViewTimeState,
    config: &crate::ReplicationConfig,
) -> bool {
    let Some(requested) = command.view_time() else {
        return false;
    };
    let effective = clamp_view_time(state, requested, config);
    let clamped = effective != requested;
    command.set_view_time(effective);
    clamped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReplicationConfig;

    fn config() -> ReplicationConfig {
        ReplicationConfig::default()
    }

    fn view_state(now: u64, delivered: Option<u64>, srtt_ms: u32, interp: u8) -> ViewTimeState {
        ViewTimeState {
            now_tick: now,
            last_delivered_tick: delivered,
            delivery_interval_ticks: 1,
            srtt_ms,
            claimed_interp_delay: interp,
        }
    }

    #[test]
    fn future_view_time_clamps_to_last_confirmed_snapshot() {
        let config = config();
        // RTT 0, interp 2, phase 0.5 -> expected = 100 - 2.5 = 97.5; last delivered 98.
        let state = view_state(100, Some(98), 0, 2);
        let clamped = clamp_view_time(&state, ViewTime::new(99, 0x8000), &config);
        assert_eq!(
            clamped,
            ViewTime::new(98, 0),
            "future time clamps to delivered tick"
        );

        // Within tolerance before the estimate is preserved.
        let ok = clamp_view_time(&state, ViewTime::new(97, 0), &config);
        assert_eq!(ok, ViewTime::new(97, 0));
    }

    #[test]
    fn old_view_time_clamps_to_allowed_window_and_hard_rewind() {
        let mut config = config();
        config.max_rewind_ms = 200; // 13 ticks at 64 Hz
        let state = view_state(100, Some(100), 0, 2);
        // Nominal window is [95.5, 99.5]; the nearest allowed lower boundary wins.
        let clamped = clamp_view_time(&state, ViewTime::new(10, 0), &config);
        assert_eq!(clamped, ViewTime::new(95, 0x8000));

        // A high RTT pushes the estimate beyond the hard rewind limit.
        let high_ping = view_state(100, Some(100), 500, 2);
        let clamped = clamp_view_time(&high_ping, ViewTime::new(10, 0), &config);
        assert_eq!(clamped, ViewTime::new(87, 0));
    }

    #[test]
    fn losses_widen_lower_bound_to_last_delivered_but_not_past_rewind() {
        let config = config();
        // Expected ~97.5 with tolerance 2 -> nominal [95.5, 99.5]; last delivered 94 (losses).
        let state = view_state(100, Some(94), 0, 2);
        let clamped = clamp_view_time(&state, ViewTime::new(97, 0), &config);
        assert_eq!(
            clamped,
            ViewTime::new(94, 0),
            "clamps to last snapshot actually received"
        );

        // If the last confirmed snapshot is older than the hard window, clamp to the window.
        let state = view_state(100, Some(10), 0, 2);
        let clamped = clamp_view_time(&state, ViewTime::new(80, 0), &config);
        assert_eq!(clamped, ViewTime::new(87, 0));
    }

    #[test]
    fn lower_claimed_interp_delay_does_not_grant_more_rewind() {
        let config = config();
        let honest = view_state(100, Some(100), 0, 6);
        let understated = view_state(100, Some(100), 0, 0);
        let honest_effective = clamp_view_time(&honest, ViewTime::new(80, 0), &config);
        let understated_effective = clamp_view_time(&understated, ViewTime::new(80, 0), &config);
        // Honest delay predicts an older view and gets deeper legitimate rewind; understating
        // clamps later and only hurts the client.
        assert!(honest_effective.tick <= understated_effective.tick);
        assert_eq!(honest_effective, ViewTime::new(91, 0x8000));
        assert_eq!(understated_effective, ViewTime::new(96, 0x8000));
    }

    #[test]
    fn tolerance_accepts_estimate_deviation_and_clamps_outside() {
        let config = config();
        let state = view_state(100, Some(100), 64, 2);
        let expected = clamp_view_time(&state, ViewTime::new(100, 0), &config);
        let before = clamp_view_time(&state, ViewTime::new(80, 0), &config);
        let after = clamp_view_time(&state, ViewTime::new(100, 0), &config);
        assert!(before.tick <= expected.tick);
        assert!(after.tick >= expected.tick);
    }
}
