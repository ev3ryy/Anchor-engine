use std::sync::Arc;

use glam::{Mat4, Vec3};
use particles::{
    Backend, ColliderSnapshot, CpuInstanceDesc, CpuRuntime, InstanceParams, MAX_EVENTS_PER_TICK,
    ParticleBudget, ParticleCommand, ParticleCommandBuffer, ParticleEventKind, cook_text,
};

fn effect_ron(events: &str, modules: &str, lifetime: &str, extra_burst: &str) -> String {
    format!(
        r#"(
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
                name: "smoke",
                max_particles: 64,
                spawn: (rate: 0.0, bursts: [(time: 0.0, count: {extra_burst})], duration: 1.0, loop: false, delay: 0.0),
                shape: (kind: point),
                velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 0.0, speed: [1.0, 1.0]),
                lifetime: {lifetime},
                size: [(0.0, 0.5)],
                color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
                rotation: (0.0, 0.0),
                frame: random,
                modules: {modules},
                events: {events}
            )]
        )"#
    )
}

fn run_effect(ron: &str, seed: u32, ticks: u64) -> (CpuRuntime, u64) {
    let cooked = Arc::new(cook_text(ron).unwrap());
    let mut runtime = CpuRuntime::new();
    let mut desc = CpuInstanceDesc::new(cooked);
    desc.seed = seed;
    desc.component_seed = seed;
    desc.stable_order = 1;
    let id = runtime.activate(desc).expect("admission");
    let mut commands = ParticleCommandBuffer::new();
    let snapshot = ColliderSnapshot::default();
    for tick in 0..ticks {
        runtime.step(tick, &snapshot, &mut commands);
    }
    let hash = runtime.state_hash_with_commands(&commands);
    // Keep the instance alive in the returned state for inspection.
    let _ = id;
    (runtime, hash)
}

fn gpu_effect_ron() -> String {
    r#"(
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111",
        simulation: gpu,
        deterministic: false,
        budget: (priority: 0),
        blend: alpha,
        render: billboard,
        lighting: unlit,
        texture: "textures/smoke.png",
        atlas: (columns: 1, rows: 1, count: 1),
        soft_distance: 0.0,
        collision_layers: [],
        emitters: [(
            name: "smoke",
            max_particles: 64,
            spawn: (rate: 0.0, bursts: [(time: 0.0, count: 4)], duration: 1.0, loop: false, delay: 0.0),
            shape: (kind: point),
            velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 0.0, speed: [1.0, 1.0]),
            lifetime: (1.0, 1.0),
            size: [(0.0, 0.5)],
            color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
            rotation: (0.0, 0.0),
            frame: random,
            modules: [],
            events: []
        )]
    )"#
    .to_string()
}

#[test]
fn gpu_admissions_keep_a_slice_but_stay_out_of_cpu_simulation_and_hash() {
    let cooked = Arc::new(cook_text(&gpu_effect_ron()).unwrap());
    let mut with_gpu = CpuRuntime::with_budget(ParticleBudget::default());
    let mut desc = CpuInstanceDesc::new(cooked.clone());
    desc.seed = 9;
    desc.component_seed = 9;
    let id = with_gpu.activate(desc.clone()).expect("gpu admission");
    let instance = with_gpu.instance(id).expect("instance");
    assert_eq!(instance.backend, Backend::Gpu);
    assert_eq!(instance.slot_start(), 0);
    assert_eq!(instance.slot_capacity(), 256);
    assert_eq!(with_gpu.budget().gpu_used(), 256);
    assert_eq!(with_gpu.budget().cpu_used(), 0);
    let mut commands = ParticleCommandBuffer::new();
    with_gpu.step(0, &ColliderSnapshot::default(), &mut commands);
    assert_eq!(with_gpu.alive_count(), 0);
    assert!(with_gpu.events().is_empty());
    assert!(with_gpu.pack_particles(1.0, &[0]).is_empty());
    with_gpu.remove(id);
    assert_eq!(with_gpu.budget().gpu_used(), 0);

    let mut fallback = CpuRuntime::with_budget(ParticleBudget::default());
    fallback.configure_gpu_backend(false, 0);
    let fallback_id = fallback.activate(desc).expect("cpu fallback");
    let instance = fallback.instance(fallback_id).unwrap();
    assert_eq!(instance.backend, Backend::CpuVisual);
    assert_eq!(instance.admission.fallback_reason, Some("gpu_unavailable"));
    assert_eq!(fallback.budget().cpu_used(), 64);
    fallback.step(0, &ColliderSnapshot::default(), &mut commands);
    assert_eq!(fallback.pack_particles(1.0, &[0]).len(), 4);

    let mut integrated = ParticleBudget::integrated();
    assert_eq!(integrated.gpu_capacity(), 65_536);
    integrated.set_gpu_capacity(1024);
    assert_eq!(integrated.gpu_capacity(), 1024);
}

#[test]
fn deterministic_instances_replay_identically_and_change_with_seed() {
    let ron = effect_ron("[]", "[gravity(scale: 1.0)]", "(2.0, 2.0)", "4");
    let (_a, hash_a) = run_effect(&ron, 7, 1);
    let (a, hash_a_again) = run_effect(&ron, 7, 1);
    let (_b, hash_b) = run_effect(&ron, 8, 1);
    assert_eq!(
        hash_a, hash_a_again,
        "same seed and commands replay identically"
    );
    assert_ne!(hash_a, hash_b, "a different seed changes the hash");
    let instance = &a.instances()[0];
    assert_eq!(instance.backend, Backend::CpuDeterministic);
    assert_eq!(instance.live_count(), 4);
    let particles = a.pack_particles(1.0, &[0]);
    assert_eq!(particles.len(), 4);
    // Spawned this tick, so previous equals current and no movement happened yet.
    assert!(particles.iter().all(|particle| particle.effect_index == 0));
}

#[test]
fn gravity_moves_existing_particles_on_later_ticks_and_packing_interpolates() {
    let ron = effect_ron("[]", "[gravity(scale: 1.0)]", "(2.0, 2.0)", "2");
    let cooked = Arc::new(cook_text(&ron).unwrap());
    let mut runtime = CpuRuntime::new();
    let mut desc = CpuInstanceDesc::new(cooked);
    desc.seed = 3;
    runtime.activate(desc).unwrap();
    let mut commands = ParticleCommandBuffer::new();
    let snapshot = ColliderSnapshot::default();
    runtime.step(0, &snapshot, &mut commands);
    let first = runtime.pack_particles(1.0, &[0]);
    let y0 = first[0].position[1];
    for tick in 1..20 {
        runtime.step(tick, &snapshot, &mut commands);
    }
    let before = runtime.pack_particles(1.0, &[0]);
    let previous_y = before[0].position[1];
    runtime.step(20, &snapshot, &mut commands);
    let moved = runtime.pack_particles(1.0, &[0]);
    let half = runtime.pack_particles(0.5, &[0]);
    assert!(
        moved[0].position[1] < previous_y && moved[0].position[1] < y0,
        "gravity pulls the particle down after its upward impulse"
    );
    assert!(
        half[0].position[1] > moved[0].position[1] && half[0].position[1] < previous_y,
        "packing blends previous and current position"
    );
}

#[test]
fn deterministic_events_record_contacts_and_deaths_with_a_fixed_cap() {
    let ron = effect_ron(
        "[collision, death]",
        "[collision(mode: kill, restitution: 0.0, friction: 0.0, max_contacts: 1)]",
        "(2.0, 2.0)",
        "300",
    );
    let cooked = Arc::new(cook_text(&ron).unwrap());
    let mut runtime = CpuRuntime::new();
    let start = CpuInstanceDesc::new(cooked);
    runtime.activate(start).unwrap();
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
    // Burst 300 particles; the emitter capacity is 64, so the event buffer overflows.
    runtime.step(0, &snapshot, &mut commands);
    assert_eq!(runtime.events().len(), 0);
    let mut saw_collision = false;
    let mut saw_death = false;
    for tick in 1..4 {
        runtime.step(tick, &snapshot, &mut commands);
        for event in runtime.events() {
            if event.kind == ParticleEventKind::Collision {
                saw_collision = true;
            }
            if event.kind == ParticleEventKind::Death {
                saw_death = true;
            }
        }
    }
    assert!(saw_collision);
    assert!(saw_death);
    assert!(runtime.events().len() <= MAX_EVENTS_PER_TICK);
    assert!(runtime.events_dropped() > 0 || runtime.alive_count() <= 64);
}

#[test]
fn commands_pause_burst_params_and_remove_instances() {
    let ron = effect_ron("[]", "[]", "(5.0, 5.0)", "1");
    let cooked = Arc::new(cook_text(&ron).unwrap());
    let mut runtime = CpuRuntime::new();
    let mut desc = CpuInstanceDesc::new(cooked);
    desc.seed = 1;
    let id = runtime.activate(desc).unwrap();
    let mut commands = ParticleCommandBuffer::new();
    let snapshot = ColliderSnapshot::default();
    runtime.step(0, &snapshot, &mut commands);
    assert_eq!(runtime.alive_count(), 1);

    commands.set_next_tick(1);
    assert!(commands.push(ParticleCommand::Burst {
        instance: id,
        emitter: 0,
        count: 2,
    }));
    assert!(commands.push(ParticleCommand::SetParams {
        instance: id,
        params: InstanceParams {
            playing: true,
            tint: [0.5, 0.25, 1.0, 0.5],
            rate_scale: 2.0,
            time_scale: 2.0,
            size_scale: 3.0,
        },
    }));
    runtime.step(1, &snapshot, &mut commands);
    assert_eq!(runtime.alive_count(), 3);
    let packed = runtime.pack_particles(1.0, &[0]);
    assert_eq!(packed[0].color[0], 0.5);
    assert_eq!(packed[0].color[3], 0.5);

    commands.set_next_tick(2);
    assert!(commands.push(ParticleCommand::SetPlaying {
        instance: id,
        playing: false,
    }));
    runtime.step(2, &snapshot, &mut commands);
    assert!(!runtime.instances()[0].playing);
    let after_pause = runtime.pack_particles(1.0, &[0]);
    runtime.step(3, &snapshot, &mut commands);
    assert_eq!(
        after_pause,
        runtime.pack_particles(1.0, &[0]),
        "paused instances do not advance"
    );

    assert!(commands.push_at(4, ParticleCommand::Remove { instance: id }));
    runtime.step(4, &snapshot, &mut commands);
    assert_eq!(runtime.instances().len(), 0);
    assert_eq!(runtime.budget().cpu_used(), 0);
}

#[test]
fn scene_component_seed_change_recreates_the_instance_state() {
    use scene::{ParticleEmitter, Scene};

    let ron = effect_ron("[]", "[]", "(5.0, 5.0)", "2");
    let cooked = Arc::new(cook_text(&ron).unwrap());
    let mut scene = Scene::new();
    let entity = scene.spawn();
    scene
        .insert(
            entity,
            ParticleEmitter {
                effect: Some(cooked.guid),
                seed: 11,
                ..ParticleEmitter::default()
            },
        )
        .unwrap();
    scene.update();
    let mut runtime = CpuRuntime::new();
    let mut desc = CpuInstanceDesc::new(cooked);
    desc.entity = Some(entity);
    desc.from_component = true;
    desc.component_seed = 11;
    desc.seed = 11;
    desc.stable_order = 1;
    runtime.activate(desc).unwrap();
    let mut commands = ParticleCommandBuffer::new();
    let snapshot = ColliderSnapshot::default();
    {
        let access = scene.tick_access();
        runtime.sync_scene(&access);
    }
    runtime.step(0, &snapshot, &mut commands);
    assert_eq!(runtime.alive_count(), 2);
    let old_seed = runtime.instances()[0].seed;

    let mut component = *scene.get::<ParticleEmitter>(entity).unwrap().unwrap();
    component.seed = 12;
    scene.insert(entity, component).unwrap();
    scene.update();
    {
        let access = scene.tick_access();
        runtime.sync_scene(&access);
    }
    assert_ne!(runtime.instances()[0].seed, old_seed);
    assert_eq!(runtime.alive_count(), 0, "the instance state is recreated");

    let mut component = *scene.get::<ParticleEmitter>(entity).unwrap().unwrap();
    component.playing = false;
    scene.insert(entity, component).unwrap();
    scene.update();
    {
        let access = scene.tick_access();
        runtime.sync_scene(&access);
    }
    assert!(!runtime.instances()[0].playing);
}

#[test]
fn gpu_instance_finishes_after_host_clock_covers_emission_and_lifetime() {
    let cooked = Arc::new(cook_text(&gpu_effect_ron()).unwrap());
    let mut runtime = CpuRuntime::with_budget(ParticleBudget::default());
    let id = runtime
        .activate(CpuInstanceDesc::new(cooked))
        .expect("gpu admission");
    let instance = runtime.instance(id).unwrap();
    assert!(!instance.is_finished());
    runtime.advance_gpu_time(0.5);
    assert!(!runtime.instance(id).unwrap().is_finished());
    runtime.advance_gpu_time(2.5);
    assert!(runtime.instance(id).unwrap().is_finished());
}

#[test]
fn create_deterministic_command_attaches_to_a_position() {
    let ron = effect_ron("[]", "[]", "(5.0, 5.0)", "1");
    let cooked = Arc::new(cook_text(&ron).unwrap());
    let mut runtime = CpuRuntime::new();
    let mut commands = ParticleCommandBuffer::new();
    let mut desc = CpuInstanceDesc::new(cooked);
    desc.seed = 9;
    desc.world = Mat4::from_translation(Vec3::new(3.0, 4.0, 5.0));
    assert!(commands.push_at(0, ParticleCommand::CreateDeterministic { id: 40, desc }));
    let snapshot = ColliderSnapshot::default();
    runtime.step(0, &snapshot, &mut commands);
    assert_eq!(runtime.instances().len(), 1);
    assert_eq!(runtime.instances()[0].id, 40);
    let packed = runtime.pack_particles(1.0, &[0]);
    assert_eq!(packed.len(), 1);
    assert!((packed[0].position[0] - 3.0).abs() < 1.0e-5);
    assert!((packed[0].position[1] - 4.0).abs() < 1.0e-5);
    assert!((packed[0].position[2] - 5.0).abs() < 1.0e-5);
}
