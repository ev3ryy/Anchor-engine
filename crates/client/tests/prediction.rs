use client::{
    CommandSampler, InputClock, Interpolation, InterpolationConfig,
};
use input::{Input, Key, MouseButton};
use replication::{
    ArchetypeId, EntityState, NetId, TransformState, WorldState,
};
use scene::{Quat, Vec3};
use sim::{BUTTON_JUMP, ViewTime, UserCmd};

fn state(entities: &[(u32, Vec3)]) -> WorldState {
    let mut world = WorldState::new();
    for (id, translation) in entities {
        let mut entity = EntityState::new(ArchetypeId(0));
        entity.transform = TransformState {
            translation: *translation,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        };
        world.insert(NetId(*id), entity);
    }
    world
}

#[test]
fn input_clock_keeps_64_hz_and_drops_catchup_bursts() {
    let mut clock = InputClock::new(0, 4);
    let mut steps = 0;
    for ms in 0..1000 {
        steps += clock.take_steps(ms);
    }
    assert!((63..=65).contains(&steps), "steps={steps}");

    let mut stalled = InputClock::new(0, 4);
    assert_eq!(stalled.take_steps(0), 1);
    assert_eq!(stalled.take_steps(500), 4);
    assert_eq!(stalled.take_steps(500), 0);
    assert_eq!(stalled.take_steps(516), 1);
}

#[test]
fn command_sampler_consumes_press_edges_once() {
    let mut input = Input::default();
    input.set_focused(true);
    input.set_key(Key::W, true, false);
    input.set_key(Key::Space, true, false);
    input.set_mouse_button(MouseButton::Left, true);
    input.add_mouse_delta(100.0, -50.0);
    let mut sampler = CommandSampler::new(0.002);
    sampler.observe(&input);

    let first = sampler.build_command(ViewTime::new(10, 0));
    assert_eq!(first.r#move, [0, 32_767]);
    assert_ne!(first.buttons & BUTTON_JUMP, 0);
    assert_ne!(first.buttons & sim::BUTTON_FIRE, 0);
    assert_ne!(first.pressed & BUTTON_JUMP, 0);
    assert!(first.yaw != 0 && first.pitch > 0);

    input.end_frame();
    sampler.observe(&input);
    let second = sampler.build_command(ViewTime::new(11, 0));
    assert_eq!(second.pressed & BUTTON_JUMP, 0);
    assert_ne!(second.buttons & BUTTON_JUMP, 0);
    assert_eq!(second.r#move, [0, 32_767]);

    input.set_focused(false);
    sampler.observe(&input);
    let third = sampler.build_command(ViewTime::new(12, 0));
    assert_eq!(third.buttons, 0);
    assert_eq!(third.r#move, [0, 0]);
}

#[test]
fn interpolation_adapts_delay_to_snapshot_interval_and_jitter() {
    let mut ready = Interpolation::new(InterpolationConfig::default());
    let mut arrival = 0u64;
    for tick in 1..=8u64 {
        ready.push(tick, arrival, state(&[(1, Vec3::new(tick as f32, 0.0, 0.0))]));
        arrival += 16;
    }
    assert_eq!(ready.interval_ticks(), 1);
    assert_eq!(ready.delay_ticks(), 2, "clean 64 Hz should be two ticks");

    let mut slow = Interpolation::new(InterpolationConfig::default());
    let mut arrival = 0u64;
    for tick in (1..=8u64).step_by(2) {
        slow.push(tick, arrival, state(&[(1, Vec3::new(tick as f32, 0.0, 0.0))]));
        arrival += 31;
    }
    assert_eq!(slow.interval_ticks(), 2);
    assert_eq!(slow.delay_ticks(), 3, "lower rate raises the lower bound");

    let mut jittery = Interpolation::new(InterpolationConfig::default());
    let arrivals = [0u64, 40, 40, 80, 80, 120, 120, 160];
    for (index, arrival) in arrivals.into_iter().enumerate() {
        jittery.push((index + 1) as u64, arrival, state(&[(1, Vec3::ZERO)]));
    }
    assert!(jittery.jitter_ms() > 2.0);
    assert!(jittery.delay_ticks() > ready.delay_ticks());
}

#[test]
fn interpolation_samples_between_snapshots_without_extrapolation() {
    let mut interp = Interpolation::new(InterpolationConfig::default());
    let mut a = EntityState::new(ArchetypeId(0));
    a.transform.translation = Vec3::ZERO;
    interp.push(10, 0, {
        let mut world = WorldState::new();
        world.insert(NetId(1), a);
        world.insert(NetId(2), {
            let mut owner = EntityState::new(ArchetypeId(0));
            owner.transform.translation = Vec3::new(0.0, 1.0, 0.0);
            owner
        });
        world
    });
    interp.push(11, 16, {
        let mut world = WorldState::new();
        let mut moved = EntityState::new(ArchetypeId(0));
        moved.transform.translation = Vec3::new(3.0, 0.0, 0.0);
        world.insert(NetId(1), moved);
        world.insert(NetId(2), {
            let mut owner = EntityState::new(ArchetypeId(0));
            owner.transform.translation = Vec3::new(0.0, 1.0, 0.0);
            owner
        });
        let mut fresh = EntityState::new(ArchetypeId(0));
        fresh.transform.translation = Vec3::new(3.0, 4.0, 5.0);
        world.insert(NetId(3), fresh);
        world
    });

    let mid = interp.sample_at_tick(10.5, Some(NetId(2)));
    assert_eq!(mid.len(), 2, "owner excluded, new entity visible");
    let remote = mid
        .iter()
        .find(|(id, _)| *id == NetId(1))
        .map(|(_, transform)| transform.translation)
        .unwrap();
    assert!((remote - Vec3::new(1.5, 0.0, 0.0)).length() < 1.0e-4);
    let fresh = mid
        .iter()
        .find(|(id, _)| *id == NetId(3))
        .map(|(_, transform)| transform.translation)
        .unwrap();
    assert_eq!(fresh, Vec3::new(3.0, 4.0, 5.0));
    assert!(mid.iter().all(|(id, _)| *id != NetId(2)));

    let after = interp.sample_at_tick(25.0, None);
    let remote = after
        .iter()
        .find(|(id, _)| *id == NetId(1))
        .map(|(_, transform)| transform.translation)
        .unwrap();
    assert_eq!(remote, Vec3::new(3.0, 0.0, 0.0), "combat targets never extrapolate");
}

#[test]
fn interpolation_snaps_teleports_and_hard_resets() {
    let mut interp = Interpolation::new(InterpolationConfig::default());
    interp.push(1, 0, state(&[(1, Vec3::ZERO)]));
    interp.push(2, 16, state(&[(1, Vec3::new(50.0, 0.0, 0.0))]));
    let mid = interp.sample_at_tick(1.5, None);
    assert_eq!(mid[0].1.translation, Vec3::ZERO, "no slide across the map");
    let end = interp.sample_at_tick(2.0, None);
    assert_eq!(end[0].1.translation, Vec3::new(50.0, 0.0, 0.0));
}

#[test]
fn interpolation_clock_is_derived_from_latest_sample() {
    let mut interp = Interpolation::new(InterpolationConfig::default());
    interp.push(64, 100, state(&[(1, Vec3::ZERO)]));
    let estimated = interp.estimated_server_tick(100 + 16);
    assert!((estimated - 65.024).abs() < 0.05, "estimated={estimated}");
    let render = interp.render_tick(116);
    assert!((render - (estimated - 2.0)).abs() < 1.0e-6);
}

#[test]
fn user_cmd_quantization_roundtrips_through_view_time() {
    let mut command = UserCmd {
        seq: 4,
        r#move: [32_767, -32_767],
        yaw: 32_768,
        pitch: -8192,
        buttons: 3,
        pressed: 1,
        view_time: ViewTime::new(123, 0xC000),
        interp_delay: 2,
    };
    let packet = sim::InputPacket {
        epoch: 1,
        commands: vec![command],
    };
    let bytes = packet.encode();
    let decoded = sim::InputPacket::decode(&bytes).unwrap();
    assert_eq!(decoded.commands[0], command);
    command.view_time.fraction = 0xC000;
    assert!((command.view_time.fraction_f32() - 0.75).abs() < 1.0e-4);
}
