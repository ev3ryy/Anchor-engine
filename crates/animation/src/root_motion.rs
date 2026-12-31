//! Root-motion track, per-tick delta extraction and delta composition.

use crate::clip::{Clip, Looping, RootMotionMode};
use crate::error::{ClipError, Error};
use crate::math::{Quat, Transform, Vec3};

pub const ROOT_STEP_TRANSLATION: u8 = 1 << 0;
pub const ROOT_STEP_ROTATION: u8 = 1 << 1;
const ROOT_STEP_MASK: u8 = ROOT_STEP_TRANSLATION | ROOT_STEP_ROTATION;
const NORMALIZE_EPSILON_SQ: f32 = 1e-12;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RootMotionDelta {
    pub translation: Vec3,
    pub rotation: Quat,
}

impl RootMotionDelta {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
    };

    pub fn new(translation: Vec3, rotation: Quat) -> Self {
        Self {
            translation: translation.sanitize(),
            rotation: rotation.normalize_or(Quat::IDENTITY),
        }
    }

    pub fn is_identity(&self) -> bool {
        self.translation == Vec3::ZERO && self.rotation.dot(Quat::IDENTITY).abs() == 1.0
    }

    pub fn to_transform(self) -> Transform {
        Transform {
            translation: self.translation,
            rotation: self.rotation,
            scale: Vec3::ONE,
        }
    }

    pub fn from_transform(transform: Transform) -> Self {
        Self::new(transform.translation, transform.rotation)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RootMotionKey {
    pub time_units: u32,
    pub translation: Vec3,
    pub rotation: Quat,
    /// Bit 0: translation is held from this key to the next; bit 1: rotation is held.
    pub flags: u8,
}

impl RootMotionKey {
    pub fn new(time_units: u32, translation: Vec3, rotation: Quat, flags: u8) -> Self {
        Self {
            time_units,
            translation: translation.sanitize(),
            rotation: rotation.normalize_or(Quat::IDENTITY),
            flags: flags & ROOT_STEP_MASK,
        }
    }

    pub fn is_translation_step(&self) -> bool {
        self.flags & ROOT_STEP_TRANSLATION != 0
    }

    pub fn is_rotation_step(&self) -> bool {
        self.flags & ROOT_STEP_ROTATION != 0
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct RootMotionTrack {
    keys: Vec<RootMotionKey>,
}

impl RootMotionTrack {
    pub(crate) fn from_keys(keys: Vec<RootMotionKey>) -> Self {
        let mut previous_time = None;
        let mut cleaned: Vec<RootMotionKey> = Vec::with_capacity(keys.len());
        for mut key in keys {
            key.translation = key.translation.sanitize();
            key.rotation = key.rotation.normalize_or(Quat::IDENTITY);
            key.flags &= ROOT_STEP_MASK;
            if previous_time.is_some_and(|time| key.time_units <= time) {
                continue;
            }
            previous_time = Some(key.time_units);
            cleaned.push(key);
        }
        Self { keys: cleaned }
    }

    pub fn keys(&self) -> &[RootMotionKey] {
        &self.keys
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn validate(&self, duration_units: u32) -> Result<(), Error> {
        if self.keys.len() < 2 {
            return Err(ClipError::InvalidStream {
                stream: "root motion",
                reason: format!("track has {} keys, expected at least 2", self.keys.len()),
            }
            .into());
        }
        if self.keys.len() > crate::clip::MAX_KEYS_PER_STREAM {
            return Err(ClipError::TooManyKeys(format!(
                "root motion track has {} keys, max {}",
                self.keys.len(),
                crate::clip::MAX_KEYS_PER_STREAM
            ))
            .into());
        }
        let mut previous_time: Option<u32> = None;
        for (index, key) in self.keys.iter().enumerate() {
            if let Some(previous) = previous_time
                && key.time_units <= previous
            {
                return Err(ClipError::InvalidStream {
                    stream: "root motion",
                    reason: format!(
                        "key {index} time {} is not strictly greater than previous {previous}",
                        key.time_units
                    ),
                }
                .into());
            }
            previous_time = Some(key.time_units);
            if key.flags & !ROOT_STEP_MASK != 0 {
                return Err(ClipError::InvalidStream {
                    stream: "root motion",
                    reason: format!(
                        "key {index} has reserved step bits {:#x}",
                        key.flags & !ROOT_STEP_MASK
                    ),
                }
                .into());
            }
            if index + 1 == self.keys.len() && key.flags != 0 {
                return Err(ClipError::InvalidStream {
                    stream: "root motion",
                    reason: "last key must not carry a step flag".to_string(),
                }
                .into());
            }
            if !key.translation.is_finite() {
                return Err(ClipError::InvalidStream {
                    stream: "root motion",
                    reason: format!("key {index} has a non-finite translation"),
                }
                .into());
            }
            if !key.rotation.is_finite() || !(key.rotation.length_sq() > NORMALIZE_EPSILON_SQ) {
                return Err(ClipError::InvalidStream {
                    stream: "root motion",
                    reason: format!("key {index} has an invalid rotation quaternion"),
                }
                .into());
            }
        }
        match self.keys.first() {
            Some(first) if first.time_units == 0 => {}
            _ => {
                return Err(ClipError::InvalidStream {
                    stream: "root motion",
                    reason: "track must start at time 0".to_string(),
                }
                .into());
            }
        }
        match self.keys.last() {
            Some(last) if last.time_units == duration_units => {}
            _ => {
                return Err(ClipError::InvalidStream {
                    stream: "root motion",
                    reason: format!("track must end at duration {duration_units}"),
                }
                .into());
            }
        }
        Ok(())
    }

    fn sample_root(&self, time_units: u32) -> RootPose {
        let Some(first) = self.keys.first().copied() else {
            return RootPose::IDENTITY;
        };
        let position = self
            .keys
            .partition_point(|key| key.time_units <= time_units);
        if position == 0 {
            return RootPose {
                translation: first.translation,
                rotation: first.rotation,
            };
        }
        if position >= self.keys.len() {
            return self.keys.last().map_or(RootPose::IDENTITY, |last| RootPose {
                translation: last.translation,
                rotation: last.rotation,
            });
        }
        let left = self.keys[position - 1];
        let right = self.keys[position];
        if time_units == left.time_units {
            return RootPose {
                translation: left.translation,
                rotation: left.rotation,
            };
        }
        let delta_time = right.time_units.saturating_sub(left.time_units);
        if delta_time == 0 {
            return RootPose {
                translation: left.translation,
                rotation: left.rotation,
            };
        }
        let alpha = (time_units.saturating_sub(left.time_units) as f32) / (delta_time as f32);
        let translation = if left.is_translation_step() {
            left.translation
        } else {
            Vec3::lerp(left.translation, right.translation, alpha)
        };
        let rotation = if left.is_rotation_step() {
            left.rotation
        } else {
            left.rotation.nlerp(right.rotation, alpha)
        };
        RootPose {
            translation,
            rotation,
        }
    }

    /// `D(t) = P_root(t) * inverse(P_root(0))` sampled at `time_units`.
    fn displacement(&self, time_units: u32) -> RootPose {
        let root = self.sample_root(time_units);
        let origin = self.sample_root(0);
        rigid_mul(root, rigid_inverse(origin))
    }

    /// Delta over a monotonic phase segment from `from_units` to `to_units`.
    pub fn delta(&self, from_units: u32, to_units: u32) -> RootMotionDelta {
        if from_units == to_units {
            return RootMotionDelta::IDENTITY;
        }
        let from = self.displacement(from_units);
        let to = self.displacement(to_units);
        let delta = rigid_mul(rigid_inverse(from), to);
        RootMotionDelta::new(delta.translation, delta.rotation)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RootPose {
    translation: Vec3,
    rotation: Quat,
}

impl RootPose {
    const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
    };
}

fn rigid_mul(a: RootPose, b: RootPose) -> RootPose {
    RootPose {
        translation: a
            .translation
            .add(a.rotation.transform_vector(b.translation))
            .sanitize(),
        rotation: a.rotation.mul(b.rotation).normalize_or(Quat::IDENTITY),
    }
}

fn rigid_inverse(value: RootPose) -> RootPose {
    let rotation = value.rotation.conjugate();
    RootPose {
        translation: rotation.transform_vector(value.translation.neg()).sanitize(),
        rotation,
    }
}

/// Composes two rigid deltas in order: the result applies `first`, then `second`.
pub fn compose_root_motion(first: RootMotionDelta, second: RootMotionDelta) -> RootMotionDelta {
    let result = rigid_mul(
        RootPose {
            translation: first.translation,
            rotation: first.rotation,
        },
        RootPose {
            translation: second.translation,
            rotation: second.rotation,
        },
    );
    RootMotionDelta::new(result.translation, result.rotation)
}

#[derive(Clone, Copy)]
enum WalkLooping {
    Once,
    Loop,
    PingPong,
}

fn walk_looping(looping: Looping) -> WalkLooping {
    match looping {
        Looping::Once => WalkLooping::Once,
        Looping::Loop => WalkLooping::Loop,
        Looping::PingPong => WalkLooping::PingPong,
    }
}

fn phase_in_interval(coord: i128, interval: i128, duration: i128, looping: WalkLooping) -> u32 {
    let offset = coord - interval * duration;
    let phase = match looping {
        WalkLooping::Once | WalkLooping::Loop => offset,
        WalkLooping::PingPong => {
            if interval.rem_euclid(2) == 0 {
                offset
            } else {
                duration - offset
            }
        }
    };
    phase.clamp(0, duration) as u32
}

/// Computes the root-motion delta of one playback advance over the clip's track.
pub fn clip_root_motion_delta(
    clip: &Clip,
    looping: Looping,
    old_position: i64,
    new_position: i64,
) -> RootMotionDelta {
    if old_position == new_position
        || clip.root_motion() != RootMotionMode::Extract
        || clip.is_additive()
    {
        return RootMotionDelta::IDENTITY;
    }
    let Some(track) = clip.root_motion_track() else {
        return RootMotionDelta::IDENTITY;
    };
    if track.is_empty() {
        return RootMotionDelta::IDENTITY;
    }
    let duration = i128::from(clip.duration_units().max(1));
    let mode = walk_looping(looping);
    let old = i128::from(old_position);
    let new = i128::from(new_position);
    match mode {
        WalkLooping::Once => {
            let from = old.clamp(0, duration) as u32;
            let to = new.clamp(0, duration) as u32;
            track.delta(from, to)
        }
        WalkLooping::Loop | WalkLooping::PingPong => {
            let mut position = old;
            let direction: i128 = if new > old { 1 } else { -1 };
            let mut total = RootMotionDelta::IDENTITY;
            while position != new {
                let boundary = if direction > 0 {
                    let q = position.div_euclid(duration);
                    (q + 1) * duration
                } else {
                    let q = position.div_euclid(duration);
                    if position.rem_euclid(duration) == 0 {
                        (q - 1) * duration
                    } else {
                        q * duration
                    }
                };
                let step_end = if direction > 0 {
                    boundary.min(new)
                } else {
                    boundary.max(new)
                };
                let interval = if direction > 0 {
                    boundary / duration - 1
                } else {
                    boundary / duration
                };
                let from = phase_in_interval(position, interval, duration, mode);
                let to = phase_in_interval(step_end, interval, duration, mode);
                let segment = track.delta(from, to);
                total = compose_root_motion(total, segment);
                position = step_end;
            }
            total
        }
    }
}

impl Clip {
    pub fn root_motion_delta(
        &self,
        looping: Looping,
        old_position: i64,
        new_position: i64,
    ) -> RootMotionDelta {
        clip_root_motion_delta(self, looping, old_position, new_position)
    }
}
