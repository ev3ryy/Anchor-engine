//! Headless exact-tick world shared by the server and prediction tests.
//!
//! There is no accumulator here: [`SimWorld::step`] advances exactly one 64 Hz tick, runs the
//! project's shared simulation phases before the physics step, and writes the exact tick pose
//! back with `Physics::write_back`. The server never blends partial ticks.

use std::fmt;

use physics::{BodyCommand, Physics, PhysicsSettings, Tick, TickHook};
use scene::{CommandBuffer, Entity, Scene, TickAccess};

use crate::{
    ActionClock, AnimationSync, AnimationTick, Epoch, LagConfig, LagHistory, NetId, NetState,
    ParticleRuntime, Resources, Schedule, Simulation,
};

#[derive(Debug)]
pub enum Error {
    Physics(physics::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Physics(err) => write!(f, "sim: {err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<physics::Error> for Error {
    fn from(err: physics::Error) -> Self {
        Self::Physics(err)
    }
}

/// Registers a project's shared components in the process registry before a scene is built.
pub fn register<S: Simulation>(simulation: &S) {
    scene::with_registry_mut(|registry| simulation.register_components(registry));
}

/// One authoritative world: scene, physics, shared resources and the project's simulation.
pub struct SimWorld<S: Simulation> {
    scene: Scene,
    physics: Physics,
    resources: Resources,
    simulation: S,
    schedule: Schedule,
    particles: ParticleRuntime,
    animation: animation::Runtime,
    animation_sync: AnimationSync,
}

impl<S: Simulation> SimWorld<S> {
    /// Creates an empty world with a headless physics backend. Registers the project's components
    /// before any scene exists; calling [`register`] first as well is harmless and idempotent.
    pub fn new(simulation: S, settings: &PhysicsSettings) -> Result<Self, Error> {
        register(&simulation);
        let schedule = simulation.build_schedule();
        let mut resources = Resources::new();
        resources.insert(NetState::new());
        resources.insert(LagHistory::default());
        Ok(Self {
            scene: Scene::new(),
            physics: Physics::new(settings)?,
            resources,
            simulation,
            schedule,
            particles: ParticleRuntime::new(),
            animation: animation::Runtime::new(),
            animation_sync: AnimationSync::new(),
        })
    }

    /// Wraps a pre-built scene and syncs the physics world to it.
    pub fn with_scene(
        simulation: S,
        mut scene: Scene,
        settings: &PhysicsSettings,
    ) -> Result<Self, Error> {
        register(&simulation);
        scene.update();
        let mut physics = Physics::new(settings)?;
        physics.sync(&scene);
        let schedule = simulation.build_schedule();
        let mut resources = Resources::new();
        resources.insert(NetState::new());
        resources.insert(LagHistory::default());
        Ok(Self {
            scene,
            physics,
            resources,
            simulation,
            schedule,
            particles: ParticleRuntime::new(),
            animation: animation::Runtime::new(),
            animation_sync: AnimationSync::new(),
        })
    }

    /// Syncs physics to the current scene. Call after spawning or editing entities outside a tick.
    pub fn sync(&mut self) {
        self.scene.update();
        self.physics.sync(&self.scene);
    }

    /// Runs exactly one authoritative tick and writes exact poses back to the scene.
    pub fn step(&mut self) -> Result<Tick, Error> {
        self.step_mode(false)
    }

    /// Runs one tick with only the project's predicted systems. Used by the client prediction
    /// harness; the server always calls [`Self::step`].
    pub fn step_predicted(&mut self) -> Result<Tick, Error> {
        self.step_mode(true)
    }

    fn step_mode(&mut self, predicted: bool) -> Result<Tick, Error> {
        let tick = self.physics.tick();
        if !predicted {
            if let Some(history) = self.resources.get_mut::<LagHistory>() {
                history.begin_tick(tick.0);
            }
        }
        let Self {
            scene,
            physics,
            resources,
            simulation: _,
            schedule,
            particles,
            animation,
            animation_sync,
        } = self;
        let mut hook = SimHook {
            schedule,
            resources,
            particles,
            animation,
            animation_sync,
            predicted,
        };
        physics.step_with(scene, &mut hook)?;
        physics.write_back(scene);
        scene.update();
        if !predicted {
            if let Some(history) = self.resources.get_mut::<LagHistory>() {
                history.commit_tick(tick.0);
            }
        }
        Ok(tick)
    }

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    pub fn scene_mut(&mut self) -> &mut Scene {
        &mut self.scene
    }

    pub fn physics(&self) -> &Physics {
        &self.physics
    }

    pub fn physics_mut(&mut self) -> &mut Physics {
        &mut self.physics
    }

    pub fn resources(&self) -> &Resources {
        &self.resources
    }

    pub fn resources_mut(&mut self) -> &mut Resources {
        &mut self.resources
    }

    pub fn simulation(&self) -> &S {
        &self.simulation
    }

    pub fn simulation_mut(&mut self) -> &mut S {
        &mut self.simulation
    }

    pub fn particles(&self) -> &ParticleRuntime {
        &self.particles
    }

    pub fn particles_mut(&mut self) -> &mut ParticleRuntime {
        &mut self.particles
    }

    pub fn animation(&self) -> &animation::Runtime {
        &self.animation
    }

    pub fn animation_mut(&mut self) -> &mut animation::Runtime {
        &mut self.animation
    }

    pub fn animation_sync(&self) -> &AnimationSync {
        &self.animation_sync
    }

    pub fn animation_sync_mut(&mut self) -> &mut AnimationSync {
        &mut self.animation_sync
    }

    /// Current world epoch.
    pub fn epoch(&self) -> Epoch {
        self.resources
            .get::<NetState>()
            .map_or(Epoch::ZERO, NetState::epoch)
    }

    /// Assigns or returns the entity's network id in the current epoch.
    pub fn assign_net_id(&mut self, entity: Entity) -> Option<NetId> {
        self.resources.get_mut::<NetState>()?.assign(entity)
    }

    /// Restores a specific network id in the current epoch.
    pub fn insert_net_id(&mut self, id: NetId, entity: Entity) -> bool {
        self.resources
            .get_mut::<NetState>()
            .is_some_and(|state| state.insert(id, entity))
    }

    /// Assigns a pre-authored network id without moving the dynamic allocator cursor.
    pub fn insert_reserved_net_id(&mut self, id: NetId, entity: Entity) -> bool {
        self.resources
            .get_mut::<NetState>()
            .is_some_and(|state| state.insert_reserved(id, entity))
    }

    pub fn net_id(&self, entity: Entity) -> Option<NetId> {
        self.resources.get::<NetState>()?.net_id(entity)
    }

    pub fn entity_of(&self, id: NetId) -> Option<Entity> {
        self.resources.get::<NetState>()?.entity(id)
    }

    /// Advances the world epoch; all previous `NetId`s stop resolving and lag history clears.
    pub fn next_epoch(&mut self) -> Epoch {
        if let Some(history) = self.resources.get_mut::<LagHistory>() {
            history.clear();
        }
        if let Some(clock) = self.resources.get_mut::<ActionClock>() {
            clock.clear();
        }
        self.resources
            .get_or_insert_with(NetState::new)
            .next_epoch()
    }

    /// Configures the world's lag-compensation ring. Called by the server host from its config.
    pub fn configure_lag(&mut self, config: LagConfig) {
        self.resources
            .get_or_insert_with(LagHistory::default)
            .set_config(config);
    }

    pub fn lag_history(&self) -> Option<&LagHistory> {
        self.resources.get::<LagHistory>()
    }

    pub fn lag_history_mut(&mut self) -> Option<&mut LagHistory> {
        self.resources.get_mut::<LagHistory>()
    }

    /// Deterministic hash over scene, physics, tick, epoch and deterministic subsystems.
    pub fn state_hash(&self) -> u64 {
        let mut hasher = crate::StateHasher::new();
        hasher.write_u64(crate::state_hash(&self.scene, Some(&self.physics)));
        hasher.write_u64(self.physics.tick().0);
        hasher.write_u32(self.epoch().0);
        hasher.write_u64(self.particles.state_hash());
        hasher.write_u64(self.animation.state_hash());
        hasher.finish()
    }
}

struct SimHook<'a> {
    schedule: &'a Schedule,
    resources: &'a mut Resources,
    particles: &'a mut ParticleRuntime,
    animation: &'a mut animation::Runtime,
    animation_sync: &'a mut AnimationSync,
    predicted: bool,
}

impl TickHook for SimHook<'_> {
    fn tick(
        &mut self,
        sim: &physics::SimView<'_>,
        scene: TickAccess<'_>,
        commands: &mut CommandBuffer,
        out: &mut Vec<BodyCommand>,
    ) {
        let tick = sim.tick.0;
        self.particles.step_tick(tick, &scene);
        self.animation_sync
            .sync_scene_and_step(tick, &scene, Some(sim.physics), self.animation);
        let (particles, particle_commands) = self.particles.tick_view();
        let animation = AnimationTick::new(self.animation);
        let mut ctx = crate::TickContext {
            tick: sim.tick,
            physics: sim.physics,
            scene,
            resources: self.resources,
            commands,
            out,
            particles,
            particle_commands,
            animation,
        };
        if self.predicted {
            self.schedule.run_predicted_tick(&mut ctx);
        } else {
            self.schedule.run_tick(&mut ctx);
        }
    }
}
