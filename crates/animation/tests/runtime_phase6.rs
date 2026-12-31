use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use animation::{
    AimIk, AnimationCommand, BakeDocument, ChannelDocument, Clip, ClipDocument, EventDocument,
    IkConstraint, InterpolationDocument, JointMask, LayerRef, Looping, Playback, Rig, RigJoint,
    RootMotionMode, RotationChannelDocument, Runtime, RuntimeError, SceneDescriptor, TrackDocument,
    Vec3, VectorChannelDocument, VectorKeyDocument, quantize_speed,
};

struct TrackingAllocator;

thread_local! {
    static TRACK_ALLOCS: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TRACK_ALLOCS.with(|track| {
            if track.get() {
                ALLOC_COUNT.with(|count| count.set(count.get() + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        TRACK_ALLOCS.with(|track| {
            if track.get() {
                ALLOC_COUNT.with(|count| count.set(count.get() + 1));
            }
        });
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

fn test_rig() -> Arc<Rig> {
    let joints = vec![
        RigJoint {
            name: "root".to_string(),
            parent: None,
            rest: animation::Transform {
                translation: Vec3::ZERO,
                rotation: animation::Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        },
        RigJoint {
            name: "child".to_string(),
            parent: Some("root".to_string()),
            rest: animation::Transform {
                translation: Vec3::new(0.0, 1.0, 0.0),
                rotation: animation::Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        },
    ];
    Arc::new(Rig::from_joints("test", joints).unwrap())
}

fn vector_channel(keys: Vec<(f32, [f32; 3])>) -> VectorChannelDocument {
    ChannelDocument {
        interpolation: InterpolationDocument::Linear,
        keys: keys
            .into_iter()
            .map(|(time, value)| VectorKeyDocument { time, value })
            .collect(),
    }
}

fn translation_track(joint: &str, keys: Vec<(f32, [f32; 3])>) -> TrackDocument {
    TrackDocument {
        joint: joint.to_string(),
        translation: vector_channel(keys),
        rotation: RotationChannelDocument::default(),
        scale: VectorChannelDocument::default(),
    }
}

fn clip_document(
    name: &str,
    duration: f32,
    looping: Looping,
    events: Vec<(f32, &str)>,
    tracks: Vec<TrackDocument>,
    additive: bool,
) -> ClipDocument {
    ClipDocument {
        version: 1,
        guid: format!("11111111-1111-4111-8111-111111111111"),
        name: name.to_string(),
        rig: "test.rig.ron".to_string(),
        duration,
        looping,
        root_motion: RootMotionMode::None,
        additive,
        additive_reference: None,
        bake: BakeDocument::default(),
        events: events
            .into_iter()
            .map(|(time, name)| EventDocument {
                time,
                name: name.to_string(),
            })
            .collect(),
        tracks,
    }
}

fn linear_clip(rig: &Rig, name: &str, duration: f32, looping: Looping) -> Arc<Clip> {
    let doc = clip_document(
        name,
        duration,
        looping,
        Vec::new(),
        vec![translation_track(
            "root",
            vec![(0.0, [0.0, 0.0, 0.0]), (duration, [1.0, 0.0, 0.0])],
        )],
        false,
    );
    Arc::new(doc.cook(rig).unwrap().clip)
}

fn events_clip(
    rig: &Rig,
    name: &str,
    duration: f32,
    looping: Looping,
    events: Vec<(f32, &str)>,
) -> Arc<Clip> {
    let doc = clip_document(
        name,
        duration,
        looping,
        events,
        vec![translation_track(
            "root",
            vec![(0.0, [0.0, 0.0, 0.0]), (duration, [1.0, 0.0, 0.0])],
        )],
        false,
    );
    Arc::new(doc.cook(rig).unwrap().clip)
}

fn constant_clip(rig: &Rig, name: &str, duration: f32, looping: Looping, value: [f32; 3]) -> Arc<Clip> {
    let doc = clip_document(
        name,
        duration,
        looping,
        Vec::new(),
        vec![translation_track("root", vec![(0.0, value)])],
        false,
    );
    Arc::new(doc.cook(rig).unwrap().clip)
}

fn additive_clip(rig: &Rig, name: &str, duration: f32, value: [f32; 3]) -> Arc<Clip> {
    let doc = clip_document(
        name,
        duration,
        Looping::Loop,
        Vec::new(),
        vec![translation_track("root", vec![(0.0, value)])],
        true,
    );
    Arc::new(doc.cook(rig).unwrap().clip)
}

#[test]
fn playback_exact_times_speeds_and_modes() {
    let mut playback = Playback::new(65_536, Looping::Loop);
    let first = playback.advance_tick();
    assert_eq!(first.delta_units, 1024);
    assert_eq!(first.new_position, 1024);
    assert_eq!(first.phase_units, 1024);
    assert_eq!(playback.speed_frac_q(), 0);

    playback.set_speed(0.5).unwrap();
    let half = playback.advance_tick();
    assert_eq!(half.delta_units, 512);
    assert_eq!(half.new_position, 1536);

    playback.set_speed(0.0).unwrap();
    let still = playback.advance_tick();
    assert_eq!(still.delta_units, 0);
    assert_eq!(still.new_position, 1536);

    playback.set_speed(-1.0).unwrap();
    let reverse = playback.advance_tick();
    assert_eq!(reverse.delta_units, -1024);
    assert_eq!(reverse.new_position, 512);
    assert_eq!(reverse.phase_units, 512);

    let mut once = Playback::new(1500, Looping::Once);
    let ticks_1 = once.advance_tick();
    assert_eq!(ticks_1.new_position, 1024);
    assert!(!ticks_1.finished);
    let ticks_2 = once.advance_tick();
    assert_eq!(ticks_2.new_position, 1500);
    assert!(ticks_2.finished);
    assert!(ticks_2.once_reached_end);
    let ticks_3 = once.advance_tick();
    assert_eq!(ticks_3.delta_units, 0);
    assert_eq!(ticks_3.new_position, 1500);
    assert!(ticks_3.finished);
    assert!(!ticks_3.once_reached_end);

    let mut once_back = Playback::new(4096, Looping::Once);
    once_back.set_speed(-2.0).unwrap();
    let back = once_back.advance_tick();
    assert_eq!(back.new_position, 0);
    assert!(back.finished);

    let mut loop_back = Playback::new(4096, Looping::Loop);
    loop_back.set_speed(-1.0).unwrap();
    let wrapped = loop_back.advance_tick();
    assert_eq!(wrapped.new_position, -1024);
    assert_eq!(wrapped.phase_units, 3072);

    let mut ping = Playback::new(2048, Looping::PingPong);
    let p1 = ping.advance_tick();
    assert_eq!(p1.new_position, 1024);
    assert_eq!(p1.phase_units, 1024);
    let p2 = ping.advance_tick();
    assert_eq!(p2.new_position, 2048);
    assert_eq!(p2.phase_units, 2048);
    let p3 = ping.advance_tick();
    assert_eq!(p3.new_position, 3072);
    assert_eq!(p3.phase_units, 1024);
    let p4 = ping.advance_tick();
    assert_eq!(p4.new_position, 4096);
    assert_eq!(p4.phase_units, 0);

    let speed_q = quantize_speed(1.0 / 3.0).unwrap();
    assert_eq!(speed_q, 21845);
    let mut fractional = Playback::new(100_000_000, Looping::Loop);
    fractional.set_speed(1.0 / 3.0).unwrap();
    let mut total = 0i64;
    for _ in 0..10_000 {
        total += fractional.advance_tick().delta_units;
    }
    let expected = (i64::from(speed_q) * 10_000 + 32) / 64;
    assert!(
        (total - expected).abs() <= 1,
        "fractional accumulator drifted: {total} vs {expected}"
    );
    let ideal = (10_000.0_f64 * 1024.0 / 3.0).round() as i64;
    assert!(
        (total - ideal).abs() <= 64,
        "fractional playback drifted from 1/3: {total} vs {ideal}"
    );

    assert_eq!(quantize_speed(100.0).unwrap(), 16 * 65_536);
    assert_eq!(quantize_speed(-100.0).unwrap(), -16 * 65_536);
    assert_eq!(quantize_speed(0.0).unwrap(), 0);
    assert!(matches!(
        quantize_speed(f32::NAN),
        Err(RuntimeError::NonFinite(_))
    ));
}

#[test]
fn runtime_commands_apply_next_tick_and_drive_layers() {
    let rig = test_rig();
    let clip_a = linear_clip(&rig, "a", 0.125, Looping::Once);
    let clip_b = linear_clip(&rig, "b", 0.125, Looping::Once);

    let mut runtime = Runtime::with_capacity(8);
    let rig_handle = runtime.register_rig(rig.clone());
    let handle_a = runtime.register_clip(clip_a);
    let handle_b = runtime.register_clip(clip_b);

    let descriptor = SceneDescriptor::new(7, Some(rig_handle), Some(handle_a));
    let report = runtime.sync_scene(&[descriptor]);
    assert_eq!(report.created, 1);
    assert_eq!(report.removed, 0);
    let id = runtime.instance_id_for_entity(7).unwrap();
    let base_pose_rest = runtime.instance(id).unwrap().local_pose().clone();

    runtime.queue_command(AnimationCommand::play(id, handle_b)).unwrap();
    assert_eq!(
        runtime.instance(id).unwrap().normal_layer(0).unwrap().clip,
        handle_a,
        "queued command must not change state before the next tick"
    );
    runtime.step_tick(1).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert_eq!(instance.normal_layer(0).unwrap().clip, handle_b);
    assert_eq!(instance.normal_layer(0).unwrap().playback.position(), 1024);
    assert_eq!(instance.normal_layer(0).unwrap().playback.phase_units(), 1024);

    runtime
        .queue_command(AnimationCommand::pause(id, true))
        .unwrap();
    runtime.step_tick(2).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert!(instance.paused());
    let paused_position = instance.normal_layer(0).unwrap().playback.position();
    runtime.step_tick(3).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert_eq!(
        instance.normal_layer(0).unwrap().playback.position(),
        paused_position
    );
    assert_eq!(instance.previous_pose(), instance.local_pose());

    runtime
        .queue_command(AnimationCommand::pause(id, false))
        .unwrap();
    runtime
        .queue_command(AnimationCommand::set_speed(id, 0.5))
        .unwrap();
    runtime.step_tick(4).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert_eq!(instance.normal_layer(0).unwrap().playback.position(), 1536);

    // Cross fade over four whole ticks: target weight 1..0/4 while old fades out.
    runtime
        .queue_command(AnimationCommand::cross_fade(id, handle_a, 4))
        .unwrap();
    runtime.step_tick(5).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert_eq!(instance.active_normal_layers(), 2);
    let old_slot = 0usize;
    let new_slot = 1usize;
    assert_eq!(instance.normal_layer(old_slot).unwrap().clip, handle_b);
    assert_eq!(instance.normal_layer(new_slot).unwrap().clip, handle_a);
    assert!((instance.normal_layer(new_slot).unwrap().weight - 0.25).abs() < 1e-6);
    assert!((instance.normal_layer(old_slot).unwrap().weight - 0.75).abs() < 1e-6);
    runtime.step_tick(6).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert!((instance.normal_layer(new_slot).unwrap().weight - 0.5).abs() < 1e-6);
    runtime.step_tick(7).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert!((instance.normal_layer(new_slot).unwrap().weight - 0.75).abs() < 1e-6);
    runtime.step_tick(8).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert_eq!(instance.active_normal_layers(), 1);
    assert_eq!(instance.normal_layer(new_slot).unwrap().clip, handle_a);
    assert_eq!(instance.normal_layer(new_slot).unwrap().weight, 1.0);

    // Fill all four normal layer slots with nested crossfades; the fifth is rejected.
    runtime.queue_command(AnimationCommand::cross_fade(id, handle_b, 100)).unwrap();
    runtime.step_tick(9).unwrap();
    runtime.queue_command(AnimationCommand::cross_fade(id, handle_a, 100)).unwrap();
    runtime.step_tick(10).unwrap();
    runtime.queue_command(AnimationCommand::cross_fade(id, handle_b, 100)).unwrap();
    runtime.step_tick(11).unwrap();
    assert_eq!(runtime.instance(id).unwrap().active_normal_layers(), 4);
    let rejections = runtime.command_rejections();
    runtime.queue_command(AnimationCommand::cross_fade(id, handle_a, 100)).unwrap();
    runtime.step_tick(12).unwrap();
    assert_eq!(runtime.command_rejections(), rejections + 1);
    assert_eq!(runtime.instance(id).unwrap().active_normal_layers(), 4);

    // Stop clears layers and blends to rest on the next tick.
    runtime.queue_command(AnimationCommand::stop(id)).unwrap();
    runtime.step_tick(13).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert_eq!(instance.active_normal_layers(), 0);
    assert!(instance.stopped());
    assert_eq!(instance.local_pose(), &base_pose_rest);
}

#[test]
fn additive_masks_ik_goals_and_invalid_commands() {
    let rig = test_rig();
    let base = constant_clip(&rig, "base", 0.125, Looping::Loop, [0.0, 0.0, 0.0]);
    let additive = additive_clip(&rig, "add", 0.125, [1.0, 0.0, 0.0]);
    let mask = JointMask::from_f32(&[0.5, 1.0]).unwrap();
    let other_rig = Arc::new(
        Rig::from_joints(
            "other",
            vec![RigJoint {
                name: "root".to_string(),
                parent: None,
                rest: animation::Transform::IDENTITY,
            }],
        )
        .unwrap(),
    );
    let incompatible = Arc::new(
        clip_document(
            "incompatible",
            0.125,
            Looping::Loop,
            Vec::new(),
            Vec::new(),
            false,
        )
        .cook(&other_rig)
        .unwrap()
        .clip,
    );

    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(rig);
    let base_handle = runtime.register_clip(base);
    let additive_handle = runtime.register_clip(additive);
    let mask_handle = runtime.register_mask(mask);
    let incompatible_handle = runtime.register_clip(incompatible);
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(base_handle))]);
    let id = runtime.instance_id_for_entity(1).unwrap();

    runtime.step_tick(1).unwrap();
    let root = |runtime: &Runtime| {
        runtime
            .instance(id)
            .unwrap()
            .local_pose()
            .joint(0)
            .unwrap()
            .translation
    };
    assert_eq!(root(&runtime).x, 0.0);

    runtime
        .queue_command(AnimationCommand::AddAdditive {
            instance: id,
            clip: additive_handle,
            weight: 1.0,
            mask: None,
            looping: None,
            speed: 1.0,
            tag: 0,
        })
        .unwrap();
    runtime.step_tick(2).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert_eq!(instance.active_additive_layers(), 1);
    assert_eq!(instance.additive_layer(0).unwrap().clip, additive_handle);
    assert!((root(&runtime).x - 1.0).abs() < 1e-5);

    runtime
        .queue_command(AnimationCommand::set_layer_mask(
            id,
            LayerRef::Additive(0),
            Some(mask_handle),
        ))
        .unwrap();
    runtime.step_tick(3).unwrap();
    assert!((root(&runtime).x - 0.5).abs() < 1e-5);

    runtime
        .queue_command(AnimationCommand::set_layer_mask(
            id,
            LayerRef::Additive(0),
            None,
        ))
        .unwrap();
    runtime
        .queue_command(AnimationCommand::set_weight(
            id,
            LayerRef::Additive(0),
            0.25,
        ))
        .unwrap();
    runtime.step_tick(4).unwrap();
    assert!((root(&runtime).x - 0.25).abs() < 1e-5);
    assert_eq!(
        runtime.instance(id).unwrap().additive_layer(0).unwrap().weight,
        0.25
    );

    runtime
        .queue_command(AnimationCommand::clear_additive(id, Some(0)))
        .unwrap();
    runtime.step_tick(5).unwrap();
    assert_eq!(runtime.instance(id).unwrap().active_additive_layers(), 0);
    assert_eq!(root(&runtime).x, 0.0);

    let rejections = runtime.command_rejections();
    runtime
        .queue_command(AnimationCommand::set_weight(id, LayerRef::Additive(0), 0.5))
        .unwrap();
    runtime
        .queue_command(AnimationCommand::AddAdditive {
            instance: id,
            clip: additive_handle,
            weight: 5.0,
            mask: None,
            looping: None,
            speed: 1.0,
            tag: 0,
        })
        .unwrap();
    runtime
        .queue_command(AnimationCommand::Play {
            instance: id,
            clip: incompatible_handle,
            looping: None,
            speed: 1.0,
        })
        .unwrap();
    runtime
        .queue_command(AnimationCommand::set_speed(id, f32::NAN))
        .unwrap();
    runtime.step_tick(6).unwrap();
    assert_eq!(runtime.command_rejections(), rejections + 4);
    assert_eq!(
        runtime.instance(id).unwrap().normal_layer(0).unwrap().clip,
        base_handle
    );

    runtime
        .queue_command(AnimationCommand::SetIkGoal {
            instance: id,
            goal: IkConstraint::Aim(AimIk {
                joint: 0,
                forward: Vec3::Y,
                offset: Vec3::ZERO,
                target: Vec3::new(1.0, 2.0, 3.0),
                up: Vec3::X,
                pole: Vec3::new(0.0, 1.0, 0.0),
                twist: 0.0,
                weight: 2.0,
            }),
        })
        .unwrap();
    runtime
        .queue_command(AnimationCommand::SetIkGoal {
            instance: id,
            goal: IkConstraint::Aim(AimIk {
                joint: 1,
                forward: Vec3::Y,
                offset: Vec3::ZERO,
                target: Vec3::new(-1.0, 0.0, 0.0),
                up: Vec3::X,
                pole: Vec3::new(0.0, 0.0, 1.0),
                twist: 0.0,
                weight: 0.5,
            }),
        })
        .unwrap();
    runtime.step_tick(7).unwrap();
    let goals = runtime.instance(id).unwrap().ik_goals();
    assert_eq!(goals.iter().filter(|goal| goal.is_some()).count(), 2);
    assert!((goals[0].unwrap().weight() - 1.0).abs() < 1e-6);
    assert!((goals[1].unwrap().weight() - 0.5).abs() < 1e-6);

    runtime
        .queue_command(AnimationCommand::ClearIkGoal { instance: id, joint: 0 })
        .unwrap();
    runtime.step_tick(8).unwrap();
    let goals = runtime.instance(id).unwrap().ik_goals();
    assert_eq!(goals.iter().filter(|goal| goal.is_some()).count(), 1);
    assert_eq!(goals[0].unwrap().joint(), 1);
    assert!(goals[1].is_none());
}

#[test]
fn events_cover_once_loop_pingpong_backward_and_limit() {
    let rig = test_rig();
    let duration = 0.125;
    let mid = 0.0625;
    let loop_clip = events_clip(
        &rig,
        "events",
        duration,
        Looping::Loop,
        vec![(0.0, "start"), (mid, "mid"), (duration, "end")],
    );

    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(rig.clone());
    let handle = runtime.register_clip(loop_clip);
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(handle))]);
    let id = runtime.instance_id_for_entity(1).unwrap();
    let mut emitted = Vec::new();
    for tick in 0..9 {
        runtime.step_tick(tick).unwrap();
        let instance = runtime.instance(id).unwrap();
        let names: Vec<String> = instance
            .events()
            .iter()
            .map(|event| {
                format!(
                    "{}@{}:{}",
                    runtime.event_name(event).unwrap_or("?"),
                    event.layer,
                    event.event_index
                )
            })
            .collect();
        emitted.push(names);
    }
    assert_eq!(emitted[0].len(), 2, "seam at 0 emits both start and end: {:?}", emitted[0]);
    assert!(emitted[0][0].starts_with("start@"));
    assert!(emitted[0][1].starts_with("end@"));
    assert!(emitted[1].is_empty());
    assert!(emitted[2].is_empty());
    assert!(emitted[3].is_empty());
    assert_eq!(emitted[4].len(), 1);
    assert!(emitted[4][0].starts_with("mid@"));
    assert!(emitted[5].is_empty());
    assert!(emitted[6].is_empty());
    assert!(emitted[7].is_empty());
    assert_eq!(emitted[8].len(), 2);
    assert!(emitted[8][0].starts_with("start@"));
    assert!(emitted[8][1].starts_with("end@"));

    // Once includes the duration boundary and stops.
    let once_clip = events_clip(
        &rig,
        "once",
        duration,
        Looping::Once,
        vec![(0.0, "start"), (duration, "end")],
    );
    let once_handle = runtime.register_clip(once_clip);
    runtime.sync_scene(&[SceneDescriptor::new(
        2,
        Some(rig_handle),
        Some(once_handle),
    )]);
    let once_id = runtime.instance_id_for_entity(2).unwrap();
    let mut once_events = Vec::new();
    for tick in 0..9 {
        runtime.step_tick(tick).unwrap();
        let instance = runtime.instance(once_id).unwrap();
        once_events.push(
            instance
                .events()
                .iter()
                .map(|event| runtime.event_name(event).unwrap().to_string())
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(once_events[0], vec!["start".to_string()]);
    assert!(once_events[6].is_empty());
    assert_eq!(once_events[7], vec!["end".to_string()]);
    assert!(runtime.instance(once_id).unwrap().normal_layer(0).unwrap().playback.finished());
    for tick in 9..12 {
        runtime.step_tick(tick).unwrap();
        assert!(runtime.instance(once_id).unwrap().events().is_empty());
    }

    // Ping-pong crosses mid forward then backward.
    let pp_clip = events_clip(
        &rig,
        "ping",
        duration,
        Looping::PingPong,
        vec![(0.0, "start"), (mid, "mid"), (duration, "end")],
    );
    let pp_handle = runtime.register_clip(pp_clip);
    runtime.sync_scene(&[SceneDescriptor::new(
        3,
        Some(rig_handle),
        Some(pp_handle),
    ).with_speed(4.0)]);
    let pp_id = runtime.instance_id_for_entity(3).unwrap();
    let mut pp_events = Vec::new();
    for tick in 0..5 {
        runtime.step_tick(tick).unwrap();
        let instance = runtime.instance(pp_id).unwrap();
        pp_events.push(
            instance
                .events()
                .iter()
                .map(|event| runtime.event_name(event).unwrap().to_string())
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(pp_events[0], vec!["start".to_string()]);
    assert_eq!(pp_events[1], vec!["mid".to_string()]);
    assert_eq!(pp_events[2], vec!["end".to_string()]);
    assert_eq!(pp_events[3], vec!["mid".to_string()]);
    assert_eq!(pp_events[4], vec!["start".to_string()]);

    // Backward loop emits in descending time order.
    let mut reverse_runtime = Runtime::with_capacity(4);
    let rr_rig = reverse_runtime.register_rig(rig.clone());
    let rr_clip = reverse_runtime.register_clip(events_clip(
        &rig,
        "back",
        duration,
        Looping::Loop,
        vec![(mid, "mid")],
    ));
    reverse_runtime.sync_scene(&[SceneDescriptor::new(
        4,
        Some(rr_rig),
        Some(rr_clip),
    )
    .with_speed(-4.0)]);
    let r_id = reverse_runtime.instance_id_for_entity(4).unwrap();
    let mut saw_mid = false;
    for tick in 0..3 {
        reverse_runtime.step_tick(tick).unwrap();
        let instance = reverse_runtime.instance(r_id).unwrap();
        if instance
            .events()
            .iter()
            .any(|event| reverse_runtime.event_name(event) == Some("mid"))
        {
            saw_mid = true;
        }
    }
    assert!(saw_mid);

    // Event limit and dropped counter with many loops in one tick.
    let mut many_events = Vec::new();
    for index in 0..300 {
        let time = if index < 150 { 0.0 } else { 0.007_812_5 };
        many_events.push((
            time,
            if index < 150 { "a" } else { "b" },
        ));
    }
    let many_clip = events_clip(&rig, "many", 0.015_625, Looping::Loop, many_events);
    let mut limit_runtime = Runtime::with_capacity(4);
    let lr_rig = limit_runtime.register_rig(rig);
    let lr_clip = limit_runtime.register_clip(many_clip);
    limit_runtime.sync_scene(&[SceneDescriptor::new(
        5,
        Some(lr_rig),
        Some(lr_clip),
    )
    .with_speed(16.0)]);
    let lr_id = limit_runtime.instance_id_for_entity(5).unwrap();
    limit_runtime.step_tick(0).unwrap();
    let instance = limit_runtime.instance(lr_id).unwrap();
    assert_eq!(instance.events().len(), 256);
    assert_eq!(instance.events_dropped(), 4800 - 256);
}

#[test]
fn sync_scene_spawn_removal_and_stale_ids() {
    let rig = test_rig();
    let clip = linear_clip(&rig, "a", 0.125, Looping::Loop);
    let mut runtime = Runtime::with_capacity(2);
    let rig_handle = runtime.register_rig(rig);
    let clip_handle = runtime.register_clip(clip);
    let descriptors = [
        SceneDescriptor::new(30, Some(rig_handle), Some(clip_handle)),
        SceneDescriptor::new(10, Some(rig_handle), Some(clip_handle)),
        SceneDescriptor::new(20, Some(rig_handle), None),
    ];
    let report = runtime.sync_scene(&descriptors);
    assert_eq!(report.created, 2);
    assert_eq!(report.rejected, 1);
    assert_eq!(runtime.budget_exhausted(), 1);
    let id_30 = runtime.instance_id_for_entity(30).unwrap();
    assert_eq!(runtime.active_instance_id(0), Some(id_30));
    assert_eq!(runtime.active_instance_id(1), Some(runtime.instance_id_for_entity(10).unwrap()));
    runtime.step_tick(0).unwrap();

    // Removing an entity invalidates its InstanceId.
    let report = runtime.sync_scene(&[descriptors[1]]);
    assert_eq!(report.removed, 1);
    assert_eq!(report.updated, 0);
    assert!(runtime.instance(id_30).is_none());
    runtime
        .queue_command(AnimationCommand::pause(id_30, true))
        .unwrap();
    let rejections = runtime.command_rejections();
    runtime.step_tick(1).unwrap();
    assert_eq!(runtime.command_rejections(), rejections + 1);

    // A new entity reuses the slot with a new generation.
    let report = runtime.sync_scene(&[descriptors[1], descriptors[2]]);
    assert_eq!(report.created, 1);
    let id_20 = runtime.instance_id_for_entity(20).unwrap();
    assert_ne!(id_20, id_30);
    assert!(runtime.instance(id_30).is_none());
    assert!(runtime.instance(id_20).is_some());
    assert_eq!(runtime.instance_id_for_entity(10), Some(runtime.instance_id_for_entity(10).unwrap()));
    assert_eq!(runtime.active_count(), 2);
}

#[test]
fn replay_hash_is_stable_across_shards_order_and_render_alpha() {
    let rig = test_rig();
    let clip_a = linear_clip(&rig, "a", 0.25, Looping::Loop);
    let clip_b = linear_clip(&rig, "b", 0.125, Looping::Once);
    let additive = additive_clip(&rig, "add", 0.125, [0.5, 0.0, 0.0]);

    let run = |shards: usize, reverse: bool, with_render: bool| -> (u64, Vec<f32>) {
        let mut runtime = Runtime::with_capacity(8);
        let rig_handle = runtime.register_rig(rig.clone());
        let handle_a = runtime.register_clip(clip_a.clone());
        let handle_b = runtime.register_clip(clip_b.clone());
        let handle_add = runtime.register_clip(additive.clone());
        runtime.sync_scene(&[
            SceneDescriptor::new(1, Some(rig_handle), Some(handle_a)),
            SceneDescriptor::new(2, Some(rig_handle), Some(handle_b)).with_speed(0.5),
        ]);
        let id1 = runtime.instance_id_for_entity(1).unwrap();
        let id2 = runtime.instance_id_for_entity(2).unwrap();
        let mut render_samples = Vec::new();
        for tick in 0..12u64 {
            match tick {
                2 => {
                    runtime
                        .queue_command(AnimationCommand::cross_fade(id1, handle_b, 5))
                        .unwrap();
                }
                5 => {
                    runtime
                        .queue_command(AnimationCommand::AddAdditive {
                            instance: id1,
                            clip: handle_add,
                            weight: 0.5,
                            mask: None,
                            looping: None,
                            speed: 1.0,
            tag: 0,
                        })
                        .unwrap();
                }
                7 => {
                    runtime
                        .queue_command(AnimationCommand::set_speed(id1, 1.0 / 3.0))
                        .unwrap();
                }
                9 => {
                    runtime
                        .queue_command(AnimationCommand::set_weight(
                            id1,
                            LayerRef::Additive(0),
                            -0.25,
                        ))
                        .unwrap();
                }
                10 => {
                    runtime
                        .queue_command(AnimationCommand::pause(id2, true))
                        .unwrap();
                }
                _ => {}
            }
            runtime
                .step_tick_with_plan(tick, shards, reverse)
                .unwrap();
            let hash_before = runtime.state_hash();
            if with_render {
                runtime.prepare_render(0.25 + (tick as f32) * 0.01);
                if let Some(instance) = runtime.instance(id1) {
                    render_samples.push(
                        instance
                            .render_pose()
                            .joint(0)
                            .unwrap()
                            .translation
                            .x,
                    );
                }
            }
            assert_eq!(hash_before, runtime.state_hash());
        }
        (runtime.state_hash(), render_samples)
    };

    let (hash_ref, render_ref) = run(1, false, true);
    for (shards, reverse) in [(1, true), (2, false), (3, true), (7, false), (7, true)] {
        let (hash, render) = run(shards, reverse, shards == 7);
        assert_eq!(hash, hash_ref, "hash changed for shards={shards} reverse={reverse}");
        if shards == 7 {
            assert_eq!(render, render_ref, "render pose must not depend on shard order");
        }
    }

    // Render interpolation sits between prev and curr and does not alter simulation state.
    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(rig.clone());
    let clip = linear_clip(&rig, "linear", 0.125, Looping::Once);
    let handle = runtime.register_clip(clip);
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(handle))]);
    let id = runtime.instance_id_for_entity(1).unwrap();
    runtime.step_tick(0).unwrap();
    runtime.step_tick(1).unwrap();
    let before = runtime.state_hash();
    runtime.prepare_render(0.5);
    assert_eq!(before, runtime.state_hash());
    let pose = runtime.instance(id).unwrap().render_pose();
    let root = pose.joint(0).unwrap().translation.x;
    // prev = 1024/8192, curr = 2048/8192; midpoint = 1536/8192.
    assert!((root - 1536.0 / 8192.0).abs() < 1e-4, "root {root}");
    runtime.prepare_render(f32::NAN);
    let clamped = runtime.instance(id).unwrap().render_pose().joint(0).unwrap().translation.x;
    assert!((clamped - 1024.0 / 8192.0).abs() < 1e-4);
}

#[test]
fn step_tick_does_not_allocate_after_warmup() {
    let rig = test_rig();
    let base = linear_clip(&rig, "base", 0.125, Looping::Loop);
    let other = linear_clip(&rig, "other", 0.125, Looping::Loop);
    let additive = additive_clip(&rig, "add", 0.125, [0.25, 0.0, 0.0]);
    let mask = JointMask::from_f32(&[0.5, 1.0]).unwrap();

    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(rig);
    let base_handle = runtime.register_clip(base);
    let other_handle = runtime.register_clip(other);
    let additive_handle = runtime.register_clip(additive);
    let mask_handle = runtime.register_mask(mask);
    runtime.sync_scene(&[SceneDescriptor::new(
        1,
        Some(rig_handle),
        Some(base_handle),
    )]);
    let id = runtime.instance_id_for_entity(1).unwrap();
    runtime
        .queue_command(AnimationCommand::cross_fade(id, other_handle, 50))
        .unwrap();
    runtime
        .queue_command(AnimationCommand::AddAdditive {
            instance: id,
            clip: additive_handle,
            weight: 0.5,
            mask: Some(mask_handle),
            looping: None,
            speed: 1.0,
            tag: 0,
        })
        .unwrap();
    for tick in 0..4 {
        runtime.step_tick(tick).unwrap();
        runtime.prepare_render(0.5);
    }

    TRACK_ALLOCS.with(|track| track.set(true));
    ALLOC_COUNT.with(|count| count.set(0));
    for tick in 4..8 {
        runtime.step_tick(tick).unwrap();
    }
    TRACK_ALLOCS.with(|track| track.set(false));
    let allocations = ALLOC_COUNT.with(|count| count.get());
    assert_eq!(allocations, 0, "step_tick allocated {allocations} times after warmup");
}

#[test]
fn reset_restores_runtime_like_play_stop() {
    let rig = test_rig();
    let clip = linear_clip(&rig, "a", 0.125, Looping::Loop);
    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(rig);
    let clip_handle = runtime.register_clip(clip);
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(clip_handle))]);
    runtime.step_tick(0).unwrap();
    assert_eq!(runtime.active_count(), 1);
    runtime.reset();
    assert_eq!(runtime.active_count(), 0);
    assert_eq!(runtime.pending_commands(), 0);
    assert_eq!(runtime.state_hash(), {
        let mut fresh = Runtime::with_capacity(4);
        let _ = fresh.register_rig(Arc::new(Rig::from_joints(
            "test",
            vec![RigJoint {
                name: "root".to_string(),
                parent: None,
                rest: animation::Transform::IDENTITY,
            }],
        ).unwrap()));
        fresh.state_hash()
    });
}
