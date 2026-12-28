pub(crate) const DENORMAL_FLOOR: f32 = 1.0e-18;

pub(crate) fn sanitize(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

pub(crate) fn flush(value: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    if value.abs() < DENORMAL_FLOOR {
        0.0
    } else {
        value
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Ramp {
    current: f32,
    target: f32,
    step: f32,
    remaining: u32,
}

impl Ramp {
    pub(crate) fn new(value: f32) -> Self {
        let value = sanitize(value);
        Self {
            current: value,
            target: value,
            step: 0.0,
            remaining: 0,
        }
    }

    pub(crate) fn snap(&mut self, value: f32) {
        let value = sanitize(value);
        self.current = value;
        self.target = value;
        self.step = 0.0;
        self.remaining = 0;
    }

    pub(crate) fn set_target(&mut self, target: f32, samples: u32) {
        let target = sanitize(target);
        if target == self.target {
            return;
        }
        self.target = target;
        if samples == 0 {
            self.current = target;
            self.step = 0.0;
            self.remaining = 0;
            return;
        }
        self.step = (target - self.current) / samples as f32;
        self.remaining = samples;
    }

    pub(crate) fn next(&mut self) -> f32 {
        if self.remaining > 0 {
            self.current += self.step;
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current = self.target;
            }
        }
        flush(self.current)
    }

    pub(crate) fn current(&self) -> f32 {
        self.current
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BiquadState {
    z1: f32,
    z2: f32,
}

impl BiquadState {
    pub(crate) fn new() -> Self {
        Self { z1: 0.0, z2: 0.0 }
    }

    pub(crate) fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    pub(crate) fn process(&mut self, input: f32, coeffs: &BiquadCoeffs) -> f32 {
        let input = sanitize(input);
        let mut output = coeffs.b0 * input + self.z1;
        output = sanitize(output);
        self.z1 = flush(coeffs.b1 * input - coeffs.a1 * output + self.z2);
        self.z2 = flush(coeffs.b2 * input - coeffs.a2 * output);
        output
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BiquadCoeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl BiquadCoeffs {
    pub(crate) fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }

    pub(crate) fn lowpass(sample_rate: f32, cutoff: f32, q: f32) -> Self {
        if !sample_rate.is_finite() || sample_rate <= 0.0 || !cutoff.is_finite() {
            return Self::identity();
        }
        let max_cutoff = sample_rate * 0.45;
        let cutoff = cutoff.clamp(10.0, max_cutoff.max(10.0));
        let q = if q.is_finite() {
            q.clamp(0.1, 10.0)
        } else {
            0.707
        };
        let w0 = std::f32::consts::TAU * cutoff / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        if !a0.is_finite() || a0.abs() < f32::EPSILON {
            return Self::identity();
        }
        let inv = 1.0 / a0;
        let coeffs = Self {
            b0: (1.0 - cos) * 0.5 * inv,
            b1: (1.0 - cos) * inv,
            b2: (1.0 - cos) * 0.5 * inv,
            a1: -2.0 * cos * inv,
            a2: (1.0 - alpha) * inv,
        };
        if coeffs.b0.is_finite()
            && coeffs.b1.is_finite()
            && coeffs.b2.is_finite()
            && coeffs.a1.is_finite()
            && coeffs.a2.is_finite()
        {
            coeffs
        } else {
            Self::identity()
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StereoBiquad {
    coeffs: BiquadCoeffs,
    left: BiquadState,
    right: BiquadState,
}

impl StereoBiquad {
    pub(crate) fn new() -> Self {
        Self {
            coeffs: BiquadCoeffs::identity(),
            left: BiquadState::new(),
            right: BiquadState::new(),
        }
    }

    pub(crate) fn set_lowpass(&mut self, sample_rate: f32, cutoff: f32, q: f32) {
        self.coeffs = BiquadCoeffs::lowpass(sample_rate, cutoff, q);
    }

    pub(crate) fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
    }

    pub(crate) fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        (
            self.left.process(left, &self.coeffs),
            self.right.process(right, &self.coeffs),
        )
    }
}
