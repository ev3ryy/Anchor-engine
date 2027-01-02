use std::net::SocketAddr;

use client::{Client, ClientConfig};
use net::udp::UdpEndpoint;
use net::{NetConfig, ServerIdentity};
use physics::PhysicsSettings;
use replication::{NetId as RepNetId, NetSchema};
use scene::{Character, Collider, ColliderShape, Entity, RigidBody, Vec3};
use server::runtime::{ServerHooks, ServerRuntime, ServerRuntimeConfig};
use sim::{BaseCommand, MovementSimulation, SimWorld};


const BUILD: [u8; 32] = [9; 32];

struct Hooks;

impl ServerHooks<MovementSimulation> for Hooks {
    fn spawn_player(
        &mut self,
        _connection: net::ConnectionId,
        world: &mut SimWorld<MovementSimulation>,
    ) -> Option<Entity> {
        let entity = world.scene_mut().spawn();
        world
            .scene_mut()
            .set_local_position(entity, Vec3::new(0.0, 0.05, 0.0))
            .ok()?;
        world.scene_mut().insert(entity, Character::default()).ok()?;
        Some(entity)
    }
}

fn world() -> SimWorld<MovementSimulation> {
    let mut world = SimWorld::new(
        MovementSimulation,
        &PhysicsSettings {
            worker_threads: 1,
            ..PhysicsSettings::default()
        },
    )
    .expect("world");
    let floor = world.scene_mut().spawn();
    world
        .scene_mut()
        .set_local_position(floor, Vec3::new(0.0, -0.5, 0.0))
        .unwrap();
    world
        .scene_mut()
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
    world
        .scene_mut()
        .insert(
            floor,
            RigidBody {
                motion: scene::MotionType::Static,
                ..RigidBody::default()
            },
        )
        .unwrap();
    world.sync();
    world
}

#[test]
fn real_udp_runtime_connects_replicates_and_moves_the_owner() {
    let schema = NetSchema::new();
    let mut config = ServerRuntimeConfig::new(
        "127.0.0.1:0".parse::<SocketAddr>().unwrap(),
        schema.clone(),
        BUILD,
    );
    config.replication.snapshot_budget_bytes_per_sec = 0;
    let mut runtime = ServerRuntime::new(
        config,
        ServerIdentity::generate().unwrap(),
        world(),
        Hooks,
    )
    .unwrap();
    let server_addr = runtime.local_addr().unwrap();
    let endpoint = UdpEndpoint::bind("127.0.0.1:0").unwrap();
    let mut client = Client::new(ClientConfig::new(
        NetConfig {
            build_id: BUILD,
            ..NetConfig::default()
        },
        schema,
    ))
    .unwrap();
    client.connect(server_addr, None, 0).unwrap();

    let mut now = 0u64;
    let mut next_tick = 16u64;
    let mut sent = 0u32;
    let mut moved = false;
    while now < 3_000 {
        while let Some((_, packet)) = endpoint.recv_from().unwrap() {
            client.handle_packet(&packet, now).unwrap();
        }
        runtime.pump(now).unwrap();
        client.update(now);

        while now >= next_tick {
            runtime.step(now).unwrap();
            next_tick += 16;
        }
        if client.has_world() {
            let steps = client.take_input_steps(now);
            for _ in 0..steps {
                let command = BaseCommand {
                    r#move: [0, 32_767],
                    interp_delay: 2,
                    ..BaseCommand::default()
                };
                client.send_command(command, now).unwrap();
                sent += 1;
            }
        }
        while let Some(packet) = client.poll_transmit(now) {
            endpoint.send_to(&packet, server_addr).unwrap();
        }
        runtime.pump(now).unwrap();
        if client.has_world() && sent > 20 {
            if let Some((_, state)) = client.owner_state() {
                if state.transform.translation.z < -1.0 {
                    moved = true;
                    break;
                }
            }
        }
        now += 1;
    }

    assert!(client.connected_info().is_some(), "client connected");
    assert!(client.has_world(), "client applied baseline: {:?}", client.metrics());
    let owner = client.owner_net_id().expect("owner bound");
    assert_eq!(owner, RepNetId(1));
    assert!(client.entity(owner).is_some(), "owner entity mirrored");
    assert!(runtime.owner(net::ConnectionId(1)).is_some());
    assert!(moved, "owner movement replicated: {:?}", client.owner_state());
}
