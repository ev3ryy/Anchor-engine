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
use crate::math::{Quat, Transform, Transformx4, Vec3, normalize_quat_or_finite};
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

    pub(crate) fn retained_bytes(&self) -> usize {
        self.rest.capacity() * std::mem::size_of::<Transformx4>()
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
        let _span = profile::span!("anim.blend", profile::COLOR_ANIMATION);
        self.validate(layers, &blocks, out)?;
        self.counters = BlendCounters::default();

        for block in blocks {
            let base = block * 4;
            let lane_count = self.joint_count.saturating_sub(base).min(4);
            if lane_count == 0 {
                continue;
            }
            let rest_block = match self.rest.get(block) {
                Some(value) => *value,
                None => {
                    return Err(BlendError::PoseBlockCount {
                        pose: self.rest.len(),
                        expected: self.block_count,
                    }
                    .into());
                }
            };
            let mut out_block = match out.blocks().get(block) {
                Some(value) => *value,
                None => {
                    return Err(BlendError::PoseBlockCount {
                        pose: out.block_count(),
                        expected: self.block_count,
                    }
                    .into());
                }
            };
            for layer in layers {
                if layer.additive || !(layer.weight > 0.0) {
                    continue;
                }
                if layer.mask.is_some() {
                    self.counters.partial_masks = self.counters.partial_masks.saturating_add(1);
                }
                self.counters.normal_passes = self.counters.normal_passes.saturating_add(1);
            }
            for layer in layers {
                if !layer.additive || layer.weight == 0.0 {
                    continue;
                }
                self.counters.additive_passes = self.counters.additive_passes.saturating_add(1);
            }

            let mut accums = [Transform {
                translation: Vec3::ZERO,
                rotation: Quat::ZERO,
                scale: Vec3::ZERO,
            }; 4];
            let mut totals = [0.0f32; 4];
            for layer in layers {
                if layer.additive || !(layer.weight > 0.0) {
                    continue;
                }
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
                    let accum = &mut accums[lane];
                    accum.translation = add_scaled(accum.translation, source.translation, weight);
                    accum.rotation = quat_accumulate(accum.rotation, source.rotation, weight);
                    accum.scale = add_scaled(accum.scale, source.scale, weight);
                    totals[lane] += weight;
                }
            }
            for lane in 0..lane_count {
                let rest = rest_block.lane(lane);
                let mut total_weight = totals[lane];
                let accum = &mut accums[lane];
                if !(total_weight > 0.0) {
                    *accum = rest;
                    self.counters.rest_fallbacks = self.counters.rest_fallbacks.saturating_add(1);
                } else {
                    if total_weight < self.threshold {
                        let rest_weight = self.threshold - total_weight;
                        accum.translation =
                            add_scaled(accum.translation, rest.translation, rest_weight);
                        accum.rotation = quat_accumulate(accum.rotation, rest.rotation, rest_weight);
                        accum.scale = add_scaled(accum.scale, rest.scale, rest_weight);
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
                        normalize_quat_or_finite(accum.rotation, rest.rotation)
                    };
                }
            }
            for layer in layers {
                if !layer.additive || layer.weight == 0.0 {
                    continue;
                }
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
                    apply_additive(&mut accums[lane], delta, weight, &mut self.counters);
                }
            }
            for lane in 0..lane_count {
                out_block.set_lane(lane, accums[lane]);
            }

            match out.blocks_mut().get_mut(block) {
                Some(slot) => *slot = out_block,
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

fn add_scaled(acc: Vec3, value: Vec3, weight: f32) -> Vec3 {
    let scaled = Vec3::new(value.x * weight, value.y * weight, value.z * weight);
    let out = Vec3::new(acc.x + scaled.x, acc.y + scaled.y, acc.z + scaled.z);
    if out.is_finite() {
        out
    } else {
        acc.add(value.scale(weight))
    }
}

fn sub_scaled(acc: Vec3, value: Vec3, weight: f32) -> Vec3 {
    let scaled = Vec3::new(value.x * weight, value.y * weight, value.z * weight);
    let out = Vec3::new(acc.x - scaled.x, acc.y - scaled.y, acc.z - scaled.z);
    if out.is_finite() {
        out
    } else {
        acc.sub(value.scale(weight))
    }
}

fn quat_accumulate(acc: Quat, source: Quat, weight: f32) -> Quat {
    let dot = ((acc.x * source.x + acc.y * source.y) + acc.z * source.z) + acc.w * source.w;
    if dot.is_finite() {
        let aligned = if dot < 0.0 {
            Quat::new(-source.x, -source.y, -source.z, -source.w)
        } else {
            source
        };
        let scaled = Quat::new(
            aligned.x * weight,
            aligned.y * weight,
            aligned.z * weight,
            aligned.w * weight,
        );
        let out = Quat::new(
            acc.x + scaled.x,
            acc.y + scaled.y,
            acc.z + scaled.z,
            acc.w + scaled.w,
        );
        if scaled.is_finite() && out.is_finite() {
            return out;
        }
    }
    let aligned = if acc.dot(source) < 0.0 {
        source.neg()
    } else {
        source
    };
    quat_add(acc, quat_scale(aligned, weight))
}

fn quat_mul_checked(a: Quat, b: Quat) -> Quat {
    let x = ((a.w * b.x + a.x * b.w) + a.y * b.z) - a.z * b.y;
    let y = ((a.w * b.y - a.x * b.z) + a.y * b.w) + a.z * b.x;
    let z = ((a.w * b.z + a.x * b.y) - a.y * b.x) + a.z * b.w;
    let w = ((a.w * b.w - a.x * b.x) - a.y * b.y) - a.z * b.z;
    let out = Quat::new(x, y, z, w);
    if out.is_finite() { out } else { a.mul(b) }
}

fn quat_norm_checked(q: Quat, fallback: Quat) -> Quat {
    if q.is_finite() {
        normalize_quat_or_finite(q, fallback)
    } else {
        q.normalize_or(fallback)
    }
}

fn scale_lerp_one(delta: f32, alpha: f32) -> f32 {
    finite_or((delta - 1.0) * alpha + 1.0, 1.0)
}

fn apply_additive(out: &mut Transform, delta: Transform, weight: f32, counters: &mut BlendCounters) {
    let q_delta = delta.rotation.positive_w();
    if weight > 0.0 {
        out.translation = add_scaled(out.translation, delta.translation, weight);
        let q_rot = quat_norm_checked(
            Quat::new(
                q_delta.x * weight,
                q_delta.y * weight,
                q_delta.z * weight,
                (q_delta.w - 1.0) * weight + 1.0,
            ),
            Quat::IDENTITY,
        );
        let product = quat_mul_checked(out.rotation, q_rot);
        out.rotation = if product.length_sq() > NORMALIZE_EPSILON_SQ {
            quat_norm_checked(product, out.rotation)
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
        out.translation = sub_scaled(out.translation, delta.translation, amount);
        let q_rot = quat_norm_checked(
            Quat::new(
                q_delta.x * amount,
                q_delta.y * amount,
                q_delta.z * amount,
                (q_delta.w - 1.0) * amount + 1.0,
            ),
            Quat::IDENTITY,
        );
        let product = quat_mul_checked(out.rotation, q_rot.conjugate());
        out.rotation = if product.length_sq() > NORMALIZE_EPSILON_SQ {
            quat_norm_checked(product, out.rotation)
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
