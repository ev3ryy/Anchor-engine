use scene::{CommandBuffer, TickAccess};

use crate::{BodyCommand, Physics, Tick};

/// What a [`TickHook`] may read inside one fixed tick.
///
/// The scene handed to the hook is a [`TickAccess`]: data components are readable and writable,
/// transforms are readable only. A moving body's pose shows the last `Physics::write_back`, not
/// mid-tick state; read [`Physics`] for anything that moves.
pub struct SimView<'a> {
    pub tick: Tick,
    pub physics: &'a Physics,
    /// Weight of the coming tick in `0..1`, so a hook that straightens an interpolated frame (a
    /// camera following its capsule, say) can undo the blend and work from whole ticks.
    pub alpha: f32,
}

impl SimView<'_> {
    /// Feet position of the character attached to `entity`, as last tick left it.
    pub fn character_position(&self, entity: scene::Entity) -> Option<scene::Vec3> {
        self.physics
            .character_pose(entity)
            .map(|pose| pose.position)
    }

    /// Whether the character attached to `entity` stands on ground.
    pub fn character_on_ground(&self, entity: scene::Entity) -> Option<bool> {
        self.physics
            .character_pose(entity)
            .map(|pose| pose.on_ground)
    }

    /// The linear velocity the character attached to `entity` was last moved with.
    pub fn character_velocity(&self, entity: scene::Entity) -> Option<scene::Vec3> {
        self.physics.character_velocity(entity)
    }
}

/// Gameplay that runs inside the fixed 64 Hz step, once per tick, before the world is advanced.
///
/// `scene` reads and writes data components; body and character writes go through `out`, applied
/// in the same tick. A character moves by a `CharacterVelocity` the hook pushes for it; with none,
/// it stands still — the engine adds no gravity or acceleration of its own. Structural changes go
/// through `commands`: `step_with` applies them at the end of the tick and syncs the world before
/// it steps, so a spawned body collides that tick and a despawned one stops colliding. The hook
/// must not allocate: buffers it fills are owned by the caller and reused across ticks.
pub trait TickHook {
    fn tick(
        &mut self,
        sim: &SimView<'_>,
        scene: TickAccess<'_>,
        commands: &mut CommandBuffer,
        out: &mut Vec<BodyCommand>,
    );
}
