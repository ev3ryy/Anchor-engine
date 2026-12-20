use scene::{Collider, ColliderShape, MotionType, RigidBody, Scene, Vec3};

use crate::{Physics, PhysicsSettings};

const TICKS: u32 = 300;

fn settings() -> PhysicsSettings {
    PhysicsSettings {
        worker_threads: 1,
        ..PhysicsSettings::default()
    }
}

fn floor(scene: &mut Scene) -> scene::Entity {
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(20.0, 0.5, 20.0),
                },
                layer: scene::CollisionLayer::World,
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(entity, RigidBody::new(MotionType::Static))
        .unwrap();
    scene
        .set_local_position(entity, Vec3::new(0.0, -0.5, 0.0))
        .unwrap();
    entity
}

fn cube(scene: &mut Scene, position: Vec3) -> scene::Entity {
    let entity = scene.spawn();
    scene.insert(entity, Collider::default()).unwrap();
    scene.insert(entity, RigidBody::default()).unwrap();
    scene.set_local_position(entity, position).unwrap();
    entity
}

fn stack_scene() -> Scene {
    let mut scene = Scene::new();
    floor(&mut scene);
    for index in 0..8 {
        let x = (index as f32 - 3.5) * 1.5;
        cube(&mut scene, Vec3::new(x, 2.0 + index as f32 * 1.2, 0.0));
    }
    scene.update();
    scene
}

/// FNV-1a over every body pose, so a single differing bit changes the hash.
fn state_hash(physics: &Physics, scene: &Scene) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut entities: Vec<_> = scene.iter::<Collider>().map(|(entity, _)| entity).collect();
    entities.sort_unstable_by_key(|entity| entity.index());
    for entity in entities {
        let Ok(local) = scene.local(entity) else {
            continue;
        };
        for value in [
            local.translation.x,
            local.translation.y,
            local.translation.z,
            local.rotation.x,
            local.rotation.y,
            local.rotation.z,
            local.rotation.w,
        ] {
            for byte in value.to_bits().to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100_0000_01b3);
            }
        }
    }
    hash ^ u64::from(physics.body_count() as u32)
}

fn run(scene: &mut Scene) -> u64 {
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(scene);
    for _ in 0..TICKS {
        physics.step().unwrap();
        physics.write_back(scene);
        scene.update();
    }
    state_hash(&physics, scene)
}

#[test]
fn replaying_the_same_scene_gives_the_same_state_hash() {
    let mut first = stack_scene();
    let mut second = stack_scene();
    assert_eq!(run(&mut first), run(&mut second));
}

#[test]
fn sync_creates_bodies_in_creation_order_across_slot_reuse() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let mut cubes = Vec::new();
    for index in 0..8 {
        cubes.push(cube(&mut scene, Vec3::new(index as f32 * 1.5, 3.0, 0.0)));
    }
    scene.update();

    // Destroy an early entity so its slot is reused by a later spawn: neither dense order nor
    // slot order is creation order any more.
    let reused = cubes[0];
    scene.despawn(reused).unwrap();
    let late = cube(&mut scene, Vec3::new(0.0, 6.0, 0.0));
    assert_eq!(late.index(), reused.index());
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 9);
    assert_eq!(physics.created_order(), {
        let mut expected: Vec<(u64, u32)> = scene
            .iter::<Collider>()
            .map(|(entity, _)| (scene.spawn_seq(entity).unwrap(), entity.index()))
            .collect();
        expected.sort_unstable();
        expected.iter().map(|(_, index)| *index).collect::<Vec<_>>()
    });
    assert_eq!(
        physics.created_order().last().copied(),
        Some(late.index()),
        "the reused slot was created last, so its body is created last"
    );
}

#[test]
fn sync_is_idempotent() {
    let scene = stack_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    let bodies = physics.body_count();
    assert_eq!(bodies, 9);
    physics.sync(&scene);
    physics.sync(&scene);
    assert_eq!(physics.body_count(), bodies);
}

#[test]
fn write_back_does_not_teleport_on_the_next_sync() {
    let mut scene = stack_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    // Few enough ticks that the cubes are still falling when the second pass starts.
    for _ in 0..16 {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();

    let falling = scene.iter::<Collider>().nth(1).unwrap().0;
    let before = scene.local(falling).unwrap();
    physics.sync(&scene);
    for _ in 0..16 {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();
    let after = scene.local(falling).unwrap();
    assert!(
        before.translation.y - after.translation.y > 0.01,
        "cube stopped falling: {} -> {}",
        before.translation.y,
        after.translation.y
    );
}

#[test]
fn bodies_fall_and_rest_on_the_floor() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let falling = cube(&mut scene, Vec3::new(0.0, 5.0, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();

    let y = scene.local(falling).unwrap().translation.y;
    assert!((0.4..0.6).contains(&y), "cube rests at {y}, expected ~0.5");
}

#[test]
fn despawned_entities_lose_their_bodies() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let falling = cube(&mut scene, Vec3::new(0.0, 5.0, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 2);

    scene.despawn(falling).unwrap();
    scene.update();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 1);
}

#[test]
fn kinematic_bodies_follow_the_scene_pose() {
    let mut scene = Scene::new();
    let platform = scene.spawn();
    scene
        .insert(
            platform,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(2.0, 0.1, 2.0),
                },
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(platform, RigidBody::new(MotionType::Kinematic))
        .unwrap();
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for tick in 0..32 {
        let x = tick as f32 * 0.05;
        scene
            .set_local_position(platform, Vec3::new(x, 0.0, 0.0))
            .unwrap();
        scene.update();
        physics.sync(&scene);
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();

    let x = scene.local(platform).unwrap().translation.x;
    assert!((x - 1.55).abs() < 0.2, "platform reached {x}");
}

#[test]
fn driver_runs_whole_ticks_and_drops_backlog() {
    let scene = stack_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.advance(0.0).unwrap(), 0);
    assert_eq!(physics.advance(crate::TICK_INTERVAL * 0.5).unwrap(), 0);
    assert_eq!(physics.advance(crate::TICK_INTERVAL * 0.5).unwrap(), 1);
    assert_eq!(
        physics.advance(crate::TICK_INTERVAL * 10.0).unwrap(),
        4
    );
}

#[test]
fn shape_keys_distinguish_bits_and_ignore_nothing() {
    let a = crate::ShapeKey::new(
        &ColliderShape::Box {
            half_extent: Vec3::splat(0.5),
        },
        Vec3::ZERO,
        scene::Quat::IDENTITY,
    );
    let b = crate::ShapeKey::new(
        &ColliderShape::Box {
            half_extent: Vec3::splat(0.5),
        },
        Vec3::ZERO,
        scene::Quat::IDENTITY,
    );
    let c = crate::ShapeKey::new(
        &ColliderShape::Box {
            half_extent: Vec3::splat(0.500_000_1),
        },
        Vec3::ZERO,
        scene::Quat::IDENTITY,
    );
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn clear_drops_bodies_so_a_replaced_scene_starts_empty() {
    let scene = stack_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 9);
    physics.clear();
    assert_eq!(physics.body_count(), 0);
    assert!(!physics.is_active());

    // A fresh scene restarts generations, so stale keys must not resurrect bodies.
    let mut replacement = Scene::new();
    floor(&mut replacement);
    replacement.update();
    physics.sync(&replacement);
    assert_eq!(physics.body_count(), 1);
}

fn character_scene() -> (Scene, scene::Entity) {
    let mut scene = Scene::new();
    floor(&mut scene);
    let entity = scene.spawn();
    scene.insert(entity, scene::Character::default()).unwrap();
    scene
        .set_local_position(entity, Vec3::new(0.0, 0.1, 0.0))
        .unwrap();
    scene.update();
    (scene, entity)
}

/// Moves the character at `entity` by `velocity` for one tick, through the command queue the
/// project fills each tick.
fn move_character(physics: &mut Physics, entity: scene::Entity, velocity: Vec3) {
    physics.queue_body_commands(&[crate::BodyCommand::CharacterVelocity { entity, velocity }]);
    physics.step().unwrap();
}

fn character_hash(physics: &Physics, scene: &Scene, entity: scene::Entity) -> u64 {
    let pose = physics.character_pose(entity).expect("character pose");
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for value in [
        pose.position.x,
        pose.position.y,
        pose.position.z,
        physics.tick().0 as f32,
    ] {
        for byte in value.to_bits().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    hash ^ u64::from(pose.on_ground as u8) ^ u64::from(scene.len() as u32)
}

#[test]
fn character_replay_is_deterministic() {
    let run = |velocity: Vec3| {
        let (mut scene, entity) = character_scene();
        let mut physics = Physics::new(&settings()).unwrap();
        physics.sync(&scene);
        for _ in 0..120 {
            move_character(&mut physics, entity, velocity);
        }
        physics.write_back(&mut scene);
        character_hash(&physics, &scene, entity)
    };

    assert_eq!(run(Vec3::NEG_Z * 5.0), run(Vec3::NEG_Z * 5.0));
    assert_ne!(run(Vec3::NEG_Z * 5.0), run(Vec3::ZERO));
}

#[test]
fn character_walks_forward_and_stops_at_a_wall() {
    let (mut scene, entity) = character_scene();
    let wall = scene.spawn();
    scene
        .insert(
            wall,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(4.0, 2.0, 0.5),
                },
                layer: scene::CollisionLayer::World,
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(wall, RigidBody::new(MotionType::Static))
        .unwrap();
    scene
        .set_local_position(wall, Vec3::new(0.0, 2.0, -3.0))
        .unwrap();
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..200 {
        move_character(&mut physics, entity, Vec3::NEG_Z * 5.0);
    }
    let walked = physics.character_pose(entity).unwrap().position.z;
    assert!(walked < -1.0, "character did not walk forward: z = {walked}");

    for _ in 0..200 {
        move_character(&mut physics, entity, Vec3::NEG_Z * 5.0);
    }
    let stopped = physics.character_pose(entity).unwrap().position.z;
    assert!(
        (stopped - walked).abs() < 0.5,
        "character passed through the wall: {walked} -> {stopped}"
    );
}

#[test]
fn character_rises_with_an_upward_velocity_and_falls_back() {
    let (scene, entity) = character_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    // The character starts 0.1 m above the floor. The engine adds no gravity, so the project
    // presses it down until it is supported.
    let mut grounded = false;
    for _ in 0..64 {
        move_character(&mut physics, entity, Vec3::NEG_Y * 2.0);
        if physics.character_pose(entity).unwrap().on_ground {
            grounded = true;
            break;
        }
    }
    assert!(grounded, "character never landed on the floor");
    let resting = physics.character_pose(entity).unwrap().position.y;

    // The engine moves by exactly the velocity it is handed; it applies no gravity itself, so an
    // upward velocity lifts the capsule for as long as the project keeps sending it.
    for _ in 0..8 {
        move_character(&mut physics, entity, Vec3::Y * 4.0);
    }
    let raised = physics.character_pose(entity).unwrap().position.y;
    assert!(raised > resting + 0.3, "upward velocity did not lift: {resting} -> {raised}");

    // With no velocity the capsule stays put; the project owns gravity.
    for _ in 0..8 {
        move_character(&mut physics, entity, Vec3::ZERO);
    }
    let held = physics.character_pose(entity).unwrap().position.y;
    assert!((held - raised).abs() < 0.05, "idle character drifted: {raised} -> {held}");
}

/// A scene authors a character as `collider` + `character`. The collider describes the controller's
/// shape and must not also become a dynamic body: two capsules at the same spot push each other
/// apart, which reads as the character being thrown around and falling through the floor.
#[test]
fn a_character_entity_with_a_collider_does_not_become_a_body() {
    let (mut scene, entity) = character_scene();
    scene
        .insert(
            entity,
            Collider {
                shape: ColliderShape::Capsule {
                    half_height: 0.51,
                    radius: 0.5,
                },
                layer: scene::CollisionLayer::Character,
                ..Collider::default()
            },
        )
        .unwrap();
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 1, "only the floor is a body");
    assert_eq!(physics.character_count(), 1);

    let start = physics.character_pose(entity).unwrap().position;
    for _ in 0..u64::from(TICKS) {
        move_character(&mut physics, entity, Vec3::ZERO);
        physics.write_back(&mut scene);
        scene.update();
        physics.sync(&scene);
    }
    let resting = physics.character_pose(entity).unwrap().position;
    assert!(
        (resting - start).length() < 0.2,
        "character drifted while idle: {start} -> {resting}"
    );
    assert!(resting.y > 0.0, "character fell through the floor: {resting}");
}

#[test]
fn removing_the_character_component_hands_the_entity_back_to_rigid_body_simulation() {
    let (mut scene, entity) = character_scene();
    scene
        .insert(
            entity,
            Collider {
                shape: ColliderShape::Capsule {
                    half_height: 0.51,
                    radius: 0.5,
                },
                layer: scene::CollisionLayer::Character,
                ..Collider::default()
            },
        )
        .unwrap();
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 1);

    scene.remove::<scene::Character>(entity).unwrap();
    scene.update();
    physics.sync(&scene);
    assert_eq!(physics.character_count(), 0);
    assert_eq!(physics.body_count(), 2, "the collider becomes a body again");
}

#[test]
fn step_advances_the_tick_and_advance_counts_ticks() {
    let (scene, _) = character_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.tick(), crate::Tick::ZERO);
    physics.step().unwrap();
    assert_eq!(physics.tick(), crate::Tick(1));
    let steps = physics.advance(crate::TICK_INTERVAL * 3.0).unwrap();
    assert_eq!(steps, 3);
    assert_eq!(physics.tick(), crate::Tick(4));
}

#[test]
fn disabled_physics_does_not_step() {
    let (scene, _) = character_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    physics
        .apply_settings(&crate::PhysicsSettings {
            enabled: false,
            ..settings()
        })
        .unwrap();
    assert_eq!(physics.advance(1.0).unwrap(), 0);
    assert_eq!(physics.tick(), crate::Tick::ZERO);
}

#[test]
fn despawned_characters_are_removed() {
    let (mut scene, entity) = character_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.character_count(), 1);
    scene.despawn(entity).unwrap();
    scene.update();
    physics.sync(&scene);
    assert_eq!(physics.character_count(), 0);
    assert!(physics.character_pose(entity).is_none());
}

#[test]
fn editing_motion_type_rebuilds_the_body() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let entity = cube(&mut scene, Vec3::new(0.0, 4.0, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..16 {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();
    let falling = scene.local(entity).unwrap().translation.y;
    assert!(falling < 4.0, "cube did not fall: y = {falling}");

    scene
        .insert(entity, RigidBody::new(MotionType::Static))
        .unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 2);
    for _ in 0..16 {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();
    let frozen = scene.local(entity).unwrap().translation.y;
    assert!(
        (frozen - falling).abs() < 1.0e-4,
        "static body moved: {frozen}"
    );
}

#[test]
fn editing_collider_shape_rebuilds_the_body() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let entity = cube(&mut scene, Vec3::new(0.0, 6.0, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    let bodies = physics.body_count();
    scene
        .insert(
            entity,
            Collider {
                shape: ColliderShape::Sphere { radius: 1.5 },
                ..Collider::default()
            },
        )
        .unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), bodies, "rebuild leaked a body");
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();
    let resting = scene.local(entity).unwrap().translation.y;
    // A 1.5 m sphere rests with its centre 1.5 m above the floor top.
    assert!((resting - 1.5).abs() < 0.05, "sphere rests at {resting}");
}

#[test]
fn editing_character_tuning_rebuilds_the_character() {
    let (mut scene, entity) = character_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..32 {
        move_character(&mut physics, entity, Vec3::NEG_Z * 5.0);
    }
    // A rebuild recreates the capsule at the scene pose, so write the moved pose back first.
    physics.write_back(&mut scene);
    scene.update();
    physics.sync(&scene);
    let before = physics.character_pose(entity).unwrap().position;

    // Resize the capsule. The character is rebuilt, and the new radius is what the ground-contact
    // and query path reads from then on.
    scene
        .insert(
            entity,
            scene::Character {
                radius: 0.5,
                ..scene::Character::default()
            },
        )
        .unwrap();
    scene.update();
    physics.sync(&scene);
    assert_eq!(physics.character_count(), 1);
    assert_eq!(physics.character_pose(entity).unwrap().position, before);
    for _ in 0..32 {
        move_character(&mut physics, entity, Vec3::NEG_Z * 5.0);
    }
    let after = physics.character_pose(entity).unwrap().position;
    assert!(after.z < before.z - 1.0, "character stopped moving after the rebuild");
    let mut hits = Vec::new();
    physics
        .overlaps_sphere_including_characters(
            after + Vec3::new(0.0, 1.0, 0.0),
            1.0,
            Some(scene::CollisionLayer::Character),
            &mut hits,
        )
        .unwrap();
    assert_eq!(hits, vec![entity], "the rebuilt capsule must be the new size");
}

/// A floor built from the unit collider and a world scale, which is how the editor authors one.
fn scaled_floor(scene: &mut Scene, scale: Vec3) -> scene::Entity {
    let entity = scene.spawn();
    scene.insert(entity, Collider::default()).unwrap();
    scene
        .insert(entity, RigidBody::new(MotionType::Static))
        .unwrap();
    scene.set_local_scale(entity, scale).unwrap();
    entity
}

#[test]
fn scaled_floor_stops_a_cube() {
    let mut scene = Scene::new();
    scaled_floor(&mut scene, Vec3::new(10.0, 0.5, 10.0));
    let falling = cube(&mut scene, Vec3::new(0.0, 5.0, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();

    // The floor top is at 0.25 (half extent 0.5 scaled by 0.5), so the cube's centre rests at
    // 0.75. Without entity scale it would rest at 0.5 instead.
    let y = scene.local(falling).unwrap().translation.y;
    assert!((0.7..0.8).contains(&y), "cube rests at {y}, expected ~0.75");
}

#[test]
fn scaled_floor_holds_a_cube_outside_the_unit_footprint() {
    let mut scene = Scene::new();
    scaled_floor(&mut scene, Vec3::new(10.0, 0.5, 10.0));
    let falling = cube(&mut scene, Vec3::new(3.0, 5.0, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();

    let y = scene.local(falling).unwrap().translation.y;
    assert!(y > 0.5, "cube fell through the scaled floor: y = {y}");
}

#[test]
fn editing_scale_rebuilds_the_body() {
    let mut scene = Scene::new();
    let platform = scaled_floor(&mut scene, Vec3::new(10.0, 0.5, 10.0));
    let falling = cube(&mut scene, Vec3::new(0.0, 5.0, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();
    let resting = scene.local(falling).unwrap().translation.y;

    // Thicken the floor: its top rises by 0.25 m and the cube must be pushed up.
    scene
        .set_local_scale(platform, Vec3::new(10.0, 1.0, 10.0))
        .unwrap();
    scene.update();
    physics.sync(&scene);
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();

    let lifted = scene.local(falling).unwrap().translation.y;
    assert!(
        lifted - resting > 0.2,
        "scale edit did not rebuild the body: {resting} -> {lifted}"
    );
}

#[test]
fn shape_keys_distinguish_scale() {
    let key = |scale: f32| {
        let shape = ColliderShape::Box {
            half_extent: Vec3::splat(0.5),
        }
        .scaled_by(Vec3::splat(scale));
        crate::ShapeKey::new(&shape, Vec3::ZERO, scene::Quat::IDENTITY)
    };
    assert_eq!(key(1.0), key(1.0));
    assert_ne!(key(1.0), key(2.0));
}

#[test]
fn degenerate_scale_skips_the_body_instead_of_panicking() {
    let mut scene = Scene::new();
    let floor = scaled_floor(&mut scene, Vec3::new(10.0, 0.0, 10.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 0);
    physics.step().unwrap();

    scene.set_local_scale(floor, Vec3::splat(1.0)).unwrap();
    scene.update();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 1);
}

#[test]
fn a_scaled_parent_scales_a_child_collider_and_its_offset() {
    let mut scene = Scene::new();
    let root = scene.spawn();
    scene.set_local_scale(root, Vec3::splat(3.0)).unwrap();

    let platform = scene.spawn_child(root).unwrap();
    scene
        .insert(
            platform,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(5.0, 0.5, 5.0),
                },
                layer: scene::CollisionLayer::World,
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(platform, RigidBody::new(MotionType::Static))
        .unwrap();
    // Local offset 1 m becomes 3 m in the world and the half extent 0.5 becomes 1.5 m, so the
    // floor top is at 4.5 m and the cube's centre rests at 5.0 m.
    scene
        .set_local_position(platform, Vec3::new(0.0, 1.0, 0.0))
        .unwrap();

    let falling = cube(&mut scene, Vec3::new(0.0, 9.0, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();

    let y = scene.local(falling).unwrap().translation.y;
    assert!((4.9..5.1).contains(&y), "cube rests at {y}, expected ~5.0");
}

#[test]
fn the_demo_scene_cube_lands_on_the_visible_floor() {
    // Values from `DemoGame/scenes/1.ron`: a unit-cube floor scaled into an 11 x 0.46 x 12 m
    // slab, and a unit cube dropped 3 m above it.
    let mut scene = Scene::new();
    let floor = scene.spawn();
    scene.insert(floor, Collider::default()).unwrap();
    scene
        .insert(floor, RigidBody::new(MotionType::Static))
        .unwrap();
    scene
        .set_local_position(floor, Vec3::new(1.0, -0.168, 0.0))
        .unwrap();
    scene
        .set_local_scale(floor, Vec3::new(11.176, 0.463, 12.25))
        .unwrap();
    let falling = cube(&mut scene, Vec3::new(1.0, 2.921, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();

    // Floor top: -0.168 + 0.5 * 0.463 = 0.0635. The cube's centre rests half an extent higher.
    let y = scene.local(falling).unwrap().translation.y;
    assert!((0.5..0.6).contains(&y), "cube rests at {y}, expected ~0.563");
}

#[test]
fn removing_a_floor_collider_drops_the_body_above_it() {
    let mut scene = Scene::new();
    let platform = floor(&mut scene);
    let falling = cube(&mut scene, Vec3::new(0.0, 8.0, 0.0));
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();
    let resting = scene.local(falling).unwrap().translation.y;
    assert!((0.4..0.6).contains(&resting), "cube rests at {resting}");

    // `remove_body` destroys the Jolt body and wakes the bodies sleeping around it. A destroy
    // that silently failed left an invisible floor behind.
    scene.remove::<Collider>(platform).unwrap();
    scene.update();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 1);
    for _ in 0..TICKS {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();
    let fallen = scene.local(falling).unwrap().translation.y;
    assert!(fallen < -1.0, "cube stayed on the removed floor: y = {fallen}");
}

#[test]
fn clear_really_removes_every_body() {
    let scene = stack_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 9);
    physics.clear();
    // A leaked body would keep colliding with the replacement scene's floor.
    let mut replacement = Scene::new();
    floor(&mut replacement);
    replacement.update();
    physics.sync(&replacement);
    assert_eq!(physics.body_count(), 1);
}

#[test]
fn raycast_hits_the_nearest_body_and_reports_its_entity() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let cube = cube(&mut scene, Vec3::new(0.0, 3.0, 0.0));
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    let hit = physics
        .raycast(Vec3::new(0.0, 10.0, 0.0), Vec3::NEG_Y, 100.0, None)
        .unwrap()
        .expect("the ray must hit the cube and the floor");
    assert_eq!(hit.entity, cube);
    assert!((hit.distance - 6.5).abs() < 0.01, "{hit:?}");
    assert!(hit.normal.y > 0.99, "{hit:?}");
    assert!((hit.point.y - 3.5).abs() < 0.01, "{hit:?}");
}

#[test]
fn raycast_respects_the_layer_filter_and_the_length() {
    let mut scene = Scene::new();
    let ground = floor(&mut scene);
    let cube = cube(&mut scene, Vec3::new(0.0, 3.0, 0.0));
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    let through_cube = physics
        .raycast(Vec3::new(0.0, 10.0, 0.0), Vec3::NEG_Y, 100.0, Some(scene::CollisionLayer::World))
        .unwrap()
        .expect("the world layer must see the floor");
    assert_eq!(through_cube.entity, ground);

    let prop_only = physics
        .raycast(Vec3::new(0.0, 10.0, 0.0), Vec3::NEG_Y, 2.0, Some(scene::CollisionLayer::Prop))
        .unwrap();
    assert!(prop_only.is_none(), "the cube is farther than the short ray");

    let short = physics
        .raycast(Vec3::new(0.0, 10.0, 0.0), Vec3::NEG_Y, 1.0, None)
        .unwrap();
    assert!(short.is_none());

    let prop = physics
        .raycast(Vec3::new(0.0, 10.0, 0.0), Vec3::NEG_Y, 100.0, Some(scene::CollisionLayer::Prop))
        .unwrap()
        .expect("the prop layer must see the cube");
    assert_eq!(prop.entity, cube);
}

#[test]
fn raycast_rejects_non_finite_and_zero_length_input() {
    let mut scene = Scene::new();
    floor(&mut scene);
    scene.update();
    let physics = Physics::new(&settings()).unwrap();
    assert!(physics.raycast(Vec3::NAN, Vec3::NEG_Y, 1.0, None).is_err());
    assert!(physics.raycast(Vec3::ZERO, Vec3::NEG_Y, 0.0, None).is_err());
    assert!(physics.raycast(Vec3::ZERO, Vec3::ZERO, 1.0, None).is_err());
}

#[test]
fn overlaps_sphere_is_sorted_and_deduplicated() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let first = cube(&mut scene, Vec3::new(-1.0, 0.5, 0.0));
    let second = cube(&mut scene, Vec3::new(1.0, 0.5, 0.0));
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    let mut hits = Vec::new();
    physics
        .overlaps_sphere(Vec3::new(0.0, 0.5, 0.0), 2.0, None, &mut hits)
        .unwrap();
    assert!(hits.contains(&first) && hits.contains(&second), "{hits:?}");
    let mut sorted = hits.clone();
    sorted.sort_unstable_by_key(|entity| entity.index());
    assert_eq!(hits, sorted);
    let mut unique = hits.clone();
    unique.dedup();
    assert_eq!(unique.len(), hits.len());

    let mut none = Vec::new();
    physics
        .overlaps_sphere(Vec3::new(100.0, 0.0, 0.0), 1.0, None, &mut none)
        .unwrap();
    assert!(none.is_empty());
}

#[test]
fn a_dynamic_body_pushes_a_sensor_and_the_contact_is_reported() {
    let mut scene = Scene::new();
    let sensor = scene.spawn();
    scene
        .insert(
            sensor,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(2.0, 0.5, 2.0),
                },
                sensor: true,
                layer: scene::CollisionLayer::Prop,
                ..Collider::default()
            },
        )
        .unwrap();
    scene.insert(sensor, RigidBody::new(MotionType::Static)).unwrap();
    scene.set_local_position(sensor, Vec3::new(0.0, 1.0, 0.0)).unwrap();
    let falling = cube(&mut scene, Vec3::new(0.0, 4.0, 0.0));
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    let mut began = false;
    for _ in 0..120 {
        physics.step().unwrap();
        for contact in physics.contacts() {
            if contact.began
                && contact.sensor
                && [contact.a, contact.b].contains(&sensor)
                && [contact.a, contact.b].contains(&falling)
            {
                began = true;
            }
        }
    }
    assert!(began, "the falling cube must trigger the sensor");
}

#[test]
fn a_destroyed_body_reports_its_contact_as_ended() {
    let mut scene = Scene::new();
    let ground = floor(&mut scene);
    let resting = cube(&mut scene, Vec3::new(0.0, 0.5, 0.0));
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    for _ in 0..10 {
        physics.step().unwrap();
    }

    // Despawning the entity removes its body; `sync` sees the component gone. Jolt reports the
    // removed body in the step after the removal, so the drain has to resolve it from the
    // retired list rather than from user data that no longer exists.
    scene.despawn(resting).unwrap();
    scene.update();
    physics.sync(&scene);
    let mut ended = false;
    for _ in 0..3 {
        physics.step().unwrap();
        ended |= physics
            .contacts()
            .iter()
            .any(|contact| !contact.began && [contact.a, contact.b].contains(&ground));
    }
    assert!(ended, "removing a body must report the contact as ended");
}

#[test]
fn linear_velocity_reads_the_dynamic_body() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let falling = cube(&mut scene, Vec3::new(0.0, 5.0, 0.0));
    let ground = scene.iter::<Collider>().next().map(|(entity, _)| entity).unwrap();
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert!(physics.linear_velocity(ground).is_none(), "static bodies have no velocity");

    for _ in 0..10 {
        physics.step().unwrap();
    }
    let velocity = physics.linear_velocity(falling).expect("a falling body has velocity");
    assert!(velocity.y < 0.0, "{velocity:?}");
}

#[test]
fn contacts_are_identical_across_a_replay() {
    let run = || {
        let scene = stack_scene();
        let mut physics = Physics::new(&settings()).unwrap();
        physics.sync(&scene);
        let mut log = Vec::new();
        for _ in 0..120 {
            physics.step().unwrap();
            log.extend_from_slice(physics.contacts());
        }
        log
    };
    assert_eq!(run(), run());
}

fn free_body() -> (Scene, Physics, scene::Entity) {
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::splat(0.5),
                },
                ..Collider::default()
            },
        )
        .unwrap();
    scene
        .insert(
            entity,
            RigidBody {
                mass: Some(1.0),
                gravity_factor: 0.0,
                allow_sleeping: false,
                ..RigidBody::default()
            },
        )
        .unwrap();
    scene.set_local_position(entity, Vec3::new(0.0, 10.0, 0.0)).unwrap();
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    (scene, physics, entity)
}

#[test]
fn an_impulse_changes_velocity_immediately() {
    let (_scene, mut physics, entity) = free_body();
    physics.queue_body_commands(&[crate::BodyCommand::Impulse {
        entity,
        impulse: Vec3::new(0.0, 0.0, 10.0),
    }]);
    physics.step().unwrap();

    let velocity = physics.linear_velocity(entity).expect("a dynamic body has velocity");
    assert!((velocity.z - 10.0).abs() < 0.01, "{velocity:?}");
    assert!((velocity.y).abs() < 0.01, "{velocity:?}");
}

#[test]
fn a_queued_command_applies_once_per_step_and_empties_the_queue() {
    let (_scene, mut physics, entity) = free_body();
    physics.queue_body_commands(&[crate::BodyCommand::SetLinearVelocity {
        entity,
        velocity: Vec3::new(0.0, 1.0, 0.0),
    }]);
    physics.step().unwrap();
    let after_first = physics.linear_velocity(entity).unwrap();

    // The body keeps flying: nothing re-applies the command, so the second step only integrates.
    physics.step().unwrap();
    let after_second = physics.linear_velocity(entity).unwrap();
    assert!((after_first.y - 1.0).abs() < 0.01, "{after_first:?}");
    assert!(
        (after_second.y - after_first.y).abs() < 0.01,
        "the velocity was reset again: {after_second:?}"
    );
    assert!((after_second.y - 1.0).abs() < 0.01, "{after_second:?}");
}

#[test]
fn an_impulse_at_a_point_spins_the_body() {
    fn after_hit(point: Vec3) -> (Vec3, [f32; 4]) {
        let (mut scene, mut physics, entity) = free_body();
        physics.queue_body_commands(&[crate::BodyCommand::ImpulseAt {
            entity,
            impulse: Vec3::new(0.0, 0.0, 10.0),
            point,
        }]);
        physics.step().unwrap();
        physics.write_back(&mut scene);
        let rotation = scene.local(entity).unwrap().rotation;
        (physics.linear_velocity(entity).unwrap(), rotation.to_array())
    }

    let centre = Vec3::new(0.0, 10.0, 0.0);
    let (off_linear, off_rotation) = after_hit(centre + Vec3::new(0.5, 0.0, 0.0));
    let (centre_linear, centre_rotation) = after_hit(centre);

    assert!((off_linear - centre_linear).length() < 0.01, "{off_linear:?} vs {centre_linear:?}");
    assert!(
        off_rotation != centre_rotation,
        "an off-centre impulse must rotate the body"
    );
}

#[test]
fn commands_for_static_bodies_and_strangers_are_skipped() {
    let mut scene = Scene::new();
    let ground = floor(&mut scene);
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    let stranger = {
        let mut other = Scene::new();
        let entity = other.spawn();
        other.update();
        entity
    };

    physics.queue_body_commands(&[
        crate::BodyCommand::Impulse {
            entity: ground,
            impulse: Vec3::splat(100.0),
        },
        crate::BodyCommand::SetLinearVelocity {
            entity: stranger,
            velocity: Vec3::splat(1.0),
        },
        crate::BodyCommand::Impulse {
            entity: ground,
            impulse: Vec3::new(f32::NAN, 0.0, 0.0),
        },
    ]);
    // A static body and an entity this world never saw must not stop the step.
    physics.step().unwrap();
}

#[test]
fn body_commands_are_applied_deterministically_across_a_replay() {
    let run = || {
        let (scene, mut physics, entity) = free_body();
        physics.queue_body_commands(&[crate::BodyCommand::Impulse {
            entity,
            impulse: Vec3::new(3.0, 0.0, 1.0),
        }]);
        for _ in 0..30 {
            physics.step().unwrap();
        }
        let mut hash = state_hash(&physics, &scene);
        for byte in physics.linear_velocity(entity).unwrap().to_array().iter().flat_map(|v| v.to_bits().to_le_bytes()) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        hash
    };
    assert_eq!(run(), run());
}

#[test]
fn an_impulse_applies_in_the_first_tick_of_a_multi_tick_frame() {
    let (_scene, mut physics, entity) = free_body();
    physics.queue_body_commands(&[crate::BodyCommand::Impulse {
        entity,
        impulse: Vec3::new(0.0, 0.0, 10.0),
    }]);
    // Two ticks in one frame: the impulse is 10 m/s, not 20. Linear damping shaves a little
    // off the second tick, so the bound allows it but not a second application.
    let steps = physics.advance(2.0 * crate::TICK_INTERVAL).unwrap();
    assert_eq!(steps, 2);
    let velocity = physics.linear_velocity(entity).unwrap();
    assert!(velocity.z > 9.9 && velocity.z < 10.0, "{velocity:?}");
}

/// Applies one impulse on its first tick and nothing afterwards.
struct Kick {
    entity: scene::Entity,
    impulse: Vec3,
    fired: bool,
    seen_ticks: u32,
}

impl crate::TickHook for Kick {
    fn tick(
        &mut self,
        sim: &crate::SimView<'_>,
        _scene: scene::TickAccess<'_>,
        _commands: &mut scene::CommandBuffer,
        out: &mut Vec<crate::BodyCommand>,
    ) {
        self.seen_ticks += 1;
        assert_eq!(sim.tick, sim.physics.tick());
        if self.fired {
            return;
        }
        self.fired = true;
        out.push(crate::BodyCommand::Impulse {
            entity: self.entity,
            impulse: self.impulse,
        });
    }
}

#[test]
fn a_tick_hook_runs_once_per_tick_and_its_writes_land_in_that_tick() {
    let (mut scene, mut physics, entity) = free_body();
    let mut hook = Kick {
        entity,
        impulse: Vec3::new(4.0, 0.0, 0.0),
        fired: false,
        seen_ticks: 0,
    };
    let steps = physics
        .advance_with(3.0 * crate::TICK_INTERVAL, Some(&mut scene), Some(&mut hook))
        .unwrap();
    assert_eq!(steps, 3);
    assert_eq!(hook.seen_ticks, 3);
    // 4 m/s, not 12: the impulse was applied in the first tick only.
    let velocity = physics.linear_velocity(entity).unwrap();
    assert!(velocity.x > 3.5 && velocity.x < 4.0, "{velocity:?}");
}

#[test]
fn a_tick_hook_does_not_change_the_state_hash_of_an_empty_replay() {
    let (mut scene, _physics, _entity) = free_body();
    let mut first = Physics::new(&settings()).unwrap();
    first.sync(&scene);
    let mut second = Physics::new(&settings()).unwrap();
    second.sync(&scene);
    for _ in 0..30 {
        first.step().unwrap();
    }
    let any = scene.live_entities().next().unwrap();
    for _ in 0..30 {
        second.step_with(&mut scene, &mut Kick {
            entity: any,
            impulse: Vec3::ZERO,
            fired: true,
            seen_ticks: 0,
        }).unwrap();
    }
    assert_eq!(state_hash(&first, &scene), state_hash(&second, &scene));
}

/// On tick `spawn_at`, spawns a falling body through the hook's command buffer.
struct SpawnCube {
    at: u64,
    spawned: bool,
}

impl crate::TickHook for SpawnCube {
    fn tick(
        &mut self,
        sim: &crate::SimView<'_>,
        _scene: scene::TickAccess<'_>,
        commands: &mut scene::CommandBuffer,
        _out: &mut Vec<crate::BodyCommand>,
    ) {
        if sim.tick.0 != self.at || self.spawned {
            return;
        }
        self.spawned = true;
        commands.spawn(
            scene::Spawn::new()
                .pose(Vec3::new(0.0, 3.0, 0.0), scene::Quat::IDENTITY)
                .with(Collider::default())
                .with(RigidBody::default()),
        );
    }
}

#[test]
fn a_body_spawned_in_a_tick_collides_in_that_same_tick() {
    let mut scene = Scene::new();
    floor(&mut scene);
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 1);

    let mut hook = SpawnCube {
        at: 0,
        spawned: false,
    };
    let before: Vec<_> = scene.live_entities().collect();
    physics.step_with(&mut scene, &mut hook).unwrap();
    let spawned = scene
        .live_entities()
        .find(|entity| !before.contains(entity))
        .expect("the hook spawned an entity");
    assert_eq!(
        physics.body_count(),
        2,
        "the spawned body is synced in the tick that created it, not the next frame"
    );
    assert!(physics.linear_velocity(spawned).is_some(), "the spawned collider is a body");
}

/// Despawns the floor on tick `at`, once the cube has settled on it.
struct RemoveFloor {
    at: u64,
    target: Option<scene::Entity>,
}

impl crate::TickHook for RemoveFloor {
    fn tick(
        &mut self,
        sim: &crate::SimView<'_>,
        _scene: scene::TickAccess<'_>,
        commands: &mut scene::CommandBuffer,
        _out: &mut Vec<crate::BodyCommand>,
    ) {
        if sim.tick.0 == self.at
            && let Some(target) = self.target.take()
        {
            commands.despawn(target);
        }
    }
}

#[test]
fn a_despawned_body_stops_colliding_in_that_same_tick() {
    let mut scene = Scene::new();
    let ground = floor(&mut scene);
    let falling = cube(&mut scene, Vec3::new(0.0, 0.5, 0.0));
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 2);

    // Let the cube settle on the floor, then remove the floor inside a tick.
    for _ in 0..16 {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();
    assert!((0.4..0.6).contains(&scene.local(falling).unwrap().translation.y));

    let mut hook = RemoveFloor {
        at: physics.tick().0,
        target: Some(ground),
    };
    physics.step_with(&mut scene, &mut hook).unwrap();
    assert_eq!(physics.body_count(), 1, "the floor's body is gone this tick");

    // Without support the cube falls during the same tick's solve and every tick after it.
    for _ in 0..32 {
        physics.step().unwrap();
    }
    physics.write_back(&mut scene);
    scene.update();
    let fallen = scene.local(falling).unwrap().translation.y;
    assert!(
        fallen < 0.0,
        "the cube stayed on a floor removed inside the tick: {fallen}"
    );
}

/// The same spawn/despawn schedule must give the same world hash whether ticks are run one per
/// frame or four per frame: the structure applies inside each tick, not at the frame boundary.
#[test]
fn tick_structure_is_independent_of_how_ticks_are_batched_into_frames() {
    struct Schedule {
        spawns: Vec<(u64, Vec3)>,
        seen: Vec<usize>,
        next: usize,
    }

    impl crate::TickHook for Schedule {
        fn tick(
            &mut self,
            sim: &crate::SimView<'_>,
            _scene: scene::TickAccess<'_>,
            commands: &mut scene::CommandBuffer,
            _out: &mut Vec<crate::BodyCommand>,
        ) {
            while let Some((at, position)) = self.spawns.get(self.next)
                && *at <= sim.tick.0
            {
                commands.spawn(
                    scene::Spawn::new()
                        .pose(*position, scene::Quat::IDENTITY)
                        .with(Collider::default())
                        .with(RigidBody::default()),
                );
                self.next += 1;
            }
            self.seen.push(commands.len());
        }
    }

    let run = |step: f32| {
        let mut scene = Scene::new();
        floor(&mut scene);
        scene.update();
        let mut physics = Physics::new(&settings()).unwrap();
        physics.sync(&scene);
        let mut hook = Schedule {
            spawns: vec![
                (0, Vec3::new(0.0, 2.0, 0.0)),
                (3, Vec3::new(1.0, 4.0, 0.0)),
                (7, Vec3::new(-1.0, 6.0, 0.0)),
            ],
            seen: Vec::new(),
            next: 0,
        };
        // 12 ticks' worth of time, delivered in frames of `step` ticks.
        for frame in 0..(12.0 / step) as u32 {
            let hook_ref: &mut dyn crate::TickHook = &mut hook;
            // A frame that delivers fewer than a whole tick runs none, as `advance_with` does.
            let ticks = (step as u32 * (frame + 1)) as f32 - (step as u32 * frame) as f32;
            let dt = ticks.max(1.0) * crate::TICK_INTERVAL;
            physics
                .advance_with(dt, Some(&mut scene), Some(hook_ref))
                .unwrap();
            physics.write_back(&mut scene);
            scene.update();
        }
        state_hash(&physics, &scene)
    };

    // 12 single-tick frames against 3 four-tick frames.
    assert_eq!(run(1.0), run(4.0));
}

fn character_at(position: Vec3) -> (Scene, scene::Entity) {
    let mut scene = Scene::new();
    floor(&mut scene);
    let entity = scene.spawn();
    scene.insert(entity, scene::Character::default()).unwrap();
    scene.set_local_position(entity, position).unwrap();
    scene.update();
    (scene, entity)
}

#[test]
fn a_raycast_through_characters_hits_the_controller_capsule() {
    let (scene, entity) = character_at(Vec3::new(0.0, 0.0, 0.0));
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    // Straight at the character from eye height, pointing down its body.
    let origin = Vec3::new(2.0, 1.0, 0.0);
    let plain = physics
        .raycast(origin, Vec3::NEG_X, 10.0, Some(scene::CollisionLayer::Character))
        .unwrap();
    assert!(plain.is_none(), "a character controller is not a body");

    let hit = physics
        .raycast_including_characters(origin, Vec3::NEG_X, 10.0, Some(scene::CollisionLayer::Character))
        .unwrap()
        .expect("the ray must hit the capsule");
    assert_eq!(hit.entity, entity);
    assert!((hit.distance - (2.0 - scene::Character::default().radius)).abs() < 0.05, "{hit:?}");
    assert!(hit.normal.x > 0.9, "{hit:?}");
    assert!(hit.distance < 2.0);
}

#[test]
fn a_raycast_through_characters_still_prefers_a_nearer_body() {
    let (mut scene, entity) = character_at(Vec3::new(0.0, 0.0, 0.0));
    let wall = scene.spawn();
    scene
        .insert(
            wall,
            Collider {
                shape: ColliderShape::Box {
                    half_extent: Vec3::new(0.1, 1.0, 1.0),
                },
                ..Collider::default()
            },
        )
        .unwrap();
    scene.insert(wall, RigidBody::new(MotionType::Static)).unwrap();
    scene.set_local_position(wall, Vec3::new(1.0, 1.0, 0.0)).unwrap();
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    let hit = physics
        .raycast_including_characters(Vec3::new(3.0, 1.0, 0.0), Vec3::NEG_X, 10.0, None)
        .unwrap()
        .expect("the ray hits the wall before the character");
    assert_eq!(hit.entity, wall);
    let _ = entity;
}

#[test]
fn a_character_ray_is_bounded_by_its_length() {
    let (scene, _) = character_at(Vec3::new(0.0, 0.0, 0.0));
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    let origin = Vec3::new(5.0, 1.0, 0.0);
    let short = physics
        .raycast_including_characters(origin, Vec3::NEG_X, 3.0, Some(scene::CollisionLayer::Character))
        .unwrap();
    assert!(short.is_none(), "the capsule is beyond the ray's length");
    let long = physics
        .raycast_including_characters(origin, Vec3::NEG_X, 6.0, Some(scene::CollisionLayer::Character))
        .unwrap();
    assert!(long.is_some());
}

#[test]
fn overlapping_characters_are_reported_and_deduplicated() {
    let (scene, entity) = character_at(Vec3::new(0.0, 0.0, 0.0));
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    let mut hits = Vec::new();
    physics
        .overlaps_sphere_including_characters(Vec3::new(0.0, 0.9, 0.0), 1.0, Some(scene::CollisionLayer::Character), &mut hits)
        .unwrap();
    assert_eq!(hits, vec![entity]);

    let mut far = Vec::new();
    physics
        .overlaps_sphere_including_characters(Vec3::new(50.0, 0.9, 0.0), 1.0, None, &mut far)
        .unwrap();
    assert!(far.is_empty());
}

#[test]
fn a_shape_cast_reports_the_entity_and_normal() {
    let mut scene = Scene::new();
    let ground = floor(&mut scene);
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);

    let hit = physics
        .shape_cast(
            &ColliderShape::Sphere { radius: 0.25 },
            Vec3::new(0.0, 5.0, 0.0),
            scene::Quat::IDENTITY,
            Vec3::NEG_Y,
            10.0,
            Some(scene::CollisionLayer::World),
        )
        .unwrap()
        .expect("a sphere cast downward hits the floor");
    assert_eq!(hit.entity, ground);
    // Floor top at y = 0 and sphere radius 0.25: 4.75 m of travel.
    assert!((hit.distance - 4.75).abs() < 0.02, "{hit:?}");
    assert!(hit.normal.y > 0.99, "{hit:?}");
    // The cast is deterministic.
    let again = physics
        .shape_cast(
            &ColliderShape::Sphere { radius: 0.25 },
            Vec3::new(0.0, 5.0, 0.0),
            scene::Quat::IDENTITY,
            Vec3::NEG_Y,
            10.0,
            Some(scene::CollisionLayer::World),
        )
        .unwrap();
    assert_eq!(again, Some(hit));
}

#[test]
fn a_shape_cast_rejects_a_zero_direction() {
    let mut scene = Scene::new();
    floor(&mut scene);
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert!(physics
        .shape_cast(
            &ColliderShape::Sphere { radius: 0.25 },
            Vec3::new(0.0, 5.0, 0.0),
            scene::Quat::IDENTITY,
            Vec3::ZERO,
            10.0,
            None,
        )
        .is_err());
}


/// A shape cast is part of the tick and script surface, so it must be callable on a shared
/// `&Physics` and reuse its built shape across calls.
#[test]
fn shape_cast_works_through_a_shared_physics_borrow() {
    fn cast(physics: &Physics) -> Option<scene::RayHit> {
        physics
            .shape_cast(
                &ColliderShape::Sphere { radius: 0.25 },
                Vec3::new(0.0, 5.0, 0.0),
                scene::Quat::IDENTITY,
                Vec3::NEG_Y,
                10.0,
                None,
            )
            .unwrap()
    }
    let mut scene = Scene::new();
    floor(&mut scene);
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    let shared: &Physics = &physics;
    assert_eq!(cast(shared), cast(shared));
    assert!(cast(shared).is_some());
}

#[test]
fn a_frame_between_ticks_draws_between_the_two_poses() {
    let (mut scene, entity) = character_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    let step = crate::TICK_INTERVAL;
    let velocity = Vec3::NEG_Z * 5.0;
    for _ in 0..16 {
        move_character(&mut physics, entity, velocity);
    }
    let before_last = physics.character_pose(entity).unwrap().position;
    move_character(&mut physics, entity, velocity);
    let last = physics.character_pose(entity).unwrap().position;
    assert!(
        (last - before_last).length() > 0.01,
        "the character must actually be moving for this test to mean anything"
    );

    // Half a tick more has elapsed since the last step, so the frame is drawn halfway between
    // the two poses the last step produced.
    physics.advance_with(step * 0.5, None, None).unwrap();
    let alpha = physics.interpolation_alpha();
    assert!((alpha - 0.5).abs() < 1.0e-3, "alpha {alpha}");
    physics.write_back_interpolated(&mut scene, alpha);
    scene.update();

    let drawn = scene.world(entity).unwrap().w_axis.truncate();
    let expected = before_last.lerp(last, alpha);
    assert!(
        (drawn - expected).length() < 1.0e-3,
        "drawn {drawn:?} is not between the two ticks, expected {expected:?}"
    );
    assert!(
        (drawn - last).length() > 0.01,
        "the frame did not blend back toward the previous tick: {drawn:?} vs {last:?}"
    );
}

#[test]
fn a_blended_pose_reads_back_as_physics_own_write() {
    let (mut scene, entity) = character_scene();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    for _ in 0..16 {
        move_character(&mut physics, entity, Vec3::NEG_Z * 5.0);
    }
    physics.advance_with(crate::TICK_INTERVAL * 0.5, None, None).unwrap();
    physics.write_back_interpolated(&mut scene, physics.interpolation_alpha());
    scene.update();
    let drawn = physics.character_pose_interpolated(entity, physics.interpolation_alpha());

    // Sync compares the scene pose against what physics wrote. If the blend were mistaken for an
    // edit, the character would be teleported back to the scene pose instead of stepping on.
    physics.sync(&scene);
    physics.step().unwrap();
    let after = physics.character_pose(entity).unwrap().position;
    assert!(
        (after - drawn.unwrap().position).length() < 1.0,
        "sync followed the blended pose back into the world: {after:?}"
    );
}

#[test]
fn incremental_sync_applies_spawn_edit_and_despawn_deltas() {
    let mut scene = Scene::new();
    floor(&mut scene);
    scene.update();
    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 1);

    scene.begin_epoch();
    let cube = cube(&mut scene, Vec3::new(0.0, 5.0, 0.0));
    scene.update();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 2);

    scene.begin_epoch();
    scene
        .insert(
            cube,
            Collider {
                shape: ColliderShape::Sphere { radius: 1.0 },
                ..Collider::default()
            },
        )
        .unwrap();
    scene.update();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 2);

    scene.begin_epoch();
    scene.despawn(cube).unwrap();
    scene.update();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 1);
}

#[test]
fn c_abi_service_steps_tags_contacts_and_queries_poses() {
    use crate::abi::*;
    use crate::service::{ANCHOR_PHYSICS_VTABLE as vt, allocate_root, free_root};

    let root = allocate_root();
    let config = AnchorPhysicsWorldConfig {
        struct_size: std::mem::size_of::<AnchorPhysicsWorldConfig>() as u32,
        enabled: 1,
        worker_threads: 1,
        event_contacts: 1,
        gravity: [0.0, -9.81, 0.0],
    };
    let capacity = AnchorPhysicsCapacity {
        struct_size: std::mem::size_of::<AnchorPhysicsCapacity>() as u32,
        reserved: 0,
        bodies: 16,
        characters: 4,
        contacts: 64,
    };
    let state = root.cast();
    // SAFETY: root is a fresh provider root and the config/capacity structs are live locals.
    assert_eq!(unsafe { (vt.open_world)(state, &config, &capacity) }, OK);

    let floor_desc = AnchorPhysicsBody {
        struct_size: std::mem::size_of::<AnchorPhysicsBody>() as u32,
        flags: BODY_ALLOW_SLEEPING,
        entity_index: 1,
        entity_generation: 1,
        motion: MOTION_STATIC,
        layer: LAYER_WORLD,
        position: [0.0, -0.5, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        shape: AnchorPhysicsShape {
            kind: SHAPE_BOX,
            params: [20.0, 0.5, 20.0, 0.0],
        },
        shape_offset: [0.0; 3],
        shape_rotation: [0.0, 0.0, 0.0, 1.0],
        friction: 0.2,
        restitution: 0.0,
        linear_damping: 0.05,
        angular_damping: 0.05,
        gravity_factor: 1.0,
        ..AnchorPhysicsBody::default()
    };
    let cube_desc = AnchorPhysicsBody {
        entity_index: 2,
        entity_generation: 1,
        motion: MOTION_DYNAMIC,
        layer: LAYER_PROP,
        position: [0.0, 3.0, 0.0],
        shape: AnchorPhysicsShape {
            kind: SHAPE_BOX,
            params: [0.5, 0.5, 0.5, 0.0],
        },
        ..floor_desc
    };
    let upserts = [floor_desc, cube_desc];
    // SAFETY: root is open and the arrays are live locals.
    assert_eq!(
        unsafe {
            (vt.apply_body_delta)(
                state,
                std::ptr::null(),
                0,
                upserts.as_ptr(),
                upserts.len() as u32,
            )
        },
        OK
    );

    let mut poses = [AnchorPhysicsPose::default(); 4];
    let mut contacts = [AnchorPhysicsContact::default(); 64];
    let mut pose_count = 0u32;
    let mut contact_count = 0u32;
    let mut saw_contact = false;
    for tick in 0..240u64 {
        // SAFETY: all output buffers are sized to the capacities passed.
        let status = unsafe {
            (vt.step)(
                state,
                tick,
                std::ptr::null(),
                0,
                poses.as_mut_ptr(),
                poses.len() as u32,
                &mut pose_count,
                contacts.as_mut_ptr(),
                contacts.len() as u32,
                &mut contact_count,
            )
        };
        assert_eq!(status, OK);
        assert_eq!(pose_count, 2);
        for contact in &contacts[..contact_count as usize] {
            assert_eq!(contact.tick, tick);
            saw_contact = true;
        }
    }
    assert!(saw_contact, "the falling cube must touch the floor");

    let pose_request = [AnchorPhysicsQuery {
        struct_size: std::mem::size_of::<AnchorPhysicsQuery>() as u32,
        kind: QUERY_POSE,
        entity_index: 2,
        entity_generation: 1,
        ..AnchorPhysicsQuery::default()
    }];
    let mut hit = [AnchorPhysicsHit::default(); 1];
    let mut hit_count = 0u32;
    // SAFETY: request and hit buffer are live locals sized for this call.
    assert_eq!(
        unsafe {
            (vt.query_batch)(
                state,
                pose_request.as_ptr(),
                1,
                hit.as_mut_ptr(),
                1,
                &mut hit_count,
            )
        },
        OK
    );
    assert_eq!(hit_count, 1);
    assert_ne!(hit[0].flags & HIT_FOUND, 0);
    assert!((0.4..0.6).contains(&hit[0].position[1]), "{:?}", hit[0].position);

    let mut stats = AnchorPhysicsStats {
        struct_size: std::mem::size_of::<AnchorPhysicsStats>() as u32,
        ..AnchorPhysicsStats::default()
    };
    // SAFETY: stats is a live local out parameter.
    assert_eq!(unsafe { (vt.get_stats)(state, &mut stats) }, OK);
    assert_eq!(stats.bodies, 2);
    assert_eq!(stats.tick, 240);

    let removal = (1u64 << 32) | 2;
    // SAFETY: root is open and removal is a live local.
    assert_eq!(
        unsafe { (vt.apply_body_delta)(state, &removal, 1, std::ptr::null(), 0) },
        OK
    );
    // SAFETY: root is open and stats is writable.
    assert_eq!(unsafe { (vt.get_stats)(state, &mut stats) }, OK);
    assert_eq!(stats.bodies, 1);
    // SAFETY: root is still open; close releases the backend before freeing the root.
    assert_eq!(unsafe { (vt.close_world)(state) }, OK);
    // SAFETY: root came from allocate_root and is closed.
    unsafe { free_root(root) };
}
