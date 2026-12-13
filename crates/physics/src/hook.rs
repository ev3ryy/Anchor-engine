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
}

/// Gameplay that runs inside the fixed 64 Hz step, once per tick, before the world is advanced.
///
/// `scene` reads and writes data components; body writes go through `out`, applied in the same
/// tick. Structural changes go through `commands`: `step_with` applies them at the end of the
/// tick and syncs the world before it steps, so a spawned body collides that tick and a despawned
/// one stops colliding. The hook must not allocate: buffers it fills are owned by the caller and
/// reused across ticks.
pub trait TickHook {
    fn tick(
        &mut self,
        sim: &SimView<'_>,
        scene: TickAccess<'_>,
        commands: &mut CommandBuffer,
        out: &mut Vec<BodyCommand>,
    );
}
