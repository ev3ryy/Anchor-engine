use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use client::{Client, ClientConfig, WorldLoader};
use net::virtual_net::{LinkProfile, VirtualNetwork};
use net::{NetConfig, ServerIdentity};
use replication::{
    ArchetypeId, DeltaMode, Epoch, Interest, NetComponentDef, NetId, NetSchema, OwnerMode,
    Quantizer, WorldDescriptor,
};
use scene::{Entity, Scene, Vec3};
use server::{ReplicationConfig, ReplicationHostConfig, ReplicationServer};

#[derive(Clone, Copy, Debug, Default, PartialEq, scene::Component)]
#[component(name = "net_probe", default = true)]
struct Probe {
    health: u32,
    heat: f32,
    flag: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, scene::Component)]
#[component(name = "secret_probe", default = true)]
struct Secret {
    value: u32,
}

fn schema() -> NetSchema {
    scene::with_registry_mut(|registry| {
        let _ = registry.register::<Probe>();
        let _ = registry.register::<Secret>();
    });
    let mut schema = NetSchema::new();
    schema
        .add_component(
            NetComponentDef::new(1, "net_probe", DeltaMode::Fields, OwnerMode::World)
                .field(0, "health", Quantizer::U32)
                .field(
                    1,
                    "heat",
                    Quantizer::F32Quantized {
                        min: 0.0,
                        max: 100.0,
                        bits: 12,
                    },
                )
                .field(2, "flag", Quantizer::Bool),
        )
        .unwrap();
    schema
        .add_component(
            NetComponentDef::new(2, "secret_probe", DeltaMode::Fields, OwnerMode::Owner)
                .field(0, "value", Quantizer::U32),
        )
        .unwrap();
    schema
}

fn net_config(build: u8) -> NetConfig {
    NetConfig {
        build_id: [build; 32],
        ..NetConfig::default()
    }
}

fn descriptor(epoch: Epoch) -> WorldDescriptor {
    WorldDescriptor {
        epoch,
        map_id: 1,
        content_revision: 1,
        build_id: [5; 32],
        schema_hash: schema().hash(),
        seed: 42,
        rules_hash: 99,
    }
}

fn replication_config() -> ReplicationConfig {
    ReplicationConfig {
        snapshot_budget_bytes_per_sec: 0,
        ..ReplicationConfig::default()
    }
}

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

struct TestClient {
    client: Client<()>,
    addr: SocketAddr,
    bound: bool,
}

struct Fixture {
    net: VirtualNetwork,
    server: ReplicationServer<()>,
    clients: Vec<TestClient>,
    scene: Scene,
    entities: Vec<(NetId, Entity, ArchetypeId)>,
    server_addr: SocketAddr,
    now: u64,
    tick: u64,
}

impl Fixture {
    fn new(server_config: ReplicationConfig, profile: LinkProfile, client_count: usize) -> Self {
        let server_addr = addr(27015);
        let mut server = ReplicationServer::new(
            ReplicationHostConfig {
                net: net_config(5),
                replication: server_config,
                schema: schema(),
                world: descriptor(Epoch::ZERO),
            },
            ServerIdentity::generate().unwrap(),
        )
        .unwrap();
        let mut net = VirtualNetwork::new(7, profile);
        let scene = Scene::new();
        let mut clients = Vec::new();
        for i in 0..client_count {
            let client_addr = addr(30000 + i as u16);
            let client = Client::new(ClientConfig::new(net_config(5), schema())).unwrap();
            clients.push(TestClient {
                client,
                addr: client_addr,
                bound: false,
            });
        }
        let _ = &mut server;
        let _ = &mut net;
        Self {
            net,
            server,
            clients,
            scene,
            entities: Vec::new(),
            server_addr,
            now: 0,
            tick: 0,
        }
    }

    fn with_interest(
        server_config: ReplicationConfig,
        profile: LinkProfile,
        interest: Box<dyn Interest>,
    ) -> Self {
        let server_addr = addr(27015);
        let server = ReplicationServer::with_interest(
            ReplicationHostConfig {
                net: net_config(5),
                replication: server_config,
                schema: schema(),
                world: descriptor(Epoch::ZERO),
            },
            ServerIdentity::generate().unwrap(),
            interest,
        )
        .unwrap();
        Self {
            net: VirtualNetwork::new(7, profile),
            server,
            clients: vec![TestClient {
                client: Client::new(ClientConfig::new(net_config(5), schema())).unwrap(),
                addr: addr(30000),
                bound: false,
            }],
            scene: Scene::new(),
            entities: Vec::new(),
            server_addr,
            now: 0,
            tick: 0,
        }
    }

    fn single_custom(
        server_config: ReplicationConfig,
        profile: LinkProfile,
        max_baseline_ring: usize,
        loader: Box<dyn WorldLoader>,
    ) -> Self {
        let server_addr = addr(27015);
        let server = ReplicationServer::new(
            ReplicationHostConfig {
                net: net_config(5),
                replication: server_config,
                schema: schema(),
                world: descriptor(Epoch::ZERO),
            },
            ServerIdentity::generate().unwrap(),
        )
        .unwrap();
        let mut client_config = ClientConfig::new(net_config(5), schema());
        client_config.max_baseline_ring = max_baseline_ring;
        client_config.loader = loader;
        Self {
            net: VirtualNetwork::new(7, profile),
            server,
            clients: vec![TestClient {
                client: Client::new(client_config).unwrap(),
                addr: addr(30000),
                bound: false,
            }],
            scene: Scene::new(),
            entities: Vec::new(),
            server_addr,
            now: 0,
            tick: 0,
        }
    }

    fn spawn_entity(&mut self, id: u32, pos: Vec3, probe: Probe) -> Entity {
        let entity = self.scene.spawn();
        self.scene.set_local_position(entity, pos).unwrap();
        self.scene.insert(entity, probe).unwrap();
        self.entities.push((NetId(id), entity, ArchetypeId(0)));
        entity
    }

    fn connect_all(&mut self) {
        let server_addr = self.server_addr;
        for client in &mut self.clients {
            client.client.connect(server_addr, None, self.now).unwrap();
        }
    }

    fn tick(&mut self, now: u64) {
        self.now = now;
        while let Some((from, packet)) = self.net.recv(self.server_addr, now) {
            self.server.handle_packet(from, &packet, now);
        }
        for client in &mut self.clients {
            while let Some((_from, packet)) = self.net.recv(client.addr, now) {
                let _ = client.client.handle_packet(&packet, now);
            }
        }
        self.server.update(now);
        for client in &mut self.clients {
            client.client.update(now);
        }
        self.tick += 1;
        if !self.entities.is_empty() {
            self.server
                .publish_frame(&self.scene, self.entities.iter().copied(), self.tick, now)
                .unwrap();
        } else {
            self.server
                .publish_frame(&self.scene, std::iter::empty(), self.tick, now)
                .unwrap();
        }
        for client in &mut self.clients {
            if let Some(info) = client.client.connected_info() {
                if !client.bound {
                    client.bound = true;
                    let _ = info.connection;
                }
            }
            while let Some(packet) = client.client.poll_transmit(now) {
                self.net.send(client.addr, self.server_addr, now, packet);
            }
        }
        loop {
            let Some((to, packet)) = self.server.poll_transmit(now) else {
                break;
            };
            self.net.send(self.server_addr, to, now, packet);
        }
    }

    fn run(&mut self, ms: u64, step: u64) {
        let end = self.now + ms;
        while self.now <= end {
            let now = self.now;
            self.tick(now);
            self.now = now + step;
        }
    }

    fn run_until_world(&mut self, max_ms: u64) {
        let end = self.now + max_ms;
        while self.now <= end {
            self.tick(self.now);
            if self.clients.iter().all(|client| client.client.has_world()) {
                return;
            }
            self.now += 1;
        }
        panic!(
            "client world not ready: has={:?} metrics={:?}",
            self.clients
                .iter()
                .map(|c| c.client.has_world())
                .collect::<Vec<_>>(),
            self.clients
                .iter()
                .map(|c| c.client.metrics())
                .collect::<Vec<_>>()
        );
    }

    fn client_entity(&self, client: usize, id: u32) -> Option<Entity> {
        self.clients[client].client.entity(NetId(id))
    }
}

#[test]
fn baseline_and_delta_snapshot_mirror_works() {
    let mut fx = Fixture::new(replication_config(), LinkProfile::with_latency(10), 2);
    let e1 = fx.spawn_entity(
        1,
        Vec3::new(10.0, 2.0, -3.5),
        Probe {
            health: 100,
            heat: 45.0,
            flag: true,
        },
    );
    fx.spawn_entity(
        2,
        Vec3::new(-4.0, 0.0, 8.0),
        Probe {
            health: 7,
            heat: 10.0,
            flag: false,
        },
    );
    fx.connect_all();
    fx.run_until_world(2_000);
    for i in 0..2 {
        assert_eq!(fx.clients[i].client.epoch(), Some(Epoch::ZERO));
        assert_eq!(fx.clients[i].client.metrics().baselines_applied, 1);
        let entity = fx.client_entity(i, 1).expect("entity 1 mirrored");
        let probe = fx.clients[i]
            .client
            .scene()
            .get::<Probe>(entity)
            .unwrap()
            .expect("probe present");
        assert_eq!(probe.health, 100);
        assert_eq!(probe.flag, true);
        assert!((probe.heat - 45.0).abs() < 0.5, "heat={}", probe.heat);
        let pos = fx.clients[i]
            .client
            .scene()
            .local(entity)
            .unwrap()
            .translation;
        assert!((pos - Vec3::new(10.0, 2.0, -3.5)).length() < 0.01);
        assert!(fx.client_entity(i, 2).is_some());
    }

    // Delta update: only changed entity/fields travel, mirror follows.
    fx.scene
        .insert(
            e1,
            Probe {
                health: 55,
                heat: 45.0,
                flag: false,
            },
        )
        .unwrap();
    fx.scene
        .set_local_position(e1, Vec3::new(12.0, 2.0, -3.5))
        .unwrap();
    // Spawn a third entity and despawn the second.
    fx.spawn_entity(
        3,
        Vec3::new(1.0, 1.0, 1.0),
        Probe {
            health: 3,
            heat: 90.0,
            flag: true,
        },
    );
    let e2 = fx.entities[1].1;
    fx.scene.despawn(e2).unwrap();
    fx.entities.retain(|(id, _, _)| *id != NetId(2));
    fx.run(400, 2);
    for i in 0..2 {
        let c = &fx.clients[i].client;
        assert!(
            c.metrics().snapshots_applied >= 1,
            "metrics={:?}",
            c.metrics()
        );
        let entity1 = c.entity(NetId(1)).unwrap();
        let probe = c.scene().get::<Probe>(entity1).unwrap().unwrap();
        assert_eq!(probe.health, 55);
        assert_eq!(probe.flag, false);
        let pos = c.scene().local(entity1).unwrap().translation;
        assert!((pos - Vec3::new(12.0, 2.0, -3.5)).length() < 0.01);
        assert!(c.entity(NetId(2)).is_none(), "despawn not mirrored");
        assert!(c.entity(NetId(3)).is_some(), "spawn not mirrored");
        assert_eq!(c.metrics().baselines_applied, 1);
    }
}

#[derive(Clone)]
struct DynamicInterest {
    hidden: Arc<Mutex<BTreeSet<u32>>>,
    priorities: Arc<Mutex<BTreeMap<u32, u8>>>,
    default_priority: u8,
}

impl Interest for DynamicInterest {
    fn relevance(
        &self,
        _viewer: Option<NetId>,
        id: NetId,
        _state: &replication::EntityState,
    ) -> Option<u8> {
        if self.hidden.lock().unwrap().contains(&id.0) {
            return None;
        }
        let priority = self
            .priorities
            .lock()
            .unwrap()
            .get(&id.0)
            .copied()
            .unwrap_or(self.default_priority);
        Some(priority)
    }
}

#[test]
fn sixty_bots_under_loss_and_jitter_mirror_correct_state() {
    let config = ReplicationConfig {
        chunk_bytes: 128,
        snapshot_budget_bytes_per_sec: 64 * 1024,
        snapshot_burst_bytes: 96 * 1024,
        ..ReplicationConfig::default()
    };
    let profile = LinkProfile {
        latency_ms: 60,
        jitter_ms: 25,
        loss_permille: 40,
        duplicate_permille: 80,
        bandwidth_bytes_per_sec: 0,
    };
    let mut fx = Fixture::new(config, profile, 1);
    for i in 0..60u32 {
        fx.spawn_entity(
            i + 1,
            Vec3::new(i as f32 * 2.0, 0.5, -(i as f32)),
            Probe {
                health: 1000 + i,
                heat: (i % 100) as f32,
                flag: i % 2 == 0,
            },
        );
    }
    fx.connect_all();
    fx.run_until_world(6_000);
    assert_eq!(fx.server.connection_count(), 1);
    for i in 0..60u32 {
        assert!(
            fx.client_entity(0, i + 1).is_some(),
            "entity {} missing after baseline",
            i + 1
        );
    }

    let mut latest = vec![(1000u32, Vec3::new(0.0, 0.0, 0.0)); 60];
    for i in 0..60usize {
        latest[i] = (1000 + i as u32, Vec3::new(i as f32 * 2.0, 0.5, -(i as f32)));
    }
    for step in 1..=220u32 {
        if step % 5 == 0 {
            for i in 0..60usize {
                let (health, pos) = &mut latest[i];
                *health += 1;
                pos.x += 0.25;
                let entity = fx.entities[i].1;
                fx.scene
                    .insert(
                        entity,
                        Probe {
                            health: *health,
                            heat: (i % 100) as f32,
                            flag: i % 2 == 0,
                        },
                    )
                    .unwrap();
                fx.scene.set_local_position(entity, *pos).unwrap();
            }
        }
        let now = fx.now;
        fx.tick(now);
        fx.now = now + 4;
    }
    fx.run(2_000, 4);
    let c = &fx.clients[0].client;
    for i in 0..60usize {
        let entity = c
            .entity(NetId(i as u32 + 1))
            .unwrap_or_else(|| panic!("entity {} missing", i + 1));
        let probe = c.scene().get::<Probe>(entity).unwrap().unwrap();
        assert_eq!(probe.health, latest[i].0, "entity {} stale health", i + 1);
        let pos = c.scene().local(entity).unwrap().translation;
        assert!(
            (pos - latest[i].1).length() < 0.05,
            "entity {} stale position {pos:?} vs {:?}",
            i + 1,
            latest[i].1
        );
    }
    assert!(c.metrics().snapshots_applied > 0);
}

#[test]
fn interest_hides_entities_and_removes_them_when_visibility_ends() {
    let hidden = Arc::new(Mutex::new(BTreeSet::from([2u32])));
    let priorities = Arc::new(Mutex::new(BTreeMap::new()));
    let interest = DynamicInterest {
        hidden: hidden.clone(),
        priorities,
        default_priority: 64,
    };
    let mut fx = Fixture::with_interest(
        replication_config(),
        LinkProfile::with_latency(10),
        Box::new(interest),
    );
    fx.spawn_entity(
        1,
        Vec3::new(1.0, 0.0, 0.0),
        Probe {
            health: 11,
            heat: 1.0,
            flag: true,
        },
    );
    fx.spawn_entity(
        2,
        Vec3::new(2.0, 0.0, 0.0),
        Probe {
            health: 22,
            heat: 2.0,
            flag: false,
        },
    );
    fx.connect_all();
    fx.run_until_world(2_000);
    assert!(fx.client_entity(0, 1).is_some());
    assert!(
        fx.client_entity(0, 2).is_none(),
        "hidden entity leaked to client"
    );

    hidden.lock().unwrap().remove(&2);
    fx.run(300, 2);
    let entity2 = fx.client_entity(0, 2).expect("entity 2 should appear");
    assert_eq!(
        fx.clients[0]
            .client
            .scene()
            .get::<Probe>(entity2)
            .unwrap()
            .unwrap()
            .health,
        22
    );

    hidden.lock().unwrap().insert(1);
    fx.run(300, 2);
    assert!(
        fx.client_entity(0, 1).is_none(),
        "hidden entity was not removed"
    );
    assert!(fx.client_entity(0, 2).is_some());
}

struct SharedLoader {
    descriptors: Arc<Mutex<Vec<WorldDescriptor>>>,
}

impl WorldLoader for SharedLoader {
    fn prepare(&mut self, descriptor: &WorldDescriptor) -> Result<(), String> {
        self.descriptors.lock().unwrap().push(descriptor.clone());
        Ok(())
    }
}

#[test]
fn epoch_change_loads_new_world_and_replaces_mirror() {
    let descriptors = Arc::new(Mutex::new(Vec::new()));
    let loader = SharedLoader {
        descriptors: descriptors.clone(),
    };
    let mut fx = Fixture::single_custom(
        replication_config(),
        LinkProfile::with_latency(10),
        64,
        Box::new(loader),
    );
    fx.spawn_entity(
        1,
        Vec3::new(1.0, 0.0, 0.0),
        Probe {
            health: 10,
            heat: 1.0,
            flag: true,
        },
    );
    fx.connect_all();
    fx.run_until_world(2_000);
    assert_eq!(descriptors.lock().unwrap().len(), 1);
    assert_eq!(descriptors.lock().unwrap()[0].epoch, Epoch::ZERO);

    for (_, entity, _) in &fx.entities {
        fx.scene.despawn(*entity).unwrap();
    }
    fx.entities.clear();
    let fresh = fx.scene.spawn();
    fx.scene
        .insert(
            fresh,
            Probe {
                health: 77,
                heat: 50.0,
                flag: false,
            },
        )
        .unwrap();
    fx.scene
        .set_local_position(fresh, Vec3::new(9.0, 0.0, 0.0))
        .unwrap();
    fx.entities.push((NetId(1), fresh, ArchetypeId(0)));
    let mut descriptor_next = descriptor(Epoch(1));
    descriptor_next.map_id = 2;
    fx.server.set_world(descriptor_next, fx.now);

    let start = fx.now;
    while fx.now <= start + 2_000 {
        let now = fx.now;
        fx.tick(now);
        fx.now = now + 1;
        if fx.clients[0].client.epoch() == Some(Epoch(1)) && fx.clients[0].client.has_world() {
            break;
        }
    }
    let client = &fx.clients[0].client;
    assert_eq!(client.epoch(), Some(Epoch(1)));
    assert_eq!(client.world().unwrap().map_id, 2);
    assert_eq!(descriptors.lock().unwrap().len(), 2);
    assert_eq!(descriptors.lock().unwrap()[1].epoch, Epoch(1));
    let mirrored = client.entity(NetId(1)).expect("new world entity mirrored");
    let probe = client.scene().get::<Probe>(mirrored).unwrap().unwrap();
    assert_eq!(probe.health, 77);
    let pos = client.scene().local(mirrored).unwrap().translation;
    assert!((pos - Vec3::new(9.0, 0.0, 0.0)).length() < 0.01);
    assert!(client.metrics().baselines_applied >= 2);
}

#[test]
fn missing_baseline_triggers_full_baseline_recovery() {
    let config = ReplicationConfig {
        baseline_retry_ms: 5_000,
        ..replication_config()
    };
    let mut fx = Fixture::single_custom(
        config,
        LinkProfile::with_latency(10),
        1,
        Box::new(client::NoopLoader),
    );
    let entity = fx.spawn_entity(
        1,
        Vec3::new(1.0, 0.0, 0.0),
        Probe {
            health: 1,
            heat: 0.0,
            flag: false,
        },
    );
    fx.connect_all();
    fx.run_until_world(2_000);
    assert_eq!(fx.clients[0].client.metrics().baselines_applied, 1);

    let client_addr = fx.clients[0].addr;
    let server_addr = fx.server_addr;
    fx.net.block(client_addr, server_addr, true);
    fx.scene
        .insert(
            entity,
            Probe {
                health: 2,
                heat: 0.0,
                flag: false,
            },
        )
        .unwrap();
    fx.run(120, 2);
    assert_eq!(fx.clients[0].client.metrics().snapshots_applied, 1);
    assert_eq!(fx.clients[0].client.metrics().baselines_applied, 1);

    fx.scene
        .insert(
            entity,
            Probe {
                health: 3,
                heat: 0.0,
                flag: false,
            },
        )
        .unwrap();
    fx.run(120, 2);
    assert!(
        fx.clients[0].client.metrics().snapshots_missing_baseline > 0,
        "client should notice the evicted baseline"
    );

    fx.net.block(client_addr, server_addr, false);
    fx.run(800, 2);
    let c = &fx.clients[0].client;
    let mirrored = c.entity(NetId(1)).expect("entity after recovery");
    assert_eq!(c.scene().get::<Probe>(mirrored).unwrap().unwrap().health, 3);
    assert!(c.metrics().baselines_applied >= 2);
    assert!(fx.server.metrics().baseline_requests >= 1);
    assert!(fx.server.metrics().baselines_sent >= 2);
}

#[test]
fn low_priority_updates_are_deferred_under_budget() {
    let hidden = Arc::new(Mutex::new(BTreeSet::new()));
    let priorities = Arc::new(Mutex::new(BTreeMap::new()));
    for id in 1..=8u32 {
        priorities.lock().unwrap().insert(id, 250);
    }
    for id in 9..=16u32 {
        priorities.lock().unwrap().insert(id, 10);
    }
    let interest = DynamicInterest {
        hidden,
        priorities: priorities.clone(),
        default_priority: 64,
    };
    let config = ReplicationConfig {
        snapshot_budget_bytes_per_sec: 120,
        snapshot_burst_bytes: 140,
        baseline_retry_ms: 5_000,
        ..replication_config()
    };
    let mut fx = Fixture::with_interest(config, LinkProfile::with_latency(5), Box::new(interest));
    let mut entities = Vec::new();
    for id in 1..=16u32 {
        let entity = fx.spawn_entity(
            id,
            Vec3::new(id as f32, 0.0, 0.0),
            Probe {
                health: 1,
                heat: 0.0,
                flag: false,
            },
        );
        entities.push(entity);
    }
    fx.connect_all();
    fx.run_until_world(2_000);
    let bytes_before = fx.server.metrics().snapshot_bytes_sent;
    let start = fx.now;
    for step in 2..=600u32 {
        for (index, entity) in entities.iter().enumerate() {
            fx.scene
                .insert(
                    *entity,
                    Probe {
                        health: step + index as u32,
                        heat: 0.0,
                        flag: false,
                    },
                )
                .unwrap();
        }
        let now = fx.now;
        fx.tick(now);
        fx.now = now + 5;
    }
    let elapsed_ms = fx.now - start;
    let sent = fx.server.metrics().snapshot_bytes_sent - bytes_before;
    let limit = 140 + 120 * elapsed_ms.div_ceil(1000) + 256;
    assert!(
        sent <= limit,
        "snapshot traffic {sent} exceeded budget bound {limit} over {elapsed_ms} ms"
    );
    let c = &fx.clients[0].client;
    let high_updated = (1..=8u32).any(|id| {
        let e = c.entity(NetId(id)).unwrap();
        c.scene().get::<Probe>(e).unwrap().unwrap().health > 1
    });
    let low_lagged = (9..=16u32).any(|id| {
        let e = c.entity(NetId(id)).unwrap();
        c.scene().get::<Probe>(e).unwrap().unwrap().health < 600 + (id as u32 - 1)
    });
    assert!(high_updated, "high priority updates were not delivered");
    assert!(low_lagged, "low priority updates should lag under budget");
}

#[test]
fn events_delivered_deduplicated_and_stale_dropped() {
    let mut fx = Fixture::new(
        replication_config(),
        LinkProfile {
            latency_ms: 10,
            jitter_ms: 5,
            loss_permille: 0,
            duplicate_permille: 300,
            bandwidth_bytes_per_sec: 0,
        },
        1,
    );
    fx.spawn_entity(
        1,
        Vec3::ZERO,
        Probe {
            health: 1,
            heat: 0.0,
            flag: false,
        },
    );
    fx.connect_all();
    fx.run_until_world(2_000);
    fx.run(150, 2);
    assert!(fx.server.metrics().acks_received >= 1);
    let event_tick = fx.tick + 2;
    fx.server
        .queue_event(true, event_tick, 7, b"reliable-event".to_vec())
        .unwrap();
    fx.server
        .queue_event(false, event_tick, 8, b"unreliable-event".to_vec())
        .unwrap();
    fx.run(200, 2);
    let events = fx.clients[0].client.take_events();
    assert!(
        events
            .iter()
            .any(|event| event.kind == 7 && event.payload == b"reliable-event"),
        "reliable event missing: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == 8 && event.payload == b"unreliable-event"),
        "unreliable event missing: {events:?}"
    );
    let count_kind7 = events.iter().filter(|event| event.kind == 7).count();
    assert_eq!(count_kind7, 1, "reliable event delivered more than once");

    // Stale event older than the applied world tick is dropped.
    fx.server
        .queue_event(true, 1, 9, b"stale".to_vec())
        .unwrap();
    fx.run(200, 2);
    let events = fx.clients[0].client.take_events();
    assert!(
        !events.iter().any(|event| event.kind == 9),
        "stale event was delivered"
    );
    assert!(fx.clients[0].client.metrics().late_events > 0);
}

#[test]
fn owner_state_is_always_in_snapshot_and_owner_stays_visible() {
    let hidden = Arc::new(Mutex::new(BTreeSet::from([1u32])));
    let priorities = Arc::new(Mutex::new(BTreeMap::new()));
    let interest = DynamicInterest {
        hidden: hidden.clone(),
        priorities,
        default_priority: 64,
    };
    let mut fx = Fixture::with_interest(
        replication_config(),
        LinkProfile::with_latency(10),
        Box::new(interest),
    );
    fx.spawn_entity(
        1,
        Vec3::new(1.0, 0.0, 0.0),
        Probe {
            health: 111,
            heat: 10.0,
            flag: true,
        },
    );
    fx.spawn_entity(
        2,
        Vec3::new(2.0, 0.0, 0.0),
        Probe {
            health: 22,
            heat: 20.0,
            flag: false,
        },
    );
    fx.connect_all();
    let mut bound = false;
    for _ in 0..200 {
        let now = fx.now;
        fx.tick(now);
        fx.now = now + 1;
        if !bound {
            if let Some(info) = fx.clients[0].client.connected_info() {
                let conn = info.connection;
                fx.server.bind_owner(conn, Some(NetId(1)));
                bound = true;
            }
        }
        if bound
            && fx.clients[0].client.has_world()
            && fx.clients[0].client.owner_state().is_some()
            && fx
                .server
                .confirmed_baseline(fx.clients[0].client.connected_info().unwrap().connection)
                .is_some()
        {
            break;
        }
    }
    assert!(bound);
    {
        let c = &fx.clients[0].client;
        let owner = c
            .entity(NetId(1))
            .expect("owner is visible even when interest hides it");
        assert_eq!(c.scene().get::<Probe>(owner).unwrap().unwrap().health, 111);
        assert!(c.entity(NetId(2)).is_some());
        let (owner_id, owner_state) = c.owner_state().expect("owner_state present");
        assert_eq!(owner_id, NetId(1));
        assert_eq!(
            owner_state.components[&replication::NetComponentId(1)].fields[&0],
            replication::NetValue::U32(111)
        );
    }
    let before = fx.server.metrics().snapshots_sent;
    fx.run(100, 2);
    assert!(
        fx.server.metrics().snapshots_sent > before,
        "owner state should keep snapshots flowing without changes"
    );
    let (_, state) = fx.clients[0].client.owner_state().unwrap();
    assert_eq!(
        state.components[&replication::NetComponentId(1)].fields[&0],
        replication::NetValue::U32(111)
    );
    let _ = hidden;
}

#[test]
fn owner_only_components_never_reach_other_clients() {
    let mut fx = Fixture::new(replication_config(), LinkProfile::with_latency(5), 2);
    for id in 1..=2u32 {
        let entity = fx.scene.spawn();
        fx.scene
            .set_local_position(entity, Vec3::new(id as f32, 0.0, 0.0))
            .unwrap();
        fx.scene
            .insert(
                entity,
                Probe {
                    health: id * 10,
                    heat: 0.0,
                    flag: false,
                },
            )
            .unwrap();
        fx.scene.insert(entity, Secret { value: id * 100 }).unwrap();
        fx.entities.push((NetId(id), entity, ArchetypeId(0)));
    }
    fx.connect_all();
    let owners = [NetId(1), NetId(2)];
    let mut bound = [false; 2];
    for _ in 0..600 {
        let now = fx.now;
        fx.tick(now);
        fx.now = now + 1;
        for index in 0..2 {
            if !bound[index]
                && let Some(info) = fx.clients[index].client.connected_info()
            {
                fx.server.bind_owner(info.connection, Some(owners[index]));
                bound[index] = true;
            }
        }
        let ready = (0..2).all(|index| {
            let client = &fx.clients[index].client;
            client.has_world()
                && client.owner_state().is_some()
                && client.entity(NetId(1)).is_some()
                && client.entity(NetId(2)).is_some()
        });
        if bound.iter().all(|value| *value) && ready {
            break;
        }
    }
    assert!(bound.iter().all(|value| *value));
    for index in 0..2 {
        let own = owners[index];
        let other = owners[1 - index];
        let client = &fx.clients[index].client;
        let own_entity = client.entity(own).expect("own entity mirrored");
        let other_entity = client.entity(other).expect("other entity mirrored");
        assert_eq!(
            client.scene().get::<Secret>(own_entity).unwrap().unwrap().value,
            own.0 * 100,
            "client {index} must see its own owner-only component"
        );
        assert!(
            client.scene().get::<Secret>(other_entity).unwrap().is_none(),
            "client {index} received another player's owner-only component"
        );
        let (_, state) = client.owner_state().unwrap();
        assert!(
            state.components.contains_key(&replication::NetComponentId(2)),
            "owner snapshot state must carry the owner-only component"
        );
    }
}

#[test]
fn archetype_factory_creates_local_entity_before_state_application() {
    let mut fx = Fixture::new(replication_config(), LinkProfile::with_latency(5), 1);
    fx.clients[0]
        .client
        .archetypes_mut()
        .register(ArchetypeId(5), |scene| {
            let entity = scene.spawn();
            scene
                .insert(entity, scene::Name::new("from-archetype"))
                .unwrap();
            entity
        });
    let entity = fx.scene.spawn();
    fx.scene
        .insert(
            entity,
            Probe {
                health: 9,
                heat: 1.0,
                flag: false,
            },
        )
        .unwrap();
    fx.entities.push((NetId(1), entity, ArchetypeId(5)));
    fx.connect_all();
    fx.run_until_world(2_000);
    let local = fx.client_entity(0, 1).expect("mirrored");
    assert_eq!(
        fx.clients[0].client.scene().find_named("from-archetype"),
        Some(local)
    );
    assert_eq!(
        fx.clients[0]
            .client
            .scene()
            .get::<Probe>(local)
            .unwrap()
            .unwrap()
            .health,
        9
    );
}
