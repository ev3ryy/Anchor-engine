use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use animation::{
    BakeDocument, BlendContext, BlendError, ChannelDocument, Clip, ClipDocument, Error,
    InterpolationDocument, JointMask, Looping, MotionBlending, MotionBlendingLayer, Pose, Quat,
    RangePlan, Rig, RigJoint, RootMotionMode, RotationKeyDocument, TrackDocument, Transform,
    Vec3, VectorKeyDocument, WeightedLayer, blend_motion, cook_clip_document,
    cook_clip_document_with_reference, quat_canonical, quat_from_axis_angle, sample_reference,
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
static GLOBAL_ALLOCATOR: TrackingAllocator = TrackingAllocator;

fn joint(name: &str, parent: Option<&str>, translation: Vec3, rotation: Quat, scale: Vec3) -> RigJoint {
    RigJoint {
        name: name.to_string(),
        parent: parent.map(str::to_string),
        rest: Transform {
            translation,
            rotation,
            scale,
        },
    }
}

fn test_rig() -> Rig {
    let mut joints = Vec::new();
    for index in 0..7usize {
        let name = format!("joint_{index}");
        let parent = if index == 0 {
            None
        } else {
            Some("joint_0".to_string())
        };
        joints.push(joint(
            &name,
            parent.as_deref(),
            Vec3::new(0.25 * index as f32, index as f32, -0.1 * index as f32),
            quat_canonical(quat_from_axis_angle(
                Vec3::new(0.2, 1.0, -0.3),
                0.17 * index as f32,
            )),
            Vec3::new(1.0 + 0.05 * index as f32, 1.0, 1.0 - 0.02 * index as f32),
        ));
    }
    Rig::from_joints("hero", joints).unwrap()
}

fn transform(translation: Vec3, rotation: Quat, scale: Vec3) -> Transform {
    Transform {
        translation,
        rotation,
        scale,
    }
}

fn pose_from<F: Fn(usize) -> Transform>(joint_count: usize, make: F) -> Pose {
    let mut pose = Pose::new(joint_count);
    for index in 0..joint_count {
        assert!(pose.set_joint(index, make(index)));
    }
    pose
}

fn pose_bits(pose: &Pose) -> Vec<u32> {
    let mut bits = Vec::new();
    for block in pose.blocks() {
        for lane in 0..4 {
            let value = block.lane(lane);
            for scalar in [
                value.translation.x,
                value.translation.y,
                value.translation.z,
                value.rotation.x,
                value.rotation.y,
                value.rotation.z,
                value.rotation.w,
                value.scale.x,
                value.scale.y,
                value.scale.z,
            ] {
                bits.push(scalar.to_bits());
            }
        }
    }
    for word in pose.valid_bits() {
        bits.push(*word as u32);
        bits.push((*word >> 32) as u32);
    }
    bits
}

fn assert_close(actual: f32, expected: f32, tolerance: f32, context: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{context}: actual {actual}, expected {expected}"
    );
}

fn assert_vec_close(actual: Vec3, expected: Vec3, tolerance: f32, context: &str) {
    assert_close(actual.x, expected.x, tolerance, &format!("{context}.x"));
    assert_close(actual.y, expected.y, tolerance, &format!("{context}.y"));
    assert_close(actual.z, expected.z, tolerance, &format!("{context}.z"));
}

fn assert_quat_close(actual: Quat, expected: Quat, tolerance: f32, context: &str) {
    let dot = f64::from(actual.x) * f64::from(expected.x)
        + f64::from(actual.y) * f64::from(expected.y)
        + f64::from(actual.z) * f64::from(expected.z)
        + f64::from(actual.w) * f64::from(expected.w);
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let max_diff = [
        (f64::from(actual.x) - sign * f64::from(expected.x)).abs(),
        (f64::from(actual.y) - sign * f64::from(expected.y)).abs(),
        (f64::from(actual.z) - sign * f64::from(expected.z)).abs(),
        (f64::from(actual.w) - sign * f64::from(expected.w)).abs(),
    ]
    .into_iter()
    .fold(0.0f64, f64::max);
    assert!(
        max_diff <= f64::from(tolerance),
        "{context}: actual {actual:?}, expected {expected:?}, max component diff {max_diff}"
    );
}

fn assert_transform_close(actual: Transform, expected: Transform, tolerance: f32, context: &str) {
    assert_vec_close(
        actual.translation,
        expected.translation,
        tolerance,
        &format!("{context}.translation"),
    );
    assert_quat_close(
        actual.rotation,
        expected.rotation,
        tolerance,
        &format!("{context}.rotation"),
    );
    assert_vec_close(
        actual.scale,
        expected.scale,
        tolerance,
        &format!("{context}.scale"),
    );
}

fn assert_pose_close(actual: &Pose, expected: &Pose, tolerance: f32, context: &str) {
    assert_eq!(actual.joint_count(), expected.joint_count());
    for joint in 0..actual.joint_count() {
        assert_transform_close(
            actual.joint(joint).unwrap(),
            expected.joint(joint).unwrap(),
            tolerance,
            &format!("{context}.joint{joint}"),
        );
    }
}

#[test]
fn single_layer_matches_source_and_empty_layer_is_rest() {
    let rig = test_rig();
    let source = pose_from(rig.joint_count(), |joint| {
        transform(
            Vec3::new(joint as f32, -0.5 * joint as f32, 2.0),
            quat_from_axis_angle(Vec3::new(0.0, 1.0, 0.0), 0.3 * joint as f32),
            Vec3::new(1.0 + joint as f32 * 0.1, 0.75, 1.5),
        )
    });
    let mut context = BlendContext::from_rig(&rig);
    let mut out = Pose::new(rig.joint_count());
    context.run(&[WeightedLayer::new(&source, 1.0)], &mut out).unwrap();
    assert_pose_close(&out, &source, 2.0e-5, "single layer");
    for joint in 0..rig.joint_count() {
        assert!(out.is_valid(joint));
    }

    context.run(&[], &mut out).unwrap();
    let rest = Pose::from_rest(&rig);
    assert_eq!(pose_bits(&out), pose_bits(&rest));

    context
        .run(&[WeightedLayer::new(&source, 0.0)], &mut out)
        .unwrap();
    assert_eq!(pose_bits(&out), pose_bits(&rest));

    // Tail lanes of the last SoA4 block stay identity.
    let last_block = out.blocks().last().unwrap();
    assert_eq!(last_block.lane(3), Transform::IDENTITY);
}

#[test]
fn two_layers_mix_at_half_weight() {
    let rig = test_rig();
    let count = rig.joint_count();
    let a = pose_from(count, |joint| {
        transform(
            Vec3::new(joint as f32, 0.0, 1.0),
            Quat::IDENTITY,
            Vec3::new(1.0, 1.0, 1.0),
        )
    });
    let b = pose_from(count, |joint| {
        transform(
            Vec3::new(joint as f32 + 4.0, 2.0, 3.0),
            quat_from_axis_angle(Vec3::Y, core::f32::consts::FRAC_PI_2),
            Vec3::new(3.0, 1.0, 5.0),
        )
    });
    let mut context = BlendContext::from_rig(&rig);
    let mut out = Pose::new(count);
    context
        .run(
            &[WeightedLayer::new(&a, 0.5), WeightedLayer::new(&b, 0.5)],
            &mut out,
        )
        .unwrap();
    for joint in 0..count {
        let expected = transform(
            Vec3::new(joint as f32 + 2.0, 1.0, 2.0),
            quat_from_axis_angle(Vec3::Y, core::f32::consts::FRAC_PI_4),
            Vec3::new(2.0, 1.0, 3.0),
        );
        assert_transform_close(
            out.joint(joint).unwrap(),
            expected,
            1.0e-4,
            &format!("half joint {joint}"),
        );
    }

    // Unnormalized weights produce the same blend.
    context
        .run(
            &[WeightedLayer::new(&a, 2.0), WeightedLayer::new(&b, 2.0)],
            &mut out,
        )
        .unwrap();
    for joint in 0..count {
        let transform = out.joint(joint).unwrap();
        assert_vec_close(
            transform.translation,
            Vec3::new(joint as f32 + 2.0, 1.0, 2.0),
            1.0e-4,
            "unnormalized translation",
        );
    }
}

#[test]
fn masks_apply_per_joint_and_preserve_partial_weights() {
    let rig = test_rig();
    let count = rig.joint_count();
    let a = pose_from(count, |joint| {
        transform(
            Vec3::new(joint as f32, 0.0, 0.0),
            Quat::IDENTITY,
            Vec3::new(1.0, 1.0, 1.0),
        )
    });
    let b = pose_from(count, |joint| {
        transform(
            Vec3::new(0.0, joint as f32 + 10.0, 0.0),
            Quat::IDENTITY,
            Vec3::new(2.0, 1.0, 1.0),
        )
    });
    let mask_a = JointMask::from_f32(&[1.0, 1.0, 1.0, -1.0, 0.0, 0.0, 0.0]).unwrap();
    let mask_b = JointMask::from_f32(&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]).unwrap();
    let mut context = BlendContext::from_rig(&rig);
    let mut out = Pose::new(count);
    context
        .run(
            &[
                WeightedLayer::with_mask(&a, 1.0, &mask_a),
                WeightedLayer::with_mask(&b, 1.0, &mask_b),
            ],
            &mut out,
        )
        .unwrap();
    for joint in 0..count {
        let expected = if joint < 3 {
            a.joint(joint).unwrap()
        } else {
            b.joint(joint).unwrap()
        };
        assert_transform_close(
            out.joint(joint).unwrap(),
            expected,
            1.0e-5,
            &format!("mask joint {joint}"),
        );
    }

    // Partial mask weight is part of the same accumulator: 0.5 vs 1.0 => 1/3 vs 2/3.
    let partial = JointMask::from_f32(&[0.5; 7]).unwrap();
    context
        .run(
            &[
                WeightedLayer::with_mask(&a, 1.0, &partial),
                WeightedLayer::new(&b, 1.0),
            ],
            &mut out,
        )
        .unwrap();
    for joint in 0..count {
        let expected = transform(
            Vec3::new(
                (0.5 * joint as f32 + 0.0) / 1.5,
                (0.0 + (joint as f32 + 10.0)) / 1.5,
                0.0,
            ),
            Quat::IDENTITY,
            Vec3::new((0.5 * 1.0 + 2.0) / 1.5, 1.0, 1.0),
        );
        assert_transform_close(
            out.joint(joint).unwrap(),
            expected,
            1.0e-5,
            &format!("partial mask joint {joint}"),
        );
    }

    // Compressed masks are normalized to 0..1.
    let mask_u8 = JointMask::from_u8(&[255, 0, 255, 0, 255, 0, 255]);
    let mask_u16 = JointMask::from_u16(&[0, 65535, 0, 65535, 0, 65535, 0]);
    context
        .run(
            &[
                WeightedLayer::with_mask(&a, 1.0, &mask_u8),
                WeightedLayer::with_mask(&b, 1.0, &mask_u16),
            ],
            &mut out,
        )
        .unwrap();
    for joint in 0..count {
        let expected = if joint % 2 == 0 {
            a.joint(joint).unwrap()
        } else {
            b.joint(joint).unwrap()
        };
        assert_transform_close(
            out.joint(joint).unwrap(),
            expected,
            1.0e-5,
            &format!("compressed mask joint {joint}"),
        );
    }

    assert!(matches!(
        JointMask::from_f32(&[f32::NAN]),
        Err(Error::Blend(BlendError::NonFinite(_)))
    ));
}

#[test]
fn rest_fallback_blends_low_weight_and_restores_rest_at_zero() {
    let rig = test_rig();
    let count = rig.joint_count();
    let rest = Pose::from_rest(&rig);
    let source = pose_from(count, |joint| {
        transform(
            Vec3::new(joint as f32 + 4.0, 2.0, -1.0),
            quat_from_axis_angle(Vec3::Y, 0.8 + 0.1 * joint as f32),
            Vec3::new(2.0, 0.5, 1.5),
        )
    });
    let mut context = BlendContext::from_rig(&rig);
    let mut out = Pose::new(count);

    context.run(&[], &mut out).unwrap();
    assert_eq!(pose_bits(&out), pose_bits(&rest));

    context
        .run(&[WeightedLayer::new(&source, 0.05)], &mut out)
        .unwrap();
    let threshold = context.threshold();
    for joint in 0..count {
        let rest_transform = rest.joint(joint).unwrap();
        let source_transform = source.joint(joint).unwrap();
        let rest_weight = threshold - 0.05;
        let expected_translation = source_transform
            .translation
            .scale(0.05)
            .add(rest_transform.translation.scale(rest_weight))
            .scale(1.0 / threshold);
        let expected_scale = source_transform
            .scale
            .scale(0.05)
            .add(rest_transform.scale.scale(rest_weight))
            .scale(1.0 / threshold);
        let aligned_rest = if source_transform.rotation.dot(rest_transform.rotation) < 0.0 {
            rest_transform.rotation.neg()
        } else {
            rest_transform.rotation
        };
        let expected_rotation = scaled_quat_sum(
            source_transform.rotation,
            0.05,
            aligned_rest,
            rest_weight,
        );
        assert_vec_close(
            out.joint(joint).unwrap().translation,
            expected_translation,
            1.0e-5,
            "fallback translation",
        );
        assert_vec_close(
            out.joint(joint).unwrap().scale,
            expected_scale,
            1.0e-5,
            "fallback scale",
        );
        assert_quat_close(
            out.joint(joint).unwrap().rotation,
            expected_rotation,
            1.0e-4,
            "fallback rotation",
        );
    }
    assert!(context.counters().rest_fallbacks >= count as u32);

    context
        .run(&[WeightedLayer::new(&source, 0.2)], &mut out)
        .unwrap();
    assert_pose_close(&out, &source, 2.0e-5, "above threshold");
}

fn scaled_quat_sum(a: Quat, wa: f32, b: Quat, wb: f32) -> Quat {
    let raw = Quat::new(
        a.x * wa + b.x * wb,
        a.y * wa + b.y * wb,
        a.z * wa + b.z * wb,
        a.w * wa + b.w * wb,
    );
    raw.normalize_or(Quat::IDENTITY)
}

#[test]
fn additive_weights_zero_half_one_and_subtractive_inverse() {
    let rig = test_rig();
    let count = rig.joint_count();
    let base = pose_from(count, |joint| {
        transform(
            Vec3::new(10.0 + joint as f32, 0.0, 5.0),
            quat_from_axis_angle(Vec3::Y, 0.5 + 0.05 * joint as f32),
            Vec3::new(1.5, 2.0, 1.0),
        )
    });
    let delta = pose_from(count, |joint| {
        let q = quat_from_axis_angle(Vec3::new(0.0, 1.0, 0.0), 1.0 + 0.1 * joint as f32);
        transform(
            Vec3::new(1.0 + joint as f32, 2.0, -1.0),
            if joint % 2 == 0 { q } else { q.neg() },
            Vec3::new(2.0, 0.5, 1.5),
        )
    });
    let mut context = BlendContext::from_rig(&rig);
    let mut base_out = Pose::new(count);
    context
        .run(&[WeightedLayer::new(&base, 1.0)], &mut base_out)
        .unwrap();

    let mut out = Pose::new(count);
    for weight in [0.0f32, 0.5, 1.0] {
        context
            .run(
                &[
                    WeightedLayer::new(&base, 1.0),
                    WeightedLayer::additive(&delta, weight),
                ],
                &mut out,
            )
            .unwrap();
        if weight == 0.0 {
            assert_eq!(pose_bits(&out), pose_bits(&base_out));
            continue;
        }
        for joint in 0..count {
            let base_transform = base_out.joint(joint).unwrap();
            let delta_transform = delta.joint(joint).unwrap();
            let expected_translation = base_transform
                .translation
                .add(delta_transform.translation.scale(weight));
            let q_delta = delta_transform.rotation.positive_w();
            let q_rot = Quat::new(
                q_delta.x * weight,
                q_delta.y * weight,
                q_delta.z * weight,
                (q_delta.w - 1.0) * weight + 1.0,
            )
            .normalize_or(Quat::IDENTITY);
            let expected_rotation = base_transform.rotation.mul(q_rot).normalize_or(Quat::IDENTITY);
            let factor = Vec3::new(
                (delta_transform.scale.x - 1.0) * weight + 1.0,
                (delta_transform.scale.y - 1.0) * weight + 1.0,
                (delta_transform.scale.z - 1.0) * weight + 1.0,
            );
            let expected_scale = Vec3::new(
                base_transform.scale.x * factor.x,
                base_transform.scale.y * factor.y,
                base_transform.scale.z * factor.z,
            );
            let actual = out.joint(joint).unwrap();
            assert_vec_close(
                actual.translation,
                expected_translation,
                1.0e-4,
                &format!("additive {weight} trans"),
            );
            assert_quat_close(
                actual.rotation,
                expected_rotation,
                1.0e-4,
                &format!("additive {weight} rot"),
            );
            assert_vec_close(
                actual.scale,
                expected_scale,
                1.0e-4,
                &format!("additive {weight} scale"),
            );
        }
    }

    context
        .run(
            &[
                WeightedLayer::new(&base, 1.0),
                WeightedLayer::additive(&delta, 0.75),
                WeightedLayer::additive(&delta, -0.75),
            ],
            &mut out,
        )
        .unwrap();
    assert_pose_close(&out, &base_out, 2.0e-4, "add then subtract");

    // Negative weight alone applies the inverse delta.
    context
        .run(
            &[
                WeightedLayer::new(&base, 1.0),
                WeightedLayer::additive(&delta, -0.5),
            ],
            &mut out,
        )
        .unwrap();
    let base_transform = base_out.joint(0).unwrap();
    let delta_transform = delta.joint(0).unwrap();
    let expected_translation = base_transform
        .translation
        .sub(delta_transform.translation.scale(0.5));
    let q_delta = delta_transform.rotation.positive_w();
    let q_rot = Quat::new(
        q_delta.x * 0.5,
        q_delta.y * 0.5,
        q_delta.z * 0.5,
        (q_delta.w - 1.0) * 0.5 + 1.0,
    )
    .normalize_or(Quat::IDENTITY);
    let expected_rotation = base_transform
        .rotation
        .mul(q_rot.conjugate())
        .normalize_or(Quat::IDENTITY);
    let factor = Vec3::new(
        (delta_transform.scale.x - 1.0) * 0.5 + 1.0,
        (delta_transform.scale.y - 1.0) * 0.5 + 1.0,
        (delta_transform.scale.z - 1.0) * 0.5 + 1.0,
    );
    let expected_scale = Vec3::new(
        base_transform.scale.x / factor.x,
        base_transform.scale.y / factor.y,
        base_transform.scale.z / factor.z,
    );
    let actual = out.joint(0).unwrap();
    assert_vec_close(actual.translation, expected_translation, 1.0e-4, "sub trans");
    assert_quat_close(actual.rotation, expected_rotation, 1.0e-4, "sub rot");
    assert_vec_close(actual.scale, expected_scale, 1.0e-4, "sub scale");
}

#[test]
fn additive_scale_division_guard_keeps_scale_finite() {
    let rig = test_rig();
    let count = rig.joint_count();
    let base = pose_from(count, |_| {
        transform(Vec3::ZERO, Quat::IDENTITY, Vec3::new(2.0, 3.0, 4.0))
    });
    let delta = pose_from(count, |_| {
        transform(Vec3::ZERO, Quat::IDENTITY, Vec3::new(0.0, 1.0, 1.0))
    });
    let mut context = BlendContext::from_rig(&rig);
    let mut out = Pose::new(count);
    context
        .run(
            &[
                WeightedLayer::new(&base, 1.0),
                WeightedLayer::additive(&delta, -1.0),
            ],
            &mut out,
        )
        .unwrap();
    assert!(context.counters().scale_guards > 0);
    for joint in 0..count {
        let value = out.joint(joint).unwrap();
        assert!(value.translation.is_finite());
        assert!(value.rotation.is_finite());
        assert!(value.scale.is_finite());
        assert_eq!(value.scale, Vec3::new(2.0, 3.0, 4.0));
    }
}

#[test]
fn invalid_blend_inputs_are_rejected_without_panics() {
    let rig = test_rig();
    let count = rig.joint_count();
    let pose = Pose::from_rest(&rig);
    let mut context = BlendContext::from_rig(&rig);
    let mut out = Pose::new(count);
    assert!(matches!(
        context.run(&[WeightedLayer::new(&pose, f32::NAN)], &mut out),
        Err(Error::Blend(BlendError::NonFinite(_)))
    ));
    assert!(matches!(
        context.run(
            &[WeightedLayer::additive(&pose, 4.5)],
            &mut out
        ),
        Err(Error::Blend(BlendError::WeightOutOfRange(_)))
    ));
    let short_mask = JointMask::from_f32(&[1.0; 3]).unwrap();
    assert!(matches!(
        context.run(
            &[WeightedLayer::with_mask(&pose, 1.0, &short_mask)],
            &mut out
        ),
        Err(Error::Blend(BlendError::MaskLengthMismatch { .. }))
    ));
    let other = Pose::new(count + 1);
    assert!(matches!(
        context.run(&[WeightedLayer::new(&other, 1.0)], &mut out),
        Err(Error::Blend(BlendError::JointCountMismatch { .. }))
    ));
    assert!(context.set_threshold(0.0).is_err());
    assert!(matches!(
        context.run(
            &[WeightedLayer::new(&pose, 1.0)],
            &mut Pose::new(count + 1)
        ),
        Err(Error::Blend(BlendError::OutputJointCount { .. }))
    ));
}

#[test]
fn blend_output_is_independent_of_shards_and_range_order() {
    let rig = test_rig();
    let count = rig.joint_count();
    let base = pose_from(count, |joint| {
        transform(
            Vec3::new(joint as f32, 1.0, -(joint as f32)),
            quat_from_axis_angle(Vec3::new(0.1, 0.9, -0.2), 0.3 + 0.1 * joint as f32),
            Vec3::new(1.2, 0.8, 1.1),
        )
    });
    let second = pose_from(count, |joint| {
        transform(
            Vec3::new(-(joint as f32), 2.0 + joint as f32, 0.5),
            quat_from_axis_angle(Vec3::Y, 0.8 + 0.05 * joint as f32),
            Vec3::new(0.9, 1.3, 1.0),
        )
    });
    let additive = pose_from(count, |joint| {
        transform(
            Vec3::new(0.25 * joint as f32, -0.5, 1.0),
            quat_from_axis_angle(Vec3::X, 0.2 * joint as f32),
            Vec3::new(1.1, 0.95, 1.05),
        )
    });
    let mask_values: Vec<f32> = (0..count).map(|joint| (joint % 3) as f32 * 0.5).collect();
    let mask = JointMask::from_f32(&mask_values).unwrap();
    let layers = [
        WeightedLayer::new(&base, 0.7),
        WeightedLayer::with_mask(&second, 0.4, &mask),
        WeightedLayer::additive(&additive, 0.6),
    ];

    let block_count = count.div_ceil(4);
    let mut reference_context = BlendContext::from_rig(&rig);
    let mut reference = Pose::new(count);
    reference_context.run(&layers, &mut reference).unwrap();
    let reference_bits = pose_bits(&reference);

    for max_shards in [1usize, 2, 3, 7] {
        let plan = RangePlan::new(block_count, max_shards);
        for reverse in [false, true] {
            let mut context = BlendContext::from_rig(&rig);
            let mut out = Pose::new(count);
            let mut order: Vec<usize> = (0..plan.shard_count()).collect();
            if reverse {
                order.reverse();
            }
            for shard in order {
                let range = plan.range(shard).unwrap();
                context
                    .run_block_range(&layers, range, &mut out)
                    .unwrap();
            }
            assert_eq!(
                pose_bits(&out),
                reference_bits,
                "max_shards {max_shards} reverse {reverse}"
            );
        }
    }
}

#[test]
fn blend_context_run_does_not_allocate_after_warmup() {
    let rig = test_rig();
    let count = rig.joint_count();
    let base = Pose::from_rest(&rig);
    let additive = pose_from(count, |_| {
        transform(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE)
    });
    let mask = JointMask::from_f32(&[0.5; 7]).unwrap();
    let layers = [
        WeightedLayer::new(&base, 1.0),
        WeightedLayer::with_mask(&additive, 0.25, &mask),
        WeightedLayer::additive(&additive, 0.5),
    ];
    let mut context = BlendContext::from_rig(&rig);
    let mut out = Pose::new(count);
    context.run(&layers, &mut out).unwrap();
    let plan = RangePlan::new(count.div_ceil(4), 3);

    TRACK_ALLOCS.with(|track| track.set(true));
    ALLOC_COUNT.with(|count| count.set(0));
    context.run(&layers, &mut out).unwrap();
    for shard in 0..plan.shard_count() {
        context
            .run_block_range(&layers, plan.range(shard).unwrap(), &mut out)
            .unwrap();
    }
    TRACK_ALLOCS.with(|track| track.set(false));
    let allocations = ALLOC_COUNT.with(|count| count.get());
    assert_eq!(allocations, 0, "blend allocated {allocations} times");
}

fn motion_delta(translation: Vec3, rotation: Quat) -> Transform {
    transform(translation, rotation, Vec3::ONE)
}

#[test]
fn motion_blending_matches_ozz_formulas_for_same_and_opposite_directions() {
    let rotation_a = Quat::new(0.707_106_77, 0.0, 0.0, 0.707_106_77);
    let rotation_b = Quat::new(0.0, -0.707_106_77, 0.0, -0.707_106_77);
    let mut layers = [
        MotionBlendingLayer::new(motion_delta(Vec3::new(2.0, 0.0, 0.0), rotation_a), 0.8),
        MotionBlendingLayer::new(motion_delta(Vec3::new(0.0, 0.0, 3.0), rotation_b), 0.2),
    ];
    let result = blend_motion(&layers).unwrap();
    assert_vec_close(
        result.translation,
        Vec3::new(2.134_313, 0.0, 0.533_578),
        1.0e-5,
        "motion mixed translation",
    );
    assert_quat_close(
        result.rotation,
        Quat::new(0.617_213_3, 0.154_303_3, 0.0, 0.771_516_7),
        1.0e-4,
        "motion mixed rotation",
    );
    assert_eq!(result.scale, Vec3::ONE);

    // Scaling all weights does not change the result.
    layers[0].weight = 8.0;
    layers[1].weight = 2.0;
    let scaled = blend_motion(&layers).unwrap();
    assert_transform_close(scaled, result, 1.0e-5, "motion scaled weights");

    // Opposite translations cancel while the average rotation stays non-zero.
    let opposite_a = motion_delta(Vec3::new(0.0, 0.0, -2.0), rotation_a);
    let opposite_b = motion_delta(Vec3::new(0.0, 0.0, 2.0), rotation_b);
    let opposite = MotionBlending::new()
        .run(&[
            MotionBlendingLayer::new(opposite_a, 1.0),
            MotionBlendingLayer::new(opposite_b, 1.0),
        ])
        .unwrap();
    assert_vec_close(opposite.translation, Vec3::ZERO, 1.0e-6, "opposite trans");
    assert_quat_close(
        opposite.rotation,
        Quat::new(0.408_248, 0.408_248, 0.0, 0.816_496),
        1.0e-4,
        "opposite rotation",
    );

    // Zero-length translations remain in W but not in D.
    let zero_length = blend_motion(&[
        MotionBlendingLayer::new(motion_delta(Vec3::ZERO, rotation_a), 0.8),
        MotionBlendingLayer::new(motion_delta(Vec3::new(0.0, 0.0, 2.0), rotation_b), 0.2),
    ])
    .unwrap();
    assert_vec_close(
        zero_length.translation,
        Vec3::new(0.0, 0.0, 0.4),
        1.0e-5,
        "zero length",
    );

    // Non-positive weights are ignored; empty input is identity.
    let ignored = blend_motion(&[
        MotionBlendingLayer::new(motion_delta(Vec3::new(9.0, 0.0, 0.0), rotation_a), -1.0),
        MotionBlendingLayer::new(motion_delta(Vec3::new(1.0, 0.0, 0.0), rotation_a), 0.5),
    ])
    .unwrap();
    assert_transform_close(
        ignored,
        motion_delta(Vec3::new(1.0, 0.0, 0.0), rotation_a),
        1.0e-5,
        "ignored negative",
    );
    assert_eq!(blend_motion(&[]).unwrap(), Transform::IDENTITY);
}

fn clip_document(name: &str, tracks: Vec<TrackDocument>) -> ClipDocument {
    ClipDocument {
        version: 1,
        guid: "22222222-2222-4222-8222-222222222222".to_string(),
        name: name.to_string(),
        rig: "hero.rig.ron".to_string(),
        duration: 1.0,
        looping: Looping::Loop,
        root_motion: RootMotionMode::None,
        additive: false,
        additive_reference: None,
        bake: BakeDocument::default(),
        events: Vec::new(),
        tracks,
    }
}

fn translation_channel(keys: Vec<(f32, [f32; 3])>) -> ChannelDocument<VectorKeyDocument> {
    ChannelDocument {
        interpolation: InterpolationDocument::Linear,
        keys: keys
            .into_iter()
            .map(|(time, value)| VectorKeyDocument { time, value })
            .collect(),
    }
}

fn rotation_channel(keys: Vec<(f32, [f32; 4])>) -> ChannelDocument<RotationKeyDocument> {
    ChannelDocument {
        interpolation: InterpolationDocument::Linear,
        keys: keys
            .into_iter()
            .map(|(time, value)| RotationKeyDocument { time, value })
            .collect(),
    }
}

fn additive_rig() -> Rig {
    let joints = vec![
        joint("root", None, Vec3::ZERO, Quat::IDENTITY, Vec3::ONE),
        joint("child", Some("root"), Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
    ];
    Rig::from_joints("additive", joints).unwrap()
}

fn base_and_target_documents() -> (ClipDocument, ClipDocument) {
    let root_track = TrackDocument {
        joint: "root".to_string(),
        translation: translation_channel(vec![
            (0.0, [0.0, 0.0, 0.0]),
            (1.0, [1.0, 0.0, 0.0]),
        ]),
        rotation: rotation_channel(vec![
            (0.0, [0.0, 0.0, 0.0, 1.0]),
            (1.0, [0.0, 0.70710677, 0.0, 0.70710677]),
        ]),
        scale: translation_channel(vec![
            (0.0, [1.0, 1.0, 1.0]),
            (1.0, [2.0, 2.0, 2.0]),
        ]),
    };
    let child_track = TrackDocument {
        joint: "child".to_string(),
        translation: translation_channel(vec![
            (0.0, [0.0, 1.0, 0.0]),
            (1.0, [0.5, 1.0, -0.5]),
        ]),
        rotation: rotation_channel(vec![
            (0.0, [0.0, 0.0, 0.0, 1.0]),
            (1.0, [0.38268343, 0.0, 0.0, 0.9238795]),
        ]),
        scale: translation_channel(vec![
            (0.0, [1.0, 1.0, 1.0]),
            (1.0, [1.5, 1.0, 0.5]),
        ]),
    };
    let base = clip_document("base", vec![root_track, child_track]);

    let target_root = TrackDocument {
        joint: "root".to_string(),
        translation: translation_channel(vec![
            (0.0, [0.0, 1.0, 0.0]),
            (1.0, [2.0, 1.0, 0.0]),
        ]),
        rotation: rotation_channel(vec![
            (0.0, [0.0, 0.0, 0.0, 1.0]),
            (1.0, [0.0, 0.38268343, 0.0, 0.9238795]),
        ]),
        scale: translation_channel(vec![
            (0.0, [1.0, 2.0, 1.0]),
            (1.0, [4.0, 2.0, 2.0]),
        ]),
    };
    let mut target = clip_document("target", vec![target_root]);
    target.events.push(animation::doc::clip::EventDocument {
        time: 0.5,
        name: "step".to_string(),
    });
    (base, target)
}

#[test]
fn additive_clip_reference_cook_builds_deltas_and_applies_to_base() {
    let rig = additive_rig();
    let (base_doc, mut target_doc) = base_and_target_documents();
    target_doc.additive = true;
    target_doc.additive_reference = Some("base.anim.ron".to_string());

    let base_clip = cook_clip_document(&base_doc, &rig).unwrap().clip;
    let target_plain = cook_clip_document(&target_doc, &rig);
    assert!(target_plain.is_err(), "reference clip is required");

    let derived = target_doc
        .cook_with_reference(&rig, Some(&base_clip))
        .unwrap()
        .clip;
    assert!(derived.is_additive());
    assert_eq!(derived.rig_hash(), base_clip.rig_hash());
    assert_eq!(derived.events().len(), 1);
    assert_eq!(derived.events()[0].name, "step");
    let decoded = Clip::decode(&derived.encode().unwrap()).unwrap();
    assert_eq!(decoded, derived);

    let mut plain_target_doc = target_doc.clone();
    plain_target_doc.additive = false;
    plain_target_doc.additive_reference = None;
    let plain_target = cook_clip_document(&plain_target_doc, &rig).unwrap().clip;

    let mut context = BlendContext::from_rig(&rig);
    for time in [0u32, base_clip.duration_units()] {
        let base_pose = sample_reference(&base_clip, time).unwrap();
        let target_pose = sample_reference(&plain_target, time).unwrap();
        let delta_pose = sample_reference(&derived, time).unwrap();
        let mut applied = Pose::new(rig.joint_count());
        context
            .run(
                &[
                    WeightedLayer::new(&base_pose, 1.0),
                    WeightedLayer::additive(&delta_pose, 1.0),
                ],
                &mut applied,
            )
            .unwrap();
        let mut expected_delta = Pose::new(rig.joint_count());
        for joint in 0..rig.joint_count() {
            let base = base_pose.joint(joint).unwrap();
            let target = target_pose.joint(joint).unwrap();
            let delta = transform(
                target.translation.sub(base.translation),
                base
                    .rotation
                    .normalize_or(Quat::IDENTITY)
                    .conjugate()
                    .mul(target.rotation.normalize_or(Quat::IDENTITY))
                    .normalize_or(Quat::IDENTITY)
                    .positive_w(),
                Vec3::new(
                    target.scale.x / base.scale.x,
                    target.scale.y / base.scale.y,
                    target.scale.z / base.scale.z,
                ),
            );
            assert!(expected_delta.set_joint(joint, delta));
            assert_transform_close(
                delta_pose.joint(joint).unwrap(),
                delta,
                1.0e-2,
                &format!("derived delta time {time} joint {joint}"),
            );
        }
        // Missing target channel (child) yields inverse-base deltas that restore rest.
        assert_transform_close(
            applied.joint(1).unwrap(),
            Pose::from_rest(&rig).joint(1).unwrap(),
            2.0e-2,
            &format!("child restore time {time}"),
        );
        assert_pose_close(
            &applied,
            &target_pose,
            2.0e-2,
            &format!("applied target time {time}"),
        );
    }
}

#[test]
fn additive_clip_document_flags_and_errors() {
    let rig = additive_rig();
    let (base_doc, mut target_doc) = base_and_target_documents();
    let base_clip = cook_clip_document(&base_doc, &rig).unwrap().clip;

    // additive without reference preserves keys and sets the flag.
    let mut ready = clip_document("ready", Vec::new());
    ready.additive = true;
    let ready_clip = cook_clip_document(&ready, &rig).unwrap().clip;
    assert!(ready_clip.is_additive());
    assert_eq!(
        Clip::decode(&ready_clip.encode().unwrap()).unwrap(),
        ready_clip
    );

    // Reference without additive is rejected, including before a missing ref cook.
    target_doc.additive_reference = Some("base.anim.ron".to_string());
    assert!(matches!(
        cook_clip_document_with_reference(&target_doc, &rig, Some(&base_clip)),
        Err(Error::Clip(_))
    ));
    target_doc.additive = true;

    // Reference that is itself additive is rejected.
    let derived = cook_clip_document_with_reference(&target_doc, &rig, Some(&base_clip))
        .unwrap()
        .clip;
    assert!(matches!(
        cook_clip_document_with_reference(&target_doc, &rig, Some(&derived)),
        Err(Error::Clip(_))
    ));

    // Wrong rig reference is rejected.
    let other_rig = Rig::from_joints(
        "additive",
        vec![
            joint("root", None, Vec3::new(0.0, 0.25, 0.0), Quat::IDENTITY, Vec3::ONE),
            joint(
                "child",
                Some("root"),
                Vec3::new(0.0, 1.0, 0.0),
                Quat::IDENTITY,
                Vec3::ONE,
            ),
        ],
    )
    .unwrap();
    let other_base = cook_clip_document(&base_doc, &other_rig).unwrap().clip;
    assert!(matches!(
        cook_clip_document_with_reference(&target_doc, &rig, Some(&other_base)),
        Err(Error::Clip(animation::ClipError::RigHashMismatch { .. }))
    ));

    // Path traversal is rejected.
    let mut escaping = target_doc.clone();
    escaping.additive_reference = Some("../base.anim.ron".to_string());
    assert!(matches!(
        cook_clip_document_with_reference(&escaping, &rig, Some(&base_clip)),
        Err(Error::Clip(_))
    ));

    // Zero reference scale component is a cook error.
    let zero_scale_base = clip_document(
        "zero_base",
        vec![TrackDocument {
            joint: "root".to_string(),
            translation: ChannelDocument::default(),
            rotation: ChannelDocument::default(),
            scale: translation_channel(vec![
                (0.0, [0.0, 1.0, 1.0]),
                (1.0, [0.0, 1.0, 1.0]),
            ]),
        }],
    );
    let zero_scale_clip = cook_clip_document(&zero_scale_base, &rig).unwrap().clip;
    assert!(matches!(
        cook_clip_document_with_reference(&target_doc, &rig, Some(&zero_scale_clip)),
        Err(Error::Clip(_))
    ));

    // .anim.ron parsing/formatting keeps the additive fields.
    let text = r#"(
        version: 1,
        guid: "22222222-2222-4222-8222-222222222222",
        name: "add",
        rig: "hero.rig.ron",
        duration: 1.0,
        additive: true,
        additive_reference: Some("base.anim.ron"),
        tracks: [],
    )"#;
    let parsed = ClipDocument::parse(text).unwrap();
    assert!(parsed.additive);
    assert_eq!(parsed.additive_reference.as_deref(), Some("base.anim.ron"));
    let formatted = parsed.format().unwrap();
    let reparsed = ClipDocument::parse(&formatted).unwrap();
    assert_eq!(reparsed, parsed);
}
