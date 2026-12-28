use std::sync::Arc;

use glam::Vec3;
use particles::{
    AdmissionRejection, Backend, CPU_RUNTIME_MEMORY_BUDGET, ColliderSnapshot, CpuInstanceDesc,
    CpuRuntime, ParticleBudget, ParticleCommandBuffer, cook_text,
};

fn effect_ron(
    guid: &str,
    simulation: &str,
    deterministic: bool,
    max_particles: u32,
    blend: &str,
    lighting: &str,
    burst: u32,
) -> String {
    let bursts = if burst == 0 {
        "[]".to_string()
    } else {
        format!("[(time: 0.0, count: {burst})]")
    };
    format!(
        r#"(
            version: 1,
            guid: "{guid}",
            simulation: {simulation},
            deterministic: {deterministic},
            budget: (priority: 0),
            blend: {blend},
            render: billboard,
            lighting: {lighting},
            texture: "textures/smoke.png",
            atlas: (columns: 1, rows: 1, count: 1),
            soft_distance: 0.0,
            collision_layers: [],
            emitters: [(
                name: "test",
                max_particles: {max_particles},
                spawn: (rate: 0.0, bursts: {bursts}, duration: 1.0, loop: false, delay: 0.0),
                shape: (kind: point),
                velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 0.0, speed: [1.0, 1.0]),
                lifetime: (10.0, 10.0),
                size: [(0.0, 0.5)],
                color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
                rotation: (0.0, 0.0),
                frame: random,
                modules: [],
                events: []
            )]
        )"#
    )
}

fn cooked(
    guid: &str,
    simulation: &str,
    deterministic: bool,
    max_particles: u32,
    blend: &str,
    lighting: &str,
    burst: u32,
) -> Arc<particles::CookedEffect> {
    Arc::new(
        cook_text(&effect_ron(
            guid,
            simulation,
            deterministic,
            max_particles,
            blend,
            lighting,
            burst,
        ))
        .unwrap(),
    )
}

#[test]
fn runtime_metrics_track_instances_slots_rejections_and_spawn_drops() {
    let deterministic = cooked(
        "11111111-1111-4111-8111-111111111111",
        "cpu",
        true,
        100,
        "alpha",
        "unlit",
        10,
    );
    let visual = cooked(
        "22222222-2222-4222-8222-222222222222",
        "cpu",
        false,
        128,
        "alpha",
        "unlit",
        4,
    );
    let gpu = cooked(
        "33333333-3333-4333-8333-333333333333",
        "gpu",
        false,
        256,
        "additive",
        "lit",
        0,
    );
    let mut runtime = CpuRuntime::with_budget(ParticleBudget::default());
    assert!(runtime.memory_bytes() <= CPU_RUNTIME_MEMORY_BUDGET);
    let det_id = runtime
        .activate(CpuInstanceDesc::new(deterministic.clone()))
        .unwrap();
    let visual_id = runtime
        .activate(CpuInstanceDesc::new(visual))
        .unwrap();
    let gpu_id = runtime
        .activate(CpuInstanceDesc::new(gpu))
        .unwrap();
    assert!(det_id != visual_id && visual_id != gpu_id);

    let mut commands = ParticleCommandBuffer::new();
    runtime.step(0, &ColliderSnapshot::default(), &mut commands);
    let metrics = runtime.metrics();
    assert_eq!(metrics.active_instances, 3);
    assert_eq!(metrics.deterministic_instances, 1);
    assert_eq!(metrics.cpu_visual_instances, 1);
    assert_eq!(metrics.gpu_instances, 1);
    assert_eq!(metrics.cpu_slots_used, 228);
    assert_eq!(metrics.gpu_slots_used, 256);
    assert_eq!(metrics.spawn_drops, 0);

    let overflowing = cooked(
        "44444444-4444-4444-8444-444444444444",
        "cpu",
        true,
        64,
        "alpha",
        "unlit",
        100,
    );
    runtime
        .activate(CpuInstanceDesc::new(overflowing))
        .unwrap();
    runtime.step(1, &ColliderSnapshot::default(), &mut commands);
    let metrics = runtime.metrics();
    assert_eq!(metrics.active_instances, 4);
    assert_eq!(metrics.spawn_drops, 36);

    let mut small = CpuRuntime::with_budget(ParticleBudget::new(100, 0, false));
    small
        .activate(CpuInstanceDesc::new(deterministic.clone()))
        .unwrap();
    let rejected = small.activate(CpuInstanceDesc::new(deterministic.clone()));
    assert_eq!(rejected, Err(AdmissionRejection::BudgetExhausted));
    assert_eq!(small.metrics().budget_rejections, 1);
    assert_eq!(small.metrics().active_instances, 1);
    assert_eq!(small.metrics().cpu_slots_used, 100);

    runtime.remove(gpu_id);
    runtime.remove(visual_id);
    runtime.remove(det_id);
    assert_eq!(runtime.budget().gpu_used(), 0);
    assert_eq!(runtime.budget().cpu_used(), 64);
    runtime.clear();
    let metrics = runtime.metrics();
    assert_eq!(metrics, particles::ParticleMetrics::default());
    assert_eq!(runtime.budget().cpu_used(), 0);
    assert_eq!(runtime.budget().gpu_used(), 0);
}

#[test]
fn sixty_gpu_instances_fit_and_gpu_budget_rejection_is_explicit() {
    let additive = cooked(
        "11111111-1111-4111-8111-111111111111",
        "gpu",
        false,
        128,
        "additive",
        "lit",
        0,
    );
    let mut runtime = CpuRuntime::with_budget(ParticleBudget::default());
    let mut ids = Vec::new();
    for index in 0..60u32 {
        let mut desc = CpuInstanceDesc::new(additive.clone());
        desc.seed = index + 1;
        desc.stable_order = u64::from(index);
        let id = runtime.activate(desc).expect("60 GPU instances fit");
        ids.push(id);
    }
    let metrics = runtime.metrics();
    assert_eq!(metrics.active_instances, 60);
    assert_eq!(metrics.gpu_instances, 60);
    assert_eq!(metrics.gpu_slots_used, 60 * 256);
    assert_eq!(metrics.cpu_slots_used, 0);
    assert_eq!(metrics.budget_rejections, 0);
    assert_eq!(runtime.instances()[0].backend, Backend::Gpu);

    let large = cooked(
        "22222222-2222-4222-8222-222222222222",
        "gpu",
        false,
        65_536,
        "alpha",
        "unlit",
        0,
    );
    let mut admitted = 0;
    loop {
        let result = runtime.activate(CpuInstanceDesc::new(large.clone()));
        match result {
            Ok(_) => admitted += 1,
            Err(error) => {
                assert_eq!(error, AdmissionRejection::BudgetExhausted);
                break;
            }
        }
        if admitted > 4 {
            break;
        }
    }
    assert_eq!(admitted, 3, "remaining space fits three 65k slices");
    assert_eq!(runtime.metrics().budget_rejections, 1);
    assert_eq!(runtime.metrics().active_instances, 63);
    for id in ids {
        runtime.remove(id);
    }
    assert_eq!(runtime.budget().gpu_used(), 3 * 65_536);
    runtime.clear();
    assert_eq!(runtime.budget().gpu_used(), 0);
    assert_eq!(runtime.metrics(), particles::ParticleMetrics::default());

    let mut integrated = CpuRuntime::with_budget(ParticleBudget::integrated());
    let mut integrated_ids = Vec::new();
    for index in 0..60u32 {
        let mut desc = CpuInstanceDesc::new(additive.clone());
        desc.seed = index + 1;
        integrated_ids.push(integrated.activate(desc).unwrap());
    }
    assert_eq!(integrated.budget().gpu_capacity(), 65_536);
    assert_eq!(integrated.budget().gpu_used(), 60 * 256);
    let medium = cooked(
        "33333333-3333-4333-8333-333333333333",
        "gpu",
        false,
        16_384,
        "alpha",
        "unlit",
        0,
    );
    for _ in 0..3 {
        integrated
            .activate(CpuInstanceDesc::new(medium.clone()))
            .unwrap();
    }
    assert_eq!(
        integrated.activate(CpuInstanceDesc::new(medium)),
        Err(AdmissionRejection::BudgetExhausted)
    );
    assert_eq!(integrated.metrics().budget_rejections, 1);
    integrated.clear();
    assert_eq!(integrated.budget().gpu_used(), 0);
}

#[test]
fn reset_releases_gpu_slices_and_reseed_keeps_the_gpu_instance() {
    let gpu = cooked(
        "11111111-1111-4111-8111-111111111111",
        "gpu",
        false,
        1024,
        "alpha",
        "unlit",
        4,
    );
    let mut runtime = CpuRuntime::with_budget(ParticleBudget::default());
    let mut desc = CpuInstanceDesc::new(gpu.clone());
    desc.seed = 7;
    desc.component_seed = 7;
    let id = runtime.activate(desc).unwrap();
    assert_eq!(runtime.budget().gpu_used(), 1024);
    assert_eq!(runtime.instance(id).unwrap().seed, 7);
    assert!(runtime.set_instance_component_seed(id, 9));
    assert_eq!(runtime.instance(id).unwrap().seed, 9);
    assert_eq!(runtime.budget().gpu_used(), 1024);
    runtime.clear();
    assert_eq!(runtime.budget().gpu_used(), 0);
    assert!(runtime.instances().is_empty());
    runtime.activate(CpuInstanceDesc::new(gpu.clone())).unwrap();
    assert_eq!(runtime.budget().gpu_used(), 1024);

    // Removing the scene component removes the mirrored GPU instance and releases its slice.
    use scene::{ParticleEmitter, Scene};
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            ParticleEmitter {
                effect: Some(gpu.guid),
                ..ParticleEmitter::default()
            },
        )
        .unwrap();
    scene.update();
    let mut removed = CpuRuntime::with_budget(ParticleBudget::default());
    let mut desc = CpuInstanceDesc::new(gpu);
    desc.entity = Some(entity);
    desc.from_component = true;
    removed.activate(desc).unwrap();
    assert_eq!(removed.budget().gpu_used(), 1024);
    scene.remove::<ParticleEmitter>(entity).unwrap();
    scene.update();
    {
        let access = scene.tick_access();
        removed.sync_scene(&access);
    }
    assert!(removed.instances().is_empty());
    assert_eq!(removed.budget().gpu_used(), 0);
    assert_eq!(removed.metrics().active_instances, 0);
}

#[test]
fn cpu_memory_stays_within_budget_with_sixteen_thousand_live_particles() {
    let ron = effect_ron(
        "11111111-1111-4111-8111-111111111111",
        "cpu",
        true,
        16_384,
        "alpha",
        "unlit",
        16_000,
    )
    .replace(
        "modules: []",
        "modules: [gravity(scale: 1.0), collision(mode: bounce, restitution: 0.2, friction: 0.1, max_contacts: 2)]",
    );
    let cooked = Arc::new(cook_text(&ron).unwrap());
    let mut runtime = CpuRuntime::new();
    runtime.activate(CpuInstanceDesc::new(cooked)).unwrap();
    let snapshot = ColliderSnapshot::from_colliders(
        2.0,
        [particles::AnalyticCollider {
            shape: particles::AnalyticShape::Plane {
                normal: Vec3::Y,
                constant: 0.0,
            },
            position: Vec3::ZERO,
            rotation: glam::Quat::IDENTITY,
            layer: 1,
            entity: None,
        }],
    );
    let mut commands = ParticleCommandBuffer::new();
    runtime.step(0, &snapshot, &mut commands);
    runtime.step(1, &snapshot, &mut commands);
    assert!(runtime.alive_count() >= 16_000);
    assert!(
        runtime.memory_bytes() <= CPU_RUNTIME_MEMORY_BUDGET,
        "runtime uses {} bytes",
        runtime.memory_bytes()
    );
}
