//! Pose blending over SoA4 local poses: weighted normal layers, masks,
//! rest fallback and additive (positive or subtractive) layers.
//!
//! Layer order is significant: normal layers are accumulated in slice order,
//! normalized once with rest fallback, then additive layers are applied in
//! slice order. Results do not depend on the block range used by
//! [`BlendContext::run_block_range`].

use std::ops::Range;

use crate::det_math::finite_or;
use crate::error::{BlendError, Error};
use crate::math::{Quat, Transform, Transformx4, Vec3};
use crate::pose::Pose;
use crate::rig::Rig;

pub const DEFAULT_WEIGHT_THRESHOLD: f32 = 0.1;
pub const MIN_ADDITIVE_SCALE_DENOM: f32 = 1.0e-6;
pub const MAX_RUST_ADDITIVE_WEIGHT: f32 = 4.0;
const NORMALIZE_EPSILON_SQ: f32 = 1.0e-12;

/// Per-joint blending weights. `f32` masks are not clamped on the high side
/// (negative values become 0 during blending); compressed `u8`/`u16` masks are
/// normalized to `[0, 1]` at construction.
#[derive(Clone, Debug, PartialEq)]
pub struct JointMask {
    joint_count: usize,
    data: JointMaskData,
}

#[derive(Clone, Debug, PartialEq)]
enum JointMaskData {
    F32(Vec<f32>),
    U8(Vec<u8>),
    U16(Vec<u16>),
}

impl JointMask {
    pub fn from_f32(values: &[f32]) -> Result<Self, Error> {
        for (joint, value) in values.iter().enumerate() {
            if !value.is_finite() {
                return Err(BlendError::NonFinite(format!("mask joint {joint}")).into());
            }
        }
        Ok(Self {
            joint_count: values.len(),
            data: JointMaskData::F32(values.to_vec()),
        })
    }

    pub fn from_u8(values: &[u8]) -> Self {
        Self {
            joint_count: values.len(),
            data: JointMaskData::U8(values.to_vec()),
        }
    }

    pub fn from_u16(values: &[u16]) -> Self {
        Self {
            joint_count: values.len(),
            data: JointMaskData::U16(values.to_vec()),
        }
    }

    pub fn len(&self) -> usize {
        self.joint_count
    }

    pub fn is_empty(&self) -> bool {
        self.joint_count == 0
    }

    pub fn joint_weight(&self, joint: usize) -> Option<f32> {
        if joint >= self.joint_count {
            return None;
        }
        match &self.data {
            JointMaskData::F32(values) => values.get(joint).copied().map(|value| value.max(0.0)),
            JointMaskData::U8(values) => values
                .get(joint)
                .map(|value| f32::from(*value) / 255.0),
            JointMaskData::U16(values) => values
                .get(joint)
                .map(|value| f32::from(*value) / 65535.0),
        }
    }

    pub fn weight(&self, joint: usize) -> f32 {
        self.joint_weight(joint).unwrap_or(0.0)
    }

    pub fn raw_f32_weight(&self, joint: usize) -> Option<f32> {
        match &self.data {
            JointMaskData::F32(values) => values.get(joint).copied(),
            JointMaskData::U8(values) => values
                .get(joint)
                .map(|value| f32::from(*value) / 255.0),
            JointMaskData::U16(values) => values
                .get(joint)
                .map(|value| f32::from(*value) / 65535.0),
        }
    }
}

/// One pose layer. Negative normal weights are treated as zero; additive
/// negative weights perform subtraction. Weights must be finite and additive
/// weights must lie in `[-4, 4]`.
#[derive(Clone, Copy, Debug)]
pub struct WeightedLayer<'a> {
    pub pose: &'a Pose,
    pub weight: f32,
    pub mask: Option<&'a JointMask>,
    pub additive: bool,
}

impl<'a> WeightedLayer<'a> {
    pub fn new(pose: &'a Pose, weight: f32) -> Self {
        Self {
            pose,
            weight,
            mask: None,
            additive: false,
        }
    }

    pub fn with_mask(pose: &'a Pose, weight: f32, mask: &'a JointMask) -> Self {
        Self {
            pose,
            weight,
            mask: Some(mask),
            additive: false,
        }
    }

    pub fn additive(pose: &'a Pose, weight: f32) -> Self {
        Self {
            pose,
            weight,
            mask: None,
            additive: true,
        }
    }

    pub fn additive_with_mask(pose: &'a Pose, weight: f32, mask: &'a JointMask) -> Self {
        Self {
            pose,
            weight,
            mask: Some(mask),
            additive: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlendCounters {
    pub normal_passes: u32,
    pub partial_masks: u32,
    pub additive_passes: u32,
    pub rest_fallbacks: u32,
    pub scale_guards: u32,
}

/// Reusable blending workspace. All buffers are allocated in `new`/`from_rig`;
/// `run` and `run_block_range` never allocate.
#[derive(Clone, Debug)]
pub struct BlendContext {
    joint_count: usize,
    block_count: usize,
    threshold: f32,
    rest: Vec<Transformx4>,
    scratch: Pose,
    weights: Vec<f32>,
    counters: BlendCounters,
}

impl BlendContext {
    pub fn new(joint_count: usize) -> Self {
        let block_count = joint_count.div_ceil(4);
        Self {
            joint_count,
            block_count,
            threshold: DEFAULT_WEIGHT_THRESHOLD,
            rest: vec![Transformx4::IDENTITY; block_count],
            scratch: Pose::new(joint_count),
            weights: vec![0.0; joint_count],
            counters: BlendCounters::default(),
        }
    }

    pub fn from_rig(rig: &Rig) -> Self {
        let mut context = Self::new(rig.joint_count());
        if context.set_rest(rig.rest_blocks()).is_err() {
            context.rest = vec![Transformx4::IDENTITY; context.block_count];
        }
        context
    }

    pub fn joint_count(&self) -> usize {
        self.joint_count
    }

    pub fn block_count(&self) -> usize {
        self.block_count
    }

    pub fn threshold(&self) -> f32 {
        self.threshold
    }

    pub fn set_threshold(&mut self, threshold: f32) -> Result<(), Error> {
        if !threshold.is_finite() || !(threshold > 0.0) {
            return Err(BlendError::InvalidInput(format!(
                "threshold {threshold} must be finite and positive"
            ))
            .into());
        }
        self.threshold = threshold;
        Ok(())
    }

    pub fn rest_blocks(&self) -> &[Transformx4] {
        &self.rest
    }

    pub fn set_rest(&mut self, rest: &[Transformx4]) -> Result<(), Error> {
        if rest.len() != self.block_count {
            return Err(BlendError::PoseBlockCount {
                pose: rest.len(),
                expected: self.block_count,
            }
            .into());
        }
        for (block_index, block) in rest.iter().enumerate() {
            for lane in 0..4 {
                let joint = block_index * 4 + lane;
                if joint >= self.joint_count {
                    break;
                }
                let transform = block.lane(lane);
                if !transform.translation.is_finite()
                    || !transform.rotation.is_finite()
                    || !transform.scale.is_finite()
                {
                    return Err(BlendError::NonFinite(format!("rest joint {joint}")).into());
                }
            }
        }
        self.rest.copy_from_slice(rest);
        Ok(())
    }

    pub fn counters(&self) -> BlendCounters {
        self.counters
    }

    pub fn reset_counters(&mut self) {
        self.counters = BlendCounters::default();
    }

    fn validate(
        &self,
        layers: &[WeightedLayer<'_>],
        blocks: &Range<usize>,
        out: &Pose,
    ) -> Result<(), Error> {
        if out.joint_count() != self.joint_count {
            return Err(BlendError::OutputJointCount {
                output: out.joint_count(),
                expected: self.joint_count,
            }
            .into());
        }
        if blocks.start > blocks.end || blocks.end > self.block_count {
            return Err(BlendError::BlockRange {
                start: blocks.start,
                end: blocks.end,
                block_count: self.block_count,
            }
            .into());
        }
        for (index, layer) in layers.iter().enumerate() {
            if !layer.weight.is_finite() {
                return Err(BlendError::NonFinite(format!("layer {index} weight")).into());
            }
            if layer.additive
                && !(layer.weight >= -MAX_RUST_ADDITIVE_WEIGHT
                    && layer.weight <= MAX_RUST_ADDITIVE_WEIGHT)
            {
                return Err(BlendError::WeightOutOfRange(format!(
                    "layer {index} additive weight {} outside [-{MAX_RUST_ADDITIVE_WEIGHT}, {MAX_RUST_ADDITIVE_WEIGHT}]",
                    layer.weight
                ))
                .into());
            }
            if layer.pose.joint_count() != self.joint_count {
                return Err(BlendError::JointCountMismatch {
                    pose: layer.pose.joint_count(),
                    expected: self.joint_count,
                }
                .into());
            }
            if layer.pose.block_count() != self.block_count {
                return Err(BlendError::PoseBlockCount {
                    pose: layer.pose.block_count(),
                    expected: self.block_count,
                }
                .into());
            }
            if let Some(mask) = layer.mask
                && mask.len() != self.joint_count
            {
                return Err(BlendError::MaskLengthMismatch {
                    mask: mask.len(),
                    expected: self.joint_count,
                }
                .into());
            }
        }
        Ok(())
    }

    /// Blends all joints into `out` and marks them valid.
    pub fn run(&mut self, layers: &[WeightedLayer<'_>], out: &mut Pose) -> Result<(), Error> {
        if out.joint_count() != self.joint_count {
            return Err(BlendError::OutputJointCount {
                output: out.joint_count(),
                expected: self.joint_count,
            }
            .into());
        }
        self.run_block_range(layers, 0..self.block_count, out)
    }

    /// Blends a contiguous range of SoA4 blocks. Ranges are independent: any
    /// order or shard partition produces bit-identical output bytes.
    pub fn run_block_range(
        &mut self,
        layers: &[WeightedLayer<'_>],
        blocks: Range<usize>,
        out: &mut Pose,
    ) -> Result<(), Error> {
        self.validate(layers, &blocks, out)?;
        self.counters = BlendCounters::default();

        for block in blocks {
            let base = block * 4;
            let lane_count = self.joint_count.saturating_sub(base).min(4);
            if lane_count == 0 {
                continue;
            }

            let zero = Transform {
                translation: Vec3::ZERO,
                rotation: Quat::ZERO,
                scale: Vec3::ZERO,
            };
            let mut scratch_block = Transformx4::IDENTITY;
            for lane in 0..lane_count {
                scratch_block.set_lane(lane, zero);
                match self.weights.get_mut(base + lane) {
                    Some(weight) => *weight = 0.0,
                    None => {
                        return Err(BlendError::InvalidInput(format!(
                            "weight slot {} is missing",
                            base + lane
                        ))
                        .into());
                    }
                }
            }

            for layer in layers {
                if layer.additive || !(layer.weight > 0.0) {
                    continue;
                }
                if layer.mask.is_some() {
                    self.counters.partial_masks = self.counters.partial_masks.saturating_add(1);
                }
                self.counters.normal_passes = self.counters.normal_passes.saturating_add(1);
                let layer_block = match layer.pose.blocks().get(block) {
                    Some(value) => *value,
                    None => {
                        return Err(BlendError::PoseBlockCount {
                            pose: layer.pose.block_count(),
                            expected: self.block_count,
                        }
                        .into());
                    }
                };
                for lane in 0..lane_count {
                    let joint = base + lane;
                    let weight = match layer.mask {
                        Some(mask) => layer.weight * mask.weight(joint).max(0.0),
                        None => layer.weight,
                    };
                    if !(weight > 0.0) {
                        continue;
                    }
                    let source = layer_block.lane(lane);
                    let mut accum = scratch_block.lane(lane);
                    accum.translation = accum.translation.add(source.translation.scale(weight));
                    let aligned = if accum.rotation.dot(source.rotation) < 0.0 {
                        source.rotation.neg()
                    } else {
                        source.rotation
                    };
                    accum.rotation = quat_add(accum.rotation, quat_scale(aligned, weight));
                    accum.scale = accum.scale.add(source.scale.scale(weight));
                    scratch_block.set_lane(lane, accum);
                    match self.weights.get_mut(joint) {
                        Some(total) => *total += weight,
                        None => {
                            return Err(BlendError::InvalidInput(format!(
                                "weight slot {joint} is missing"
                            ))
                            .into());
                        }
                    }
                }
            }

            for lane in 0..lane_count {
                let joint = base + lane;
                let mut accum = scratch_block.lane(lane);
                let rest = match self.rest.get(block) {
                    Some(block_value) => block_value.lane(lane),
                    None => {
                        return Err(BlendError::PoseBlockCount {
                            pose: self.rest.len(),
                            expected: self.block_count,
                        }
                        .into());
                    }
                };
                let mut total_weight = self.weights.get(joint).copied().unwrap_or(0.0);
                if !(total_weight > 0.0) {
                    accum = rest;
                    total_weight = 0.0;
                    self.counters.rest_fallbacks = self.counters.rest_fallbacks.saturating_add(1);
                } else {
                    if total_weight < self.threshold {
                        let rest_weight = self.threshold - total_weight;
                        accum.translation = accum
                            .translation
                            .add(rest.translation.scale(rest_weight));
                        let aligned = if accum.rotation.dot(rest.rotation) < 0.0 {
                            rest.rotation.neg()
                        } else {
                            rest.rotation
                        };
                        accum.rotation =
                            quat_add(accum.rotation, quat_scale(aligned, rest_weight));
                        accum.scale = accum.scale.add(rest.scale.scale(rest_weight));
                        total_weight = self.threshold;
                        self.counters.rest_fallbacks =
                            self.counters.rest_fallbacks.saturating_add(1);
                    }
                    accum.translation = Vec3::new(
                        finite_or(accum.translation.x / total_weight, rest.translation.x),
                        finite_or(accum.translation.y / total_weight, rest.translation.y),
                        finite_or(accum.translation.z / total_weight, rest.translation.z),
                    );
                    accum.scale = Vec3::new(
                        finite_or(accum.scale.x / total_weight, rest.scale.x),
                        finite_or(accum.scale.y / total_weight, rest.scale.y),
                        finite_or(accum.scale.z / total_weight, rest.scale.z),
                    );
                    accum.rotation = if accum.rotation.length_sq() <= NORMALIZE_EPSILON_SQ {
                        rest.rotation
                    } else {
                        accum.rotation.normalize_or(rest.rotation)
                    };
                }
                scratch_block.set_lane(lane, accum);
                if let Some(total) = self.weights.get_mut(joint) {
                    *total = total_weight;
                }
            }

            for layer in layers {
                if !layer.additive || layer.weight == 0.0 {
                    continue;
                }
                self.counters.additive_passes = self.counters.additive_passes.saturating_add(1);
                let layer_block = match layer.pose.blocks().get(block) {
                    Some(value) => *value,
                    None => {
                        return Err(BlendError::PoseBlockCount {
                            pose: layer.pose.block_count(),
                            expected: self.block_count,
                        }
                        .into());
                    }
                };
                for lane in 0..lane_count {
                    let joint = base + lane;
                    let weight = match layer.mask {
                        Some(mask) => layer.weight * mask.weight(joint).max(0.0),
                        None => layer.weight,
                    };
                    if weight == 0.0 || !weight.is_finite() {
                        continue;
                    }
                    let delta = layer_block.lane(lane);
                    let mut accum = scratch_block.lane(lane);
                    apply_additive(&mut accum, delta, weight, &mut self.counters);
                    scratch_block.set_lane(lane, accum);
                }
            }

            match self.scratch.blocks_mut().get_mut(block) {
                Some(slot) => *slot = scratch_block,
                None => {
                    return Err(BlendError::PoseBlockCount {
                        pose: self.scratch.block_count(),
                        expected: self.block_count,
                    }
                    .into());
                }
            }
            let finished = match self.scratch.blocks().get(block) {
                Some(value) => *value,
                None => {
                    return Err(BlendError::PoseBlockCount {
                        pose: self.scratch.block_count(),
                        expected: self.block_count,
                    }
                    .into());
                }
            };
            match out.blocks_mut().get_mut(block) {
                Some(slot) => *slot = finished,
                None => {
                    return Err(BlendError::PoseBlockCount {
                        pose: out.block_count(),
                        expected: self.block_count,
                    }
                    .into());
                }
            }
            for lane in 0..lane_count {
                out.mark_joint_valid(base + lane);
            }
        }
        Ok(())
    }
}

fn quat_add(a: Quat, b: Quat) -> Quat {
    Quat::new(a.x + b.x, a.y + b.y, a.z + b.z, a.w + b.w).sanitize()
}

fn quat_scale(q: Quat, factor: f32) -> Quat {
    Quat::new(q.x * factor, q.y * factor, q.z * factor, q.w * factor).sanitize()
}

fn scale_lerp_one(delta: f32, alpha: f32) -> f32 {
    finite_or((delta - 1.0) * alpha + 1.0, 1.0)
}

fn apply_additive(out: &mut Transform, delta: Transform, weight: f32, counters: &mut BlendCounters) {
    let q_delta = delta.rotation.positive_w();
    if weight > 0.0 {
        out.translation = out.translation.add(delta.translation.scale(weight));
        let q_rot = Quat::new(
            q_delta.x * weight,
            q_delta.y * weight,
            q_delta.z * weight,
            (q_delta.w - 1.0) * weight + 1.0,
        )
        .normalize_or(Quat::IDENTITY);
        let product = out.rotation.mul(q_rot);
        out.rotation = if product.length_sq() > NORMALIZE_EPSILON_SQ {
            product.normalize_or(out.rotation)
        } else {
            out.rotation
        };
        for component in 0..3 {
            let delta_value = match component {
                0 => delta.scale.x,
                1 => delta.scale.y,
                _ => delta.scale.z,
            };
            let current = match component {
                0 => out.scale.x,
                1 => out.scale.y,
                _ => out.scale.z,
            };
            let factor = scale_lerp_one(delta_value, weight);
            let multiplied = current * factor;
            let next = if multiplied.is_finite() {
                multiplied
            } else {
                counters.scale_guards = counters.scale_guards.saturating_add(1);
                current
            };
            match component {
                0 => out.scale.x = next,
                1 => out.scale.y = next,
                _ => out.scale.z = next,
            }
        }
    } else {
        let amount = -weight;
        out.translation = out.translation.sub(delta.translation.scale(amount));
        let q_rot = Quat::new(
            q_delta.x * amount,
            q_delta.y * amount,
            q_delta.z * amount,
            (q_delta.w - 1.0) * amount + 1.0,
        )
        .normalize_or(Quat::IDENTITY);
        let product = out.rotation.mul(q_rot.conjugate());
        out.rotation = if product.length_sq() > NORMALIZE_EPSILON_SQ {
            product.normalize_or(out.rotation)
        } else {
            out.rotation
        };
        for component in 0..3 {
            let delta_value = match component {
                0 => delta.scale.x,
                1 => delta.scale.y,
                _ => delta.scale.z,
            };
            let current = match component {
                0 => out.scale.x,
                1 => out.scale.y,
                _ => out.scale.z,
            };
            let denominator = scale_lerp_one(delta_value, amount);
            let next = if denominator.abs() < MIN_ADDITIVE_SCALE_DENOM
                || !denominator.is_finite()
            {
                counters.scale_guards = counters.scale_guards.saturating_add(1);
                current
            } else {
                let divided = current / denominator;
                if divided.is_finite() {
                    divided
                } else {
                    counters.scale_guards = counters.scale_guards.saturating_add(1);
                    current
                }
            };
            match component {
                0 => out.scale.x = next,
                1 => out.scale.y = next,
                _ => out.scale.z = next,
            }
        }
    }
}
