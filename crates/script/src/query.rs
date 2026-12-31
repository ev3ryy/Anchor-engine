use scene::{ColliderShape, CollisionLayer, Contact, Entity, Quat, RayHit, Vec3};

use crate::Error;

/// What scripts may ask the simulation through `world`.
///
/// Implemented in `game` over `physics`, so `script` keeps its only dependency, `scene`: the
/// types crossing this boundary are `scene`'s. Results are the state of the last simulated tick;
/// scripts run before the step, so a body moved by this frame's commands is not where a query
/// reports it.
pub trait Query {
    /// Closest body along the ray, `direction` being a direction rather than a displacement.
    /// Character controllers are capsules and are hit too.
    fn raycast(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
    ) -> Result<Option<RayHit>, Error>;

    /// Every body and character capsule along the ray, appended to `out` nearest first, one hit
    /// per entity. Entries already in `out` are kept ahead of the new hits.
    fn raycast_all(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
        out: &mut Vec<RayHit>,
    ) -> Result<(), Error>;

    /// Appends the entities overlapping a sphere in ascending [`Entity`] order. Entries already
    /// in `out` are kept.
    fn overlaps_sphere(
        &self,
        center: Vec3,
        radius: f32,
        layer: Option<CollisionLayer>,
        out: &mut Vec<Entity>,
    ) -> Result<(), Error>;

    /// Contacts of the last simulated tick.
    fn contacts(&self) -> &[Contact];

    /// Linear velocity in m/s, or `None` when the entity has no simulated velocity.
    fn linear_velocity(&self, entity: Entity) -> Option<Vec3>;

    /// Angular velocity in rad/s, or `None` when the entity has no dynamic body.
    fn angular_velocity(&self, entity: Entity) -> Option<Vec3>;

    /// Whether a character controller is standing on a surface, or `None` when the entity has no
    /// character controller.
    fn character_on_ground(&self, entity: Entity) -> Option<bool>;

    /// Whether the entity's animator has finished its current clip, or `None` when no animation
    /// runtime tracks the entity.
    fn animation_finished(&self, entity: Entity) -> Option<bool>;

    /// Names of the clip events fired for `entity` on the last fixed animation tick, appended to
    /// `out`.
    fn animation_events(&self, entity: Entity, out: &mut Vec<String>);

    /// Sweeps `shape`, in `origin` and `rotation`, along `direction` for `max_distance` metres and
    /// reports the first body it meets. Character controllers are not swept.
    fn shape_cast(
        &self,
        shape: &ColliderShape,
        origin: Vec3,
        rotation: Quat,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
    ) -> Result<Option<RayHit>, Error>;
}
