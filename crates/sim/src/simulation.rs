//! The shared simulation contract and the server control boundary.

use physics::{Physics, Tick};
use scene::{Registry, Scene};

use crate::{Epoch, InputCommand, Schedule};

/// Shared deterministic simulation of a project, compiled into both the server and the client.
///
/// The project describes its phases and systems once; the server runs all of them, the client
/// runs only systems explicitly marked predicted in the schedule. A `Simulation` is stateless
/// outside [`crate::Resources`] and scene components, so the same value can drive both sides.
pub trait Simulation: Sized + 'static {
    /// Project-defined command carried by input packets and fed to the shared tick.
    type Command: InputCommand;

    /// Registers project components before the first scene exists. Idempotent.
    fn register_components(&self, registry: &mut Registry) {
        let _ = registry;
    }

    /// Builds the fixed tick phases. Systems are placed in explicit [`crate::TickPhase`] order and
    /// registration order inside a phase; the schedule never depends on runtime iteration order.
    fn build_schedule(&self) -> Schedule {
        Schedule::new()
    }
}

/// Read-only authoritative state at a tick boundary handed to the non-tick server rules layer.
pub struct TickBoundary<'a> {
    pub tick: Tick,
    pub epoch: Epoch,
    pub scene: &'a Scene,
    pub physics: &'a Physics,
}

/// Server-only rules outside the fixed tick: match state, Lua bridge, administration. It reads
/// immutable tick-boundary state and queues control work for a later boundary; it never runs
/// inside the simulation tick.
pub trait ServerGame: 'static {
    fn register_components(&self, registry: &mut Registry) {
        let _ = registry;
    }

    fn on_tick(&mut self, boundary: &TickBoundary<'_>) {
        let _ = boundary;
    }
}
