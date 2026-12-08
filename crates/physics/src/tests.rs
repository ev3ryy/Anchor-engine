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
    scene.set_local_position(entity, Vec3::new(0.0, -0.5, 0.0)).unwrap();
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
fn sync_creates_bodies_in_ascending_entity_index_order() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let mut cubes = Vec::new();
    for index in 0..8 {
        cubes.push(cube(&mut scene, Vec3::new(index as f32 * 1.5, 3.0, 0.0)));
    }
    scene.update();

    // Destroy an early entity so its slot is reused by a later spawn: dense column order no
    // longer matches index order, and only sorting by index keeps the call history stable.
    let reused = cubes[0];
    scene.despawn(reused).unwrap();
    let late = cube(&mut scene, Vec3::new(0.0, 6.0, 0.0));
    assert_eq!(late.index(), reused.index());
    scene.update();

    let mut physics = Physics::new(&settings()).unwrap();
    physics.sync(&scene);
    assert_eq!(physics.body_count(), 9);
    assert_eq!(physics.created_order(), {
        let mut expected: Vec<u32> = scene
            .iter::<Collider>()
            .map(|(entity, _)| entity.index())
            .collect();
        expected.sort_unstable();
        expected
    });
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
        scene.set_local_position(platform, Vec3::new(x, 0.0, 0.0)).unwrap();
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
    assert_eq!(physics.advance(0.0), 0);
    assert_eq!(physics.advance(crate::TICK_INTERVAL * 0.5), 0);
    assert_eq!(physics.advance(crate::TICK_INTERVAL * 0.5), 1);
    assert_eq!(physics.advance(crate::TICK_INTERVAL * 10.0), 4);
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
