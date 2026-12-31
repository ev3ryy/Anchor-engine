//! System execution: an ordered list of functions run over the scene, per frame or per tick.
//!
//! Systems are plain function pointers, so the run order is registration order and nothing is
//! allocated while they run. A system that changes structure records it in
//! [`scene::CommandBuffer`]; the schedule applies the buffer between phases.

use particles::ParticleCommandBuffer;
use physics::{BodyCommand, Physics, Tick};
use scene::{CommandBuffer, Scene};

use crate::{AnimationTick, ParticleTick, Resources};

/// What a per-frame system reads and writes.
pub struct SystemContext<'a> {
    pub scene: &'a mut Scene,
    pub physics: Option<&'a Physics>,
    pub resources: &'a mut Resources,
    pub commands: &'a mut CommandBuffer,
    /// Seconds since the previous frame; variable, so not for gameplay.
    pub dt: f32,
    /// The physics tick the next step will simulate.
    pub tick: u64,
    /// Frames run since the game started.
    pub frame: u64,
}

/// What a fixed-tick system reads and writes.
///
/// The scene is [`scene::TickAccess`]: data components and reads only. A body moves through
/// [`Self::out`], a structural change through [`Self::commands`] (applied at the end of this
/// tick), and a transform of a moving body through `Physics::write_back` after the last tick.
pub struct TickContext<'a> {
    pub tick: Tick,
    pub physics: &'a Physics,
    pub scene: scene::TickAccess<'a>,
    pub resources: &'a mut Resources,
    pub commands: &'a mut CommandBuffer,
    pub out: &'a mut Vec<BodyCommand>,
    /// Read-only particle events and instance statuses from this tick.
    pub particles: ParticleTick<'a>,
    /// Commands queued here apply on the next fixed tick.
    pub particle_commands: &'a mut ParticleCommandBuffer,
    /// Poses, joint matrices, events and root state computed for this tick.
    pub animation: AnimationTick<'a>,
}

type System = fn(&mut SystemContext<'_>);
type TickSystem = fn(&mut TickContext<'_>);

/// Registered systems and their order. `Update` runs before the command buffer is applied,
/// `PostUpdate` after it; the `Tick` phase runs inside every fixed tick.
#[derive(Default)]
pub struct Schedule {
    update: Vec<System>,
    post_update: Vec<System>,
    tick: Vec<TickSystem>,
}

impl Schedule {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn add_update(mut self, system: System) -> Self {
        self.update.push(system);
        self
    }

    #[must_use]
    pub fn add_post_update(mut self, system: System) -> Self {
        self.post_update.push(system);
        self
    }

    #[must_use]
    pub fn add_tick(mut self, system: TickSystem) -> Self {
        self.tick.push(system);
        self
    }

    /// Runs `Update`, applies the command buffer, runs `PostUpdate`, applies the buffer again.
    /// Each application ends with one [`Scene::update`] when anything was queued.
    pub fn run_frame(
        &self,
        scene: &mut Scene,
        physics: Option<&Physics>,
        resources: &mut Resources,
        commands: &mut CommandBuffer,
        dt: f32,
        tick: u64,
        frame: u64,
    ) {
        for system in &self.update {
            system(&mut SystemContext {
                scene: &mut *scene,
                physics,
                resources: &mut *resources,
                commands,
                dt,
                tick,
                frame,
            });
        }
        apply(scene, commands);
        for system in &self.post_update {
            system(&mut SystemContext {
                scene: &mut *scene,
                physics,
                resources: &mut *resources,
                commands,
                dt,
                tick,
                frame,
            });
        }
        apply(scene, commands);
    }

    /// Runs the tick systems in registration order. The caller (`physics::step_with`) applies
    /// the buffer and steps the world afterwards.
    pub fn run_tick(&self, ctx: &mut TickContext<'_>) {
        for system in &self.tick {
            system(ctx);
        }
    }
}

fn apply(scene: &mut Scene, commands: &mut CommandBuffer) {
    if commands.is_empty() {
        return;
    }
    let structure = commands.apply(scene);
    if structure {
        scene.update();
    }
}
