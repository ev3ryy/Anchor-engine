use scene::Scene;

use crate::{BodyCommand, Physics, Tick};

/// What a [`TickHook`] may read inside one fixed tick.
///
/// The scene is the frame's snapshot, not the mid-tick state: physics writes body poses back only
/// after the last tick of a frame. Deterministic hooks must not rely on scene poses changing
/// between ticks; read [`Physics`] for anything that moves.
pub struct SimView<'a> {
    pub tick: Tick,
    pub physics: &'a Physics,
    pub scene: &'a Scene,
}

/// Gameplay that runs inside the fixed 64 Hz step, once per tick, before the world is advanced.
///
/// Everything a hook writes goes through [`BodyCommand`], applied in the same tick. The hook must
/// not allocate: buffers it fills are owned by the caller and reused across ticks.
pub trait TickHook {
    fn tick(&mut self, sim: &SimView<'_>, out: &mut Vec<BodyCommand>);
}
