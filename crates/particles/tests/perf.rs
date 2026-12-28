//! Opt-in CPU acceptance measurements for the 16k deterministic particle budget.

use std::sync::Arc;
use std::time::Instant;

use glam::{Mat4, Quat, Vec3};
use particles::{
    AnalyticCollider, AnalyticShape, ColliderSnapshot, CpuInstanceDesc, CpuRuntime,
    ParticleCommandBuffer, cook_text,
};

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn measure(label: &str, ron: &str, world: Mat4) {
    let cooked = Arc::new(cook_text(ron).unwrap());
    let mut runtime = CpuRuntime::new();
    let mut desc = CpuInstanceDesc::new(cooked);
    desc.seed = 42;
    desc.world = world;
    runtime.activate(desc).unwrap();
    let mut commands = ParticleCommandBuffer::new();
    let snapshot = ColliderSnapshot::from_colliders(
        2.0,
        [AnalyticCollider {
            shape: AnalyticShape::Plane {
                normal: Vec3::Y,
                constant: 0.0,
            },
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            layer: 1,
            entity: None,
        }],
    );
    runtime.step(0, &snapshot, &mut commands);
    runtime.step(1, &snapshot, &mut commands);
    assert!(runtime.alive_count() >= 16_000);

    let mut tick_ms = Vec::with_capacity(64);
    for tick in 2..66 {
        let start = Instant::now();
        runtime.step(tick, &snapshot, &mut commands);
        tick_ms.push(start.elapsed().as_secs_f64() * 1000.0);
    }

    let mut out = Vec::with_capacity(16_000);
    let indices = [0u32];
    runtime.pack_into(0.5, &indices, &mut out);
    let mut pack_ms = Vec::with_capacity(64);
    for _ in 0..64 {
        let start = Instant::now();
        runtime.pack_into(0.5, &indices, &mut out);
        pack_ms.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    debug_assert_eq!(out.len(), runtime.alive_count() as usize);
    tick_ms.sort_by(f64::total_cmp);
    pack_ms.sort_by(f64::total_cmp);
    println!(
        "particles CPU 16k [{label}]: alive={} memory_bytes={} tick_ms p50={:.3} p95={:.3} p99={:.3} pack_ms p50={:.3} p95={:.3} p99={:.3}",
        runtime.alive_count(),
        runtime.memory_bytes(),
        percentile(&tick_ms, 0.50),
        percentile(&tick_ms, 0.95),
        percentile(&tick_ms, 0.99),
        percentile(&pack_ms, 0.50),
        percentile(&pack_ms, 0.95),
        percentile(&pack_ms, 0.99),
    );
}

const COLLISION_SCENE: &str = r#"(
    version: 1,
    guid: "11111111-1111-4111-8111-111111111111",
    simulation: cpu,
    deterministic: true,
    budget: (priority: 0),
    blend: alpha,
    render: billboard,
    lighting: unlit,
    texture: "textures/smoke.png",
    atlas: (columns: 1, rows: 1, count: 1),
    soft_distance: 0.0,
    collision_layers: [world],
    emitters: [(
        name: "cloud",
        max_particles: 16384,
        spawn: (rate: 0.0, bursts: [(time: 0.0, count: 16000)], duration: 1.0, loop: false, delay: 0.0),
        shape: (kind: box, half_extents: [2.0, 0.4, 2.0], surface: false),
        velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 60.0, speed: [0.5, 2.0]),
        lifetime: (5.0, 5.0),
        size: [(0.0, 0.2), (1.0, 0.2)],
        color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
        rotation: (0.0, 1.0),
        frame: random,
        modules: [
            gravity(scale: 1.0),
            drag(linear: 0.1),
            collision(mode: bounce, restitution: 0.2, friction: 0.1, max_contacts: 2),
            kill_planes([(normal: [0, -1, 0], offset: -10.0)])
        ],
        events: [collision, death]
    )]
)"#;

const FULL_MODULES_SCENE: &str = r#"(
    version: 1,
    guid: "11111111-1111-4111-8111-111111111111",
    simulation: cpu,
    deterministic: true,
    budget: (priority: 0),
    blend: alpha,
    render: billboard,
    lighting: unlit,
    texture: "textures/smoke.png",
    atlas: (columns: 1, rows: 1, count: 1),
    soft_distance: 0.0,
    collision_layers: [world],
    emitters: [(
        name: "cloud",
        max_particles: 16384,
        spawn: (rate: 0.0, bursts: [(time: 0.0, count: 16000)], duration: 1.0, loop: false, delay: 0.0),
        shape: (kind: box, half_extents: [2.0, 2.0, 2.0], surface: false),
        velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 30.0, speed: [0.5, 2.0]),
        lifetime: (10.0, 10.0),
        size: [(0.0, 0.2), (1.0, 0.2)],
        color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
        rotation: (0.0, 1.0),
        frame: random,
        modules: [
            gravity(scale: 1.0),
            drag(linear: 0.1),
            wind(vector: [0.1, 0.0, 0.0]),
            turbulence(strength: 0.2, frequency: 0.5, octaves: 2),
            collision(mode: bounce, restitution: 0.2, friction: 0.1, max_contacts: 2),
            kill_planes([(normal: [0, -1, 0], offset: -20.0)])
        ],
        events: [collision, death]
    )]
)"#;

#[test]
#[ignore = "opt-in CPU performance measurement"]
fn sixteen_thousand_particle_collision_scene_budget() {
    measure(
        "collision",
        COLLISION_SCENE,
        Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)),
    );
}

#[test]
#[ignore = "opt-in CPU performance measurement"]
fn sixteen_thousand_particle_full_modules_budget() {
    measure("full-modules", FULL_MODULES_SCENE, Mat4::IDENTITY);
}
