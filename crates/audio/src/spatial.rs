use scene::Vec3;

const DIRECTION_EPSILON: f32 = 1.0e-12;
const DEFAULT_FORWARD: Vec3 = Vec3::new(0.0, 0.0, -1.0);
const DEFAULT_UP: Vec3 = Vec3::new(0.0, 1.0, 0.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    pub position: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
}

impl Default for Listener {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            forward: DEFAULT_FORWARD,
            up: DEFAULT_UP,
        }
    }
}

impl Listener {
    pub fn new(position: Vec3, forward: Vec3, up: Vec3) -> Self {
        Self {
            position,
            forward,
            up,
        }
        .sanitized()
    }

    pub(crate) fn sanitized(self) -> Self {
        let position = if self.position.is_finite() {
            self.position
        } else {
            Vec3::ZERO
        };
        let forward =
            if self.forward.is_finite() && self.forward.length_squared() > DIRECTION_EPSILON {
                self.forward.normalize()
            } else {
                DEFAULT_FORWARD
            };
        let up_hint = if self.up.is_finite() && self.up.length_squared() > DIRECTION_EPSILON {
            self.up
        } else {
            DEFAULT_UP
        };
        let mut right = forward.cross(up_hint);
        if !right.is_finite() || right.length_squared() <= DIRECTION_EPSILON {
            let fallback = if forward.x.abs() < 0.9 {
                Vec3::X
            } else {
                Vec3::Z
            };
            right = forward.cross(fallback);
        }
        let right = if right.length_squared() > DIRECTION_EPSILON {
            right.normalize()
        } else {
            Vec3::X
        };
        let mut up = right.cross(forward);
        up = if up.length_squared() > DIRECTION_EPSILON {
            up.normalize()
        } else {
            DEFAULT_UP
        };
        Self {
            position,
            forward,
            up,
        }
    }

    pub(crate) fn frame(self) -> ListenerFrame {
        let sanitized = self.sanitized();
        let right = sanitized.forward.cross(sanitized.up);
        let right = if right.length_squared() > DIRECTION_EPSILON {
            right.normalize()
        } else {
            Vec3::X
        };
        ListenerFrame {
            position: sanitized.position,
            right,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ListenerFrame {
    position: Vec3,
    right: Vec3,
}

/// Distances are world units; `spread` scales the equal-power pan width (`0 = mono center`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpatialParams {
    pub enabled: bool,
    pub min_distance: f32,
    pub max_distance: f32,
    pub rolloff: f32,
    pub spread: f32,
    pub low_pass: bool,
}

impl Default for SpatialParams {
    fn default() -> Self {
        Self {
            enabled: false,
            min_distance: 1.0,
            max_distance: 50.0,
            rolloff: 1.0,
            spread: 1.0,
            low_pass: false,
        }
    }
}

pub(crate) const MIN_DISTANCE_LIMIT: f32 = 0.0;
pub(crate) const MAX_DISTANCE_LIMIT: f32 = 100_000.0;
pub(crate) const MAX_ROLLOFF: f32 = 32.0;

impl SpatialParams {
    pub(crate) fn sanitized(self) -> Self {
        let min_distance = if self.min_distance.is_finite() {
            self.min_distance
                .clamp(MIN_DISTANCE_LIMIT, MAX_DISTANCE_LIMIT)
        } else {
            1.0
        };
        let max_distance = if self.max_distance.is_finite() {
            self.max_distance
                .clamp(MIN_DISTANCE_LIMIT, MAX_DISTANCE_LIMIT)
        } else {
            50.0
        };
        let max_distance = max_distance.max(min_distance + 1.0e-3);
        let rolloff = if self.rolloff.is_finite() {
            self.rolloff.clamp(0.0, MAX_ROLLOFF)
        } else {
            1.0
        };
        let spread = if self.spread.is_finite() {
            self.spread.clamp(0.0, 1.0)
        } else {
            1.0
        };
        Self {
            enabled: self.enabled,
            min_distance,
            max_distance,
            rolloff,
            spread,
            low_pass: self.low_pass,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SpatialOutput {
    pub left: f32,
    pub right: f32,
    pub attenuation: f32,
    pub low_pass_cutoff: Option<f32>,
}

impl SpatialOutput {
    pub(crate) fn center() -> Self {
        Self {
            left: 1.0,
            right: 1.0,
            attenuation: 1.0,
            low_pass_cutoff: None,
        }
    }
}

pub(crate) fn evaluate(
    listener: ListenerFrame,
    position: Vec3,
    params: SpatialParams,
    sample_rate: u32,
) -> SpatialOutput {
    let params = params.sanitized();
    if !params.enabled {
        return SpatialOutput::center();
    }
    let position = if position.is_finite() {
        position
    } else {
        listener.position
    };
    let delta = position - listener.position;
    let distance = if delta.is_finite() {
        delta.length()
    } else {
        0.0
    };
    let pan = if distance > 1.0e-5 && delta.is_finite() {
        (delta / distance).dot(listener.right).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let pan = pan * params.spread;
    let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
    let (sin, cos) = angle.sin_cos();
    let left = cos;
    let right = sin;

    let min_distance = params.min_distance.max(0.0);
    let max_distance = params.max_distance.max(min_distance + 1.0e-3);
    let attenuation = if distance <= min_distance {
        1.0
    } else if distance >= max_distance {
        0.0
    } else {
        let t = (distance - min_distance) / (max_distance - min_distance);
        let fade = 1.0 - t;
        let smooth = fade * fade * (3.0 - 2.0 * fade);
        let min_eff = min_distance.max(1.0e-3);
        let rolloff = params.rolloff.max(0.0);
        let inv = if rolloff <= 0.0 {
            1.0
        } else {
            min_eff / (min_eff + rolloff * (distance - min_distance))
        };
        (inv * smooth).clamp(0.0, 1.0)
    };

    let low_pass_cutoff = if params.low_pass {
        let t = if distance <= min_distance {
            0.0
        } else if distance >= max_distance {
            1.0
        } else {
            (distance - min_distance) / (max_distance - min_distance)
        };
        let high = (sample_rate as f32 * 0.45).min(18_000.0).max(1_000.0);
        let low = 1_000.0f32.min(high);
        Some(high + (low - high) * t)
    } else {
        None
    };

    SpatialOutput {
        left,
        right,
        attenuation,
        low_pass_cutoff,
    }
}
