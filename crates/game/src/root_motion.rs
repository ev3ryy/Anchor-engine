//! Helpers that apply an animation tick's root-motion delta to entity movement.

use animation::RootMotionDelta;
use physics::{BodyCommand, TICK_INTERVAL};
use scene::{Entity, Quat, Vec3};

use crate::TickContext;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RootMotionApplied {
    pub velocity: Vec3,
    pub rotation: Quat,
}

fn to_scene_vec(value: animation::Vec3) -> Vec3 {
    Vec3::new(value.x, value.y, value.z)
}

fn to_scene_quat(value: animation::Quat) -> Quat {
    Quat::from_xyzw(value.x, value.y, value.z, value.w)
}

fn normalize_quat(value: Quat, fallback: Quat) -> Quat {
    if value.is_finite() && value.length_squared() > 1.0e-8 {
        value.normalize()
    } else {
        fallback
    }
}

fn mul_rotation(a: Quat, b: Quat, fallback: Quat) -> Quat {
    normalize_quat(a * b, fallback)
}

/// Converts a local root-motion delta into a horizontal character velocity in world space.
pub fn character_root_motion_velocity(delta: RootMotionDelta, entity_rotation: Quat) -> Vec3 {
    let translation = to_scene_vec(delta.translation);
    let horizontal = Vec3::new(translation.x, 0.0, translation.z);
    let rotated = normalize_quat(entity_rotation, Quat::IDENTITY) * horizontal;
    rotated / TICK_INTERVAL
}

/// Applies one root-motion delta to `entity` through the tick's normal movement channels.
///
/// A character moves by a horizontal `CharacterVelocity`; the rotation goes through a local
/// transform command. Kinematic bodies and plain entities receive the right-multiplied local
/// transform through `commands`. The animation runtime itself never writes the scene.
pub fn apply_root_motion(
    ctx: &mut TickContext<'_>,
    entity: Entity,
    delta: RootMotionDelta,
) -> RootMotionApplied {
    let translation = to_scene_vec(delta.translation);
    let rotation = to_scene_quat(delta.rotation);
    let local = ctx.scene.local(entity).unwrap_or_default();
    let world_rotation = ctx
        .scene
        .world(entity)
        .map(|matrix| matrix.to_scale_rotation_translation().1)
        .unwrap_or(local.rotation);

    let is_character = ctx
        .scene
        .has::<scene::Character>(entity)
        .unwrap_or(false);
    if is_character {
        let velocity = character_root_motion_velocity(delta, world_rotation);
        ctx.out.push(BodyCommand::CharacterVelocity { entity, velocity });
        let new_rotation = mul_rotation(local.rotation, rotation, local.rotation);
        if new_rotation != local.rotation {
            ctx.commands.set_local_rotation(entity, new_rotation);
        }
        return RootMotionApplied {
            velocity,
            rotation: new_rotation,
        };
    }

    let new_translation = local
        .translation
        .add_rotated(local.rotation, translation);
    let new_rotation = mul_rotation(local.rotation, rotation, local.rotation);
    if new_translation.is_finite() {
        ctx.commands.set_local_position(entity, new_translation);
    }
    if new_rotation != local.rotation {
        ctx.commands.set_local_rotation(entity, new_rotation);
    }
    RootMotionApplied {
        velocity: Vec3::ZERO,
        rotation: new_rotation,
    }
}

trait Vec3Ext {
    fn add_rotated(self, rotation: Quat, offset: Vec3) -> Vec3;
}

impl Vec3Ext for Vec3 {
    fn add_rotated(self, rotation: Quat, offset: Vec3) -> Vec3 {
        self + normalize_quat(rotation, Quat::IDENTITY) * offset
    }
}
