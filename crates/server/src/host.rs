//! Authoritative replication host on top of `net`: world frames, per-client baselines, delta
//! snapshots, interest filtering, budgets and events.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;

use net::congestion::TokenBucket;
use net::{Channel, ConnectionId, Priority, ServerEvent};
use replication::events::encode_event_batch;
use replication::protocol::{
    ACK_LANE, BASELINE_LANE, CONTROL_LANE, INPUT_LANE, RELIABLE_EVENT_LANE, SNAPSHOT_LANE,
};
use replication::{
    ArchetypeId, Baseline, Change, ComponentDelta, ComponentFull, ControlMessage, EntityDelta,
    EntitySpawn, Epoch, Interest, NetId, NetSchema, OwnerMode, OwnerMotion, ReplicatedEvent,
    ReplicationLimits, ResolvedSchema, Snapshot, WorldDescriptor, WorldState,
};
use scene::Scene;
use sim::{
    InputAccept, InputCommand, InputPacket, InputQueue, LagMetrics, NetState, SimWorld,
    Simulation, TickInput, ViewTime,
};

use crate::Error;
use crate::lag::{ViewTimeState, clamp_command_view_time, clamp_view_time, lag_config};

const MAX_BASELINE_CHUNK: usize = replication::protocol::MAX_BASELINE_CHUNK;

#[derive(Clone, Debug)]
pub struct ReplicationConfig {
    pub limits: ReplicationLimits,
    pub chunk_bytes: usize,
    /// Zero disables the per-client snapshot byte budget.
    pub snapshot_budget_bytes_per_sec: u64,
    pub snapshot_burst_bytes: u64,
    pub baseline_retry_ms: u64,
    pub max_baseline_ring: usize,
    pub tick_hz: u16,
    pub max_input_pending: usize,
    pub max_input_ahead: u32,
    pub missing_input_wait_ticks: u32,
    pub min_interp_delay_ticks: u8,
    pub max_interp_delay_ticks: u8,
    pub max_rewind_ms: u32,
    pub cover_guard: bool,
    pub max_ping_ms: u32,
    pub view_time_tolerance_ticks: u32,
    pub lag_history_extra_ticks: u32,
    pub max_lag_targets: usize,
    pub max_hitboxes_per_target: usize,
    pub max_lag_occluders: usize,
}

impl Default for ReplicationConfig {
    fn default() -> Self {
        Self {
            limits: ReplicationLimits::default(),
            chunk_bytes: 16 * 1024,
            snapshot_budget_bytes_per_sec: 64 * 1024,
            snapshot_burst_bytes: 96 * 1024,
            baseline_retry_ms: 1_000,
            max_baseline_ring: 128,
            tick_hz: 64,
            max_input_pending: sim::DEFAULT_MAX_INPUT_PENDING,
            max_input_ahead: sim::DEFAULT_MAX_INPUT_AHEAD,
            missing_input_wait_ticks: sim::DEFAULT_MISSING_WAIT_TICKS,
            min_interp_delay_ticks: 1,
            max_interp_delay_ticks: 16,
            max_rewind_ms: 200,
            cover_guard: true,
            max_ping_ms: 250,
            view_time_tolerance_ticks: 2,
            lag_history_extra_ticks: 64,
            max_lag_targets: 256,
            max_hitboxes_per_target: 8,
            max_lag_occluders: 128,
        }
    }
}

pub struct ReplicationHostConfig {
    pub net: net::NetConfig,
    pub replication: ReplicationConfig,
    pub schema: NetSchema,
    pub world: WorldDescriptor,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ReplicationMetrics {
    pub snapshots_sent: u64,
    pub snapshots_skipped_budget: u64,
    pub baselines_sent: u64,
    pub baseline_requests: u64,
    pub acks_received: u64,
    pub changes_sent: u64,
    pub events_sent: u64,
    pub snapshot_bytes_sent: u64,
    pub input_packets_received: u64,
    pub input_commands_received: u64,
    pub input_commands_applied: u64,
    pub input_commands_dropped: u64,
    pub input_commands_evicted: u64,
    pub input_malformed: u64,
    pub input_missing_skipped: u64,
    pub input_empty_ticks: u64,
    pub view_time_clamped: u64,
    pub lag_shots: u64,
    pub lag_hits: u64,
    pub lag_blocked_static: u64,
    pub lag_blocked_occluder: u64,
    pub cover_guard_rejections: u64,
    pub lag_max_rewind_ticks: u32,
}

/// Session lifecycle visible to the server runtime. Emitted in connection order; the runtime
/// turns these into project player entities and owner bindings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionEvent {
    Connected {
        connection: ConnectionId,
        peer: SocketAddr,
    },
    Disconnected {
        connection: ConnectionId,
        reason: net::DisconnectReason,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientPhase {
    Loading {
        epoch: Epoch,
        world_ready: bool,
    },
    AwaitBaselineAck {
        epoch: Epoch,
        baseline_id: u32,
        sent_ms: u64,
    },
    Live {
        epoch: Epoch,
    },
}

#[derive(Clone)]
struct SentSnapshot {
    state: WorldState,
    tick: u64,
}

struct ClientReplica<C: InputCommand> {
    owner: Option<NetId>,
    phase: ClientPhase,
    next_snapshot_id: u32,
    confirmed_baseline_id: u32,
    confirmed_state: WorldState,
    confirmed_tick: Option<u64>,
    delivery_interval_ticks: u32,
    sent_states: BTreeMap<u32, SentSnapshot>,
    state_order: VecDeque<u32>,
    bucket: TokenBucket,
    pending_ack: bool,
    last_progress_ms: u64,
    deferred_since: BTreeMap<NetId, u64>,
    input: InputQueue<C>,
    last_cmd_seq: u32,
    last_cmd_tick: u32,
}

impl<C: InputCommand> ClientReplica<C> {
    fn new(now_ms: u64, config: &ReplicationConfig) -> Self {
        let bucket = if config.snapshot_budget_bytes_per_sec == 0 {
            TokenBucket::unlimited()
        } else {
            TokenBucket::new(
                config.snapshot_budget_bytes_per_sec,
                config
                    .snapshot_burst_bytes
                    .max(config.snapshot_budget_bytes_per_sec),
                now_ms,
            )
        };
        Self {
            owner: None,
            phase: ClientPhase::Loading {
                epoch: Epoch::ZERO,
                world_ready: false,
            },
            next_snapshot_id: 1,
            confirmed_baseline_id: 0,
            confirmed_state: WorldState::new(),
            confirmed_tick: None,
            delivery_interval_ticks: 1,
            sent_states: BTreeMap::new(),
            state_order: VecDeque::new(),
            bucket,
            pending_ack: false,
            last_progress_ms: now_ms,
            deferred_since: BTreeMap::new(),
            input: InputQueue::with_limits(
                config.max_input_pending,
                config.max_input_ahead,
                config.missing_input_wait_ticks,
            ),
            last_cmd_seq: 0,
            last_cmd_tick: 0,
        }
    }

    fn reset_for_world(&mut self, epoch: Epoch) {
        self.phase = ClientPhase::Loading {
            epoch,
            world_ready: false,
        };
        self.confirmed_baseline_id = 0;
        self.confirmed_state = WorldState::new();
        self.confirmed_tick = None;
        self.delivery_interval_ticks = 1;
        self.sent_states.clear();
        self.state_order.clear();
        self.pending_ack = false;
        self.deferred_since.clear();
        self.input.reset();
        self.last_cmd_seq = 0;
        self.last_cmd_tick = 0;
    }

    fn store_state(&mut self, id: u32, state: WorldState, tick: u64, max_ring: usize) {
        self.sent_states.insert(id, SentSnapshot { state, tick });
        self.state_order.push_back(id);
        let max_ring = max_ring.max(1);
        while self.state_order.len() > max_ring {
            if let Some(old) = self.state_order.pop_front() {
                self.sent_states.remove(&old);
            }
        }
    }

    fn alloc_state_id(&mut self) -> u32 {
        let id = self.next_snapshot_id.max(1);
        self.next_snapshot_id = id.wrapping_add(1).max(1);
        id
    }
}

pub struct ReplicationServer<C: InputCommand> {
    net: net::Server,
    schema: ResolvedSchema,
    config: ReplicationConfig,
    world: WorldDescriptor,
    interest: Box<dyn Interest>,
    clients: BTreeMap<u32, ClientReplica<C>>,
    pending_owners: BTreeMap<u32, Option<NetId>>,
    last_frame: Option<(u64, WorldState)>,
    owner_motions: BTreeMap<NetId, OwnerMotion>,
    pending_events: Vec<(bool, ReplicatedEvent)>,
    connection_events: VecDeque<ConnectionEvent>,
    next_event_id: u32,
    metrics: ReplicationMetrics,
}

impl<C: InputCommand> ReplicationServer<C> {
    pub fn new(
        config: ReplicationHostConfig,
        identity: net::ServerIdentity,
    ) -> Result<Self, Error> {
        Self::with_interest(config, identity, Box::new(replication::AllVisible))
    }

    pub fn with_interest(
        config: ReplicationHostConfig,
        identity: net::ServerIdentity,
        interest: Box<dyn Interest>,
    ) -> Result<Self, Error> {
        if config.replication.chunk_bytes == 0
            || config.replication.chunk_bytes > MAX_BASELINE_CHUNK
        {
            return Err(Error::Replication(replication::Error::Protocol(
                "invalid baseline chunk size",
            )));
        }
        if config.replication.max_baseline_ring == 0 {
            return Err(Error::Replication(replication::Error::Protocol(
                "zero baseline ring",
            )));
        }
        if config.replication.min_interp_delay_ticks > config.replication.max_interp_delay_ticks {
            return Err(Error::Replication(replication::Error::Protocol(
                "invalid interpolation delay range",
            )));
        }
        let schema = config.schema.resolve()?;
        let net = net::Server::new(config.net, identity)?;
        let mut world = config.world;
        world.schema_hash = schema.hash();
        Ok(Self {
            net,
            schema,
            config: config.replication,
            world,
            interest,
            clients: BTreeMap::new(),
            pending_owners: BTreeMap::new(),
            last_frame: None,
            owner_motions: BTreeMap::new(),
            pending_events: Vec::new(),
            connection_events: VecDeque::new(),
            next_event_id: 1,
            metrics: ReplicationMetrics::default(),
        })
    }

    pub fn metrics(&self) -> ReplicationMetrics {
        self.metrics
    }

    pub fn world(&self) -> &WorldDescriptor {
        &self.world
    }

    pub fn schema(&self) -> &ResolvedSchema {
        &self.schema
    }

    pub fn connection_count(&self) -> usize {
        self.clients.len()
    }

    /// Next session lifecycle event, oldest first.
    pub fn pop_connection_event(&mut self) -> Option<ConnectionEvent> {
        self.connection_events.pop_front()
    }

    pub fn confirmed_baseline(&self, connection: ConnectionId) -> Option<u32> {
        let client = self.clients.get(&connection.0)?;
        match client.phase {
            ClientPhase::Live { .. } => Some(client.confirmed_baseline_id),
            _ => None,
        }
    }

    pub fn bind_owner(&mut self, connection: ConnectionId, owner: Option<NetId>) {
        if let Some(client) = self.clients.get_mut(&connection.0) {
            client.owner = owner;
        } else {
            self.pending_owners.insert(connection.0, owner);
        }
    }

    pub fn set_world(&mut self, descriptor: WorldDescriptor, now_ms: u64) {
        self.world = descriptor;
        self.last_frame = None;
        self.owner_motions.clear();
        self.pending_events.clear();
        self.next_event_id = 1;
        let ids: Vec<u32> = self.clients.keys().copied().collect();
        for id in ids {
            if let Some(client) = self.clients.get_mut(&id) {
                client.reset_for_world(self.world.epoch);
            }
            self.send_prepare_world(ConnectionId(id), now_ms);
        }
    }

    pub fn queue_event(
        &mut self,
        reliable: bool,
        tick: u64,
        kind: u16,
        payload: Vec<u8>,
    ) -> Result<(), Error> {
        if payload.len() > self.config.limits.max_event_payload {
            return Err(Error::Replication(replication::Error::Protocol(
                "event payload exceeds limit",
            )));
        }
        if self.pending_events.len() >= self.config.limits.max_events {
            return Err(Error::Replication(replication::Error::Protocol(
                "event queue full",
            )));
        }
        let event = ReplicatedEvent {
            epoch: self.world.epoch,
            tick,
            event_id: self.next_event_id,
            kind,
            payload,
        };
        self.next_event_id = self.next_event_id.wrapping_add(1).max(1);
        self.pending_events.push((reliable, event));
        Ok(())
    }

    pub fn handle_packet(&mut self, peer: SocketAddr, bytes: &[u8], now_ms: u64) {
        self.net.handle_packet(peer, bytes, now_ms);
        self.drain_net_events(now_ms);
    }

    pub fn update(&mut self, now_ms: u64) {
        self.net.update(now_ms);
        self.drain_net_events(now_ms);
        self.retry_timed_out_clients(now_ms);
    }

    pub fn poll_transmit(&mut self, now_ms: u64) -> Option<(SocketAddr, Vec<u8>)> {
        self.net.poll_transmit(now_ms)
    }

    /// Publishes one replication frame straight from the shared simulation world, mapping
    /// `sim::NetId` to the replication id space and following the world's epoch.
    pub fn publish_sim_world<S: Simulation>(
        &mut self,
        world: &SimWorld<S>,
        tick: u64,
        now_ms: u64,
    ) -> Result<(), Error> {
        let sim_epoch = replication::Epoch(world.epoch().0);
        if self.world.epoch != sim_epoch {
            let mut descriptor = self.world.clone();
            descriptor.epoch = sim_epoch;
            self.set_world(descriptor, now_ms);
        }
        let entities: Vec<(NetId, scene::Entity, ArchetypeId)> = world
            .resources()
            .get::<NetState>()
            .map(|state| {
                state
                    .ids()
                    .iter()
                    .map(|(id, entity)| (NetId(id.raw()), entity, ArchetypeId(0)))
                    .collect()
            })
            .unwrap_or_default();
        self.owner_motions.clear();
        for (id, entity, _) in &entities {
            if let (Some(velocity), Some(on_ground)) = (
                world.physics().character_velocity(*entity),
                world.physics().character_on_ground(*entity),
            ) {
                self.owner_motions.insert(
                    *id,
                    OwnerMotion {
                        linear_velocity: velocity,
                        on_ground,
                    },
                );
            }
        }
        let result = self.publish_frame(world.scene(), entities, tick, now_ms);
        if let Some(history) = world.lag_history() {
            self.sync_lag_metrics(history.metrics());
        }
        result
    }

    fn sync_lag_metrics(&mut self, lag: LagMetrics) {
        self.metrics.lag_shots = lag.shots;
        self.metrics.lag_hits = lag.hits;
        self.metrics.lag_blocked_static = lag.blocked_static;
        self.metrics.lag_blocked_occluder = lag.blocked_occluder;
        self.metrics.cover_guard_rejections = lag.cover_guard_rejections;
        self.metrics.lag_max_rewind_ticks = lag.max_rewind_used_ticks;
    }

    pub fn publish_frame(
        &mut self,
        scene: &Scene,
        entities: impl IntoIterator<Item = (NetId, scene::Entity, ArchetypeId)>,
        tick: u64,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.drain_net_events(now_ms);
        let state = WorldState::capture(scene, &self.schema, entities)?;
        self.last_frame = Some((tick, state.clone()));

        let pending = std::mem::take(&mut self.pending_events);
        let mut reliable_events = Vec::new();
        let mut unreliable_events = Vec::new();
        for (reliable, event) in pending {
            if event.epoch != self.world.epoch {
                continue;
            }
            if reliable {
                reliable_events.push(event);
            } else {
                unreliable_events.push(event);
            }
        }
        if !reliable_events.is_empty() {
            let batch = encode_event_batch(
                &reliable_events,
                self.config.limits.max_events,
                self.config.limits.max_event_payload,
            )?;
            let ids: Vec<u32> = self.clients.keys().copied().collect();
            for id in ids {
                let _ = self.net.send(
                    ConnectionId(id),
                    Channel::ReliableUnordered(RELIABLE_EVENT_LANE),
                    Priority::High,
                    &batch,
                    now_ms,
                );
            }
            self.metrics.events_sent += reliable_events.len() as u64;
        }

        let ids: Vec<u32> = self.clients.keys().copied().collect();
        for id in ids {
            let Some(client) = self.clients.get(&id) else {
                continue;
            };
            match client.phase {
                ClientPhase::Loading { epoch, world_ready } => {
                    if !world_ready || epoch != self.world.epoch {
                        continue;
                    }
                    let owner = client.owner;
                    let filtered = self.filter_state(owner, &state);
                    self.start_baseline(ConnectionId(id), filtered, tick, now_ms)?;
                }
                ClientPhase::AwaitBaselineAck { epoch, sent_ms, .. } => {
                    if epoch != self.world.epoch {
                        continue;
                    }
                    if now_ms.saturating_sub(sent_ms) >= self.config.baseline_retry_ms {
                        let owner = client.owner;
                        let filtered = self.filter_state(owner, &state);
                        self.start_baseline(ConnectionId(id), filtered, tick, now_ms)?;
                    }
                }
                ClientPhase::Live { epoch } => {
                    if epoch != self.world.epoch {
                        continue;
                    }
                    let pending_ack = client.pending_ack;
                    let last_progress = client.last_progress_ms;
                    if pending_ack
                        && now_ms.saturating_sub(last_progress) >= self.config.baseline_retry_ms
                    {
                        let owner = client.owner;
                        let filtered = self.filter_state(owner, &state);
                        self.start_baseline(ConnectionId(id), filtered, tick, now_ms)?;
                        continue;
                    }
                    if !self.should_send_snapshot(ConnectionId(id), tick) {
                        continue;
                    }
                    self.send_snapshot(ConnectionId(id), &state, tick, &unreliable_events, now_ms)?;
                }
            }
        }
        Ok(())
    }

    fn drain_net_events(&mut self, now_ms: u64) {
        let mut events = Vec::new();
        while let Some(event) = self.net.pop_event() {
            events.push(event);
        }
        for event in events {
            match event {
                ServerEvent::Connected {
                    peer,
                    connection,
                    ..
                } => {
                    let mut client = ClientReplica::new(now_ms, &self.config);
                    client.reset_for_world(self.world.epoch);
                    if let Some(owner) = self.pending_owners.remove(&connection.0) {
                        client.owner = owner;
                    }
                    self.clients.insert(connection.0, client);
                    self.send_prepare_world(connection, now_ms);
                    self.connection_events.push_back(ConnectionEvent::Connected {
                        connection,
                        peer,
                    });
                }
                ServerEvent::Disconnected {
                    connection,
                    reason,
                    ..
                } => {
                    self.clients.remove(&connection.0);
                    self.pending_owners.remove(&connection.0);
                    self.connection_events.push_back(ConnectionEvent::Disconnected {
                        connection,
                        reason,
                    });
                }
                ServerEvent::Message {
                    connection,
                    channel,
                    data,
                    ..
                } => match channel {
                    Channel::ReliableOrdered(CONTROL_LANE) | Channel::Unreliable(ACK_LANE) => {
                        if let Ok(message) = ControlMessage::decode(&data) {
                            self.handle_control(connection, message, now_ms);
                        }
                    }
                    Channel::Unreliable(INPUT_LANE) => {
                        self.handle_input(connection, &data);
                    }
                    _ => {}
                },
            }
        }
    }

    fn handle_input(&mut self, connection: ConnectionId, data: &[u8]) {
        let packet = match InputPacket::<C>::decode(data) {
            Ok(packet) => packet,
            Err(_) => {
                self.metrics.input_malformed += 1;
                return;
            }
        };
        if packet.epoch != self.world.epoch.0 {
            return;
        }
        let max_interp = self.config.max_interp_delay_ticks;
        let Some(client) = self.clients.get_mut(&connection.0) else {
            return;
        };
        self.metrics.input_packets_received += 1;
        self.metrics.input_commands_received += packet.commands.len() as u64;
        for entry in packet.commands {
            match client.input.accept(entry.seq, entry.command, max_interp) {
                InputAccept::Accepted => {}
                _ => self.metrics.input_commands_dropped += 1,
            }
        }
    }

    /// Drains each live client's reorder queue for `tick` into the world's [`TickInput`].
    /// At most one command per client and tick is applied; a client with no command gets a
    /// default command and consumes no sequence. The order is by owner `NetId`.
    pub fn apply_inputs<S: Simulation<Command = C>>(
        &mut self,
        world: &mut SimWorld<S>,
        tick: u64,
    ) {
        world.configure_lag(lag_config(&self.config));
        let tick32 = tick.min(u64::from(u32::MAX)) as u32;
        let mut owners: Vec<(NetId, ConnectionId)> = self
            .clients
            .iter()
            .filter_map(|(id, client)| {
                matches!(client.phase, ClientPhase::Live { .. })
                    .then_some(client.owner.map(|owner| (owner, ConnectionId(*id))))
                    .flatten()
            })
            .collect();
        owners.sort_by_key(|(owner, connection)| (*owner, connection.0));

        let mut selected: Vec<(sim::NetId, C)> = Vec::with_capacity(owners.len());
        let mut seen = BTreeSet::new();
        let mut view_time_clamped = 0u64;
        for (owner, connection) in owners {
            if !seen.insert(owner) {
                continue;
            }
            let srtt_ms = self
                .net
                .metrics_for(connection)
                .map(|metrics| metrics.srtt_ms)
                .unwrap_or(0);
            let Some(client) = self.clients.get_mut(&connection.0) else {
                continue;
            };
            let command = client.input.poll(tick32);
            client.last_cmd_seq = client.input.last_cmd_seq();
            client.last_cmd_tick = client.input.last_cmd_tick();
            match command {
                Some(mut command) => {
                    let state = ViewTimeState {
                        now_tick: tick,
                        last_delivered_tick: client.confirmed_tick,
                        delivery_interval_ticks: client.delivery_interval_ticks,
                        srtt_ms,
                        claimed_interp_delay: command.interp_delay(),
                    };
                    if clamp_command_view_time(&mut command, &state, &self.config) {
                        view_time_clamped += 1;
                    }
                    self.metrics.input_commands_applied += 1;
                    selected.push((sim::NetId(owner.0), command));
                }
                None => {
                    self.metrics.input_empty_ticks += 1;
                    selected.push((sim::NetId(owner.0), C::default()));
                }
            }
        }
        self.metrics.view_time_clamped += view_time_clamped;
        self.metrics.input_missing_skipped = self
            .clients
            .values()
            .map(|client| client.input.skipped)
            .sum();
        self.metrics.input_commands_evicted = self
            .clients
            .values()
            .map(|client| client.input.evicted)
            .sum();

        let input = world
            .resources_mut()
            .get_or_insert_with(TickInput::<C>::new);
        input.clear();
        for (owner, command) in selected {
            input.set(owner, command);
        }
    }

    /// Server-approved view time for an untrusted request, using the connection's confirmed
    /// snapshot and current smoothed RTT. Exposed for diagnostics and lag-compensation tests.
    pub fn validate_view_time(
        &self,
        connection: ConnectionId,
        view_time: ViewTime,
        interp_delay: u8,
        now_tick: u64,
    ) -> Option<ViewTime> {
        let client = self.clients.get(&connection.0)?;
        let srtt_ms = self
            .net
            .metrics_for(connection)
            .map(|metrics| metrics.srtt_ms)
            .unwrap_or(0);
        let state = ViewTimeState {
            now_tick,
            last_delivered_tick: client.confirmed_tick,
            delivery_interval_ticks: client.delivery_interval_ticks,
            srtt_ms,
            claimed_interp_delay: interp_delay,
        };
        Some(clamp_view_time(&state, view_time, &self.config))
    }

    /// Last command sequence and server tick executed for a connection, as sent in snapshots.
    pub fn last_command(&self, connection: ConnectionId) -> Option<(u32, u32)> {
        self.clients
            .get(&connection.0)
            .map(|client| (client.last_cmd_seq, client.last_cmd_tick))
    }

    /// Input counters for one connection: accepted, duplicates, stale, skipped, empty ticks.
    pub fn input_metrics(&self, connection: ConnectionId) -> Option<(u64, u64, u64, u64, u64)> {
        let client = self.clients.get(&connection.0)?;
        Some((
            client.input.accepted,
            client.input.duplicates,
            client.input.stale,
            client.input.skipped,
            client.input.empty_ticks,
        ))
    }

    /// Commands currently buffered for a connection, i.e. the input jitter buffer depth.
    pub fn input_queue_len(&self, connection: ConnectionId) -> Option<usize> {
        self.clients
            .get(&connection.0)
            .map(|client| client.input.pending_len())
    }

    fn send_prepare_world(&mut self, connection: ConnectionId, now_ms: u64) {
        let message = ControlMessage::PrepareWorld(self.world.clone()).encode();
        let _ = self.net.send(
            connection,
            Channel::ReliableOrdered(CONTROL_LANE),
            Priority::High,
            &message,
            now_ms,
        );
    }

    fn handle_control(&mut self, connection: ConnectionId, message: ControlMessage, now_ms: u64) {
        match message {
            ControlMessage::WorldReady { epoch } => {
                if epoch != self.world.epoch {
                    return;
                }
                let Some(client) = self.clients.get_mut(&connection.0) else {
                    return;
                };
                if let ClientPhase::Loading { world_ready, .. } = &mut client.phase {
                    *world_ready = true;
                } else {
                    return;
                }
                if let Some((tick, state)) = self.last_frame.clone() {
                    let owner = client.owner;
                    let filtered = self.filter_state(owner, &state);
                    let _ = self.start_baseline(connection, filtered, tick, now_ms);
                }
            }
            ControlMessage::BaselineRequest { epoch } => {
                if epoch != self.world.epoch {
                    return;
                }
                let Some(client) = self.clients.get(&connection.0) else {
                    return;
                };
                self.metrics.baseline_requests += 1;
                let owner = client.owner;
                let (tick, state) = self
                    .last_frame
                    .clone()
                    .unwrap_or((0, client.confirmed_state.clone()));
                let filtered = self.filter_state(owner, &state);
                let _ = self.start_baseline(connection, filtered, tick, now_ms);
            }
            ControlMessage::BaselineAck {
                epoch, baseline_id, ..
            } => {
                if epoch != self.world.epoch {
                    return;
                }
                let Some(client) = self.clients.get_mut(&connection.0) else {
                    return;
                };
                let matches = matches!(
                    client.phase,
                    ClientPhase::AwaitBaselineAck {
                        baseline_id: expected,
                        ..
                    } if expected == baseline_id
                );
                if !matches {
                    return;
                }
                let Some(sent) = client.sent_states.get(&baseline_id).cloned() else {
                    return;
                };
                client.confirmed_state = sent.state;
                client.confirmed_baseline_id = baseline_id;
                client.confirmed_tick = Some(sent.tick);
                client.delivery_interval_ticks = 1;
                client.phase = ClientPhase::Live { epoch };
                client.pending_ack = false;
                client.last_progress_ms = now_ms;
                client.deferred_since.clear();
                self.metrics.acks_received += 1;
            }
            ControlMessage::ClientAck {
                epoch, snapshot_id, ..
            } => {
                if epoch != self.world.epoch {
                    return;
                }
                let Some(client) = self.clients.get_mut(&connection.0) else {
                    return;
                };
                if !matches!(client.phase, ClientPhase::Live { .. }) {
                    return;
                }
                if snapshot_id <= client.confirmed_baseline_id {
                    return;
                }
                let Some(sent) = client.sent_states.get(&snapshot_id).cloned() else {
                    return;
                };
                if let Some(previous) = client.confirmed_tick {
                    if sent.tick > previous {
                        client.delivery_interval_ticks =
                            (sent.tick - previous).clamp(1, u64::from(u32::MAX)) as u32;
                    }
                }
                client.confirmed_state = sent.state;
                client.confirmed_baseline_id = snapshot_id;
                client.confirmed_tick = Some(sent.tick);
                client.pending_ack = false;
                client.last_progress_ms = now_ms;
                self.metrics.acks_received += 1;
            }
            ControlMessage::PrepareWorld(_) | ControlMessage::BaselineChunk { .. } => {}
        }
    }

    fn retry_timed_out_clients(&mut self, now_ms: u64) {
        let ids: Vec<u32> = self.clients.keys().copied().collect();
        for id in ids {
            let Some(client) = self.clients.get(&id) else {
                continue;
            };
            let retry = match client.phase {
                ClientPhase::AwaitBaselineAck { sent_ms, epoch, .. } => {
                    epoch == self.world.epoch
                        && now_ms.saturating_sub(sent_ms) >= self.config.baseline_retry_ms
                }
                ClientPhase::Live { epoch } => {
                    epoch == self.world.epoch
                        && client.pending_ack
                        && now_ms.saturating_sub(client.last_progress_ms)
                            >= self.config.baseline_retry_ms
                }
                ClientPhase::Loading { .. } => false,
            };
            if !retry {
                continue;
            }
            let (tick, state) = self
                .last_frame
                .clone()
                .unwrap_or((0, client.confirmed_state.clone()));
            let owner = client.owner;
            let filtered = self.filter_state(owner, &state);
            let _ = self.start_baseline(ConnectionId(id), filtered, tick, now_ms);
        }
    }

    fn filter_state(&self, owner: Option<NetId>, state: &WorldState) -> WorldState {
        let mut out = WorldState::new();
        for (id, entity) in state.iter() {
            let visible =
                owner == Some(*id) || self.interest.relevance(owner, *id, entity).is_some();
            if !visible {
                continue;
            }
            let mut entity = entity.clone();
            if owner != Some(*id) {
                // Owner-only components (private inventories, hidden stats) never leave the
                // server for another client. Baselines and deltas both derive from this filtered
                // state, so a removed component stays removed consistently.
                entity.components.retain(|component_id, _| {
                    self.schema
                        .component(*component_id)
                        .map_or(true, |component| component.owner != OwnerMode::Owner)
                });
            }
            out.insert(*id, entity);
        }
        out
    }

    fn entity_priority(
        &self,
        owner: Option<NetId>,
        id: NetId,
        entity: &replication::EntityState,
    ) -> u16 {
        if owner == Some(id) {
            return 255;
        }
        u16::from(self.interest.relevance(owner, id, entity).unwrap_or(1))
    }

    fn start_baseline(
        &mut self,
        connection: ConnectionId,
        state: WorldState,
        tick: u64,
        now_ms: u64,
    ) -> Result<(), Error> {
        let baseline_id = {
            let Some(client) = self.clients.get_mut(&connection.0) else {
                return Ok(());
            };
            let id = client.alloc_state_id();
            client.phase = ClientPhase::AwaitBaselineAck {
                epoch: self.world.epoch,
                baseline_id: id,
                sent_ms: now_ms,
            };
            client.pending_ack = false;
            client.last_progress_ms = now_ms;
            client.deferred_since.clear();
            client.store_state(id, state.clone(), tick, self.config.max_baseline_ring);
            id
        };
        let baseline = Baseline {
            epoch: self.world.epoch,
            baseline_id,
            tick,
            state,
        };
        let bytes = baseline.encode(&self.schema, &self.config.limits)?;
        let chunk = self.config.chunk_bytes.clamp(64, MAX_BASELINE_CHUNK);
        let count = bytes.len().div_ceil(chunk).max(1);
        if count > u16::MAX as usize {
            return Err(Error::Replication(replication::Error::Protocol(
                "baseline requires too many chunks",
            )));
        }
        self.metrics.baselines_sent += 1;
        for index in 0..count {
            let start = index * chunk;
            let end = (start + chunk).min(bytes.len());
            let data = bytes[start..end].to_vec();
            let message = ControlMessage::BaselineChunk {
                epoch: self.world.epoch,
                baseline_id,
                tick,
                index: index as u16,
                count: count as u16,
                total_len: bytes.len() as u32,
                data,
            }
            .encode();
            if self
                .net
                .send(
                    connection,
                    Channel::ReliableOrdered(BASELINE_LANE),
                    Priority::High,
                    &message,
                    now_ms,
                )
                .is_err()
            {
                break;
            }
        }
        Ok(())
    }

    fn should_send_snapshot(&self, connection: ConnectionId, tick: u64) -> bool {
        let tick_hz = self.config.tick_hz.max(1) as u64;
        let hz = self
            .net
            .metrics_for(connection)
            .map(|metrics| metrics.snapshot_hz)
            .unwrap_or(self.config.tick_hz)
            .max(1) as u64;
        let interval = tick_hz.div_ceil(hz).max(1);
        tick % interval == 0
    }

    fn send_snapshot(
        &mut self,
        connection: ConnectionId,
        current: &WorldState,
        tick: u64,
        events: &[ReplicatedEvent],
        now_ms: u64,
    ) -> Result<(), Error> {
        let unlimited = self.config.snapshot_budget_bytes_per_sec == 0;
        let budget_available = if unlimited {
            usize::MAX
        } else {
            self.clients
                .get_mut(&connection.0)
                .map(|client| client.bucket.available_bytes(now_ms) as usize)
                .unwrap_or(0)
        };
        let Some(client) = self.clients.get(&connection.0) else {
            return Ok(());
        };
        let owner = client.owner;
        let filtered = self.filter_state(owner, current);
        let (removed, raw_changes) = diff_states(&self.schema, &client.confirmed_state, &filtered)?;
        let all_change_ids: BTreeSet<NetId> =
            raw_changes.iter().map(|change| change.net_id()).collect();

        let mut prioritized = Vec::with_capacity(raw_changes.len());
        for change in raw_changes {
            let id = change.net_id();
            let base_priority = filtered
                .get(id)
                .map(|entity| self.entity_priority(owner, id, entity))
                .unwrap_or(255);
            let age_boost = client
                .deferred_since
                .get(&id)
                .map(|since| tick.saturating_sub(*since).min(64) as u16 * 2)
                .unwrap_or(0);
            let priority = base_priority.saturating_add(age_boost);
            prioritized.push((priority, change));
        }
        prioritized.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.net_id().cmp(&b.1.net_id())));

        let owner_state = owner.and_then(|id| filtered.get(id).map(|entity| (id, entity.clone())));
        let owner_motion = owner.and_then(|id| self.owner_motions.get(&id).copied());
        let candidate_id = client.next_snapshot_id.max(1);
        let baseline_id = client.confirmed_baseline_id;
        let epoch = self.world.epoch;
        let limits = self.config.limits;

        let last_cmd_seq = client.last_cmd_seq;
        let last_cmd_tick = client.last_cmd_tick;
        let make_snapshot = |changes: Vec<Change>, events: Vec<ReplicatedEvent>| Snapshot {
            epoch,
            snapshot_id: candidate_id,
            tick,
            baseline_id,
            last_cmd_seq,
            last_cmd_tick,
            owner_state: owner_state.clone(),
            owner_motion: owner_motion,
            removed: removed.clone(),
            changes,
            events,
        };

        let selected_changes;
        let selected_events;
        if unlimited {
            selected_changes = prioritized
                .iter()
                .map(|(_, change)| change.clone())
                .collect::<Vec<_>>();
            selected_events = events.to_vec();
        } else {
            let available = budget_available;
            let base_bytes = make_snapshot(Vec::new(), Vec::new()).encode(&self.schema, &limits)?;
            if base_bytes.len() > available {
                self.metrics.snapshots_skipped_budget += 1;
                update_deferred(
                    self.clients.get_mut(&connection.0),
                    &all_change_ids,
                    &BTreeSet::new(),
                    tick,
                    &filtered,
                    &removed,
                );
                return Ok(());
            }
            let mut trial_changes: Vec<Change> = Vec::new();
            for (_, change) in &prioritized {
                trial_changes.push(change.clone());
                let bytes = make_snapshot(trial_changes.clone(), Vec::new())
                    .encode(&self.schema, &limits)?;
                if bytes.len() > available {
                    trial_changes.pop();
                }
            }
            let mut trial_events: Vec<ReplicatedEvent> = Vec::new();
            for event in events {
                trial_events.push(event.clone());
                let bytes = make_snapshot(trial_changes.clone(), trial_events.clone())
                    .encode(&self.schema, &limits)?;
                if bytes.len() > available {
                    trial_events.pop();
                }
            }
            selected_changes = trial_changes;
            selected_events = trial_events;
        }

        let snapshot = make_snapshot(selected_changes.clone(), selected_events.clone());
        if snapshot.changes.is_empty()
            && snapshot.removed.is_empty()
            && snapshot.owner_state.is_none()
            && snapshot.events.is_empty()
        {
            update_deferred(
                self.clients.get_mut(&connection.0),
                &all_change_ids,
                &BTreeSet::new(),
                tick,
                &filtered,
                &removed,
            );
            return Ok(());
        }
        let bytes = snapshot.encode(&self.schema, &limits)?;
        let selected_ids: BTreeSet<NetId> = selected_changes.iter().map(Change::net_id).collect();
        let resulting_state = snapshot.apply_to(&client.confirmed_state, &self.schema)?;

        let consumed = if unlimited {
            true
        } else {
            self.clients
                .get_mut(&connection.0)
                .is_some_and(|client| client.bucket.try_consume(now_ms, bytes.len()))
        };
        if !consumed {
            self.metrics.snapshots_skipped_budget += 1;
            return Ok(());
        }
        let sent =
            self.net
                .send_latest(connection, SNAPSHOT_LANE, Priority::Normal, &bytes, now_ms);
        if sent.is_err() {
            return Ok(());
        }
        let Some(client) = self.clients.get_mut(&connection.0) else {
            return Ok(());
        };
        client.next_snapshot_id = candidate_id.wrapping_add(1).max(1);
        client.store_state(
            candidate_id,
            resulting_state,
            tick,
            self.config.max_baseline_ring,
        );
        if !client.pending_ack {
            client.pending_ack = true;
            client.last_progress_ms = now_ms;
        }
        update_deferred(
            Some(client),
            &all_change_ids,
            &selected_ids,
            tick,
            &filtered,
            &removed,
        );
        self.metrics.snapshots_sent += 1;
        self.metrics.snapshot_bytes_sent += bytes.len() as u64;
        self.metrics.changes_sent += selected_changes.len() as u64;
        self.metrics.events_sent += selected_events.len() as u64;
        Ok(())
    }
}

fn update_deferred<C: InputCommand>(
    client: Option<&mut ClientReplica<C>>,
    all_changes: &BTreeSet<NetId>,
    selected: &BTreeSet<NetId>,
    tick: u64,
    filtered: &WorldState,
    removed: &[NetId],
) {
    let Some(client) = client else {
        return;
    };
    for id in removed {
        client.deferred_since.remove(id);
    }
    for id in filtered.ids() {
        if !all_changes.contains(&id) {
            client.deferred_since.remove(&id);
        }
    }
    for id in all_changes {
        if selected.contains(id) {
            client.deferred_since.remove(id);
        } else {
            client.deferred_since.entry(*id).or_insert(tick);
        }
    }
}

fn diff_states(
    schema: &ResolvedSchema,
    base: &WorldState,
    current: &WorldState,
) -> Result<(Vec<NetId>, Vec<Change>), Error> {
    let mut removed = Vec::new();
    for id in base.ids() {
        if !current.contains(id) {
            removed.push(id);
        }
    }
    let mut changes = Vec::new();
    for (id, entity) in current.iter() {
        let Some(base_entity) = base.get(*id) else {
            let components = entity
                .components
                .iter()
                .map(|(component_id, component)| ComponentFull {
                    id: *component_id,
                    fields: component.fields.clone(),
                })
                .collect();
            changes.push(Change::Spawn(EntitySpawn {
                id: *id,
                archetype: entity.archetype,
                transform: entity.transform,
                components,
            }));
            continue;
        };
        let transform = (base_entity.transform != entity.transform).then_some(entity.transform);
        let mut component_deltas = Vec::new();
        for (component_id, component) in &entity.components {
            let Some(base_component) = base_entity.components.get(component_id) else {
                component_deltas.push(ComponentDelta {
                    id: *component_id,
                    removed: false,
                    full: true,
                    fields: component
                        .fields
                        .iter()
                        .map(|(k, v)| (*k, v.clone()))
                        .collect(),
                });
                continue;
            };
            let definition = schema.component(*component_id).ok_or(Error::Replication(
                replication::Error::Protocol("component not in schema during diff"),
            ))?;
            if definition.delta == replication::DeltaMode::Whole {
                if base_component != component {
                    component_deltas.push(ComponentDelta {
                        id: *component_id,
                        removed: false,
                        full: true,
                        fields: component
                            .fields
                            .iter()
                            .map(|(k, v)| (*k, v.clone()))
                            .collect(),
                    });
                }
            } else {
                let fields: Vec<(u16, replication::NetValue)> = component
                    .fields
                    .iter()
                    .filter(|(k, v)| base_component.fields.get(k) != Some(*v))
                    .map(|(k, v)| (*k, v.clone()))
                    .collect();
                if !fields.is_empty() {
                    component_deltas.push(ComponentDelta {
                        id: *component_id,
                        removed: false,
                        full: false,
                        fields,
                    });
                }
            }
        }
        for component_id in base_entity.components.keys() {
            if !entity.components.contains_key(component_id) {
                component_deltas.push(ComponentDelta {
                    id: *component_id,
                    removed: true,
                    full: false,
                    fields: Vec::new(),
                });
            }
        }
        if transform.is_some() || !component_deltas.is_empty() {
            changes.push(Change::Update(EntityDelta {
                id: *id,
                transform,
                components: component_deltas,
            }));
        }
    }
    Ok((removed, changes))
}
