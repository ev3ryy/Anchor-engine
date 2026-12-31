//! Two-bone and aim IK solvers with deterministic, NaN-free degenerate handling.

use crate::det_math::{acos, TAU};
use crate::error::{Error, RuntimeError};
use crate::math::{
    Mat4, Quat, Transform, Vec3, affine_inverse, quat_from_axis_angle, quat_from_cos_angle,
    quat_from_vectors,
};
use crate::pose::{Pose, local_to_model_subtree};
use crate::rig::Rig;

const EPSILON_SQ: f32 = 1e-12;
const AXIS_TOLERANCE: f32 = 1e-3;
const ZERO_LENGTH: f32 = 1e-6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwoBoneIk {
    pub start: u16,
    pub mid: u16,
    pub end: u16,
    /// Target position in animator model space.
    pub target: Vec3,
    /// Pole direction in animator model space.
    pub pole: Vec3,
    /// Unit bend axis in the mid joint's local space.
    pub mid_axis: Vec3,
    pub soften: f32,
    pub twist: f32,
    pub weight: f32,
}

impl TwoBoneIk {
    pub fn new(start: u16, mid: u16, end: u16, target: Vec3, pole: Vec3, mid_axis: Vec3) -> Self {
        Self {
            start,
            mid,
            end,
            target,
            pole,
            mid_axis,
            soften: 1.0,
            twist: 0.0,
            weight: 1.0,
        }
    }

    pub fn joint(&self) -> u16 {
        self.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AimIk {
    pub joint: u16,
    /// Unit forward axis in the joint's local space.
    pub forward: Vec3,
    /// Offset point in the joint's local space (for example a muzzle).
    pub offset: Vec3,
    /// Target position in animator model space.
    pub target: Vec3,
    /// Local up direction used to roll the joint towards the pole.
    pub up: Vec3,
    /// Pole direction in animator model space.
    pub pole: Vec3,
    pub twist: f32,
    pub weight: f32,
}

impl AimIk {
    pub fn new(joint: u16, forward: Vec3, target: Vec3) -> Self {
        Self {
            joint,
            forward,
            offset: Vec3::ZERO,
            target,
            up: Vec3::Y,
            pole: Vec3::X,
            twist: 0.0,
            weight: 1.0,
        }
    }

    pub fn joint(&self) -> u16 {
        self.joint
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IkConstraint {
    TwoBone(TwoBoneIk),
    Aim(AimIk),
}

impl IkConstraint {
    pub fn joint(&self) -> u16 {
        match self {
            Self::TwoBone(constraint) => constraint.joint(),
            Self::Aim(constraint) => constraint.joint(),
        }
    }

    pub fn weight(&self) -> f32 {
        match self {
            Self::TwoBone(constraint) => constraint.weight,
            Self::Aim(constraint) => constraint.weight,
        }
    }

    pub fn set_weight(&mut self, weight: f32) {
        match self {
            Self::TwoBone(constraint) => constraint.weight = weight,
            Self::Aim(constraint) => constraint.weight = weight,
        }
    }

    pub fn is_finite(&self) -> bool {
        match self {
            Self::TwoBone(constraint) => {
                constraint.target.is_finite()
                    && constraint.pole.is_finite()
                    && constraint.mid_axis.is_finite()
                    && constraint.soften.is_finite()
                    && constraint.twist.is_finite()
                    && constraint.weight.is_finite()
            }
            Self::Aim(constraint) => {
                constraint.forward.is_finite()
                    && constraint.offset.is_finite()
                    && constraint.target.is_finite()
                    && constraint.up.is_finite()
                    && constraint.pole.is_finite()
                    && constraint.twist.is_finite()
                    && constraint.weight.is_finite()
            }
        }
    }

    pub fn clamped(mut self) -> Self {
        match &mut self {
            Self::TwoBone(constraint) => {
                if !constraint.weight.is_finite() {
                    constraint.weight = 0.0;
                }
                if !constraint.twist.is_finite() {
                    constraint.twist = 0.0;
                }
                if !constraint.soften.is_finite() {
                    constraint.soften = 1.0;
                }
                constraint.weight = constraint.weight.clamp(0.0, 1.0);
                constraint.twist = constraint.twist.clamp(-TAU, TAU);
                constraint.soften = constraint.soften.clamp(0.0, 1.0);
            }
            Self::Aim(constraint) => {
                if !constraint.weight.is_finite() {
                    constraint.weight = 0.0;
                }
                if !constraint.twist.is_finite() {
                    constraint.twist = 0.0;
                }
                constraint.weight = constraint.weight.clamp(0.0, 1.0);
                constraint.twist = constraint.twist.clamp(-TAU, TAU);
            }
        }
        self
    }

    pub fn validate(&self, rig: &Rig) -> Result<(), RuntimeError> {
        if !self.is_finite() {
            return Err(RuntimeError::NonFinite("ik constraint".to_string()));
        }
        let joint_count = rig.joint_count();
        match self {
            Self::TwoBone(constraint) => {
                for (label, joint) in [
                    ("start", constraint.start),
                    ("mid", constraint.mid),
                    ("end", constraint.end),
                ] {
                    if joint as usize >= joint_count {
                        return Err(RuntimeError::InvalidInput(format!(
                            "ik two-bone {label} joint {joint} is outside joint_count {joint_count}"
                        )));
                    }
                }
                let start = constraint.start as usize;
                let mid = constraint.mid as usize;
                let end = constraint.end as usize;
                let start_range = rig.subtree_range(start).ok_or_else(|| {
                    RuntimeError::InvalidInput(format!("ik start joint {start} is outside rig"))
                })?;
                let mid_range = rig.subtree_range(mid).ok_or_else(|| {
                    RuntimeError::InvalidInput(format!("ik mid joint {mid} is outside rig"))
                })?;
                if !(start < mid && mid < end && mid < start_range.end && end < mid_range.end) {
                    return Err(RuntimeError::InvalidInput(format!(
                        "ik joints start {start}, mid {mid}, end {end} are not an ancestor chain"
                    )));
                }
                if !valid_unit_axis(constraint.mid_axis) {
                    return Err(RuntimeError::InvalidInput(
                        "ik mid_axis must be a normalized finite vector".to_string(),
                    ));
                }
            }
            Self::Aim(constraint) => {
                if constraint.joint as usize >= joint_count {
                    return Err(RuntimeError::InvalidInput(format!(
                        "ik aim joint {} is outside joint_count {joint_count}",
                        constraint.joint
                    )));
                }
                if !valid_unit_axis(constraint.forward) {
                    return Err(RuntimeError::InvalidInput(
                        "ik forward must be a normalized finite vector".to_string(),
                    ));
                }
            }
        }
        Ok(())
    }
}

fn valid_unit_axis(axis: Vec3) -> bool {
    if !axis.is_finite() {
        return false;
    }
    let len_sq = axis.length_sq();
    len_sq > EPSILON_SQ && (len_sq - 1.0).abs() <= AXIS_TOLERANCE
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TwoBoneIkOutput {
    pub start_correction: Quat,
    pub mid_correction: Quat,
    pub reached: bool,
}

impl TwoBoneIkOutput {
    const IDENTITY: Self = Self {
        start_correction: Quat::IDENTITY,
        mid_correction: Quat::IDENTITY,
        reached: false,
    };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AimIkOutput {
    pub correction: Quat,
    pub reached: bool,
}

impl AimIkOutput {
    const IDENTITY: Self = Self {
        correction: Quat::IDENTITY,
        reached: false,
    };
}

fn clamp_unit(value: f32) -> f32 {
    if !value.is_finite() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

fn normalize_weighted(correction: Quat, weight: f32) -> Quat {
    let weight = clamp_unit(weight);
    if weight >= 1.0 {
        return correction.positive_w();
    }
    let to = correction.positive_w();
    let from = Quat::IDENTITY;
    Quat::new(
        (to.x - from.x) * weight + from.x,
        (to.y - from.y) * weight + from.y,
        (to.z - from.z) * weight + from.z,
        (to.w - from.w) * weight + from.w,
    )
    .normalize_or(Quat::IDENTITY)
}

pub fn solve_two_bone_ik(models: &[Mat4], constraint: &TwoBoneIk) -> TwoBoneIkOutput {
    if !constraint.target.is_finite()
        || !constraint.pole.is_finite()
        || !constraint.mid_axis.is_finite()
        || !constraint.soften.is_finite()
        || !constraint.twist.is_finite()
        || !constraint.weight.is_finite()
    {
        return TwoBoneIkOutput::IDENTITY;
    }
    let weight = clamp_unit(constraint.weight);
    let twist = constraint.twist.clamp(-TAU, TAU);
    let soften = clamp_unit(constraint.soften);
    if !(weight > 0.0) || !valid_unit_axis(constraint.mid_axis) {
        return TwoBoneIkOutput::IDENTITY;
    }
    let (Some(&ms), Some(&mm), Some(&me)) = (
        models.get(constraint.start as usize),
        models.get(constraint.mid as usize),
        models.get(constraint.end as usize),
    ) else {
        return TwoBoneIkOutput::IDENTITY;
    };
    let Some(inv_s) = affine_inverse(ms) else {
        return TwoBoneIkOutput::IDENTITY;
    };
    let Some(inv_m) = affine_inverse(mm) else {
        return TwoBoneIkOutput::IDENTITY;
    };

    let pos_s = ms.transform_point(Vec3::ZERO);
    let pos_m = mm.transform_point(Vec3::ZERO);
    let pos_e = me.transform_point(Vec3::ZERO);
    let start_mid_ss = inv_s.transform_point(pos_m);
    let end_ss = inv_s.transform_point(pos_e);
    let mid_end_ss = end_ss.sub(start_mid_ss);
    let l1 = start_mid_ss.length();
    let l2 = mid_end_ss.length();
    let l0 = end_ss.length();
    let t_ss = inv_s.transform_point(constraint.target);
    let d = t_ss.length();
    let pole_ss = inv_s.transform_vector(constraint.pole);
    let start_mid_ms = inv_m.transform_point(pos_s).neg();
    let mid_end_ms = inv_m.transform_point(pos_e);
    if !(l1 > ZERO_LENGTH) || !(l2 > ZERO_LENGTH) || !(d > ZERO_LENGTH) {
        return TwoBoneIkOutput::IDENTITY;
    }

    let chain_len = l1 + l2;
    let da = chain_len * soften;
    let ds = chain_len - da;
    let (d_eff, t_eff_ss) = if d > da && d > 0.0 && ds > 0.0 {
        let alpha = (d - da) / ds;
        let ratio = 3.0 / (alpha + 3.0);
        let ratio = ratio * ratio;
        let ratio = ratio * ratio;
        let d_eff = da + ds - ds * ratio;
        (d_eff, t_ss.scale(d_eff / d))
    } else {
        (d, t_ss)
    };
    let diff = (l1 - l2).abs();
    let local_reached = d <= da && d > diff;
    let reached = local_reached && weight >= 1.0;

    let l1_sq = l1 * l1;
    let l2_sq = l2 * l2;
    let denom = 2.0 * l1 * l2;
    let cos_new = ((l1_sq + l2_sq - d_eff * d_eff) / denom).clamp(-1.0, 1.0);
    let cos_init = ((l1_sq + l2_sq - l0 * l0) / denom).clamp(-1.0, 1.0);
    let beta_new = acos(cos_new);
    let beta_init = acos(cos_init);
    let flip = start_mid_ms
        .cross(constraint.mid_axis)
        .dot(mid_end_ms)
        < 0.0;
    let beta_signed_init = if flip { -beta_init } else { beta_init };
    let mid_correction =
        quat_from_axis_angle(constraint.mid_axis, beta_new - beta_signed_init);

    let t_eff_len_sq = t_eff_ss.length_sq();
    if !(t_eff_len_sq > EPSILON_SQ) {
        return TwoBoneIkOutput::IDENTITY;
    }
    let rotated_mid_end_ms = mm.transform_vector(
        mid_correction.transform_vector(mid_end_ms),
    );
    let mid_end_ss_final = inv_s.transform_vector(rotated_mid_end_ms);
    let start_end_ss_final = start_mid_ss.add(mid_end_ss_final);
    let end_to_target = quat_from_vectors(start_end_ss_final, t_eff_ss);

    let ref_normal = t_eff_ss.cross(pole_ss);
    let mid_axis_ss = inv_s.transform_vector(mm.transform_vector(constraint.mid_axis));
    let joint_normal = end_to_target.transform_vector(mid_axis_ss);
    let ref_normal_sq = ref_normal.length_sq();
    let joint_normal_sq = joint_normal.length_sq();
    if !(ref_normal_sq > EPSILON_SQ) || !(joint_normal_sq > EPSILON_SQ) {
        return TwoBoneIkOutput::IDENTITY;
    }
    let ref_normal_n = ref_normal.normalize_or(Vec3::Z);
    let joint_normal_n = joint_normal.normalize_or(Vec3::Z);
    let cos_angle = ref_normal_n.dot(joint_normal_n).clamp(-1.0, 1.0);
    let axis_t = t_eff_ss.normalize_or(Vec3::X);
    let axis_flipped = if joint_normal.dot(pole_ss) < 0.0 {
        axis_t.neg()
    } else {
        axis_t
    };
    let rotate_plane = quat_from_cos_angle(axis_flipped, cos_angle);
    let twist_q = if twist != 0.0 {
        quat_from_axis_angle(axis_t, twist)
    } else {
        Quat::IDENTITY
    };
    let start_correction = twist_q.mul(rotate_plane).mul(end_to_target);

    TwoBoneIkOutput {
        start_correction: normalize_weighted(start_correction, weight),
        mid_correction: normalize_weighted(mid_correction, weight),
        reached,
    }
}

pub fn solve_aim_ik(models: &[Mat4], constraint: &AimIk) -> AimIkOutput {
    if !constraint.forward.is_finite()
        || !constraint.offset.is_finite()
        || !constraint.target.is_finite()
        || !constraint.up.is_finite()
        || !constraint.pole.is_finite()
        || !constraint.twist.is_finite()
        || !constraint.weight.is_finite()
    {
        return AimIkOutput::IDENTITY;
    }
    if !valid_unit_axis(constraint.forward) {
        return AimIkOutput::IDENTITY;
    }
    let Some(&joint_model) = models.get(constraint.joint as usize) else {
        return AimIkOutput::IDENTITY;
    };
    let Some(inv_j) = affine_inverse(joint_model) else {
        return AimIkOutput::IDENTITY;
    };
    let weight = clamp_unit(constraint.weight);
    let twist = constraint.twist.clamp(-TAU, TAU);
    let target_js = inv_j.transform_point(constraint.target);
    let r2 = target_js.length_sq();
    let ao = constraint.forward.dot(constraint.offset);
    let offset_len_sq = constraint.offset.length_sq();
    let ac2 = (offset_len_sq - ao * ao).max(0.0);
    if !r2.is_finite() || !ac2.is_finite() {
        return AimIkOutput::IDENTITY;
    }
    if ac2 > r2 {
        return AimIkOutput::IDENTITY;
    }
    let ai = (r2 - ac2).max(0.0).sqrt();
    let offsetted_forward = constraint
        .offset
        .add(constraint.forward.scale(ai - ao));
    let offsetted_len_sq = offsetted_forward.length_sq();
    if !(r2 > EPSILON_SQ) || !(offsetted_len_sq > EPSILON_SQ) {
        return AimIkOutput::IDENTITY;
    }
    let align_js = quat_from_vectors(offsetted_forward, target_js);
    let corrected_up_js = align_js.transform_vector(constraint.up);
    let pole_js = inv_j.transform_vector(constraint.pole);
    let ref_normal_js = pole_js.cross(target_js);
    let joint_normal_js = corrected_up_js.cross(target_js);
    let ref_normal_sq = ref_normal_js.length_sq();
    let joint_normal_sq = joint_normal_js.length_sq();
    let axis_js = target_js.scale(1.0 / r2.sqrt());
    let rotate_plane_js = if r2 > EPSILON_SQ
        && joint_normal_sq > EPSILON_SQ
        && ref_normal_sq > EPSILON_SQ
    {
        let joint_n = joint_normal_js.normalize_or(Vec3::Z);
        let ref_n = ref_normal_js.normalize_or(Vec3::Z);
        let cos_angle = joint_n.dot(ref_n).clamp(-1.0, 1.0);
        let axis_flipped = if ref_normal_js.dot(corrected_up_js) < 0.0 {
            axis_js.neg()
        } else {
            axis_js
        };
        quat_from_cos_angle(axis_flipped, cos_angle)
    } else {
        Quat::IDENTITY
    };
    let twisted = if twist != 0.0 {
        quat_from_axis_angle(axis_js, twist)
            .mul(rotate_plane_js)
            .mul(align_js)
    } else {
        rotate_plane_js.mul(align_js)
    };
    let correction = if weight < 1.0 {
        normalize_weighted(twisted, weight)
    } else {
        twisted.positive_w()
    };
    AimIkOutput {
        correction,
        reached: true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IkApplyReport {
    pub reached: bool,
}

pub fn apply_ik_constraint(
    rig: &Rig,
    pose: &mut Pose,
    models: &mut [Mat4],
    constraint: &IkConstraint,
) -> Result<IkApplyReport, Error> {
    match constraint {
        IkConstraint::TwoBone(two_bone) => {
            let output = solve_two_bone_ik(models, two_bone);
            let mut changed = false;
            if output.start_correction != Quat::IDENTITY {
                changed |= apply_local_rotation(
                    pose,
                    two_bone.start as usize,
                    output.start_correction,
                );
            }
            if output.mid_correction != Quat::IDENTITY {
                changed |= apply_local_rotation(
                    pose,
                    two_bone.mid as usize,
                    output.mid_correction,
                );
            }
            if changed {
                local_to_model_subtree(
                    rig,
                    pose,
                    Mat4::IDENTITY,
                    two_bone.start as usize,
                    models,
                )?;
            }
            Ok(IkApplyReport {
                reached: output.reached,
            })
        }
        IkConstraint::Aim(aim) => {
            let output = solve_aim_ik(models, aim);
            if output.correction != Quat::IDENTITY {
                if apply_local_rotation(pose, aim.joint as usize, output.correction) {
                    local_to_model_subtree(
                        rig,
                        pose,
                        Mat4::IDENTITY,
                        aim.joint as usize,
                        models,
                    )?;
                }
            }
            Ok(IkApplyReport {
                reached: output.reached,
            })
        }
    }
}

fn apply_local_rotation(pose: &mut Pose, joint: usize, correction: Quat) -> bool {
    let Some(current) = pose.joint(joint) else {
        return false;
    };
    let rotation = current.rotation.mul(correction).normalize_or(current.rotation);
    pose.set_joint(
        joint,
        Transform {
            translation: current.translation,
            rotation,
            scale: current.scale,
        },
    )
}
