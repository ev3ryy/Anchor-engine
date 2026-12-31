use animation::{
    BakeDocument, ChannelDocument, Clip, ClipDocument, InterpolationDocument, Looping,
    MAX_DURATION_UNITS, MAX_SNAPSHOT_SECTION_BYTES, Pose, Quat, RangePlan, Rig, RigJoint,
    RootMotionMode, RotationKeyDocument, SamplingCache, TIME_HZ, TrackDocument, Transform, Vec3,
    VectorKeyDocument, sample_reference,
};

fn joint(name: &str, parent: Option<&str>, translation: Vec3) -> RigJoint {
    RigJoint {
        name: name.to_string(),
        parent: parent.map(str::to_string),
        rest: Transform {
            translation,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        },
    }
}

fn test_rig(joint_count: usize) -> Rig {
    let joints = (0..joint_count)
        .map(|index| {
            let name = format!("joint_{index}");
            if index == 0 {
                joint(&name, None, Vec3::ZERO)
            } else {
                joint(&name, Some("joint_0"), Vec3::new(0.0, index as f32, 0.0))
            }
        })
        .collect();
    Rig::from_joints("hero", joints).unwrap()
}

fn vector_key(time: f32, value: [f32; 3]) -> VectorKeyDocument {
    VectorKeyDocument { time, value }
}

fn rotation_key(time: f32, value: [f32; 4]) -> RotationKeyDocument {
    RotationKeyDocument { time, value }
}

fn linear_vector(keys: Vec<VectorKeyDocument>) -> ChannelDocument<VectorKeyDocument> {
    ChannelDocument {
        interpolation: InterpolationDocument::Linear,
        keys,
    }
}

fn step_vector(keys: Vec<VectorKeyDocument>) -> ChannelDocument<VectorKeyDocument> {
    ChannelDocument {
        interpolation: InterpolationDocument::Step,
        keys,
    }
}

fn linear_rotation(keys: Vec<RotationKeyDocument>) -> ChannelDocument<RotationKeyDocument> {
    ChannelDocument {
        interpolation: InterpolationDocument::Linear,
        keys,
    }
}

fn document(name: &str, duration: f32, tracks: Vec<TrackDocument>) -> ClipDocument {
    ClipDocument {
        version: 1,
        guid: "22222222-2222-4222-8222-222222222222".to_string(),
        name: name.to_string(),
        rig: "hero.rig.ron".to_string(),
        duration,
        looping: Looping::Loop,
        root_motion: RootMotionMode::None,
        additive: false,
        additive_reference: None,
        bake: BakeDocument::default(),
        events: Vec::new(),
        tracks,
    }
}

fn rich_track(joint_name: &str, seed: usize, step_translation: bool) -> TrackDocument {
    let offset = seed as f32;
    let translation_keys = vec![
        vector_key(0.0, [offset, 0.0, 0.0]),
        vector_key(0.11, [offset + 1.0, 0.25, -0.5]),
        vector_key(0.39, [offset - 0.5, 1.0, 0.75]),
        vector_key(0.71, [offset + 0.25, -0.5, 1.25]),
        vector_key(1.0, [offset, 0.0, 0.0]),
    ];
    let rotation_keys = vec![
        rotation_key(0.0, [0.0, 0.0, 0.0, 1.0]),
        rotation_key(0.23, [0.0, 0.0, 0.70710677, 0.70710677]),
        rotation_key(0.52, [0.0, 0.38268343, 0.0, 0.9238795]),
        rotation_key(0.83, [0.70710677, 0.0, 0.0, 0.70710677]),
        rotation_key(1.0, [0.0, 0.0, 0.0, 1.0]),
    ];
    let scale_keys = vec![
        vector_key(0.0, [1.0, 1.0, 1.0]),
        vector_key(0.31, [1.5, 0.75, 1.25]),
        vector_key(0.69, [0.5, 1.25, 0.875]),
        vector_key(1.0, [1.0, 1.0, 1.0]),
    ];
    TrackDocument {
        joint: joint_name.to_string(),
        translation: if step_translation {
            step_vector(translation_keys)
        } else {
            linear_vector(translation_keys)
        },
        rotation: linear_rotation(rotation_keys),
        scale: if seed % 2 == 0 {
            step_vector(scale_keys)
        } else {
            linear_vector(scale_keys)
        },
    }
}

fn rich_clip() -> Clip {
    let rig = test_rig(11);
    let tracks = (0..11)
        .map(|index| rich_track(&format!("joint_{index}"), index, index % 3 == 0))
        .collect();
    let document = document("rich", 1.0, tracks);
    animation::cook_clip_document(&document, &rig).unwrap().clip
}

fn pose_bits(pose: &Pose) -> Vec<u32> {
    let mut bits = Vec::new();
    for block in pose.blocks() {
        for lane in 0..4 {
            let transform = block.lane(lane);
            for value in [
                transform.translation.x,
                transform.translation.y,
                transform.translation.z,
                transform.rotation.x,
                transform.rotation.y,
                transform.rotation.z,
                transform.rotation.w,
                transform.scale.x,
                transform.scale.y,
                transform.scale.z,
            ] {
                bits.push(value.to_bits());
            }
        }
    }
    bits
}

fn assert_matches_reference(cache: &mut SamplingCache, clip: &Clip, time: u32) {
    let mut out = Pose::new(clip.joint_count());
    cache.sample_into(clip, time, &mut out).unwrap();
    let reference = sample_reference(clip, time).unwrap();
    assert_eq!(pose_bits(&out), pose_bits(&reference), "time {time}");
    let pooled = cache.sample(clip, time).unwrap();
    assert_eq!(pose_bits(pooled), pose_bits(&out), "pooled time {time}");
}

#[test]
fn optimized_sampler_matches_reference_on_long_sequences_and_seeks() {
    let clip = rich_clip();
    let duration = clip.duration_units();
    let key_boundaries: [u32; 7] = [0, 6554, 16384, 25559, 34341, 46531, 65536];
    let mut cache = SamplingCache::new();
    let mut time = 0u32;
    while time <= duration {
        assert_matches_reference(&mut cache, &clip, time);
        time += 1024;
        if time > duration {
            break;
        }
    }
    for &boundary in &key_boundaries {
        for delta in [0u32, 1, 7] {
            let time = boundary.saturating_add(delta).min(duration);
            assert_matches_reference(&mut cache, &clip, time);
        }
    }
    // Backward seeks, cycle wraps and far-forward jumps.
    for &time in &[
        duration,
        0,
        duration / 2,
        12345,
        duration,
        duration - 1,
        1,
        65535,
        32768,
        32767,
        0,
        duration,
    ] {
        assert_matches_reference(&mut cache, &clip, time);
    }
    let mut state = 0x5EED_1234u32;
    for _ in 0..512 {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let time = state % (duration + 1);
        assert_matches_reference(&mut cache, &clip, time);
    }
    assert!(
        cache
            .sample_into(&clip, duration + 1, &mut Pose::new(clip.joint_count()))
            .is_err()
    );
}

#[test]
fn snapshot_metadata_and_budget_are_deterministic() {
    let clip = rich_clip();
    assert_eq!(clip.snapshot_stride_units(), TIME_HZ);
    let expected_snapshots = clip.duration_units() / TIME_HZ + 1;
    for stream in [
        clip.translation().snapshots().len(),
        clip.rotation().snapshots().len(),
        clip.scale().snapshots().len(),
    ] {
        assert_eq!(stream as u32, expected_snapshots);
    }
    let first = &clip.translation().snapshots()[0];
    assert_eq!(first.cursor(), clip.joint_count() as u32);
    assert!(
        first
            .left()
            .iter()
            .all(|&index| index < clip.translation().keys().len() as u32)
    );
    let bytes = clip.encode().unwrap();
    assert_eq!(Clip::decode(&bytes).unwrap(), clip);

    let rig = test_rig(1024);
    let long = document("long", 3600.0, Vec::new())
        .cook(&rig)
        .unwrap()
        .clip;
    assert_eq!(long.duration_units(), MAX_DURATION_UNITS);
    assert_eq!(long.snapshot_stride_units(), 16 * TIME_HZ);
    let entries = (long.joint_count() * 4 + 4) as u64;
    let snapshot_count = u64::from(long.duration_units() / long.snapshot_stride_units() + 1);
    assert!(snapshot_count * entries * 3 <= MAX_SNAPSHOT_SECTION_BYTES as u64);
    let smaller = document("smaller", 3600.0, Vec::new())
        .cook(&test_rig(1))
        .unwrap()
        .clip;
    assert_eq!(smaller.snapshot_stride_units(), TIME_HZ);
}

#[test]
fn monotonic_playback_decodes_only_crossed_keys() {
    let rig = test_rig(4);
    let duration = 10.0f32;
    let mut translation_keys = Vec::new();
    for index in 0..500 {
        let time = index as f32 * 0.02;
        translation_keys.push(vector_key(time, [index as f32 * 0.1, 0.0, 0.0]));
    }
    translation_keys.push(vector_key(duration, [50.0, 0.0, 0.0]));
    let track = TrackDocument {
        joint: "joint_0".to_string(),
        translation: linear_vector(translation_keys),
        rotation: ChannelDocument::default(),
        scale: ChannelDocument::default(),
    };
    let clip = document("monotonic", duration, vec![track])
        .cook(&rig)
        .unwrap()
        .clip;
    let total_keys =
        clip.translation().keys().len() + clip.rotation().keys().len() + clip.scale().keys().len();
    let mut cache = SamplingCache::new();
    cache.reset_decode_count();
    let mut out = Pose::new(clip.joint_count());
    let mut time = 0u32;
    let mut samples = 0usize;
    while time <= clip.duration_units() {
        cache.sample_into(&clip, time, &mut out).unwrap();
        let reference = sample_reference(&clip, time).unwrap();
        assert_eq!(pose_bits(&out), pose_bits(&reference));
        samples += 1;
        time += 1024;
    }
    assert_eq!(cache.decoded_key_count(), total_keys as u64);
    assert!(cache.decoded_key_count() * 8 < (samples * total_keys) as u64);
}

#[test]
fn range_plan_covers_input_and_shard_order_does_not_change_bytes() {
    for total in [0usize, 1, 2, 3, 7, 8, 9, 31, 64, 100] {
        for max_shards in [0usize, 1, 2, 3, 7, 16] {
            let plan = RangePlan::new(total, max_shards);
            let expected_shards = max_shards.max(1).min(total);
            assert_eq!(plan.shard_count(), expected_shards);
            assert_eq!(plan.total(), total);
            let mut next = 0usize;
            for range in plan.ranges() {
                assert!(!range.is_empty());
                assert_eq!(range.start, next);
                next = range.end;
            }
            assert_eq!(next, total);
            let mut visited = Vec::new();
            plan.run_all(|range| visited.push(range));
            assert_eq!(visited, plan.ranges().to_vec());
        }
    }

    let clip = rich_clip();
    let block_count = clip.joint_count().div_ceil(4);
    let mut reference_cache = SamplingCache::new();
    let mut baseline = Pose::new(clip.joint_count());
    reference_cache
        .sample_into(&clip, 40001, &mut baseline)
        .unwrap();
    let baseline_bits = pose_bits(&baseline);
    for max_shards in [1usize, 2, 3, 7, 16] {
        let plan = RangePlan::new(block_count, max_shards);
        for reverse in [false, true] {
            let mut cache = SamplingCache::new();
            let mut out = Pose::new(clip.joint_count());
            cache.begin_sample(&clip, 40001).unwrap();
            if reverse {
                for range in plan.ranges().iter().rev() {
                    cache
                        .sample_block_range(&clip, 40001, range.clone(), &mut out)
                        .unwrap();
                }
            } else {
                plan.run_all(|range| {
                    cache
                        .sample_block_range(&clip, 40001, range, &mut out)
                        .unwrap();
                });
            }
            assert_eq!(
                pose_bits(&out),
                baseline_bits,
                "max_shards {max_shards} reverse {reverse}"
            );
            for joint in 0..clip.joint_count() {
                assert!(out.is_valid(joint));
            }
        }
    }
    let mut cache = SamplingCache::new();
    let mut out = Pose::new(clip.joint_count());
    assert!(
        cache
            .sample_block_range(&clip, 0, 0..block_count, &mut out)
            .is_err()
    );
    cache.begin_sample(&clip, 0).unwrap();
    assert!(
        cache
            .sample_block_range(&clip, 0, 0..block_count + 1, &mut out)
            .is_err()
    );
    assert!(
        cache
            .sample_block_range(&clip, 1, 0..block_count, &mut out)
            .is_err()
    );
}
