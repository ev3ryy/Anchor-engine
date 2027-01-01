use scene::{Entity, Vec3};

/// A change to a body that applies at the start of the next [`Physics::step`](crate::Physics::step),
/// before the solver runs.
///
/// A frame can cover several ticks; a command applies once, in the first of them, because
/// re-applying an impulse every tick would multiply it. Only dynamic bodies take an impulse or a
/// velocity: a static or kinematic body, or an entity with no body, is skipped without an error.
/// [`Self::CharacterVelocity`] instead targets an entity carrying a `Character`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BodyCommand {
    /// Impulse in N·s at the centre of mass. The velocity changes by `impulse / mass` and the body
    /// wakes.
    Impulse { entity: Entity, impulse: Vec3 },
    /// Impulse in N·s at a world-space point, which also spins the body.
    ImpulseAt {
        entity: Entity,
        impulse: Vec3,
        point: Vec3,
    },
    /// Sets the linear velocity in m/s, replacing whatever the body had.
    SetLinearVelocity { entity: Entity, velocity: Vec3 },
    /// Sets a character's linear velocity in m/s for the tick about to run. The engine moves the
    /// capsule by exactly this velocity; it adds no gravity and no input of its own. A character
    /// with no command this tick is given zero velocity, so it stays where it is.
    CharacterVelocity { entity: Entity, velocity: Vec3 },
    /// Resizes a character's capsule while keeping its feet at the current position. Growth that
    /// would overlap the world is rejected and the old height stays.
    CharacterHeight { entity: Entity, height: f32 },
}
