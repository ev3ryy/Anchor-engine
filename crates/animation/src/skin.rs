//! Skin palette construction and reference CPU skinning.

use bytemuck::{Pod, Zeroable};

use crate::error::{Error, RigError};
use crate::math::{Mat4, Vec3, normal_matrix_checked_finite};
use crate::rig::Rig;

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct SkinMatrix {
    pub skin: Mat4,
    pub normal: Mat4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct SkinVertex {
    pub joints: [u16; 4],
    pub weights: [u8; 4],
}

const _: () = assert!(core::mem::size_of::<SkinMatrix>() == 128);
const _: () = assert!(core::mem::size_of::<SkinVertex>() == 12);

#[derive(Clone, Debug, PartialEq)]
pub struct SkinPalette {
    entries: Vec<SkinMatrix>,
    degenerate: Vec<u64>,
    degenerate_count: u32,
}

impl SkinPalette {
    pub fn new(joint_count: usize) -> Self {
        let entries = vec![
            SkinMatrix {
                skin: Mat4::IDENTITY,
                normal: Mat4::IDENTITY,
            };
            joint_count
        ];
        let words = joint_count.div_ceil(64);
        Self {
            entries,
            degenerate: vec![0; words],
            degenerate_count: 0,
        }
    }

    pub fn from_rig(rig: &Rig) -> Self {
        Self::new(rig.joint_count())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[SkinMatrix] {
        &self.entries
    }

    pub fn skin(&self, joint: usize) -> Option<Mat4> {
        self.entries.get(joint).map(|entry| entry.skin)
    }

    pub fn normal(&self, joint: usize) -> Option<Mat4> {
        self.entries.get(joint).map(|entry| entry.normal)
    }

    pub fn degenerate_count(&self) -> u32 {
        self.degenerate_count
    }

    pub fn is_degenerate(&self, joint: usize) -> bool {
        let word = joint / 64;
        let bit = joint % 64;
        self.degenerate
            .get(word)
            .is_some_and(|value| (value >> bit) & 1 != 0)
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.entries.capacity() * std::mem::size_of::<SkinMatrix>()
            + self.degenerate.capacity() * std::mem::size_of::<u64>()
    }

    pub fn compute(&mut self, rig: &Rig, model: &[Mat4]) -> Result<(), Error> {
        let joint_count = rig.joint_count();
        if self.entries.len() != joint_count {
            return Err(RigError::InvalidInput(format!(
                "palette has {} joints, rig has {joint_count}",
                self.entries.len()
            ))
            .into());
        }
        if model.len() < joint_count {
            return Err(RigError::InvalidInput(format!(
                "model buffer has {} joints, rig has {joint_count}",
                model.len()
            ))
            .into());
        }
        for word in &mut self.degenerate {
            *word = 0;
        }
        self.degenerate_count = 0;
        for joint in 0..joint_count {
            let skin_matrix = match model.get(joint) {
                Some(&model_matrix) => {
                    let inverse_bind = rig.inverse_bind(joint).unwrap_or(Mat4::IDENTITY);
                    if model_matrix.is_finite() && inverse_bind.is_finite() {
                        let raw = model_matrix.mul_raw(inverse_bind);
                        if raw.is_finite() { raw } else { Mat4::IDENTITY }
                    } else {
                        model_matrix.mul(inverse_bind)
                    }
                }
                None => {
                    return Err(RigError::InvalidInput("model buffer is short".to_string()).into());
                }
            };
            let normal = match normal_matrix_checked_finite(skin_matrix) {
                Some(normal) => normal,
                None => {
                    let word = joint / 64;
                    let bit = joint % 64;
                    if let Some(mask) = self.degenerate.get_mut(word) {
                        *mask |= 1u64 << bit;
                    }
                    self.degenerate_count = self.degenerate_count.saturating_add(1);
                    Mat4::IDENTITY
                }
            };
            match self.entries.get_mut(joint) {
                Some(entry) => {
                    entry.skin = skin_matrix;
                    entry.normal = normal;
                }
                None => return Err(RigError::InvalidInput("palette is short".to_string()).into()),
            }
        }
        Ok(())
    }
}

fn normalized_weights(weights: [u8; 4]) -> Option<[f32; 4]> {
    let values = [
        f32::from(weights[0]) / 255.0,
        f32::from(weights[1]) / 255.0,
        f32::from(weights[2]) / 255.0,
        f32::from(weights[3]) / 255.0,
    ];
    let sum = ((values[0] + values[1]) + values[2]) + values[3];
    if !sum.is_finite() || !(sum > 0.0) {
        return None;
    }
    let inverse = 1.0 / sum;
    Some([
        values[0] * inverse,
        values[1] * inverse,
        values[2] * inverse,
        values[3] * inverse,
    ])
}

pub fn skin_position(palette: &SkinPalette, vertex: &SkinVertex, position: Vec3) -> Vec3 {
    let weights = match normalized_weights(vertex.weights) {
        Some(weights) => weights,
        None => return position.sanitize(),
    };
    let mut accumulated = Vec3::ZERO;
    let mut used = false;
    for index in 0..4 {
        if weights[index] == 0.0 {
            continue;
        }
        let joint = vertex.joints[index] as usize;
        let matrix = match palette.skin(joint) {
            Some(matrix) => matrix,
            None => continue,
        };
        let transformed = matrix.transform_point(position);
        accumulated = accumulated.add(transformed.scale(weights[index]));
        used = true;
    }
    if used {
        accumulated
    } else {
        position.sanitize()
    }
}

pub fn skin_normal(palette: &SkinPalette, vertex: &SkinVertex, normal: Vec3) -> Vec3 {
    let weights = match normalized_weights(vertex.weights) {
        Some(weights) => weights,
        None => return normal.sanitize(),
    };
    let mut accumulated = Vec3::ZERO;
    let mut used = false;
    for index in 0..4 {
        if weights[index] == 0.0 {
            continue;
        }
        let joint = vertex.joints[index] as usize;
        let matrix = match palette.normal(joint) {
            Some(matrix) => matrix,
            None => continue,
        };
        let transformed = matrix.transform_vector(normal);
        accumulated = accumulated.add(transformed.scale(weights[index]));
        used = true;
    }
    if used {
        accumulated.normalize_or(normal.sanitize())
    } else {
        normal.sanitize()
    }
}

pub fn skin_tangent(palette: &SkinPalette, vertex: &SkinVertex, tangent: Vec3) -> Vec3 {
    skin_normal(palette, vertex, tangent)
}
