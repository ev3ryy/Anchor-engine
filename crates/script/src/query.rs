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
