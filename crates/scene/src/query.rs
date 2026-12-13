use crate::{Entity, Vec3};

/// What a ray hit: the owning entity, where it hit and how far along the ray.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    pub entity: Entity,
    /// World space, metres.
    pub point: Vec3,
    /// Outward surface normal of the obstacle in world space, unit length.
    pub normal: Vec3,
    /// Distance from the ray origin along the ray, metres.
    pub distance: f32,
}

/// A contact of one physics step. `a` and `b` are ordered by Jolt's body id, not by script
/// relevance: compare both sides against the entity a script is interested in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contact {
    pub a: Entity,
    pub b: Entity,
    /// `true` for a contact that appeared in the reported step, `false` for one that ended.
    pub began: bool,
    /// The contact involved a sensor collider, so nothing was pushed apart.
    pub sensor: bool,
}
