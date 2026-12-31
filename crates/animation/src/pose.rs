//! Local pose buffers in SoA4 layout, local-to-model traversal and scratch
//! buffers for palette construction.

use std::ops::Range;

use crate::error::{Error, RigError};
use crate::math::{Mat4, Transform, Transformx4, local_matrix};
use crate::rig::Rig;
use crate::skin::SkinPalette;

#[derive(Clone, Debug, PartialEq)]
pub struct Pose {
    joint_count: usize,
    blocks: Vec<Transformx4>,
    valid: Vec<u64>,
}

impl Pose {
    pub fn new(joint_count: usize) -> Self {
        let blocks = vec![Transformx4::IDENTITY; joint_count.div_ceil(4)];
        let valid = vec![0u64; joint_count.div_ceil(64)];
        Self {
            joint_count,
            blocks,
            valid,
        }
    }

    pub fn from_rest(rig: &Rig) -> Self {
        let joint_count = rig.joint_count();
        let mut pose = Self::new(joint_count);
        pose.fill_rest(rig);
        pose
    }

    pub fn joint_count(&self) -> usize {
        self.joint_count
    }

    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn blocks(&self) -> &[Transformx4] {
        &self.blocks
    }

    pub fn blocks_mut(&mut self) -> &mut [Transformx4] {
        &mut self.blocks
    }

    pub fn valid_bits(&self) -> &[u64] {
        &self.valid
    }

    pub fn is_valid(&self, joint: usize) -> bool {
        if joint >= self.joint_count {
            return false;
        }
        match self.valid.get(joint / 64) {
            Some(word) => (word >> (joint % 64)) & 1 != 0,
            None => false,
        }
    }

    pub fn joint(&self, joint: usize) -> Option<Transform> {
        if joint >= self.joint_count {
            return None;
        }
        let block = self.blocks.get(joint / 4)?;
        Some(block.lane(joint % 4))
    }

    pub fn set_joint(&mut self, joint: usize, transform: Transform) -> bool {
        if joint >= self.joint_count {
            return false;
        }
        let block_index = joint / 4;
        let lane = joint % 4;
        if let Some(block) = self.blocks.get_mut(block_index) {
            block.set_lane(lane, transform);
        } else {
            return false;
        }
        if let Some(word) = self.valid.get_mut(joint / 64) {
            *word |= 1u64 << (joint % 64);
        }
        true
    }

    pub(crate) fn mark_joint_valid(&mut self, joint: usize) {
        if joint < self.joint_count
            && let Some(word) = self.valid.get_mut(joint / 64)
        {
            *word |= 1u64 << (joint % 64);
        }
    }

    pub fn clear_valid(&mut self) {
        for word in &mut self.valid {
            *word = 0;
        }
    }

    pub fn mark_all_valid(&mut self) {
        for word in &mut self.valid {
            *word = 0;
        }
        let full_words = self.joint_count / 64;
        for word in self.valid.iter_mut().take(full_words) {
            *word = u64::MAX;
        }
        let remainder = self.joint_count % 64;
        if remainder != 0
            && let Some(word) = self.valid.get_mut(full_words)
        {
            *word = (1u64 << remainder) - 1;
        }
    }

    pub fn fill_rest(&mut self, rig: &Rig) -> bool {
        if self.joint_count != rig.joint_count() || self.blocks.len() != rig.block_count() {
            return false;
        }
        if self.blocks.len() != rig.rest_blocks().len() {
            return false;
        }
        self.blocks.copy_from_slice(rig.rest_blocks());
        self.mark_all_valid();
        true
    }

    pub fn copy_from(&mut self, other: &Pose) -> bool {
        if self.joint_count != other.joint_count
            || self.blocks.len() != other.blocks.len()
            || self.valid.len() != other.valid.len()
        {
            return false;
        }
        self.blocks.copy_from_slice(&other.blocks);
        self.valid.copy_from_slice(&other.valid);
        true
    }

    pub fn swap(&mut self, other: &mut Pose) {
        std::mem::swap(&mut self.joint_count, &mut other.joint_count);
        std::mem::swap(&mut self.blocks, &mut other.blocks);
        std::mem::swap(&mut self.valid, &mut other.valid);
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.blocks.capacity() * std::mem::size_of::<Transformx4>()
            + self.valid.capacity() * std::mem::size_of::<u64>()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PosePair {
    pub prev: Pose,
    pub curr: Pose,
}

impl PosePair {
    pub fn new(joint_count: usize) -> Self {
        Self {
            prev: Pose::new(joint_count),
            curr: Pose::new(joint_count),
        }
    }

    pub fn from_rest(rig: &Rig) -> Self {
        Self {
            prev: Pose::from_rest(rig),
            curr: Pose::from_rest(rig),
        }
    }

    pub fn swap_buffers(&mut self) {
        self.prev.swap(&mut self.curr);
    }

    pub fn copy_curr_to_prev(&mut self) -> bool {
        self.prev.copy_from(&self.curr)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PoseScratch {
    pub model: Vec<Mat4>,
    pub palette: SkinPalette,
}

impl PoseScratch {
    pub fn new(joint_count: usize) -> Self {
        Self {
            model: vec![Mat4::IDENTITY; joint_count],
            palette: SkinPalette::new(joint_count),
        }
    }

    pub fn from_rig(rig: &Rig) -> Self {
        Self::new(rig.joint_count())
    }

    pub fn local_to_model(&mut self, rig: &Rig, pose: &Pose, root: Mat4) -> Result<(), Error> {
        local_to_model(rig, pose, root, &mut self.model)
    }

    pub fn update_palette(&mut self, rig: &Rig) -> Result<(), Error> {
        self.palette.compute(rig, &self.model)
    }
}

pub fn local_to_model(rig: &Rig, pose: &Pose, root: Mat4, out: &mut [Mat4]) -> Result<(), Error> {
    let joint_count = rig.joint_count();
    if pose.joint_count() != joint_count {
        return Err(RigError::InvalidInput(format!(
            "pose has {} joints, rig has {joint_count}",
            pose.joint_count()
        ))
        .into());
    }
    if out.len() < joint_count {
        return Err(RigError::InvalidInput(format!(
            "model buffer has {} joints, rig has {joint_count}",
            out.len()
        ))
        .into());
    }
    local_to_model_range(rig, pose, root, 0..joint_count, out)
}

pub fn local_to_model_range(
    rig: &Rig,
    pose: &Pose,
    root: Mat4,
    range: Range<usize>,
    out: &mut [Mat4],
) -> Result<(), Error> {
    let joint_count = rig.joint_count();
    if pose.joint_count() != joint_count {
        return Err(RigError::InvalidInput(format!(
            "pose has {} joints, rig has {joint_count}",
            pose.joint_count()
        ))
        .into());
    }
    if out.len() < joint_count {
        return Err(RigError::InvalidInput(format!(
            "model buffer has {} joints, rig has {joint_count}",
            out.len()
        ))
        .into());
    }
    if range.start > range.end || range.end > joint_count {
        return Err(RigError::InvalidInput(format!(
            "model range {}..{} outside 0..{joint_count}",
            range.start, range.end
        ))
        .into());
    }
    let _span = profile::span!("anim.l2m", profile::COLOR_ANIMATION);
    let root = root.sanitize();
    let blocks = pose.blocks();
    for index in range {
        let block = match blocks.get(index / 4) {
            Some(block) => block,
            None => return Err(RigError::InvalidInput("pose block is missing".to_string()).into()),
        };
        let local = local_matrix(&block.lane(index % 4));
        let model = match rig.parent(index) {
            None => {
                let raw = root.mul_raw(local);
                if raw.is_finite() { raw } else { Mat4::IDENTITY }
            }
            Some(parent) => match out.get(parent).copied() {
                Some(parent_model) if parent_model.is_finite() => {
                    let raw = parent_model.mul_raw(local);
                    if raw.is_finite() { raw } else { Mat4::IDENTITY }
                }
                Some(parent_model) => parent_model.mul(local),
                None => {
                    return Err(RigError::InvalidInput(format!(
                        "parent {parent} of joint {index} has no model matrix"
                    ))
                    .into());
                }
            },
        };
        match out.get_mut(index) {
            Some(slot) => *slot = model,
            None => {
                return Err(
                    RigError::InvalidInput(format!("model slot {index} is missing")).into(),
                );
            }
        }
    }
    Ok(())
}

pub fn local_to_model_subtree(
    rig: &Rig,
    pose: &Pose,
    root: Mat4,
    joint: usize,
    out: &mut [Mat4],
) -> Result<(), Error> {
    let range = match rig.subtree_range(joint) {
        Some(range) => range,
        None => {
            return Err(RigError::InvalidInput(format!("joint {joint} is outside the rig")).into());
        }
    };
    local_to_model_range(rig, pose, root, range, out)
}
