use std::net::SocketAddr;

use client::{Client, ClientConfig, PredictionConfig, PredictionWorld};
use net::virtual_net::{LinkProfile, VirtualNetwork};
use net::{NetConfig, ServerIdentity};
use physics::PhysicsSettings;
use replication::{Epoch, NetId as RepNetId, NetSchema, WorldDescriptor};
use scene::{Character, Collider, ColliderShape, Entity, RigidBody, Scene, Vec3};
use server::{ReplicationConfig, ReplicationHostConfig, ReplicationServer};
use sim::{BaseCommand, InputQueue, MovementConfig, MovementSimulation, SimWorld};

const BUTTON_JUMP: u32 = 1 << 2;
const BUTTON_SPRINT: u32 = 1 << 4;

const TICK_MS: f64 = 1000.0 / 64.0;
const BUILD: u8 = 7;

fn net_config() -> NetConfig {
    NetConfig {
        build_id: [BUILD; 32],
        ..NetConfig::default()
    }
}

fn descriptor(schema: &NetSchema) -> WorldDescriptor {
    WorldDescriptor {
        epoch: Epoch::ZERO,
        map_id: 1,
        content_revision: 1,
        build_id: [BUILD; 32],
        schema_hash: schema.hash(),
        seed: 1,
        rules_hash: 2,
    }
}

fn floor_positions(scene: &mut Scene) {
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
    let wall = scene.spawn();
    scene
        .set_local_position(wall, Vec3::new(0.0, 1.0, -4.0))
        .unwrap();
    scene
        .insert(
            wall,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(2.0, 1.0, 0.5),
                },
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(
            wall,
            RigidBody {
                motion: scene::MotionType::Static,
                ..RigidBody::default()
            },
        )
        .unwrap();
}

fn add_player(scene: &mut Scene, position: Vec3) -> Entity {
    let player = scene.spawn();
    scene.set_local_position(player, position).unwrap();
    scene.insert(player, Character::default()).unwrap();
    player
}

fn player_start(index: usize) -> Vec3 {
    if index == 0 {
        Vec3::new(0.0, 0.05, 0.0)
    } else {
        Vec3::new(5.0 * index as f32, 0.05, 0.0)
    }
}

fn build_world(player_count: usize) -> (SimWorld<MovementSimulation>, Vec<Entity>) {
    let mut world = SimWorld::new(
        MovementSimulation,
        &PhysicsSettings {
            worker_threads: 1,
            ..PhysicsSettings::default()
        },
    )
    .unwrap();
    floor_positions(world.scene_mut());
    let mut players = Vec::new();
    for index in 0..player_count {
        let player = add_player(world.scene_mut(), player_start(index));
        world.insert_net_id(sim::NetId((index + 1) as u32), player);
        players.push(player);
    }
    world.sync();
    world.resources_mut().insert(MovementConfig {
        sprint_button: BUTTON_SPRINT,
        jump_button: BUTTON_JUMP,
        ..MovementConfig::default()
    });
    (world, players)
}

fn build_prediction_world(index: usize) -> (SimWorld<MovementSimulation>, Entity) {
    let mut world = SimWorld::new(
        MovementSimulation,
        &PhysicsSettings {
            worker_threads: 1,
            ..PhysicsSettings::default()
        },
    )
    .unwrap();
    floor_positions(world.scene_mut());
    let player = add_player(world.scene_mut(), player_start(index));
    world.sync();
    world.resources_mut().insert(MovementConfig {
        sprint_button: BUTTON_SPRINT,
        jump_button: BUTTON_JUMP,
        ..MovementConfig::default()
    });
    (world, player)
}

fn command(forward: i16, strafe: i16, jump: bool) -> BaseCommand {
    BaseCommand {
        r#move: [strafe, forward],
        yaw: 0,
        pitch: 0,
        buttons: if jump { BUTTON_JUMP } else { 0 },
        pressed: if jump { BUTTON_JUMP } else { 0 },
        interp_delay: 2,
        ..BaseCommand::default()
    }
}

struct ClientHarness {
    client: Client<BaseCommand>,
    addr: SocketAddr,
    prediction_attached: bool,
    bound: bool,
    command_index: u32,
}

struct Harness {
    net: VirtualNetwork,
    server: ReplicationServer<BaseCommand>,
    world: SimWorld<MovementSimulation>,
    server_players: Vec<Entity>,
    clients: Vec<ClientHarness>,
    server_addr: SocketAddr,
    now: u64,
    tick: u64,
    next_tick_ms: f64,
    moving: bool,
    max_player_y: f32,
}

impl Harness {
    fn new(profile: LinkProfile, client_count: usize) -> Self {
        let schema = NetSchema::new();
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
        let (world, server_players) = build_world(client_count);
        let mut clients = Vec::new();
        for i in 0..client_count {
            let mut client =
                Client::new(ClientConfig::new(net_config(), schema.clone())).unwrap();
            client.connect(server_addr, None, 0).unwrap();
            clients.push(ClientHarness {
                client,
                addr: SocketAddr::from(([127, 0, 0, 1], 30000 + i as u16)),
                prediction_attached: false,
                bound: false,
                command_index: 0,
            });
        }
        Self {
            net: VirtualNetwork::new(11, profile),
            server,
            world,
            server_players,
            clients,
            server_addr,
            now: 0,
            tick: 0,
            next_tick_ms: 0.0,
            moving: true,
            max_player_y: 0.0,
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
        }

        // Bind each owner once the encrypted session is up, before the baseline finishes.
        for index in 0..self.clients.len() {
            if !self.clients[index].bound {
                if let Some(info) = self.clients[index].client.connected_info() {
                    self.server
                        .bind_owner(info.connection, Some(RepNetId((index + 1) as u32)));
                    self.clients[index].bound = true;
                }
            }
        }

        if now as f64 >= self.next_tick_ms {
            let tick = self.tick;
            self.server.apply_inputs(&mut self.world, tick);
            self.world.step().unwrap();
            if let Some(pose) = self
                .world
                .physics()
                .character_pose(self.server_players[0])
            {
                self.max_player_y = self.max_player_y.max(pose.position.y);
            }
            self.server
                .publish_sim_world(&self.world, tick, now)
                .unwrap();
            self.tick += 1;
            self.next_tick_ms += TICK_MS;
        }

        for index in 0..self.clients.len() {
            if !self.clients[index].client.has_world() {
                continue;
            }
            if !self.clients[index].prediction_attached {
                let (pred_world, pred_player) = build_prediction_world(index);
                let predictor = PredictionWorld::new(
                    pred_world,
                    RepNetId((index + 1) as u32),
                    pred_player,
                    PredictionConfig::default(),
                );
                self.clients[index]
                    .client
                    .attach_prediction(Box::new(predictor));
                self.clients[index].prediction_attached = true;
            }
            let steps = self.clients[index].client.take_input_steps(now);
            for _ in 0..steps {
                let command_index = self.clients[index].command_index;
                self.clients[index].command_index += 1;
                let (forward, strafe, jump) = if self.moving {
                    let forward = if command_index < 90 || (140..180).contains(&command_index) {
                        32767
                    } else {
                        0
                    };
                    let strafe = if (180..240).contains(&command_index) {
                        32767
                    } else {
                        0
                    };
                    (forward, strafe, command_index == 30 || command_index == 120)
                } else {
                    (0, 0, false)
                };
                let cmd = command(forward, strafe, jump);
                let _ = self.clients[index].client.send_command(cmd, now);
            }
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
            if self
                .clients
                .iter()
                .all(|client| client.client.has_world() && client.client.prediction_state().is_some())
            {
                return;
            }
        }
        panic!(
            "client world not ready: connected={:?} metrics={:?}",
            self.clients
                .iter()
                .map(|c| c.client.connected_info().is_some())
                .collect::<Vec<_>>(),
            self.clients.iter().map(|c| c.client.metrics()).collect::<Vec<_>>()
        );
    }

    fn server_player_position(&self, index: usize) -> Vec3 {
        self.world
            .physics()
            .character_pose(self.server_players[index])
            .expect("server player exists")
            .position
    }

    fn client_predicted_position(&self, index: usize) -> Option<Vec3> {
        self.clients[index]
            .client
            .prediction_state()
            .map(|state| state.transform.translation)
    }
}

#[test]
fn client_and_server_move_together_under_latency_jitter_and_loss() {
    let profile = LinkProfile {
        latency_ms: 40,
        jitter_ms: 8,
        loss_permille: 15,
        duplicate_permille: 10,
        bandwidth_bytes_per_sec: 0,
    };
    let mut harness = Harness::new(profile, 1);
    harness.run_until_world(3_000);
    // Drive enough commands for walking, strafing, jumping, and settling.
    harness.run_ms(5_500);

    let server = harness.server_player_position(0);
    let predicted = harness.client_predicted_position(0).unwrap();
    let error = (server - predicted).length();
    assert!(
        error < 0.15,
        "prediction diverged: server={server:?} predicted={predicted:?} error={error} metrics={:?}",
        harness.clients[0].client.metrics()
    );
    assert!(server.z < -1.0 || server.x > 1.0, "player did not move: {server:?}");
    assert!(server.z > -3.6, "obstacle must stop the character: {server:?}");
    assert!(harness.max_player_y > 0.4, "jump did not leave the ground: {}", harness.max_player_y);
    let metrics = harness.clients[0].client.metrics();
    assert!(metrics.commands_sent > 100);
    assert!(metrics.predicted_ticks > 100);
    assert!(
        metrics.prediction_corrections < metrics.commands_sent / 2,
        "too many corrections: {metrics:?}"
    );
}

#[test]
fn teleport_causes_hard_reset_and_client_follows_new_server_pose() {
    let mut harness = Harness::new(LinkProfile::with_latency(20), 1);
    harness.moving = false;
    harness.run_until_world(2_000);
    harness.run_ms(300);
    assert!(
        (harness.server_player_position(0) - harness.client_predicted_position(0).unwrap()).length()
            < 0.1,
        "initial mismatch server={:?} predicted={:?} sm={:?} cm={:?}",
        harness.server_player_position(0),
        harness.client_predicted_position(0),
        harness.server.metrics(),
        harness.clients[0].client.metrics()
    );

    let teleported = Vec3::new(25.0, 0.05, -15.0);
    let player = harness.server_players[0];
    harness
        .world
        .scene_mut()
        .set_local_position(player, teleported)
        .unwrap();
    harness.world.sync();
    harness.run_ms(500);

    let server = harness.server_player_position(0);
    let predicted = harness.client_predicted_position(0).unwrap();
    assert!(
        (server - predicted).length() < 0.15,
        "client did not follow teleport: server={server:?} predicted={predicted:?} server_metrics={:?} client_metrics={:?}",
        harness.server.metrics(),
        harness.clients[0].client.metrics()
    );
    let metrics = harness.clients[0].client.metrics();
    assert!(
        metrics.prediction_hard_resets >= 1,
        "teleport must be a hard reset: {metrics:?}"
    );
    assert!(metrics.max_correction_distance > 2.0);
}

#[test]
fn two_sessions_see_each_other_and_interpolate_remote_players() {
    let mut harness = Harness::new(LinkProfile::with_latency(30), 2);
    harness.run_until_world(3_000);
    harness.run_ms(900);

    let server0 = harness.server_player_position(0);
    let server1 = harness.server_player_position(1);
    assert!((server0 - server1).length() > 2.0);

    for (index, (own, other)) in [(1u32, 2u32), (2u32, 1u32)].into_iter().enumerate() {
        let client = &harness.clients[index].client;
        assert!(
            client.entity(RepNetId(other)).is_some(),
            "client {index} does not see the other player"
        );
        let predicted = client.prediction_state().unwrap();
        let server_own = if own == 1 { server0 } else { server1 };
        assert!(
            (predicted.transform.translation - server_own).length() < 1.0,
            "client {index} own={own} predicted={:?} server={server_own:?} metrics={:?}",
            predicted.transform.translation,
            client.metrics()
        );
        let samples = client.sample_interpolated(harness.now - 1);
        assert!(
            samples.iter().all(|(id, _)| id.0 != own),
            "local owner must not be interpolated"
        );
        let remote = samples
            .iter()
            .find(|(id, _)| id.0 == other)
            .map(|(_, transform)| transform.translation)
            .expect("remote player interpolated");
        let server_other = if other == 1 { server0 } else { server1 };
        assert!(
            (remote - server_other).length() < 1.0,
            "remote pose lags/interpolates: remote={remote:?} server={server_other:?}"
        );
        let metrics = client.metrics();
        assert!(metrics.timeline_samples > 5);
        assert!(metrics.interp_delay_ticks >= 2);
    }
}

#[test]
fn duplicate_input_packets_do_not_execute_a_command_twice() {
    let mut harness = Harness::new(LinkProfile::with_latency(20), 1);
    harness.run_until_world(2_000);
    harness.run_ms(500);
    let mut queue = InputQueue::new();
    let cmd = command(32767, 0, false);
    let _ = queue.accept(1, cmd, 8);
    let _ = queue.accept(1, cmd, 8);
    assert!(queue.poll(0).is_some());
    assert_eq!(queue.last_cmd_seq(), 1);
    assert!(queue.poll(1).is_none());
}

#[test]
fn empty_input_ticks_do_not_advance_command_sequence() {
    let mut queue = InputQueue::new();
    for tick in 0..5 {
        assert!(queue.poll(tick).is_none());
    }
    assert_eq!(queue.last_cmd_seq(), 0);
    let cmd = command(32767, 0, false);
    queue.accept(1, cmd, 8);
    assert!(queue.poll(5).is_some());
    assert_eq!(queue.last_cmd_seq(), 1);
    assert_eq!(queue.last_cmd_tick(), 5);
}
