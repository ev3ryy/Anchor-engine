use scene::{Collider, Entity, Mat4, MotionType, Quat, RigidBody, Vec3};

use crate::{Error, ShapeKey};

/// One body mirrored from a scene entity.
pub struct BodyEntry {
    pub entity: Entity,
    pub body: oxijolt::BodyId,
    pub key: ShapeKey,
    /// World scale the Jolt shape was baked for; a change rebuilds the body.
    pub scale: Vec3,
    pub collider: Collider,
    pub rigid: RigidBody,
    /// The pose physics last wrote to the scene, used to detect edits made elsewhere.
    pub last_pose: Pose,
    /// Pose before the step just taken, so a frame between ticks can blend the two.
    pub previous_pose: Pose,
    /// What the last write-back left in the scene: `last_pose` blended toward `previous_pose`.
    /// Kept apart from `last_pose` because a blend is not an edit, and `sync` compares the scene
    /// pose against this to tell an editor moving the body from an interpolated frame.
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
    ///
    /// The write path stores the pose verbatim, so only a third party (editor, undo) can move it
    /// away from `last_pose`; the tolerance absorbs the float round trip through the scene.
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

pub(crate) fn create(
    world: &mut oxijolt::PhysicsWorld,
    shape: &oxijolt::Shape,
    entity: Entity,
    collider: &Collider,
    rigid: &RigidBody,
    world_matrix: Mat4,
    object_layer: oxijolt::ObjectLayer,
) -> Result<oxijolt::BodyId, Error> {
    let pose = Pose::from_matrix(world_matrix);
    if !pose.translation.is_finite() || !pose.rotation.is_finite() {
        return Err(Error::Invalid("body pose is not finite"));
    }
    let mut settings = match rigid.motion {
        MotionType::Static => oxijolt::BodySettings::new_static(),
        MotionType::Kinematic => oxijolt::BodySettings::new_kinematic(),
        MotionType::Dynamic => oxijolt::BodySettings::new_dynamic(),
    }
    .position(crate::shape::rvec3(pose.translation))
    .rotation(crate::shape::quat(pose.rotation))
    .friction(rigid.friction)
    .restitution(rigid.restitution)
    .linear_damping(rigid.linear_damping)
    .angular_damping(rigid.angular_damping)
    .gravity_factor(rigid.gravity_factor)
    .allow_sleeping(rigid.allow_sleeping)
    .sensor(collider.sensor)
    .object_layer(object_layer)
    .user_data(entity.packed())
    .motion_quality(if rigid.continuous {
        oxijolt::MotionQuality::LinearCast
    } else {
        oxijolt::MotionQuality::Discrete
    });
    if let Some(mass) = rigid.mass {
        settings = settings.mass(mass);
    }
    Ok(world.create_body(shape, &settings)?)
}

fn object_layer(layer: scene::CollisionLayer) -> oxijolt::ObjectLayer {
    match layer {
        scene::CollisionLayer::World => oxijolt::ObjectLayer::new(0),
        scene::CollisionLayer::Prop => oxijolt::ObjectLayer::new(1),
        scene::CollisionLayer::Character => oxijolt::ObjectLayer::new(2),
    }
}

/// Object layer for a body. Static props move to the `NON_MOVING` broad phase while keeping
/// `Collider::layer` as their collision filter; a static `Character` collider is the only
/// combination left in the moving broad phase, which no scene path produces today.
pub(crate) fn layer_of(collider: &Collider, rigid: &RigidBody) -> oxijolt::ObjectLayer {
    match (rigid.motion, collider.layer) {
        (MotionType::Static, scene::CollisionLayer::Prop) => crate::STATIC_PROP_LAYER,
        (_, layer) => object_layer(layer),
    }
}

pub(crate) fn pose_of(
    world: &oxijolt::PhysicsWorld,
    body: oxijolt::BodyId,
) -> Result<Pose, Error> {
    let reference = world.body(body)?;
    Ok(Pose {
        translation: crate::shape::scene_rvec3(reference.position()),
        rotation: crate::shape::scene_quat(reference.rotation()),
    })
}

/// The pose a frame drawn between ticks shows for a dynamic body: `alpha` of the way from the
/// pose before the last step to the one it produced.
pub(crate) fn blended_pose(
    world: &oxijolt::PhysicsWorld,
    entry: &crate::BodyEntry,
    alpha: f32,
) -> Pose {
    if entry.rigid.motion != scene::MotionType::Dynamic {
        return entry.last_pose;
    }
    match pose_of(world, entry.body) {
        Ok(current) => Pose::blend(&entry.previous_pose, &current, alpha),
        Err(_) => entry.last_pose,
    }
}

