use physics::PhysicsSettings;
use scene::{Character, Collider, ColliderShape, RigidBody, Vec3};
use sim::{
    BaseCommand, MovementConfig, MovementSimulation, SimWorld, TickInput,
};

const BUTTON_JUMP: u32 = 1 << 2;
const BUTTON_SPRINT: u32 = 1 << 4;

fn world() -> SimWorld<MovementSimulation> {
    let mut world = SimWorld::new(
        MovementSimulation,
        &PhysicsSettings {
            worker_threads: 1,
            ..PhysicsSettings::default()
        },
    )
    .unwrap();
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
    let wall = world.scene_mut().spawn();
    world
        .scene_mut()
        .set_local_position(wall, Vec3::new(0.0, 1.0, -4.0))
        .unwrap();
    world
        .scene_mut()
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
    world
        .scene_mut()
        .insert(
            wall,
            RigidBody {
                motion: scene::MotionType::Static,
                ..RigidBody::default()
            },
        )
        .unwrap();
    let player = world.scene_mut().spawn();
    world
        .scene_mut()
        .set_local_position(player, Vec3::new(0.0, 0.05, 0.0))
        .unwrap();
    world.scene_mut().insert(player, Character::default()).unwrap();
    world.insert_net_id(sim::NetId(1), player);
    world.sync();
    world.resources_mut().insert(MovementConfig {
        sprint_button: BUTTON_SPRINT,
        jump_button: BUTTON_JUMP,
        ..MovementConfig::default()
    });
    world
}

fn command(forward: i16, strafe: i16, jump: bool) -> BaseCommand {
    BaseCommand {
        r#move: [strafe, forward],
        yaw: 0,
        pitch: 0,
        buttons: if jump {
            BUTTON_JUMP | BUTTON_SPRINT
        } else {
            BUTTON_SPRINT
        },
        pressed: if jump { BUTTON_JUMP } else { 0 },
        interp_delay: 2,
        ..BaseCommand::default()
    }
}

fn run(world: &mut SimWorld<MovementSimulation>, command: BaseCommand) -> u64 {
    world
        .resources_mut()
        .get_or_insert_with(TickInput::new)
        .set(sim::NetId(1), command);
    world.step().unwrap();
    world.state_hash()
}

#[test]
fn movement_replay_is_deterministic_with_obstacles_and_jumping() {
    let mut server = world();
    let mut client = world();
    let mut max_y: f32 = 0.0;
    for seq in 1..=120u32 {
        let forward = if seq < 60 { 32_767 } else { 0 };
        let strafe = if (60..90).contains(&seq) { 32_767 } else { 0 };
        let jump = seq == 10 || seq == 30;
        let cmd = command(forward, strafe, jump);
        let server_hash = run(&mut server, cmd);
        let client_hash = run(&mut client, cmd);
        assert_eq!(server_hash, client_hash, "diverged at tick {}", seq - 1);
        let pose = server
            .physics()
            .character_pose(server.entity_of(sim::NetId(1)).unwrap())
            .unwrap();
        max_y = max_y.max(pose.position.y);
    }
    assert!(max_y > 0.4, "jump must leave the ground: {max_y}");
    let pose = server
        .physics()
        .character_pose(server.entity_of(sim::NetId(1)).unwrap())
        .unwrap();
    assert!(pose.position.z > -3.6, "wall must stop forward movement: {}", pose.position.z);
    assert!(pose.position.x > 0.5, "strafe should move sideways: {}", pose.position.x);
}

#[test]
fn different_commands_change_the_hash() {
    let mut first = world();
    let mut second = world();
    let base = first.state_hash();
    assert_eq!(base, second.state_hash());
    run(&mut first, command(32_767, 0, false));
    let _ = run(&mut second, command(0, 0, false));
    assert_ne!(first.state_hash(), second.state_hash());
}
