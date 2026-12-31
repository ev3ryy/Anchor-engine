//! Headless client session: net transport, replicated mirror world and snapshot application.
//!
//! The mirror owns only networked entities; the application keeps its own presentation entities
//! in the same scene. Local prediction and input arrive in later stages.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::net::SocketAddr;

use net::handshake::Mode;
use net::{
    Channel, ConnectionId, DisconnectReason, IdentityFingerprint, NetConfig, Priority, ServerPin,
};
use replication::events::decode_event_batch;
use replication::protocol::{
    ACK_LANE, BASELINE_LANE, CONTROL_LANE, ControlMessage, MAX_BASELINE_BYTES, RELIABLE_EVENT_LANE,
    SNAPSHOT_LANE, WorldDescriptor,
};
use replication::{
    ArchetypeId, Baseline, EntityState, Epoch, NetId, NetSchema, ReplicatedEvent,
    ReplicationLimits, ResolvedSchema, Snapshot, WorldState, write_entity,
};
use scene::{Entity, Scene};

#[derive(Debug)]
pub enum Error {
    Net(net::Error),
    Replication(replication::Error),
    Loader(String),
    NotConnected,
    Protocol(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Net(err) => write!(f, "client: {err}"),
            Self::Replication(err) => write!(f, "client: {err}"),
            Self::Loader(message) => write!(f, "client: world load: {message}"),
            Self::NotConnected => write!(f, "client: not connected"),
            Self::Protocol(message) => write!(f, "client: protocol: {message}"),
        }
    }
}

impl std::error::Error for Error {}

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

/// World loading hook called on `PrepareWorld`; the stage covers scene/asset preparation later.
pub trait WorldLoader {
    fn prepare(&mut self, descriptor: &WorldDescriptor) -> Result<(), String>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NoopLoader;

impl WorldLoader for NoopLoader {
    fn prepare(&mut self, _descriptor: &WorldDescriptor) -> Result<(), String> {
        Ok(())
    }
}

pub struct ClientConfig {
    pub net: NetConfig,
    pub schema: NetSchema,
    pub limits: ReplicationLimits,
    pub max_baseline_ring: usize,
    pub baseline_request_interval_ms: u64,
    pub loader: Box<dyn WorldLoader>,
}

impl ClientConfig {
    pub fn new(net: NetConfig, schema: NetSchema) -> Self {
        Self {
            net,
            schema,
            limits: ReplicationLimits::default(),
            max_baseline_ring: 64,
            baseline_request_interval_ms: 100,
            loader: Box::new(NoopLoader),
        }
    }

    pub fn with_loader(mut self, loader: Box<dyn WorldLoader>) -> Self {
        self.loader = loader;
        self
    }
}

pub struct ArchetypeLibrary {
    factories: BTreeMap<u16, Box<dyn Fn(&mut Scene) -> Entity>>,
}

impl ArchetypeLibrary {
    pub fn new() -> Self {
        Self {
            factories: BTreeMap::new(),
        }
    }

    pub fn register(&mut self, id: ArchetypeId, factory: impl Fn(&mut Scene) -> Entity + 'static) {
        self.factories.insert(id.0, Box::new(factory));
    }

    fn spawn(&self, scene: &mut Scene, id: ArchetypeId) -> Entity {
        match self.factories.get(&id.0) {
            Some(factory) => factory(scene),
            None => scene.spawn(),
        }
    }
}

impl Default for ArchetypeLibrary {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug)]
pub struct ConnectedInfo {
    pub connection: ConnectionId,
    pub identity: IdentityFingerprint,
    pub public_key: [u8; 32],
    pub static_key: [u8; 32],
    pub mode: Mode,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ClientMetrics {
    pub baselines_applied: u64,
    pub snapshots_applied: u64,
    pub snapshots_ignored_old: u64,
    pub snapshots_ignored_epoch: u64,
    pub snapshots_missing_baseline: u64,
    pub baseline_requests: u64,
    pub baseline_chunks: u64,
    pub events_delivered: u64,
    pub events_dropped: u64,
    pub protocol_errors: u64,
    pub loader_errors: u64,
    pub late_events: u64,
}

struct ChunkAssembly {
    epoch: Epoch,
    baseline_id: u32,
    tick: u64,
    count: usize,
    total_len: usize,
    chunks: Vec<Option<Vec<u8>>>,
    received: usize,
}

pub struct Client {
    transport: net::Client,
    schema: ResolvedSchema,
    limits: ReplicationLimits,
    max_baseline_ring: usize,
    baseline_request_interval_ms: u64,
    loader: Box<dyn WorldLoader>,
    scene: Scene,
    archetypes: ArchetypeLibrary,
    net_to_entity: BTreeMap<NetId, Entity>,
    entity_to_net: HashMap<Entity, NetId>,
    world: Option<WorldDescriptor>,
    epoch: Option<Epoch>,
    states: BTreeMap<u32, WorldState>,
    state_order: VecDeque<u32>,
    applied_id: u32,
    applied_tick: u64,
    owner_state: Option<(NetId, EntityState)>,
    chunk: Option<ChunkAssembly>,
    events: VecDeque<ReplicatedEvent>,
    seen_events: BTreeSet<(u32, u32)>,
    seen_order: VecDeque<(u32, u32)>,
    connected: Option<ConnectedInfo>,
    last_disconnect: Option<DisconnectReason>,
    last_baseline_request_ms: Option<u64>,
    metrics: ClientMetrics,
}

impl Client {
    pub fn new(config: ClientConfig) -> Result<Self, Error> {
        if config.max_baseline_ring == 0 {
            return Err(Error::Protocol("zero baseline ring"));
        }
        let schema = config.schema.resolve()?;
        let transport = net::Client::new(config.net)?;
        Ok(Self {
            transport,
            schema,
            limits: config.limits,
            max_baseline_ring: config.max_baseline_ring,
            baseline_request_interval_ms: config.baseline_request_interval_ms,
            loader: config.loader,
            scene: Scene::new(),
            archetypes: ArchetypeLibrary::new(),
            net_to_entity: BTreeMap::new(),
            entity_to_net: HashMap::new(),
            world: None,
            epoch: None,
            states: BTreeMap::new(),
            state_order: VecDeque::new(),
            applied_id: 0,
            applied_tick: 0,
            owner_state: None,
            chunk: None,
            events: VecDeque::new(),
            seen_events: BTreeSet::new(),
            seen_order: VecDeque::new(),
            connected: None,
            last_disconnect: None,
            last_baseline_request_ms: None,
            metrics: ClientMetrics::default(),
        })
    }

    pub fn schema(&self) -> &ResolvedSchema {
        &self.schema
    }

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    pub fn scene_mut(&mut self) -> &mut Scene {
        &mut self.scene
    }

    pub fn archetypes_mut(&mut self) -> &mut ArchetypeLibrary {
        &mut self.archetypes
    }

    pub fn metrics(&self) -> ClientMetrics {
        self.metrics
    }

    pub fn is_connected(&self) -> bool {
        self.transport.is_established()
    }

    pub fn is_closed(&self) -> bool {
        self.transport.is_closed()
    }

    pub fn connected_info(&self) -> Option<&ConnectedInfo> {
        self.connected.as_ref()
    }

    pub fn last_disconnect(&self) -> Option<DisconnectReason> {
        self.last_disconnect
    }

    pub fn has_world(&self) -> bool {
        self.world.is_some() && self.applied_id != 0
    }

    pub fn world(&self) -> Option<&WorldDescriptor> {
        self.world.as_ref()
    }

    pub fn epoch(&self) -> Option<Epoch> {
        self.epoch
    }

    pub fn applied_snapshot(&self) -> u32 {
        self.applied_id
    }

    pub fn tick(&self) -> u64 {
        self.applied_tick
    }

    pub fn owner_state(&self) -> Option<(NetId, &EntityState)> {
        self.owner_state.as_ref().map(|(id, state)| (*id, state))
    }

    pub fn entity(&self, id: NetId) -> Option<Entity> {
        self.net_to_entity.get(&id).copied()
    }

    pub fn net_id(&self, entity: Entity) -> Option<NetId> {
        self.entity_to_net.get(&entity).copied()
    }

    pub fn pop_event(&mut self) -> Option<ReplicatedEvent> {
        self.events.pop_front()
    }

    pub fn take_events(&mut self) -> Vec<ReplicatedEvent> {
        self.events.drain(..).collect()
    }

    pub fn connect(
        &mut self,
        server: SocketAddr,
        pin: Option<ServerPin>,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.transport.connect(server, pin, now_ms)?;
        self.connected = None;
        self.last_disconnect = None;
        Ok(())
    }

    pub fn disconnect(&mut self, now_ms: u64) {
        self.transport.disconnect(now_ms);
    }

    pub fn handle_packet(&mut self, bytes: &[u8], now_ms: u64) -> Result<(), Error> {
        self.transport.handle_packet(bytes, now_ms)?;
        self.drain_transport(now_ms);
        Ok(())
    }

    pub fn update(&mut self, now_ms: u64) {
        self.transport.update(now_ms);
        self.drain_transport(now_ms);
    }

    pub fn poll_transmit(&mut self, now_ms: u64) -> Option<Vec<u8>> {
        self.transport.poll_transmit(now_ms)
    }

    fn drain_transport(&mut self, now_ms: u64) {
        let mut net_events = Vec::new();
        while let Some(event) = self.transport.pop_event() {
            net_events.push(event);
        }
        for event in net_events {
            match event {
                net::ClientEvent::Connected {
                    connection,
                    identity,
                    public_key,
                    static_key,
                    mode,
                } => {
                    self.connected = Some(ConnectedInfo {
                        connection,
                        identity,
                        public_key,
                        static_key,
                        mode,
                    });
                    self.last_disconnect = None;
                }
                net::ClientEvent::Disconnected(reason) => {
                    self.connected = None;
                    self.last_disconnect = Some(reason);
                    self.reset_world_state();
                }
                net::ClientEvent::Message { channel, data } => {
                    if let Err(err) = self.handle_message(channel, &data, now_ms) {
                        match err {
                            Error::Replication(replication::Error::Protocol(_))
                            | Error::Protocol(_) => self.metrics.protocol_errors += 1,
                            _ => self.metrics.protocol_errors += 1,
                        }
                    }
                }
            }
        }
    }

    fn handle_message(&mut self, channel: Channel, data: &[u8], now_ms: u64) -> Result<(), Error> {
        match channel {
            Channel::ReliableOrdered(CONTROL_LANE) => match ControlMessage::decode(data)? {
                ControlMessage::PrepareWorld(descriptor) => {
                    self.handle_prepare_world(descriptor, now_ms)?;
                }
                _ => return Err(Error::Protocol("unexpected control message")),
            },
            Channel::ReliableOrdered(BASELINE_LANE) => match ControlMessage::decode(data)? {
                ControlMessage::BaselineChunk {
                    epoch,
                    baseline_id,
                    tick,
                    index,
                    count,
                    total_len,
                    data,
                } => {
                    self.handle_baseline_chunk(
                        epoch,
                        baseline_id,
                        tick,
                        index,
                        count,
                        total_len,
                        data,
                        now_ms,
                    )?;
                }
                _ => return Err(Error::Protocol("unexpected baseline message")),
            },
            Channel::ReliableUnordered(RELIABLE_EVENT_LANE) => {
                let events = decode_event_batch(
                    data,
                    self.limits.max_events,
                    self.limits.max_event_payload,
                )?;
                for event in events {
                    self.accept_event(event, self.applied_tick);
                }
            }
            Channel::Unreliable(SNAPSHOT_LANE) => {
                let snapshot = Snapshot::decode(data, &self.schema, &self.limits)?;
                self.handle_snapshot(snapshot, now_ms)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_prepare_world(
        &mut self,
        descriptor: WorldDescriptor,
        now_ms: u64,
    ) -> Result<(), Error> {
        if descriptor.build_id != self.transport.config().build_id
            || descriptor.schema_hash != self.schema.hash()
        {
            self.metrics.loader_errors += 1;
            return Ok(());
        }
        if self.epoch == Some(descriptor.epoch) && self.world.is_some() {
            return Ok(());
        }
        match self.loader.prepare(&descriptor) {
            Ok(()) => {}
            Err(_) => {
                self.metrics.loader_errors += 1;
                return Ok(());
            }
        }
        self.clear_network_entities();
        self.scene.update();
        self.states.clear();
        self.state_order.clear();
        self.applied_id = 0;
        self.applied_tick = 0;
        self.owner_state = None;
        self.chunk = None;
        self.events.clear();
        self.seen_events.clear();
        self.seen_order.clear();
        self.epoch = Some(descriptor.epoch);
        self.world = Some(descriptor.clone());
        let message = ControlMessage::WorldReady {
            epoch: descriptor.epoch,
        }
        .encode();
        self.transport.send(
            Channel::ReliableOrdered(CONTROL_LANE),
            Priority::High,
            &message,
            now_ms,
        )?;
        Ok(())
    }

    fn handle_baseline_chunk(
        &mut self,
        epoch: Epoch,
        baseline_id: u32,
        tick: u64,
        index: u16,
        count: u16,
        total_len: u32,
        data: Vec<u8>,
        now_ms: u64,
    ) -> Result<(), Error> {
        if self.epoch != Some(epoch) {
            return Ok(());
        }
        if total_len as usize > MAX_BASELINE_BYTES || count == 0 || index >= count {
            return Err(Error::Protocol("bad baseline chunk"));
        }
        let count_usize = usize::from(count);
        if count_usize > total_len as usize + 1 {
            return Err(Error::Protocol("impossible baseline chunk count"));
        }
        let needs_new = match &self.chunk {
            Some(assembly) => {
                assembly.epoch != epoch
                    || assembly.baseline_id != baseline_id
                    || assembly.count != count_usize
                    || assembly.total_len != total_len as usize
            }
            None => true,
        };
        if needs_new {
            self.chunk = Some(ChunkAssembly {
                epoch,
                baseline_id,
                tick,
                count: count_usize,
                total_len: total_len as usize,
                chunks: vec![None; count_usize],
                received: 0,
            });
        }
        let Some(assembly) = self.chunk.as_mut() else {
            return Ok(());
        };
        let slot = assembly
            .chunks
            .get_mut(usize::from(index))
            .ok_or(Error::Protocol("baseline chunk index out of range"))?;
        if slot.is_some() {
            return Ok(());
        }
        self.metrics.baseline_chunks += 1;
        *slot = Some(data);
        assembly.received += 1;
        if assembly.received != assembly.count {
            return Ok(());
        }
        let Some(assembly) = self.chunk.take() else {
            return Ok(());
        };
        let mut bytes = Vec::with_capacity(assembly.total_len);
        for part in assembly.chunks.into_iter() {
            let Some(part) = part else {
                return Err(Error::Protocol("missing baseline chunk"));
            };
            bytes.extend_from_slice(&part);
        }
        if bytes.len() != assembly.total_len {
            return Err(Error::Protocol("baseline total length mismatch"));
        }
        let baseline = Baseline::decode(&bytes, &self.schema, &self.limits)?;
        if baseline.epoch != assembly.epoch
            || baseline.baseline_id != assembly.baseline_id
            || baseline.tick != assembly.tick
        {
            return Err(Error::Protocol("baseline metadata mismatch"));
        }
        self.apply_baseline(baseline, now_ms)
    }

    fn apply_baseline(&mut self, baseline: Baseline, now_ms: u64) -> Result<(), Error> {
        self.clear_network_entities();
        self.net_to_entity.clear();
        self.entity_to_net.clear();
        for (id, entity_state) in baseline.state.iter() {
            self.spawn_or_update(*id, entity_state)?;
        }
        self.scene.update();
        self.states.clear();
        self.state_order.clear();
        self.states
            .insert(baseline.baseline_id, baseline.state.clone());
        self.state_order.push_back(baseline.baseline_id);
        self.applied_id = baseline.baseline_id;
        self.applied_tick = baseline.tick;
        self.owner_state = None;
        self.epoch = Some(baseline.epoch);
        self.metrics.baselines_applied += 1;
        let message = ControlMessage::BaselineAck {
            epoch: baseline.epoch,
            baseline_id: baseline.baseline_id,
            tick: baseline.tick,
        }
        .encode();
        self.transport.send(
            Channel::ReliableOrdered(CONTROL_LANE),
            Priority::High,
            &message,
            now_ms,
        )?;
        Ok(())
    }

    fn handle_snapshot(&mut self, snapshot: Snapshot, now_ms: u64) -> Result<(), Error> {
        let Some(epoch) = self.epoch else {
            self.metrics.snapshots_ignored_epoch += 1;
            return Ok(());
        };
        if snapshot.epoch != epoch {
            self.metrics.snapshots_ignored_epoch += 1;
            return Ok(());
        }
        if snapshot.snapshot_id <= self.applied_id {
            self.metrics.snapshots_ignored_old += 1;
            return Ok(());
        }
        let Some(base_state) = self.states.get(&snapshot.baseline_id).cloned() else {
            self.metrics.snapshots_missing_baseline += 1;
            self.request_baseline(epoch, now_ms);
            return Ok(());
        };
        let new_state = snapshot.apply_to(&base_state, &self.schema)?;
        let stale: Vec<NetId> = self
            .net_to_entity
            .keys()
            .copied()
            .filter(|id| !new_state.contains(*id))
            .collect();
        for id in stale {
            self.remove_entity(id);
        }
        for (id, state) in new_state.iter() {
            self.spawn_or_update(*id, state)?;
        }
        self.scene.update();
        let previous_tick = self.applied_tick;
        self.states.insert(snapshot.snapshot_id, new_state);
        self.state_order.push_back(snapshot.snapshot_id);
        while self.state_order.len() > self.max_baseline_ring {
            if let Some(old) = self.state_order.pop_front() {
                self.states.remove(&old);
            }
        }
        self.applied_id = snapshot.snapshot_id;
        self.applied_tick = snapshot.tick;
        self.owner_state = snapshot.owner_state.clone();
        for event in snapshot.events.iter() {
            self.accept_event(event.clone(), previous_tick);
        }
        self.metrics.snapshots_applied += 1;
        let message = ControlMessage::ClientAck {
            epoch,
            snapshot_id: snapshot.snapshot_id,
            baseline_id: snapshot.snapshot_id,
            applied_tick: snapshot.tick,
        }
        .encode();
        let _ = self
            .transport
            .send_latest(ACK_LANE, Priority::High, &message, now_ms);
        Ok(())
    }

    fn request_baseline(&mut self, epoch: Epoch, now_ms: u64) {
        if let Some(last) = self.last_baseline_request_ms {
            if now_ms.saturating_sub(last) < self.baseline_request_interval_ms {
                return;
            }
        }
        self.last_baseline_request_ms = Some(now_ms);
        self.metrics.baseline_requests += 1;
        let message = ControlMessage::BaselineRequest { epoch }.encode();
        let _ = self.transport.send(
            Channel::ReliableOrdered(CONTROL_LANE),
            Priority::High,
            &message,
            now_ms,
        );
    }

    fn accept_event(&mut self, event: ReplicatedEvent, floor_tick: u64) {
        if self.epoch != Some(event.epoch) {
            self.metrics.events_dropped += 1;
            return;
        }
        if event.tick < floor_tick {
            self.metrics.events_dropped += 1;
            self.metrics.late_events += 1;
            return;
        }
        let key = (event.epoch.0, event.event_id);
        if !self.seen_events.insert(key) {
            return;
        }
        self.seen_order.push_back(key);
        while self.seen_order.len() > 4096 {
            if let Some(old) = self.seen_order.pop_front() {
                self.seen_events.remove(&old);
            }
        }
        self.metrics.events_delivered += 1;
        self.events.push_back(event);
    }

    fn spawn_or_update(&mut self, id: NetId, state: &EntityState) -> Result<(), Error> {
        let entity = if let Some(entity) = self.net_to_entity.get(&id).copied() {
            entity
        } else {
            let entity = self.archetypes.spawn(&mut self.scene, state.archetype);
            self.net_to_entity.insert(id, entity);
            self.entity_to_net.insert(entity, id);
            entity
        };
        write_entity(&mut self.scene, entity, &self.schema, state)?;
        Ok(())
    }

    fn remove_entity(&mut self, id: NetId) {
        if let Some(entity) = self.net_to_entity.remove(&id) {
            self.entity_to_net.remove(&entity);
            let _ = self.scene.despawn(entity);
        }
    }

    fn clear_network_entities(&mut self) {
        let entities: Vec<Entity> = self.net_to_entity.values().copied().collect();
        for entity in entities {
            let _ = self.scene.despawn(entity);
        }
        self.net_to_entity.clear();
        self.entity_to_net.clear();
    }

    fn reset_world_state(&mut self) {
        self.clear_network_entities();
        self.scene.update();
        self.world = None;
        self.epoch = None;
        self.states.clear();
        self.state_order.clear();
        self.applied_id = 0;
        self.applied_tick = 0;
        self.owner_state = None;
        self.chunk = None;
        self.events.clear();
        self.seen_events.clear();
        self.seen_order.clear();
    }
}
