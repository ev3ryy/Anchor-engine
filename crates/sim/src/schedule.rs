//! System execution: fixed phases of ordered systems over the scene.
//!
//! Systems are plain function pointers, so a phase runs in a fixed order and nothing is allocated
//! while they run. A system that changes structure records it in [`scene::CommandBuffer`]; the
//! schedule applies the buffer between frame phases.

use particles::ParticleCommandBuffer;
use physics::{BodyCommand, Physics, Tick};
use scene::{CommandBuffer, Scene};

use crate::{AnimationTick, ParticleTick, Resources};

/// Fixed tick phases. The order is part of the simulation contract and never depends on
/// registration order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TickPhase {
    Input,
    Movement,
    Actions,
    PostStep,
    Rules,
}

impl TickPhase {
    pub const ALL: [Self; 5] = [
        Self::Input,
        Self::Movement,
        Self::Actions,
        Self::PostStep,
        Self::Rules,
    ];

    fn index(self) -> usize {
        match self {
            Self::Input => 0,
            Self::Movement => 1,
            Self::Actions => 2,
            Self::PostStep => 3,
            Self::Rules => 4,
        }
    }
}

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

impl TickContext<'_> {
    pub fn epoch(&self) -> crate::Epoch {
        self.resources
            .get::<crate::NetState>()
            .map_or(crate::Epoch::ZERO, crate::NetState::epoch)
    }
}

type System = fn(&mut SystemContext<'_>);
type TickSystem = fn(&mut TickContext<'_>);

#[derive(Clone, Copy)]
struct TickEntry {
    system: TickSystem,
    predicted: bool,
}

/// Registered systems and their order. `Update` runs before the command buffer is applied,
/// `PostUpdate` after it; the fixed tick phases run in [`TickPhase::ALL`] order inside every tick.
pub struct Schedule {
    update: Vec<System>,
    post_update: Vec<System>,
    phases: [Vec<TickEntry>; 5],
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            update: Vec::new(),
            post_update: Vec::new(),
            phases: [Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new()],
        }
    }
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

    /// Adds a tick system to the default [`TickPhase::Rules`] phase.
    #[must_use]
    pub fn add_tick(self, system: TickSystem) -> Self {
        self.add_tick_in(TickPhase::Rules, system)
    }

    #[must_use]
    pub fn add_tick_in(mut self, phase: TickPhase, system: TickSystem) -> Self {
        self.phases[phase.index()].push(TickEntry {
            system,
            predicted: false,
        });
        self
    }

    /// Adds a tick system that is part of the client prediction whitelist.
    #[must_use]
    pub fn add_predicted_tick(self, system: TickSystem) -> Self {
        self.add_predicted_tick_in(TickPhase::Rules, system)
    }

    #[must_use]
    pub fn add_predicted_tick_in(mut self, phase: TickPhase, system: TickSystem) -> Self {
        self.phases[phase.index()].push(TickEntry {
            system,
            predicted: true,
        });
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

    /// Runs all tick systems in fixed phase order. The caller (`physics::step_with`) applies the
    /// buffer and steps the world afterwards.
    pub fn run_tick(&self, ctx: &mut TickContext<'_>) {
        for phase in &self.phases {
            for entry in phase {
                (entry.system)(ctx);
            }
        }
    }

    /// Runs only the tick systems marked as part of the prediction whitelist, in fixed phase order.
    pub fn run_predicted_tick(&self, ctx: &mut TickContext<'_>) {
        for phase in &self.phases {
            for entry in phase {
                if entry.predicted {
                    (entry.system)(ctx);
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.phases.iter().all(Vec::is_empty)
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
