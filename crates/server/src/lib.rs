//! Authoritative headless server core: exact 64 Hz ticks, no window and no frame accumulator.
//!
//! The server depends only on `sim`, `scene`, `physics`, `replication` and `net`; client
//! presentation crates never enter its dependency graph.

mod host;
mod lag;
pub mod runtime;

use std::fmt;

use physics::{PhysicsSettings, Tick};
use sim::{ServerGame, SimWorld, Simulation, TickBoundary};

pub use host::{
    ConnectionEvent, ReplicationConfig, ReplicationHostConfig, ReplicationMetrics,
    ReplicationServer,
};
pub use runtime::{
    ServerHooks, ServerRuntime, ServerRuntimeConfig, TICK_HZ, TICK_INTERVAL_MS, TICK_NANOS,
};

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub physics: PhysicsSettings,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            physics: PhysicsSettings::default(),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Sim(sim::Error),
    Net(net::Error),
    Replication(replication::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sim(err) => write!(f, "server: {err}"),
            Self::Net(err) => write!(f, "server: {err}"),
            Self::Replication(err) => write!(f, "server: {err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<sim::Error> for Error {
    fn from(err: sim::Error) -> Self {
        Self::Sim(err)
    }
}

impl From<net::Error> for Error {
    fn from(err: net::Error) -> Self {
        Self::Net(err)
    }
}

impl From<replication::Error> for Error {
    fn from(err: replication::Error) -> Self {
        Self::Replication(err)
    }
}

/// One active authoritative world plus the project's shared simulation and server rule layer.
pub struct Server<S: Simulation, G: ServerGame> {
    world: SimWorld<S>,
    game: G,
    last_tick: Option<Tick>,
}

impl<S: Simulation, G: ServerGame> Server<S, G> {
    pub fn new(simulation: S, game: G, config: &ServerConfig) -> Result<Self, Error> {
        scene::with_registry_mut(|registry| game.register_components(registry));
        let world = SimWorld::new(simulation, &config.physics)?;
        Ok(Self {
            world,
            game,
            last_tick: None,
        })
    }

    pub fn with_world(world: SimWorld<S>, game: G) -> Self {
        Self {
            world,
            game,
            last_tick: None,
        }
    }

    pub fn world(&self) -> &SimWorld<S> {
        &self.world
    }

    pub fn world_mut(&mut self) -> &mut SimWorld<S> {
        &mut self.world
    }

    pub fn game(&self) -> &G {
        &self.game
    }

    pub fn game_mut(&mut self) -> &mut G {
        &mut self.game
    }

    /// The last tick simulated by [`Self::step`], if any.
    pub fn last_tick(&self) -> Option<Tick> {
        self.last_tick
    }

    /// Advances exactly one 64 Hz tick. There is no accumulator and no catch-up loop: a caller
    /// that is late skips ticks instead of queuing them.
    pub fn step(&mut self) -> Result<Tick, Error> {
        let tick = self.world.step()?;
        let boundary = TickBoundary {
            tick,
            epoch: self.world.epoch(),
            scene: self.world.scene(),
            physics: self.world.physics(),
        };
        self.game.on_tick(&boundary);
        self.last_tick = Some(tick);
        Ok(tick)
    }

    /// Runs exactly `ticks` whole ticks.
    pub fn run(&mut self, ticks: u64) -> Result<(), Error> {
        for _ in 0..ticks {
            self.step()?;
        }
        Ok(())
    }
}
