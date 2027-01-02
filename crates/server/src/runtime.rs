//! Real UDP server runtime: fixed 64 Hz authoritative ticks over a real socket.
//!
//! Network I/O runs outside the tick: packets are decrypted and routed between ticks, frames are
//! published from the exact tick pose, and the tick never waits for the socket, disk, Lua or logs.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use net::udp::UdpEndpoint;
use net::{ConnectionId, IdentityFingerprint, NetConfig, ServerIdentity};
use replication::{NetId, NetSchema, WorldDescriptor};
use scene::Entity;
use sim::{NetId as SimNetId, NetState, SimWorld, Simulation};

use crate::Error;
use crate::host::{ConnectionEvent, ReplicationConfig, ReplicationHostConfig, ReplicationServer};

pub const TICK_HZ: u64 = 64;
pub const TICK_NANOS: u64 = 1_000_000_000 / TICK_HZ;
pub const TICK_INTERVAL_MS: f64 = 1000.0 / TICK_HZ as f64;

#[derive(Clone, Debug)]
pub struct ServerRuntimeConfig {
    pub bind: SocketAddr,
    pub net: NetConfig,
    pub replication: ReplicationConfig,
    pub schema: NetSchema,
    pub world: WorldDescriptor,
}

impl ServerRuntimeConfig {
    pub fn new(bind: SocketAddr, schema: NetSchema, build_id: [u8; 32]) -> Self {
        let world = WorldDescriptor {
            epoch: replication::Epoch::ZERO,
            map_id: 1,
            content_revision: 1,
            build_id,
            schema_hash: schema.hash(),
            seed: 1,
            rules_hash: 0,
        };
        Self {
            bind,
            net: NetConfig {
                build_id,
                ..NetConfig::default()
            },
            replication: ReplicationConfig::default(),
            schema,
            world,
        }
    }
}

/// Project hooks the runtime calls outside the shared simulation tick.
///
/// `spawn_player` runs on a new encrypted session; the runtime assigns the returned entity its
/// `NetId` and binds it as the connection owner. `after_step` runs between the world step and
/// frame publication, where project rules may queue reliable/unreliable replication events.
pub trait ServerHooks<S: Simulation> {
    fn spawn_player(
        &mut self,
        _connection: ConnectionId,
        _world: &mut SimWorld<S>,
    ) -> Option<Entity> {
        None
    }

    fn despawn_player(
        &mut self,
        _connection: ConnectionId,
        _world: &mut SimWorld<S>,
        _entity: Entity,
    ) {
    }

    fn after_step(
        &mut self,
        _world: &mut SimWorld<S>,
        _host: &mut ReplicationServer<S::Command>,
        _tick: u64,
    ) -> Result<(), Error> {
        Ok(())
    }
}

struct Owner {
    connection: ConnectionId,
    entity: Entity,
    net_id: SimNetId,
}

pub struct ServerRuntime<S: Simulation, H: ServerHooks<S>> {
    world: SimWorld<S>,
    host: ReplicationServer<S::Command>,
    hooks: H,
    endpoint: UdpEndpoint,
    identity: IdentityFingerprint,
    owners: BTreeMap<u32, Owner>,
    tick: u64,
}

impl<S: Simulation, H: ServerHooks<S>> ServerRuntime<S, H> {
    pub fn new(
        config: ServerRuntimeConfig,
        identity: ServerIdentity,
        world: SimWorld<S>,
        hooks: H,
    ) -> Result<Self, Error> {
        let fingerprint = identity.fingerprint();
        let endpoint = UdpEndpoint::bind(config.bind)?;
        let host = ReplicationServer::new(
            ReplicationHostConfig {
                net: config.net,
                replication: config.replication,
                schema: config.schema,
                world: config.world,
            },
            identity,
        )?;
        Ok(Self {
            world,
            host,
            hooks,
            endpoint,
            identity: fingerprint,
            owners: BTreeMap::new(),
            tick: 0,
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, Error> {
        Ok(self.endpoint.local_addr()?)
    }

    pub fn identity(&self) -> IdentityFingerprint {
        self.identity
    }

    pub fn host(&self) -> &ReplicationServer<S::Command> {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut ReplicationServer<S::Command> {
        &mut self.host
    }

    pub fn world(&self) -> &SimWorld<S> {
        &self.world
    }

    pub fn world_mut(&mut self) -> &mut SimWorld<S> {
        &mut self.world
    }

    pub fn hooks(&self) -> &H {
        &self.hooks
    }

    pub fn hooks_mut(&mut self) -> &mut H {
        &mut self.hooks
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    pub fn owner(&self, connection: ConnectionId) -> Option<NetId> {
        self.owners
            .get(&connection.0)
            .map(|owner| NetId(owner.net_id.raw()))
    }

    /// Drains incoming datagrams, advances session state, binds new owners and flushes outgoing
    /// packets. Must be called outside the simulation tick.
    pub fn pump(&mut self, now_ms: u64) -> Result<(), Error> {
        while let Some((peer, bytes)) = self.endpoint.recv_from()? {
            self.host.handle_packet(peer, &bytes, now_ms);
        }
        self.host.update(now_ms);
        self.process_connection_events();
        self.flush_transmit(now_ms)
    }

    fn process_connection_events(&mut self) {
        while let Some(event) = self.host.pop_connection_event() {
            match event {
                ConnectionEvent::Connected { connection, .. } => {
                    let Some(entity) = self.hooks.spawn_player(connection, &mut self.world) else {
                        continue;
                    };
                    let Some(net_id) = self.world.assign_net_id(entity) else {
                        let _ = self.world.scene_mut().despawn(entity);
                        continue;
                    };
                    self.world.sync();
                    self.host
                        .bind_owner(connection, Some(NetId(net_id.raw())));
                    self.owners.insert(
                        connection.0,
                        Owner {
                            connection,
                            entity,
                            net_id,
                        },
                    );
                }
                ConnectionEvent::Disconnected { connection, .. } => {
                    if let Some(owner) = self.owners.remove(&connection.0) {
                        self.hooks
                            .despawn_player(owner.connection, &mut self.world, owner.entity);
                        if let Some(state) = self.world.resources_mut().get_mut::<NetState>() {
                            state.remove_entity(owner.entity);
                        }
                        let _ = self.world.scene_mut().despawn(owner.entity);
                        self.world.sync();
                    }
                }
            }
        }
    }

    fn flush_transmit(&mut self, now_ms: u64) -> Result<(), Error> {
        while let Some((peer, bytes)) = self.host.poll_transmit(now_ms) {
            self.endpoint.send_to(&bytes, peer)?;
        }
        Ok(())
    }

    /// Runs exactly one authoritative tick: apply queued inputs, step the shared world, run the
    /// project's post-step hook and publish the replication frame. Returns the tick that ran.
    pub fn step(&mut self, now_ms: u64) -> Result<u64, Error> {
        let tick = self.tick;
        self.host.apply_inputs(&mut self.world, tick);
        self.world.step()?;
        self.hooks
            .after_step(&mut self.world, &mut self.host, tick)?;
        self.host.publish_sim_world(&self.world, tick, now_ms)?;
        self.tick = tick.saturating_add(1);
        Ok(tick)
    }
}

/// Ticks the driver may run back to back after a scheduling stall before it resynchronises.
pub const MAX_CATCHUP_TICKS: u32 = 8;

/// Standalone real-time driver: pumps network I/O every millisecond and steps one 64 Hz tick per
/// period on an absolute schedule. A late wake-up catches up (up to [`MAX_CATCHUP_TICKS`]) instead
/// of dropping a tick: a dropped tick permanently costs one input consumption slot and lets a
/// 64 Hz client overrun the server queue.
pub fn run<S: Simulation, H: ServerHooks<S>>(
    runtime: &mut ServerRuntime<S, H>,
    max_ticks: Option<u64>,
) -> Result<(), Error> {
    let started = Instant::now();
    let period = Duration::from_nanos(TICK_NANOS);
    let mut next_tick = started + period;
    let mut ticks = 0u64;
    loop {
        let now_ms = started.elapsed().as_millis() as u64;
        runtime.pump(now_ms)?;
        let mut stepped = 0u32;
        while stepped < MAX_CATCHUP_TICKS && Instant::now() >= next_tick {
            let tick_ms = started.elapsed().as_millis() as u64;
            runtime.step(tick_ms)?;
            ticks = ticks.saturating_add(1);
            stepped = stepped.saturating_add(1);
            if max_ticks.is_some_and(|limit| ticks >= limit) {
                return Ok(());
            }
            next_tick += period;
        }
        let after = Instant::now();
        if after >= next_tick {
            // More than MAX_CATCHUP_TICKS behind: the host stalled hard (suspend, breakpoint).
            // Resynchronise the absolute schedule instead of running an unbounded burst.
            next_tick = after + period;
        } else {
            let wait = (next_tick - after).min(Duration::from_millis(1));
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }
    }
}
