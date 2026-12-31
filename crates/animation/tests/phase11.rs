use std::sync::Arc;

use animation::{
    AimIk, BakeDocument, ChannelDocument, Clip, ClipDocument, IkConstraint, InterpolationDocument,
    Looping, Mat4, Quat, Rig, RigJoint, RootMotionDelta, RootMotionMode, RotationChannelDocument,
    Runtime, SceneDescriptor, TrackDocument, Transform, TwoBoneIk, Vec3, VectorChannelDocument,
    VectorKeyDocument, apply_ik_constraint, clip_root_motion_delta, compose_root_motion,
    solve_aim_ik, solve_two_bone_ik,
};

fn chain_rig() -> Arc<Rig> {
    Arc::new(
        Rig::from_joints(
            "chain",
            vec![
                RigJoint {
                    name: "root".to_string(),
                    parent: None,
                    rest: Transform::IDENTITY,
                },
                RigJoint {
                    name: "mid".to_string(),
                    parent: Some("root".to_string()),
                    rest: Transform {
                        translation: Vec3::new(0.0, 1.0, 0.0),
                        rotation: Quat::IDENTITY,
                        scale: Vec3::ONE,
                    },
                },
                RigJoint {
                    name: "end".to_string(),
                    parent: Some("mid".to_string()),
                    rest: Transform {
                        translation: Vec3::new(0.0, 1.0, 0.0),
                        rotation: Quat::IDENTITY,
                        scale: Vec3::ONE,
                    },
                },
            ],
        )
        .unwrap(),
    )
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

fn rotation_channel(keys: Vec<(f32, [f32; 4])>) -> RotationChannelDocument {
    ChannelDocument {
        interpolation: InterpolationDocument::Linear,
        keys: keys
            .into_iter()
            .map(|(time, value)| RotationKeyDocument { time, value })
            .collect(),
    }
}

use animation::RotationKeyDocument;

fn clip_document(
    name: &str,
    duration: f32,
    looping: Looping,
    root_motion: RootMotionMode,
    tracks: Vec<TrackDocument>,
) -> ClipDocument {
    ClipDocument {
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111".to_string(),
        name: name.to_string(),
        rig: "chain.rig.ron".to_string(),
        duration,
        looping,
        root_motion,
        additive: false,
        additive_reference: None,
        bake: BakeDocument::default(),
        events: Vec::new(),
        tracks,
    }
}

fn root_motion_clip(looping: Looping, duration: f32) -> Arc<Clip> {
    let rig = chain_rig();
    let root_track = TrackDocument {
        joint: "root".to_string(),
        translation: vector_channel(vec![
            (0.0, [0.0, 0.0, 0.0]),
            (duration, [0.0, 0.0, 1.0]),
        ]),
        rotation: rotation_channel(vec![
            (0.0, [0.0, 0.0, 0.0, 1.0]),
            (
                duration,
                [0.0, 0.707_106_77, 0.0, 0.707_106_77],
            ),
        ]),
        scale: VectorChannelDocument::default(),
    };
    let child_track = TrackDocument {
        joint: "mid".to_string(),
        translation: vector_channel(vec![(0.0, [0.0, 1.0, 0.0]), (duration, [0.0, 2.0, 0.0])]),
        rotation: RotationChannelDocument::default(),
        scale: VectorChannelDocument::default(),
    };
    let clip = clip_document(
        "run",
        duration,
        looping,
        RootMotionMode::Extract,
        vec![root_track, child_track],
    )
    .cook(&rig)
    .unwrap()
    .clip;
    Arc::new(clip)
}

fn model_point(model: &Mat4) -> Vec3 {
    model.transform_point(Vec3::ZERO)
}

fn approx_vec(a: Vec3, b: Vec3, eps: f32) -> bool {
    (a.x - b.x).abs() <= eps && (a.y - b.y).abs() <= eps && (a.z - b.z).abs() <= eps
}

#[test]
fn root_motion_cook_builds_track_and_neutralizes_root_pose() {
    let clip = root_motion_clip(Looping::Once, 0.125);
    let track = clip.root_motion_track().expect("root track");
    assert_eq!(track.keys().len(), 2);
    assert!(approx_vec(track.keys()[0].translation, Vec3::ZERO, 1e-6));
    assert!(approx_vec(track.keys()[1].translation, Vec3::new(0.0, 0.0, 1.0), 1e-6));

    for time in [0, 1024, 4096, 8192] {
        let pose = animation::sample_reference(&clip, time).unwrap();
        let root = pose.joint(0).unwrap();
        assert!(approx_vec(
            root.translation,
            Vec3::ZERO,
            1e-6
        ), "root pose must stay rest at {time}");
        let rotation_error = 1.0 - root.rotation.w.abs();
        assert!(rotation_error < 1e-4, "root rotation must stay rest at {time}: {root:?}");
        let mid = pose.joint(1).unwrap();
        let expected = 1.0 + (time as f32 / 8192.0);
        assert!((mid.translation.y - expected).abs() < 1e-3, "mid at {time}: {mid:?}");
    }

    let delta = clip_root_motion_delta(&clip, Looping::Once, 0, 8192);
    assert!(approx_vec(delta.translation, Vec3::new(0.0, 0.0, 1.0), 1e-4));
    let angle = 2.0 * delta.rotation.w.abs().clamp(-1.0, 1.0).acos();
    assert!((angle - std::f32::consts::FRAC_PI_2).abs() < 1e-3, "angle {angle}");

    let bytes = clip.encode().unwrap();
    let decoded = Clip::decode(&bytes).unwrap();
    let decoded_track = decoded.root_motion_track().expect("decoded root track");
    assert_eq!(decoded_track.keys().len(), 2);
    for (left, right) in track.keys().iter().zip(decoded_track.keys()) {
        assert_eq!(left.time_units, right.time_units);
        assert_eq!(left.translation.x.to_bits(), right.translation.x.to_bits());
        assert_eq!(left.translation.y.to_bits(), right.translation.y.to_bits());
        assert_eq!(left.translation.z.to_bits(), right.translation.z.to_bits());
        assert_eq!(left.rotation.x.to_bits(), right.rotation.x.to_bits());
        assert_eq!(left.rotation.y.to_bits(), right.rotation.y.to_bits());
        assert_eq!(left.rotation.z.to_bits(), right.rotation.z.to_bits());
        assert_eq!(left.rotation.w.to_bits(), right.rotation.w.to_bits());
    }
}

#[test]
fn runtime_root_motion_accumulates_loops_and_stops_on_once() {
    let clip = root_motion_clip(Looping::Loop, 0.125);
    let rig = chain_rig();
    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(rig);
    let clip_handle = runtime.register_clip(clip.clone());
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(clip_handle))
        .with_root_motion(RootMotionMode::Extract)]);
    let id = runtime.instance_id_for_entity(1).unwrap();
    let mut total = RootMotionDelta::IDENTITY;
    for tick in 0..16u64 {
        runtime.step_tick(tick).unwrap();
        let delta = runtime.instance(id).unwrap().root_motion_delta();
        total = compose_root_motion(total, delta);
    }
    let single = clip_root_motion_delta(&clip, Looping::Loop, 0, 8192);
    let expected = compose_root_motion(single, single);
    assert!(
        approx_vec(total.translation, expected.translation, 2e-3),
        "two loops must accumulate: {:?} vs {:?}",
        total.translation,
        expected.translation
    );
    assert!(approx_vec(
        total.translation,
        Vec3::new(1.0, 0.0, 1.0),
        2e-3
    ));
    let angle = 2.0 * total.rotation.w.abs().clamp(-1.0, 1.0).acos();
    assert!((angle - std::f32::consts::PI).abs() < 2e-3, "two 90deg turns: {angle}");

    let once_clip = root_motion_clip(Looping::Once, 0.125);
    let mut once_runtime = Runtime::with_capacity(4);
    let rig_handle = once_runtime.register_rig(chain_rig());
    let clip_handle = once_runtime.register_clip(once_clip);
    once_runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(clip_handle))
        .with_looping(Some(Looping::Once))
        .with_root_motion(RootMotionMode::Extract)]);
    let id = once_runtime.instance_id_for_entity(1).unwrap();
    for tick in 0..8u64 {
        once_runtime.step_tick(tick).unwrap();
    }
    assert!(once_runtime.instance(id).unwrap().is_finished());
    once_runtime.step_tick(8).unwrap();
    assert_eq!(
        once_runtime.instance(id).unwrap().root_motion_delta(),
        RootMotionDelta::IDENTITY
    );
    // Root joint stays at rest while the delta is extracted.
    let root = once_runtime.instance(id).unwrap().local_pose().joint(0).unwrap();
    assert!(approx_vec(root.translation, Vec3::ZERO, 1e-6));
    assert!((1.0 - root.rotation.w.abs()) < 1e-4);
}

#[test]
fn root_motion_pingpong_reverses_and_blending_cancels() {
    let clip = root_motion_clip(Looping::PingPong, 0.125);
    let mut total = RootMotionDelta::IDENTITY;
    let mut forward = 0;
    let mut backward = 0;
    for tick in 0..16u64 {
        let old = tick as i64 * 1024;
        let new = old + 1024;
        let delta = clip_root_motion_delta(&clip, Looping::PingPong, old, new);
        if delta.translation.z > 0.01 {
            forward += 1;
        }
        if delta.translation.z < -0.01 {
            backward += 1;
        }
        total = compose_root_motion(total, delta);
    }
    assert!(forward > 0 && backward > 0, "ping-pong must reverse: {forward}/{backward}");
    assert!(approx_vec(total.translation, Vec3::ZERO, 2e-3), "{:?}", total.translation);
    let angle = 2.0 * total.rotation.w.abs().clamp(-1.0, 1.0).acos();
    assert!(angle < 0.01, "ping-pong rotation must return: {angle}");

    // Descriptor extraction disabled: no delta is exposed.
    let rig = chain_rig();
    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(rig);
    let clip_handle = runtime.register_clip(clip);
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(clip_handle))]);
    let id = runtime.instance_id_for_entity(1).unwrap();
    runtime.step_tick(0).unwrap();
    assert_eq!(
        runtime.instance(id).unwrap().root_motion_delta(),
        RootMotionDelta::IDENTITY
    );
}

#[test]
fn two_bone_ik_reaches_targets_and_handles_degenerate_inputs() {
    let rig = chain_rig();
    let mut pose = animation::Pose::from_rest(&rig);
    let mut models = rig.rest_model_matrices();
    let constraint = TwoBoneIk::new(
        0,
        1,
        2,
        Vec3::new(0.6, 1.5, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::Z,
    );
    let output = solve_two_bone_ik(&models, &constraint);
    assert!(output.reached, "target within (diff, l1+l2) must be reached");
    assert!(output.start_correction.is_finite() && output.mid_correction.is_finite());
    assert!(apply_ik_constraint(
        &rig,
        &mut pose,
        &mut models,
        &IkConstraint::TwoBone(constraint)
    )
    .unwrap()
    .reached);
    let end = model_point(&models[2]);
    assert!(approx_vec(end, constraint.target, 2e-3), "end {end:?}");
    // Check straight reachable target.
    let straight = TwoBoneIk::new(
        0,
        1,
        2,
        Vec3::new(0.0, 1.5, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::Z,
    );
    let mut pose = animation::Pose::from_rest(&rig);
    let mut models = rig.rest_model_matrices();
    assert!(solve_two_bone_ik(&models, &straight).reached);
    apply_ik_constraint(&rig, &mut pose, &mut models, &IkConstraint::TwoBone(straight)).unwrap();
    assert!(approx_vec(model_point(&models[2]), straight.target, 2e-3));

    // Out of reach still gives a finite pose and reports reached = false.
    let far = TwoBoneIk::new(
        0,
        1,
        2,
        Vec3::new(0.0, 5.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::Z,
    );
    let far_out = solve_two_bone_ik(&models, &far);
    assert!(!far_out.reached);
    assert!(far_out.start_correction.is_finite() && far_out.mid_correction.is_finite());
    let mut far_pose = animation::Pose::from_rest(&rig);
    let mut far_models = rig.rest_model_matrices();
    apply_ik_constraint(&rig, &mut far_pose, &mut far_models, &IkConstraint::TwoBone(far)).unwrap();
    assert!(approx_vec(model_point(&far_models[2]), Vec3::new(0.0, 2.0, 0.0), 2e-3));

    // Zero target, parallel pole, and weight 0 are all finite with identity corrections.
    for zero_target in [Vec3::ZERO] {
        let c = TwoBoneIk::new(0, 1, 2, zero_target, Vec3::Z, Vec3::Z);
        let out = solve_two_bone_ik(&models, &c);
        assert!(!out.reached);
        assert_eq!(out.start_correction, Quat::IDENTITY);
        assert_eq!(out.mid_correction, Quat::IDENTITY);
    }
    let parallel = TwoBoneIk::new(
        0,
        1,
        2,
        Vec3::new(0.0, 1.5, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::Z,
    );
    let out = solve_two_bone_ik(&models, &parallel);
    assert!(!out.reached);
    assert_eq!(out.start_correction, Quat::IDENTITY);
    assert_eq!(out.mid_correction, Quat::IDENTITY);

    let end_before_weight = model_point(&models[2]);
    let mut weighted = constraint;
    weighted.weight = 0.0;
    let out = solve_two_bone_ik(&models, &weighted);
    assert_eq!(out.start_correction, Quat::IDENTITY);
    assert_eq!(out.mid_correction, Quat::IDENTITY);
    weighted.weight = 0.5;
    let half = solve_two_bone_ik(&models, &weighted);
    assert!(approx_vec(model_point(&models[2]), end_before_weight, 1e-4));
    assert!(half.start_correction.is_finite() && half.mid_correction.is_finite());
    assert!(!half.reached);

    for twist in [0.0f32, 90.0f32.to_radians(), 180.0f32.to_radians(), 360.0f32.to_radians()] {
        let twisted = TwoBoneIk {
            twist,
            ..constraint
        };
        let mut pose = animation::Pose::from_rest(&rig);
        let mut models = rig.rest_model_matrices();
        let out = solve_two_bone_ik(&models, &twisted);
        assert!(out.start_correction.is_finite() && out.mid_correction.is_finite());
        apply_ik_constraint(&rig, &mut pose, &mut models, &IkConstraint::TwoBone(twisted)).unwrap();
        assert!(approx_vec(model_point(&models[2]), constraint.target, 2e-3));
    }

    for soften in [0.0f32, 0.5, 1.0] {
        let softened = TwoBoneIk {
            soften,
            ..constraint
        };
        let out = solve_two_bone_ik(&models, &softened);
        assert!(out.start_correction.is_finite() && out.mid_correction.is_finite());
    }

    // Zero scale/zero-length chain is rejected without NaN.
    let mut degenerate = rig.rest_model_matrices();
    degenerate[1].cols[0][0] = 0.0;
    degenerate[1].cols[1][1] = 0.0;
    degenerate[1].cols[2][2] = 0.0;
    let out = solve_two_bone_ik(&degenerate, &constraint);
    assert!(!out.reached);
    assert_eq!(out.start_correction, Quat::IDENTITY);
}

#[test]
fn aim_ik_aligns_offset_point_and_handles_edge_cases() {
    let rig = chain_rig();
    let models = rig.rest_model_matrices();
    let aim = AimIk {
        joint: 0,
        forward: Vec3::Y,
        offset: Vec3::new(0.0, 1.0, 0.0),
        target: Vec3::new(0.0, 2.5, 0.0),
        up: Vec3::X,
        pole: Vec3::Z,
        twist: 0.0,
        weight: 1.0,
    };
    let out = solve_aim_ik(&models, &aim);
    assert!(out.reached);
    assert!(out.correction.is_finite());
    let mut pose = animation::Pose::from_rest(&rig);
    let mut posed_models = rig.rest_model_matrices();
    apply_ik_constraint(&rig, &mut pose, &mut posed_models, &IkConstraint::Aim(aim)).unwrap();
    assert!(
        approx_vec(
            posed_models[0].transform_vector(aim_offsetted(aim.forward, aim.offset, aim.target)),
            aim.target,
            2e-3
        ),
        "aim target {:?}",
        aim.target
    );

    for target in [
        Vec3::new(1.0, 1.5, 0.0),
        Vec3::new(-1.0, 1.0, 0.5),
        Vec3::new(0.0, 0.5, -1.0),
    ] {
        let case = AimIk {
            target,
            ..aim
        };
        let out = solve_aim_ik(&models, &case);
        assert!(out.correction.is_finite());
        assert!(out.reached);
        let mut pose = animation::Pose::from_rest(&rig);
        let mut posed_models = rig.rest_model_matrices();
        apply_ik_constraint(&rig, &mut pose, &mut posed_models, &IkConstraint::Aim(case)).unwrap();
        assert!(
            approx_vec(
                posed_models[0].transform_vector(aim_offsetted(case.forward, case.offset, target)),
                target,
                2e-3
            ),
            "target {target:?}"
        );
    }

    // Target equals the joint, ac2 > r2, and degenerate pole/up are finite.
    let zero = AimIk { target: Vec3::ZERO, ..aim };
    let out = solve_aim_ik(&models, &zero);
    assert!(!out.reached);
    assert_eq!(out.correction, Quat::IDENTITY);
    let impossible = AimIk {
        offset: Vec3::new(1.0, 0.0, 0.0),
        target: Vec3::new(0.0, 0.2, 0.0),
        ..aim
    };
    let out = solve_aim_ik(&models, &impossible);
    assert!(!out.reached);
    assert_eq!(out.correction, Quat::IDENTITY);
    let degenerate = AimIk {
        up: Vec3::ZERO,
        pole: Vec3::ZERO,
        ..aim
    };
    let out = solve_aim_ik(&models, &degenerate);
    assert!(out.correction.is_finite());

    for twist in [0.0f32, 90.0f32.to_radians(), -90.0f32.to_radians(), 360.0f32.to_radians()] {
        let twisted = AimIk {
            twist,
            ..aim
        };
        let out = solve_aim_ik(&models, &twisted);
        assert!(out.correction.is_finite());
        let mut pose = animation::Pose::from_rest(&rig);
        let mut posed_models = rig.rest_model_matrices();
        apply_ik_constraint(&rig, &mut pose, &mut posed_models, &IkConstraint::Aim(twisted)).unwrap();
        let offsetted = aim_offsetted(twisted.forward, twisted.offset, twisted.target);
        assert!(approx_vec(
            posed_models[0].transform_vector(offsetted),
            twisted.target,
            2e-3
        ));
    }

    let mut weighted = aim;
    weighted.weight = 0.5;
    let out = solve_aim_ik(&models, &weighted);
    assert!(out.correction.is_finite());
    assert!(out.reached);
}

fn aim_offsetted(forward: Vec3, offset: Vec3, target: Vec3) -> Vec3 {
    let r2 = target.length_sq();
    let ao = forward.dot(offset);
    let ac2 = (offset.length_sq() - ao * ao).max(0.0);
    let ai = (r2 - ac2).max(0.0).sqrt();
    offset.add(forward.scale(ai - ao))
}

#[test]
fn runtime_applies_ik_constraints_in_declaration_order() {
    let rig = chain_rig();
    let doc = clip_document(
        "rest",
        0.125,
        Looping::Loop,
        RootMotionMode::None,
        Vec::new(),
    );
    let clip = Arc::new(doc.cook(&rig).unwrap().clip);
    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(rig);
    let clip_handle = runtime.register_clip(clip);
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(clip_handle))]);
    let id = runtime.instance_id_for_entity(1).unwrap();
    let aim = AimIk {
        joint: 0,
        forward: Vec3::Y,
        offset: Vec3::ZERO,
        target: Vec3::new(0.5, 1.0, 0.0),
        up: Vec3::X,
        pole: Vec3::Z,
        twist: 0.0,
        weight: 1.0,
    };
    runtime
        .queue_command(animation::AnimationCommand::SetIkGoal {
            instance: id,
            goal: IkConstraint::Aim(aim),
        })
        .unwrap();
    let two_bone = TwoBoneIk::new(
        0,
        1,
        2,
        Vec3::new(0.4, 1.4, 0.0),
        Vec3::Z,
        Vec3::Z,
    );
    runtime
        .queue_command(animation::AnimationCommand::SetIkGoal {
            instance: id,
            goal: IkConstraint::TwoBone(two_bone),
        })
        .unwrap();
    runtime.step_tick(0).unwrap();
    let instance = runtime.instance(id).unwrap();
    assert_eq!(
        instance
            .ik_constraints()
            .iter()
            .filter(|constraint| constraint.is_some())
            .count(),
        2
    );
    let end = model_point(&instance.model_matrix(2).unwrap());
    assert!(approx_vec(end, two_bone.target, 2e-3), "end {end:?}");
}
