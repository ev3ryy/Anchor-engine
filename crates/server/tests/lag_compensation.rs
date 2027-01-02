mod project_shared;

use std::net::SocketAddr;

use client::{Client, ClientConfig};
use net::virtual_net::{LinkProfile, VirtualNetwork};
use net::{NetConfig, ServerIdentity};
use physics::PhysicsSettings;
use replication::{
    DeltaMode, Epoch, NetComponentDef, NetSchema, OwnerMode, Quantizer, WorldDescriptor,
};
use scene::{Character, Collider, ColliderShape, Entity, RigidBody, Scene, Vec3};
use server::{ReplicationConfig, ReplicationHostConfig, ReplicationServer};
use sim::{BaseCommand, NetId, SimWorld, ViewTime};

use project_shared::{
    BUTTON_FIRE, CombatEvent, CombatEvents, Health, ProjectShared, Weapon, prepare_resources,
    register_project,
};

const TICK_MS: f64 = 1000.0 / 64.0;
const BUILD: u8 = 9;

const EVENT_DAMAGE: u16 = 1;
const EVENT_DEATH: u16 = 2;
const EVENT_EFFECT: u16 = 3;
const EVENT_DOOR: u16 = 4;

fn net_config() -> NetConfig {
    NetConfig {
        build_id: [BUILD; 32],
        ..NetConfig::default()
    }
}

fn schema() -> NetSchema {
    register_project();
    let mut schema = NetSchema::new();
    schema
        .add_component(
            NetComponentDef::new(1, "combat_health", DeltaMode::Fields, OwnerMode::All)
                .field(
                    0,
                    "current",
                    Quantizer::F32Quantized {
                        min: 0.0,
                        max: 200.0,
                        bits: 16,
                    },
                )
                .field(
                    1,
                    "max",
                    Quantizer::F32Quantized {
                        min: 0.0,
                        max: 200.0,
                        bits: 16,
                    },
                ),
        )
        .unwrap();
    schema
}

fn descriptor(schema: &NetSchema) -> WorldDescriptor {
    WorldDescriptor {
        epoch: Epoch::ZERO,
        map_id: 1,
        content_revision: 1,
        build_id: [BUILD; 32],
        schema_hash: schema.hash(),
        seed: 7,
        rules_hash: 11,
    }
}

fn add_floor(scene: &mut Scene) {
    let floor = scene.spawn();
    scene
        .set_local_position(floor, Vec3::new(0.0, -0.5, 0.0))
        .unwrap();
    scene
        .insert(
            floor,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(100.0, 0.5, 100.0),
                },
                layer: scene::CollisionLayer::World,
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(
            floor,
            RigidBody {
                motion: scene::MotionType::Static,
                ..RigidBody::default()
            },
        )
        .unwrap();
}

fn add_player(scene: &mut Scene, position: Vec3, weapon: Weapon) -> Entity {
    let player = scene.spawn();
    scene.set_local_position(player, position).unwrap();
    scene.insert(player, Character::default()).unwrap();
    scene.insert(player, Health::default()).unwrap();
    scene.insert(player, weapon).unwrap();
    player
}

fn build_world() -> (SimWorld<ProjectShared>, Entity, Entity) {
    let mut world = SimWorld::new(
        ProjectShared,
        &PhysicsSettings {
            worker_threads: 1,
            ..PhysicsSettings::default()
        },
    )
    .unwrap();
    add_floor(world.scene_mut());
    let shooter = add_player(
        world.scene_mut(),
        Vec3::new(0.0, 0.05, 0.0),
        Weapon {
            cooldown_ticks: 4,
            ..Weapon::default()
        },
    );
    let target = add_player(
        world.scene_mut(),
        Vec3::new(0.0, 0.05, -4.0),
        Weapon::default(),
    );
    world.insert_net_id(NetId(1), shooter);
    world.insert_net_id(NetId(2), target);
    prepare_resources(&mut world);
    world.sync();
    (world, shooter, target)
}

fn publish_combat_events(
    world: &mut SimWorld<ProjectShared>,
    server: &mut ReplicationServer<BaseCommand>,
    tick: u64,
) {
    let events = world
        .resources_mut()
        .get_mut::<CombatEvents>()
        .unwrap()
        .take();
    for event in events {
        let (kind, payload) = match event {
            CombatEvent::Damage { target, damage, .. } => {
                let mut payload = Vec::with_capacity(8);
                payload.extend_from_slice(&target.raw().to_le_bytes());
                payload.extend_from_slice(&damage.to_le_bytes());
                (EVENT_DAMAGE, payload)
            }
            CombatEvent::Death { target, .. } => (EVENT_DEATH, target.raw().to_le_bytes().to_vec()),
            CombatEvent::Effect { kind, point, .. } => {
                let mut payload = Vec::with_capacity(8);
                payload.extend_from_slice(&kind.to_le_bytes());
                payload.extend_from_slice(&point.x.to_le_bytes());
                payload.extend_from_slice(&point.y.to_le_bytes());
                payload.extend_from_slice(&point.z.to_le_bytes());
                (EVENT_EFFECT, payload)
            }
            CombatEvent::DoorToggled { door, open, .. } => {
                let mut payload = Vec::with_capacity(5);
                payload.extend_from_slice(&door.raw().to_le_bytes());
                payload.push(u8::from(open));
                (EVENT_DOOR, payload)
            }
        };
        let _ = server.queue_event(false, tick, kind, payload);
    }
}

struct NetClient {
    client: Client<BaseCommand>,
    addr: SocketAddr,
    bound: bool,
}

struct Harness {
    net: VirtualNetwork,
    server: ReplicationServer<BaseCommand>,
    world: SimWorld<ProjectShared>,
    clients: Vec<NetClient>,
    server_addr: SocketAddr,
    now: u64,
    tick: u64,
    next_tick_ms: f64,
    events: Vec<(u16, Vec<u8>)>,
}

impl Harness {
    fn new(profile: LinkProfile, client_count: usize) -> Self {
        let schema = schema();
        let server_addr = SocketAddr::from(([127, 0, 0, 1], 27015));
        let server = ReplicationServer::new(
            ReplicationHostConfig {
                net: net_config(),
                replication: ReplicationConfig {
                    snapshot_budget_bytes_per_sec: 0,
                    ..ReplicationConfig::default()
                },
                schema: schema.clone(),
                world: descriptor(&schema),
            },
            ServerIdentity::generate().unwrap(),
        )
        .unwrap();
        let (world, _, _) = build_world();
        let mut clients = Vec::new();
        for index in 0..client_count {
            let mut client = Client::new(ClientConfig::new(net_config(), schema.clone())).unwrap();
            client.connect(server_addr, None, 0).unwrap();
            clients.push(NetClient {
                client,
                addr: SocketAddr::from(([127, 0, 0, 1], 30000 + index as u16)),
                bound: false,
            });
        }
        Self {
            net: VirtualNetwork::new(21, profile),
            server,
            world,
            clients,
            server_addr,
            now: 0,
            tick: 0,
            next_tick_ms: 0.0,
            events: Vec::new(),
        }
    }

    fn pump(&mut self) {
        let now = self.now;
        while let Some((from, packet)) = self.net.recv(self.server_addr, now) {
            self.server.handle_packet(from, &packet, now);
        }
        for client in &mut self.clients {
            while let Some((_, packet)) = self.net.recv(client.addr, now) {
                let _ = client.client.handle_packet(&packet, now);
            }
        }
        self.server.update(now);
        for client in &mut self.clients {
            client.client.update(now);
            while let Some(event) = client.client.pop_event() {
                self.events.push((event.kind, event.payload));
            }
        }
        for index in 0..self.clients.len() {
            if !self.clients[index].bound {
                if let Some(info) = self.clients[index].client.connected_info() {
                    self.server.bind_owner(
                        info.connection,
                        Some(replication::NetId((index + 1) as u32)),
                    );
                    self.clients[index].bound = true;
                }
            }
        }
        if now as f64 >= self.next_tick_ms {
            let tick = self.tick;
            self.server.apply_inputs(&mut self.world, tick);
            self.world.step().unwrap();
            publish_combat_events(&mut self.world, &mut self.server, tick);
            self.server
                .publish_sim_world(&self.world, tick, now)
                .unwrap();
            self.tick += 1;
            self.next_tick_ms += TICK_MS;
        }
        for client in &mut self.clients {
            while let Some(packet) = client.client.poll_transmit(now) {
                self.net.send(client.addr, self.server_addr, now, packet);
            }
        }
        while let Some((to, packet)) = self.server.poll_transmit(now) {
            self.net.send(self.server_addr, to, now, packet);
        }
    }

    fn run_ms(&mut self, ms: u64) {
        for _ in 0..ms {
            self.pump();
            self.now += 1;
        }
    }

    fn run_until_world(&mut self, max_ms: u64) {
        for _ in 0..max_ms {
            self.pump();
            self.now += 1;
            if self.clients.iter().all(|client| client.client.has_world())
                && self
                    .clients
                    .iter()
                    .all(|client| client.client.connected_info().is_some())
            {
                return;
            }
        }
        panic!("clients did not reach a world");
    }
}

#[test]
fn forged_view_time_is_clamped_and_damage_replicates_as_state_and_events() {
    let mut harness = Harness::new(LinkProfile::with_latency(25), 2);
    harness.run_until_world(3_000);
    // Let both clients confirm a live baseline/snapshot before the shot.
    harness.run_ms(300);

    let command = BaseCommand {
        buttons: BUTTON_FIRE,
        pressed: BUTTON_FIRE,
        view_time: ViewTime::new(99_999, 0xFFFF),
        interp_delay: 2,
        ..BaseCommand::default()
    };
    harness.clients[0]
        .client
        .send_command(command, harness.now)
        .unwrap();
    harness.run_ms(600);

    let metrics = harness.server.metrics();
    assert!(
        metrics.view_time_clamped >= 1,
        "forged future view time must be clamped: {metrics:?}"
    );
    assert!(
        metrics.lag_hits >= 1,
        "server must resolve the hit: {metrics:?}"
    );
    assert!(metrics.lag_shots >= 1);
    assert!(
        metrics.lag_max_rewind_ticks <= 13,
        "rewind must stay within max_rewind"
    );

    // Target client sees the authoritative health state on the mirrored entity.
    let target_id = replication::NetId(2);
    let target_entity = harness.clients[1]
        .client
        .entity(target_id)
        .expect("target mirrored on client 1");
    let health = harness.clients[1]
        .client
        .scene()
        .get::<Health>(target_entity)
        .unwrap()
        .unwrap()
        .current;
    assert!(
        (health - 50.0).abs() < 0.1,
        "damage replicated through snapshot: health={health}"
    );

    // Damage and effect events arrived as presentation notifications.
    assert!(
        harness.events.iter().any(|(kind, _)| *kind == EVENT_DAMAGE),
        "damage event delivered: {:?}",
        harness.events
    );
    assert!(
        harness.events.iter().any(|(kind, _)| *kind == EVENT_EFFECT),
        "effect event delivered"
    );
}

#[test]
fn shot_over_lossy_link_still_resolves_on_server_and_replicates() {
    let profile = LinkProfile {
        latency_ms: 60,
        jitter_ms: 12,
        loss_permille: 30,
        duplicate_permille: 15,
        bandwidth_bytes_per_sec: 0,
    };
    let mut harness = Harness::new(profile, 2);
    harness.run_until_world(4_000);
    harness.run_ms(500);

    let command = BaseCommand {
        buttons: BUTTON_FIRE,
        pressed: BUTTON_FIRE,
        view_time: ViewTime::new(harness.tick.min(u64::from(u32::MAX)) as u32, 0),
        interp_delay: 3,
        ..BaseCommand::default()
    };
    harness.clients[0]
        .client
        .send_command(command, harness.now)
        .unwrap();
    // Resend the same window so a dropped datagram does not mask the shot.
    for _ in 0..8 {
        let _ = harness.clients[0].client.resend_recent_input(harness.now);
        harness.run_ms(50);
    }
    harness.run_ms(500);

    let metrics = harness.server.metrics();
    assert!(
        metrics.lag_hits >= 1,
        "shot under loss must hit: {metrics:?}"
    );
    let target_entity = harness.clients[1]
        .client
        .entity(replication::NetId(2))
        .expect("target mirrored");
    let health = harness.clients[1]
        .client
        .scene()
        .get::<Health>(target_entity)
        .unwrap()
        .unwrap()
        .current;
    assert!(health < 100.0, "damage replicated under loss: {health}");
}

#[test]
fn peeker_stand_measures_confirmed_shot_latency_across_rtt_and_jitter() {
    // RTT / jitter matrix from the stage acceptance budget. The shot must be applied and the
    // defender must see its state/event without stale snapshot queuing; the measured tick
    // latency is asserted against the link profile plus interpolation budget.
    let profiles = [(20u32, 0u32), (80, 10), (150, 30), (250, 30)];
    for (latency_ms, jitter_ms) in profiles {
        // The virtual link applies latency and jitter per direction, so the matrix's RTT is
        // split into one-way halves.
        let profile = LinkProfile {
            latency_ms: latency_ms / 2,
            jitter_ms: jitter_ms / 2,
            loss_permille: 0,
            duplicate_permille: 0,
            bandwidth_bytes_per_sec: 0,
        };
        let mut harness = Harness::new(profile, 2);
        harness.run_until_world(5_000);
        harness.run_ms(400);
        let sent_ms = harness.now;
        let command = BaseCommand {
            buttons: BUTTON_FIRE,
            pressed: BUTTON_FIRE,
            view_time: ViewTime::new(harness.client_render_tick(), 0),
            interp_delay: 2,
            ..BaseCommand::default()
        };
        harness.clients[0]
            .client
            .send_command(command, harness.now)
            .unwrap();
        let mut defender_seen_ms = None;
        for _ in 0..1_500 {
            harness.pump();
            harness.now += 1;
            let target_entity = harness.clients[1].client.entity(replication::NetId(2));
            if let Some(entity) = target_entity {
                let health = harness.clients[1]
                    .client
                    .scene()
                    .get::<Health>(entity)
                    .ok()
                    .flatten()
                    .map(|health| health.current)
                    .unwrap_or(100.0);
                if health < 100.0 {
                    defender_seen_ms = Some(harness.now);
                    break;
                }
            }
        }
        let seen_ms = defender_seen_ms.unwrap_or_else(|| {
            panic!(
                "peeker shot not confirmed for RTT {latency_ms} ms jitter {jitter_ms} ms: {:?}",
                harness.server.metrics()
            )
        });
        let observed_ms = seen_ms.saturating_sub(sent_ms);
        // One round trip plus jitter in both directions, interpolation and a tick of slack.
        let budget_ms = u64::from(latency_ms) + u64::from(jitter_ms) * 2 + 100;
        assert!(
            observed_ms <= budget_ms,
            "peeker latency regression: RTT {latency_ms} jitter {jitter_ms} observed {observed_ms} ms budget {budget_ms} ms"
        );
        assert!(
            harness.server.metrics().lag_hits >= 1,
            "server must confirm the shot in the peeker stand (RTT {latency_ms})"
        );
        assert!(
            harness.server.metrics().lag_max_rewind_ticks <= 13,
            "rewind window must stay bounded"
        );
        assert!(
            harness.server.metrics().snapshots_skipped_budget == 0,
            "unlimited benchmark budget must not skip snapshots"
        );
    }
}

impl Harness {
    fn client_render_tick(&self) -> u32 {
        if self.clients.is_empty() {
            0
        } else {
            self.clients[0]
                .client
                .render_tick(self.now)
                .max(0.0)
                .floor()
                .min(f64::from(u32::MAX)) as u32
        }
    }
}
