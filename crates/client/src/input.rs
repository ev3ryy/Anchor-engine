//! 64 Hz command generation clock and per-frame input sampling.
//!
//! Rendering runs at an arbitrary rate while commands are generated on the fixed 64 Hz schedule.
//! The clock drops excess catch-up steps instead of bursting them, and can nudge its phase toward
//! the estimated server tick boundary without adding mandatory input delay.

use sim::{
    BUTTON_CROUCH, BUTTON_FIRE, BUTTON_INTERACT, BUTTON_JUMP, BUTTON_SPRINT, BUTTON_USE, UserCmd,
    ViewTime,
};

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

/// Converts frame-level [`input::Input`] into quantized [`UserCmd`]s at the command clock.
#[derive(Clone, Debug)]
pub struct CommandSampler {
    yaw: f32,
    pitch: f32,
    sensitivity: f32,
    forward: i16,
    strafe: i16,
    held: u32,
    pressed_latch: u32,
    interp_delay: u8,
}

impl Default for CommandSampler {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.0,
            sensitivity: 0.0022,
            forward: 0,
            strafe: 0,
            held: 0,
            pressed_latch: 0,
            interp_delay: 2,
        }
    }
}

impl CommandSampler {
    pub fn new(sensitivity: f32) -> Self {
        Self {
            sensitivity: sensitivity.max(0.0),
            ..Self::default()
        }
    }

    pub fn set_interp_delay(&mut self, ticks: u8) {
        self.interp_delay = ticks;
    }

    pub fn interp_delay(&self) -> u8 {
        self.interp_delay
    }

    pub fn look(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }

    pub fn set_look(&mut self, yaw: f32, pitch: f32) {
        if yaw.is_finite() {
            self.yaw = yaw;
        }
        if pitch.is_finite() {
            self.pitch = pitch.clamp(-std::f32::consts::FRAC_PI_2 + 1.0e-4, std::f32::consts::FRAC_PI_2 - 1.0e-4);
        }
    }

    /// Call once per rendered frame with the frame's input snapshot.
    pub fn observe(&mut self, input: &input::Input) {
        if !input.focused() {
            self.forward = 0;
            self.strafe = 0;
            self.held = 0;
            self.pressed_latch = 0;
            return;
        }
        let [dx, dy] = input.mouse_delta();
        self.yaw += dx * self.sensitivity;
        self.pitch = (self.pitch - dy * self.sensitivity)
            .clamp(-std::f32::consts::FRAC_PI_2 + 1.0e-4, std::f32::consts::FRAC_PI_2 - 1.0e-4);

        let mut forward = 0i16;
        let mut strafe = 0i16;
        if input.key(input::Key::W) {
            forward += 1;
        }
        if input.key(input::Key::S) {
            forward -= 1;
        }
        if input.key(input::Key::D) {
            strafe += 1;
        }
        if input.key(input::Key::A) {
            strafe -= 1;
        }
        self.forward = forward;
        self.strafe = strafe;

        let mut held = 0u32;
        let mut pressed = 0u32;
        let mut bind = |button: bool, edge: bool, bit: u32| {
            if button {
                held |= bit;
            }
            if edge {
                pressed |= bit;
            }
        };
        bind(input.key(input::Key::Space), input.key_pressed(input::Key::Space), BUTTON_JUMP);
        bind(
            input.key(input::Key::ShiftLeft) || input.key(input::Key::ShiftRight),
            input.key_pressed(input::Key::ShiftLeft) || input.key_pressed(input::Key::ShiftRight),
            BUTTON_SPRINT,
        );
        bind(
            input.key(input::Key::ControlLeft) || input.key(input::Key::ControlRight),
            input.key_pressed(input::Key::ControlLeft) || input.key_pressed(input::Key::ControlRight),
            BUTTON_CROUCH,
        );
        bind(
            input.mouse_button(input::MouseButton::Left),
            input.mouse_button_pressed(input::MouseButton::Left),
            BUTTON_FIRE,
        );
        bind(
            input.mouse_button(input::MouseButton::Right),
            input.mouse_button_pressed(input::MouseButton::Right),
            BUTTON_USE,
        );
        bind(input.key(input::Key::E), input.key_pressed(input::Key::E), BUTTON_INTERACT);
        if input.key_pressed(input::Key::R) {
            pressed |= sim::BUTTON_RELOAD;
        }
        if input.key_pressed(input::Key::Digit1) {
            pressed |= 1 << 8;
        }
        if input.key_pressed(input::Key::Digit2) {
            pressed |= 1 << 9;
        }
        if input.key_pressed(input::Key::Digit3) {
            pressed |= 1 << 10;
        }
        if input.key_pressed(input::Key::Q) {
            pressed |= 1 << 11;
        }
        let scroll = input.scroll()[1];
        if scroll > 0.5 {
            pressed |= 1 << 12;
        } else if scroll < -0.5 {
            pressed |= 1 << 13;
        }
        self.held = held;
        self.pressed_latch |= pressed;
    }

    pub fn build_command(&mut self, view_time: ViewTime) -> UserCmd {
        let move_x = scale_axis(self.strafe);
        let move_y = scale_axis(self.forward);
        let yaw = ((self.yaw.rem_euclid(std::f32::consts::TAU)
            / std::f32::consts::TAU
            * 65_536.0)
            .round() as u32) as u16;
        let pitch = ((self.pitch / (std::f32::consts::FRAC_PI_2)) * 16_384.0)
            .round()
            .clamp(-16_384.0, 16_384.0) as i16;
        let pressed = self.pressed_latch;
        self.pressed_latch = 0;
        UserCmd {
            seq: 0,
            r#move: [move_x, move_y],
            yaw,
            pitch,
            buttons: self.held,
            pressed,
            view_time,
            interp_delay: self.interp_delay,
        }
    }

    /// Builds a command without consuming the latched press edges (for resend/duplicate paths).
    pub fn peek_command(&self, view_time: ViewTime) -> UserCmd {
        let move_x = scale_axis(self.strafe);
        let move_y = scale_axis(self.forward);
        let yaw = ((self.yaw.rem_euclid(std::f32::consts::TAU)
            / std::f32::consts::TAU
            * 65_536.0)
            .round() as u32) as u16;
        let pitch = ((self.pitch / (std::f32::consts::FRAC_PI_2)) * 16_384.0)
            .round()
            .clamp(-16_384.0, 16_384.0) as i16;
        UserCmd {
            seq: 0,
            r#move: [move_x, move_y],
            yaw,
            pitch,
            buttons: self.held,
            pressed: self.pressed_latch,
            view_time,
            interp_delay: self.interp_delay,
        }
    }
}

fn scale_axis(value: i16) -> i16 {
    i16::from(value) * 32_767
}
