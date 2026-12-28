use crate::dsp::{flush, sanitize};

pub(crate) const LOOKAHEAD_MS: f32 = 1.5;
pub(crate) const RELEASE_SECONDS: f32 = 0.1;
pub(crate) const CEILING: f32 = 0.98;

/// Stereo-linked look-ahead limiter. The look-ahead delay is reported by
/// [`Limiter::latency_frames`]; it is an audible offset and is not hidden.
pub(crate) struct Limiter {
    delay: Box<[[f32; 2]]>,
    position: usize,
    lookahead: usize,
    attack_rate: f32,
    attack_target: f32,
    attacking: bool,
    gain: f32,
    peak: f32,
    release_coeff: f32,
    release_step: f32,
}

impl Limiter {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1);
        let lookahead = ((rate as f32 * LOOKAHEAD_MS * 0.001).round() as usize).max(1);
        let release_frames = (rate as f32 * RELEASE_SECONDS).max(1.0);
        let delay = vec![[0.0f32; 2]; lookahead].into_boxed_slice();
        Self {
            delay,
            position: 0,
            lookahead,
            attack_rate: 0.0,
            attack_target: 1.0,
            attacking: false,
            gain: 1.0,
            peak: 0.0,
            release_coeff: (-1.0 / release_frames).exp(),
            release_step: 1.0 / release_frames,
        }
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.lookahead
    }

    fn update_gain(&mut self, desired: f32) {
        let desired = sanitize(desired).clamp(0.0, 1.0);
        if desired < self.gain - 1.0e-6 {
            if !self.attacking || desired < self.attack_target - 1.0e-6 {
                self.attack_target = desired;
                self.attack_rate = (self.gain - desired) / self.lookahead as f32;
                self.attacking = true;
            }
        } else if desired > self.gain + 1.0e-6 {
            self.attacking = false;
            self.gain = (self.gain + self.release_step).min(desired);
            return;
        }
        if self.attacking {
            self.gain = (self.gain - self.attack_rate).max(self.attack_target);
            if self.gain <= self.attack_target + 1.0e-6 {
                self.gain = self.attack_target;
                self.attacking = false;
            }
        }
    }

    pub(crate) fn process_frame(&mut self, left: f32, right: f32) -> (f32, f32) {
        let left = flush(sanitize(left));
        let right = flush(sanitize(right));
        let peak = left.abs().max(right.abs());
        self.peak = if peak > self.peak {
            peak
        } else {
            self.peak * self.release_coeff
        };
        if self.peak < 1.0e-9 {
            self.peak = 0.0;
        }
        let desired = if self.peak > CEILING {
            CEILING / self.peak
        } else {
            1.0
        };
        self.update_gain(desired);
        let gain = self.gain;
        let Some(slot) = self.delay.get_mut(self.position) else {
            return (0.0, 0.0);
        };
        let delayed_left = slot[0];
        let delayed_right = slot[1];
        *slot = [left, right];
        self.position += 1;
        if self.position >= self.delay.len() {
            self.position = 0;
        }
        let out_left = flush(sanitize(delayed_left * gain).clamp(-1.0, 1.0));
        let out_right = flush(sanitize(delayed_right * gain).clamp(-1.0, 1.0));
        (out_left, out_right)
    }
}
