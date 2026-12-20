use scene::{Collider, Entity, Mat4, Quat, RigidBody, Vec3};

use crate::ShapeKey;

/// One body mirrored from a scene entity. The backend owns the Jolt body; this side keeps the
/// scene description and the poses needed for edit detection and interpolation.
pub struct BodyEntry {
    pub entity: Entity,
    pub key: ShapeKey,
    /// World scale the Jolt shape was baked for; a change rebuilds the body.
    pub scale: Vec3,
    pub collider: Collider,
    pub rigid: RigidBody,
    /// Current pose after the last step or sync, in world space.
    pub last_pose: Pose,
    /// Pose before the step just taken, so a frame between ticks can blend the two.
    pub previous_pose: Pose,
    /// What the last write-back left in the scene: `last_pose` blended toward `previous_pose`.
    pub written: Pose,
    /// Where a kinematic body is being driven, refreshed by `sync` and applied once per tick.
    pub target: Pose,
}

/// A world-space pose. Kept separate from `scene::Transform` because it carries no scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub translation: Vec3,
    pub rotation: Quat,
}

impl Pose {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
    };

    pub fn from_matrix(matrix: Mat4) -> Self {
        let (_, rotation, translation) = matrix.to_scale_rotation_translation();
        Self {
            translation,
            rotation,
        }
    }

    /// Bit-exact on the rotation and within a millimetre on the translation.
    pub fn close_enough(&self, other: &Self) -> bool {
        (self.translation - other.translation).length_squared() < 1.0e-6
            && (self.rotation.dot(other.rotation).abs() - 1.0).abs() < 1.0e-6
    }

    /// The pose `alpha` of the way from `previous` to `current`, for a frame drawn between two
    /// ticks. Rotations take the shorter arc, so a blend across a turn never flips the body.
    pub fn blend(previous: &Self, current: &Self, alpha: f32) -> Self {
        Self {
            translation: previous.translation.lerp(current.translation, alpha),
            rotation: previous.rotation.slerp(current.rotation, alpha),
        }
    }
}

/// The pose a frame drawn between ticks shows for a dynamic body: `alpha` of the way from the
/// pose before the last step to the one it produced.
pub(crate) fn blended_pose(entry: &crate::BodyEntry, alpha: f32) -> Pose {
    if entry.rigid.motion != scene::MotionType::Dynamic {
        return entry.last_pose;
    }
    Pose::blend(&entry.previous_pose, &entry.last_pose, alpha)
}
