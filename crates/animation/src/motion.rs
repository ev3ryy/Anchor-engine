//! Root-motion delta blending: translation length and direction are blended
//! separately from orientation, scale is always identity.

use crate::error::{BlendError, Error};
use crate::math::{Quat, Transform, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionBlendingLayer {
    pub delta: Transform,
    pub weight: f32,
}

impl MotionBlendingLayer {
    pub fn new(delta: Transform, weight: f32) -> Self {
        Self { delta, weight }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MotionBlending {
    accumulated_weight: f32,
    weighted_length: f32,
    direction: Vec3,
    rotation: Quat,
}

impl MotionBlending {
    pub fn new() -> Self {
        Self {
            accumulated_weight: 0.0,
            weighted_length: 0.0,
            direction: Vec3::ZERO,
            rotation: Quat::ZERO,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn add_layer(&mut self, delta: Transform, weight: f32) -> Result<(), Error> {
        if !weight.is_finite() {
            return Err(BlendError::NonFinite("motion layer weight".to_string()).into());
        }
        if !delta.is_finite() {
            return Err(BlendError::NonFinite("motion layer delta".to_string()).into());
        }
        if weight <= 0.0 {
            return Ok(());
        }
        self.accumulated_weight += weight;
        let translation = delta.translation.sanitize();
        let length = translation.length();
        self.weighted_length += length * weight;
        if length != 0.0 {
            let scale = weight / length;
            self.direction = self.direction.add(translation.scale(scale));
        }
        let rotation = delta.rotation.sanitize();
        let dot = self.rotation.dot(rotation);
        let signed_weight = if dot < 0.0 { -weight } else { weight };
        self.rotation = quat_add(self.rotation, quat_scale(rotation, signed_weight));
        Ok(())
    }

    pub fn add_layers(&mut self, layers: &[MotionBlendingLayer]) -> Result<(), Error> {
        for layer in layers {
            self.add_layer(layer.delta, layer.weight)?;
        }
        Ok(())
    }

    pub fn finish(&self) -> Transform {
        let denominator = self.direction.length() * self.accumulated_weight;
        let norm = if denominator == 0.0 {
            0.0
        } else {
            self.weighted_length / denominator
        };
        let translation = self.direction.scale(norm).sanitize();
        let rotation = if self.rotation.length_sq() != 0.0 {
            self.rotation.normalize_or(Quat::IDENTITY)
        } else {
            Quat::IDENTITY
        };
        Transform {
            translation,
            rotation,
            scale: Vec3::ONE,
        }
    }

    pub fn run(&mut self, layers: &[MotionBlendingLayer]) -> Result<Transform, Error> {
        self.reset();
        self.add_layers(layers)?;
        Ok(self.finish())
    }
}

pub fn blend_motion(layers: &[MotionBlendingLayer]) -> Result<Transform, Error> {
    let mut blending = MotionBlending::new();
    blending.run(layers)
}

fn quat_add(a: Quat, b: Quat) -> Quat {
    Quat::new(a.x + b.x, a.y + b.y, a.z + b.z, a.w + b.w).sanitize()
}

fn quat_scale(q: Quat, factor: f32) -> Quat {
    Quat::new(q.x * factor, q.y * factor, q.z * factor, q.w * factor).sanitize()
}
