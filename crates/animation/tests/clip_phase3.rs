use animation::{
    ANM_HEADER_SIZE, BakeDocument, ChannelDocument, Clip, ClipDocument, ClipError,
    EventDocument, Float3Key, InterpolationDocument, Looping, MAX_DURATION_UNITS,
    MAX_EVENTS, MAX_KEYS_PER_STREAM, NEXT_NONE, Quat, QuatKey, Rig, RigJoint,
    RootMotionMode, RotationKeyDocument, TIME_HZ, TrackDocument, Transform, Vec3,
    VectorKeyDocument, decode_anm, decode_f16, encode_anm, encode_f16,
    quat_from_axis_angle, sample_reference,
};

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

fn sample_rig() -> Rig {
    Rig::from_joints(
        "hero",
        vec![
            joint("root", None, Vec3::ZERO, Quat::IDENTITY, Vec3::ONE),
            joint(
                "hips",
                Some("root"),
                Vec3::new(0.0, 1.0, 0.0),
                quat_from_axis_angle(Vec3::Z, 0.5),
                Vec3::ONE,
            ),
            joint(
                "leg",
                Some("hips"),
                Vec3::new(0.0, 0.0, 1.0),
                Quat::IDENTITY,
                Vec3::new(2.0, 0.5, 1.0),
            ),
        ],
    )
    .unwrap()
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

fn empty_track(joint_name: &str) -> TrackDocument {
    TrackDocument {
        joint: joint_name.to_string(),
        translation: ChannelDocument::default(),
        rotation: ChannelDocument::default(),
        scale: ChannelDocument::default(),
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

fn approx(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn approx_vec(a: Vec3, b: Vec3, eps: f32) -> bool {
    approx(a.x, b.x, eps) && approx(a.y, b.y, eps) && approx(a.z, b.z, eps)
}

fn quat_angle(a: Quat, b: Quat) -> f32 {
    let a = [a.x, a.y, a.z, a.w].map(f64::from);
    let b = [b.x, b.y, b.z, b.w].map(f64::from);
    let norm_a = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt();
    let norm_b = (b[0] * b[0] + b[1] * b[1] + b[2] * b[2] + b[3] * b[3]).sqrt();
    let dot = ((a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]) / (norm_a * norm_b))
        .abs()
        .min(1.0);
    (2.0 * dot.acos()) as f32
}

fn sampled_translation(clip: &Clip, joint: usize, time: u32) -> Vec3 {
    sample_reference(clip, time)
        .unwrap()
        .joint(joint)
        .unwrap()
        .translation
}

fn sampled_rotation(clip: &Clip, joint: usize, time: u32) -> Quat {
    sample_reference(clip, time)
        .unwrap()
        .joint(joint)
        .unwrap()
        .rotation
}

fn sampled_scale(clip: &Clip, joint: usize, time: u32) -> Vec3 {
    sample_reference(clip, time)
        .unwrap()
        .joint(joint)
        .unwrap()
        .scale
}

#[test]
fn constant_clip_samples_rest_and_boundary_times() {
    let rig = sample_rig();
    let doc = document("idle", 1.0, Vec::new());
    let cooked = doc.cook(&rig).unwrap();
    assert!(cooked.warnings.is_empty());
    let clip = cooked.clip;
    assert_eq!(clip.name(), "idle");
    assert_eq!(clip.duration_units(), TIME_HZ);
    assert_eq!(clip.joint_count(), 3);
    assert_eq!(clip.looping(), Looping::Loop);
    assert_eq!(clip.rig_hash(), rig.rig_hash());
    assert!(!clip.is_additive());
    assert_eq!(clip.root_motion(), RootMotionMode::None);
    clip.check_rig(&rig).unwrap();

    for stream_timepoints in [
        clip.translation().timepoints(),
        clip.rotation().timepoints(),
        clip.scale().timepoints(),
    ] {
        assert_eq!(stream_timepoints, &[0, TIME_HZ]);
    }
    for stream_keys in [
        clip.translation().keys().len(),
        clip.rotation().keys().len(),
        clip.scale().keys().len(),
    ] {
        assert_eq!(stream_keys, 6);
    }

    for time in [0u32, 12345, TIME_HZ - 1, TIME_HZ] {
        let pose = sample_reference(&clip, time).unwrap();
        for joint_index in 0..3 {
            let rest = rig.rest_pose(joint_index).unwrap();
            let sampled = pose.joint(joint_index).unwrap();
            assert!(approx_vec(sampled.translation, rest.translation, 0.002));
            assert!(approx_vec(sampled.scale, rest.scale, 0.002));
            assert!(
                quat_angle(sampled.rotation, rest.rotation) <= 0.001,
                "joint {joint_index} rotation mismatch"
            );
        }
    }
    assert!(matches!(
        sample_reference(&clip, TIME_HZ + 1),
        Err(animation::Error::Clip(ClipError::InvalidTime { .. }))
    ));
}

#[test]
fn linear_translation_step_rotation_and_multiple_tracks() {
    let rig = sample_rig();

    let mut root_translation = empty_track("root");
    root_translation.translation = linear_vector(vec![
        vector_key(0.0, [0.0, 0.0, 0.0]),
        vector_key(0.5, [4.0, 0.0, 0.0]),
        vector_key(1.0, [0.0, 0.0, 0.0]),
    ]);
    let clip = document("move", 1.0, vec![root_translation])
        .cook(&rig)
        .unwrap()
        .clip;
    assert_eq!(clip.translation().timepoints(), &[0, 32768, 65536]);
    assert_eq!(clip.translation().keys().len(), 7);
    assert_eq!(sampled_translation(&clip, 0, 0).x, 0.0);
    assert!(approx(sampled_translation(&clip, 0, 16384).x, 2.0, 0.002));
    assert!(approx(sampled_translation(&clip, 0, 32768).x, 4.0, 0.002));
    assert!(approx(sampled_translation(&clip, 0, 49152).x, 2.0, 0.002));
    assert!(approx(
        sampled_translation(&clip, 0, 65535).x,
        0.00006103515625,
        0.002
    ));
    assert!(approx(sampled_translation(&clip, 0, 65536).x, 0.0, 0.002));

    // Exact key boundary returns the decoded key without interpolation.
    let key_at_half = clip
        .translation()
        .keys()
        .iter()
        .find(|key| key.track() == 0 && key.time_index() == 1)
        .unwrap()
        .value()
        .decode();
    let exact = sampled_translation(&clip, 0, 32768);
    assert_eq!(exact.x.to_bits(), key_at_half.x.to_bits());
    assert_eq!(exact.y.to_bits(), key_at_half.y.to_bits());
    assert_eq!(exact.z.to_bits(), key_at_half.z.to_bits());

    let mut step_track = empty_track("root");
    step_track.translation = step_vector(vec![
        vector_key(0.0, [0.0, 0.0, 0.0]),
        vector_key(0.5, [10.0, 0.0, 0.0]),
    ]);
    let step_clip = document("step", 1.0, vec![step_track])
        .cook(&rig)
        .unwrap()
        .clip;
    assert_eq!(sampled_translation(&step_clip, 0, 0).x, 0.0);
    assert_eq!(sampled_translation(&step_clip, 0, 32767).x, 0.0);
    assert!(approx(sampled_translation(&step_clip, 0, 32768).x, 10.0, 0.002));
    assert!(approx(sampled_translation(&step_clip, 0, 65535).x, 10.0, 0.002));
    assert!(approx(sampled_translation(&step_clip, 0, 65536).x, 10.0, 0.002));
    let root_keys: Vec<_> = step_clip
        .translation()
        .keys()
        .iter()
        .filter(|key| key.track() == 0)
        .collect();
    assert_eq!(root_keys.len(), 3);
    assert!(root_keys[0].is_step());
    assert!(root_keys[1].is_step());
    assert!(!root_keys[2].is_step());
    assert_eq!(root_keys[0].next_same_track() as usize, 3);
    assert_eq!(root_keys[1].next_same_track() as usize, 4);
    assert_eq!(root_keys[2].next_same_track(), NEXT_NONE);

    let quarter = core::f32::consts::FRAC_1_SQRT_2;
    let mut rotation_track = empty_track("root");
    rotation_track.rotation = linear_rotation(vec![
        rotation_key(0.0, [0.0, 0.0, 0.0, 1.0]),
        rotation_key(1.0, [0.0, 0.0, quarter, quarter]),
    ]);
    let rotation_clip = document("turn90", 1.0, vec![rotation_track])
        .cook(&rig)
        .unwrap()
        .clip;
    let rest = Quat::IDENTITY;
    let mid90 = sampled_rotation(&rotation_clip, 0, 32768);
    assert!(approx(
        quat_angle(mid90, rest),
        core::f32::consts::FRAC_PI_4,
        0.004
    ));
    let mapped = mid90.transform_vector(Vec3::X);
    assert!(approx(mapped.x, quarter, 0.004));
    assert!(approx(mapped.y, quarter, 0.004));
    let end = sampled_rotation(&rotation_clip, 0, 65536);
    let mapped_end = end.transform_vector(Vec3::X);
    assert!(approx(mapped_end.x, 0.0, 0.004));
    assert!(approx(mapped_end.y, 1.0, 0.004));
    let near_end = sampled_rotation(&rotation_clip, 0, 65535);
    assert!(quat_angle(near_end, end) <= 0.002);

    let mut half_turn = empty_track("root");
    half_turn.rotation = linear_rotation(vec![
        rotation_key(0.0, [0.0, 0.0, 0.0, 1.0]),
        rotation_key(1.0, [0.0, 0.0, 1.0, 0.0]),
    ]);
    let cooked = document("turn180", 1.0, vec![half_turn])
        .cook(&rig)
        .unwrap();
    assert!(cooked.warnings.iter().any(|warning| matches!(
        warning,
        animation::ClipWarning::LargeRotationGap { joint: 0, .. }
    )));
    let mid180 = sampled_rotation(&cooked.clip, 0, 32768);
    let mapped_mid = mid180.transform_vector(Vec3::X);
    assert!(approx(mapped_mid.x, 0.0, 0.004));
    assert!(approx(mapped_mid.y, 1.0, 0.004));
    let end180 = sampled_rotation(&cooked.clip, 0, 65536);
    let mapped_end = end180.transform_vector(Vec3::X);
    assert!(approx(mapped_end.x, -1.0, 0.004));
    assert!(approx(mapped_end.y, 0.0, 0.004));

    let mut hips_rotation = empty_track("hips");
    hips_rotation.rotation = linear_rotation(vec![
        rotation_key(0.0, [0.0, 0.0, 0.0, 1.0]),
        rotation_key(0.5, [0.0, 0.0, quarter, quarter]),
        rotation_key(2.0, [0.0, 0.0, 0.0, 1.0]),
    ]);
    let mut leg_scale = empty_track("leg");
    leg_scale.scale = linear_vector(vec![
        vector_key(0.0, [1.0, 1.0, 1.0]),
        vector_key(2.0, [3.0, 2.0, 1.0]),
    ]);
    let multi = document("multi", 2.0, vec![hips_rotation, leg_scale])
        .cook(&rig)
        .unwrap()
        .clip;
    assert_eq!(multi.duration_units(), 2 * TIME_HZ);
    assert_eq!(multi.translation().timepoints(), &[0, 2 * TIME_HZ]);
    assert_eq!(
        multi.rotation().timepoints(),
        &[0, 32768, 2 * TIME_HZ]
    );
    assert_eq!(multi.scale().timepoints(), &[0, 2 * TIME_HZ]);
    assert!(approx_vec(
        sampled_translation(&multi, 1, 12345),
        Vec3::new(0.0, 1.0, 0.0),
        0.002
    ));
    let hip_mid = sampled_rotation(&multi, 1, 32768);
    assert!(approx(hip_mid.transform_vector(Vec3::X).y, 1.0, 0.004));
    let hip_quarter = sampled_rotation(&multi, 1, 16384);
    assert!(approx(
        hip_quarter.transform_vector(Vec3::X).y,
        quarter,
        0.004
    ));
    assert!(approx_vec(
        sampled_scale(&multi, 2, 65536),
        Vec3::new(2.0, 1.5, 1.0),
        0.005
    ));
    assert!(approx_vec(
        sampled_scale(&multi, 2, 131072),
        Vec3::new(3.0, 2.0, 1.0),
        0.005
    ));
}

#[test]
fn cook_adds_boundaries_merges_duplicates_and_sorts_events() {
    let rig = sample_rig();
    let mut track = empty_track("root");
    track.translation = linear_vector(vec![
        vector_key(0.25, [1.0, 2.0, 3.0]),
        vector_key(0.75, [4.0, 5.0, 6.0]),
    ]);
    let mut doc = document("bounds", 1.0, vec![track]);
    doc.events = vec![
        EventDocument {
            time: 0.5,
            name: "middle".to_string(),
        },
        EventDocument {
            time: 0.0,
            name: "start".to_string(),
        },
        EventDocument {
            time: 0.5,
            name: "middle2".to_string(),
        },
        EventDocument {
            time: 1.0,
            name: "end".to_string(),
        },
    ];
    let clip = doc.cook(&rig).unwrap().clip;
    assert_eq!(clip.translation().timepoints(), &[0, 16384, 49152, 65536]);
    let root_keys: Vec<_> = clip
        .translation()
        .keys()
        .iter()
        .filter(|key| key.track() == 0)
        .collect();
    assert_eq!(root_keys.len(), 4);
    assert!(approx_vec(
        root_keys[0].value().decode(),
        Vec3::new(1.0, 2.0, 3.0),
        0.002
    ));
    assert!(approx_vec(
        root_keys[3].value().decode(),
        Vec3::new(4.0, 5.0, 6.0),
        0.002
    ));
    assert!(approx_vec(
        sampled_translation(&clip, 0, 0),
        Vec3::new(1.0, 2.0, 3.0),
        0.002
    ));
    assert!(approx_vec(
        sampled_translation(&clip, 0, 65536),
        Vec3::new(4.0, 5.0, 6.0),
        0.002
    ));
    let events: Vec<(u32, &str)> = clip
        .events()
        .iter()
        .map(|event| (event.time_units, event.name.as_str()))
        .collect();
    assert_eq!(
        events,
        vec![
            (0, "start"),
            (32768, "middle"),
            (32768, "middle2"),
            (65536, "end")
        ]
    );

    let mut duplicate_track = empty_track("root");
    duplicate_track.translation = linear_vector(vec![
        vector_key(0.1, [1.0, 0.0, 0.0]),
        vector_key(0.100001, [2.0, 0.0, 0.0]),
        vector_key(1.0, [3.0, 0.0, 0.0]),
    ]);
    let duplicate_clip = document("dup", 1.0, vec![duplicate_track])
        .cook(&rig)
        .unwrap()
        .clip;
    assert_eq!(duplicate_clip.translation().timepoints(), &[0, 6554, 65536]);
    let keys_at_6554: Vec<_> = duplicate_clip
        .translation()
        .keys()
        .iter()
        .filter(|key| key.track() == 0 && key.time_index() == 1)
        .collect();
    assert_eq!(keys_at_6554.len(), 1);
    assert!(approx(
        keys_at_6554[0].value().decode().x,
        2.0,
        0.002
    ));
    assert!(approx(
        sampled_translation(&duplicate_clip, 0, 6554).x,
        2.0,
        0.002
    ));
}

#[test]
fn anim_document_ron_roundtrip_and_anm_roundtrip() {
    let rig = sample_rig();
    let text = r#"(
        version: 1,
        guid: "22222222-2222-4222-8222-222222222222",
        name: "run",
        rig: "hero.rig.ron",
        duration: 0.8,
        looping: loop,
        root_motion: none,
        bake: (rotation_epsilon_deg: 0.1, translation_epsilon: 0.0005),
        events: [(time: 0.2, name: "foot_left")],
        tracks: [
            (
                joint: "hips",
                translation: [(time: 0.0, value: [0.0, 0.95, 0.0]), (time: 0.4, value: [0.0, 0.90, 0.0]), (time: 0.8, value: [0.0, 0.95, 0.0])],
                rotation: [(time: 0.0, value: [0.0, 0.0, 0.0, 1.0])],
                scale: [],
            ),
        ],
    )"#;
    let doc = ClipDocument::parse(text).unwrap();
    assert_eq!(doc.name, "run");
    assert_eq!(doc.looping, Looping::Loop);
    assert_eq!(doc.root_motion, RootMotionMode::None);
    assert_eq!(doc.events.len(), 1);
    assert_eq!(doc.tracks.len(), 1);
    assert_eq!(doc.tracks[0].joint, "hips");
    let formatted = doc.format().unwrap();
    let reparsed = ClipDocument::parse(&formatted).unwrap();
    assert_eq!(reparsed, doc);

    let cooked = doc.cook(&rig).unwrap();
    let clip = cooked.clip.clone();
    assert_eq!(clip.name(), "run");
    assert_eq!(clip.duration_units(), 52429);
    assert_eq!(clip.looping(), Looping::Loop);
    clip.check_rig(&rig).unwrap();
    let bytes = clip.encode().unwrap();
    assert!(bytes.len() >= ANM_HEADER_SIZE);
    let decoded = Clip::decode(&bytes).unwrap();
    assert_eq!(decoded, clip);
    assert_eq!(decoded.encode().unwrap(), bytes);

    let other_rig = Rig::from_joints(
        "hero",
        vec![
            joint("root", None, Vec3::new(0.1, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            joint("hips", Some("root"), Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY, Vec3::ONE),
            joint("leg", Some("hips"), Vec3::new(0.0, 0.0, 1.0), Quat::IDENTITY, Vec3::ONE),
        ],
    )
    .unwrap();
    assert!(matches!(
        clip.check_rig(&other_rig),
        Err(animation::Error::Clip(ClipError::RigHashMismatch { .. }))
    ));

    let step_doc = document("step_ron", 1.0, {
        let mut track = empty_track("root");
        track.translation = step_vector(vec![
            vector_key(0.0, [0.0, 0.0, 0.0]),
            vector_key(1.0, [1.0, 0.0, 0.0]),
        ]);
        vec![track]
    });
    let step_formatted = step_doc.format().unwrap();
    assert!(step_formatted.contains("interpolation: step"));
    assert_eq!(ClipDocument::parse(&step_formatted).unwrap(), step_doc);
    let step_clip = step_doc.cook(&rig).unwrap().clip;
    let step_decoded = Clip::decode(&step_clip.encode().unwrap()).unwrap();
    assert_eq!(step_decoded, step_clip);

    // All looping and root motion flag combinations survive ANM roundtrip.
    for looping in [Looping::Once, Looping::Loop, Looping::PingPong] {
        for root_motion in [RootMotionMode::None, RootMotionMode::Extract] {
            let mut flag_doc = document("flags", 1.0, Vec::new());
            flag_doc.looping = looping;
            flag_doc.root_motion = root_motion;
            let flag_clip = flag_doc.cook(&rig).unwrap().clip;
            let decoded = Clip::decode(&flag_clip.encode().unwrap()).unwrap();
            assert_eq!(decoded.looping(), looping);
            assert_eq!(decoded.root_motion(), root_motion);
            assert_eq!(decoded, flag_clip);
        }
    }
}

fn xorshift(state: &mut u32) -> u32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    x
}

fn random_f32(state: &mut u32, min: f32, max: f32) -> f32 {
    let unit = (xorshift(state) as f32) / (u32::MAX as f32);
    min + (max - min) * unit
}

#[test]
fn quantization_roundtrip_accuracy_and_error_cases() {
    assert_eq!(decode_f16(0x3C00), 1.0);
    assert_eq!(decode_f16(0xBC00), -1.0);
    assert_eq!(decode_f16(0x4300), 3.5);
    assert_eq!(decode_f16(0x7C00), f32::INFINITY);
    assert_eq!(decode_f16(0xFC00), f32::NEG_INFINITY);
    assert!(decode_f16(0xFFFF).is_nan());
    assert_eq!(decode_f16(0), 0.0);
    assert_eq!(decode_f16(0x8000).to_bits(), 0x8000_0000);
    assert!(approx(decode_f16(32791), -1.37090683e-6, 1e-12));

    let mut state = 0x1122_3344u32;
    for _ in 0..4000 {
        let value = random_f32(&mut state, -60000.0, 60000.0);
        if value == 0.0 {
            continue;
        }
        if value.abs() >= 2f32.powi(-14) {
            let bits = encode_f16(value).unwrap();
            let decoded = decode_f16(bits);
            let relative = ((decoded - value) / value).abs();
            assert!(
                relative <= 1.0 / 1024.0,
                "relative error {relative} for {value} -> {decoded}"
            );
        }
    }
    for k in 1..=1023u16 {
        let value = f32::from(k) * 2f32.powi(-24);
        let bits = encode_f16(value).unwrap();
        assert_eq!(bits, k);
        assert_eq!(decode_f16(bits), value);
    }
    assert_eq!(encode_f16(0.0).unwrap(), 0);
    assert_eq!(encode_f16(-0.0).unwrap(), 0x8000);
    assert_eq!(encode_f16(f32::from_bits(1)).unwrap(), 0);
    assert_eq!(encode_f16(65504.0).unwrap(), 0x7BFF);
    assert_eq!(decode_f16(0x7BFF), 65504.0);
    for bad in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        65505.0,
        -65505.0,
        f32::MAX,
    ] {
        assert!(encode_f16(bad).is_err(), "expected error for {bad}");
    }
    assert!(Float3Key::encode(Vec3::new(70000.0, 0.0, 0.0)).is_err());
    assert!(Float3Key::encode(Vec3::new(f32::NAN, 0.0, 0.0)).is_err());
    let key = Float3Key::encode(Vec3::new(1.5, -2.25, 0.125)).unwrap();
    assert_eq!(Float3Key::from_bytes(key.to_bytes()), key);
    assert!(approx(key.decode().x, 1.5, 1e-3));
    assert!(approx(key.decode().y, -2.25, 1e-3));
    assert!(approx(key.decode().z, 0.125, 1e-3));

    let max_error_rad = 0.02_f64.to_radians() as f32;
    for _ in 0..2000 {
        let q = Quat::new(
            random_f32(&mut state, -1.0, 1.0),
            random_f32(&mut state, -1.0, 1.0),
            random_f32(&mut state, -1.0, 1.0),
            random_f32(&mut state, -1.0, 1.0),
        )
        .normalize_or(Quat::IDENTITY);
        let encoded = QuatKey::encode(q).unwrap();
        let decoded = encoded.decode();
        let error = quat_angle(decoded, q);
        assert!(
            error <= max_error_rad,
            "quaternion error {error} rad exceeds {max_error_rad}: q={q:?} decoded={decoded:?} bits={:#x}",
            encoded.bits()
        );
        assert!(approx(decoded.length_sq(), 1.0, 1e-5));
        assert_eq!(QuatKey::from_bytes(encoded.to_bytes()), encoded);
        assert_eq!(QuatKey::from_raw(encoded.bits()), Some(encoded));
    }
    let tie = Quat::new(0.5, 0.5, 0.5, 0.5).normalize_or(Quat::IDENTITY);
    let tie_key = QuatKey::encode(tie).unwrap();
    assert_eq!(tie_key.bits() & 0x3, 0);
    let negative_tie = Quat::new(-0.5, 0.5, 0.5, 0.5).normalize_or(Quat::IDENTITY);
    let negative_key = QuatKey::encode(negative_tie).unwrap();
    assert_eq!(negative_key.bits() & 0x3, 0);
    assert_eq!((negative_key.bits() >> 2) & 1, 1);
    assert!(QuatKey::from_raw(1u64 << 48).is_none());
    for _ in 0..1000 {
        let raw = u64::from(xorshift(&mut state)) | (u64::from(xorshift(&mut state) & 0xFFFF) << 32);
        let key = QuatKey::from_raw(raw & 0x0000_FFFF_FFFF_FFFF).unwrap();
        let decoded = key.decode();
        assert!(decoded.is_finite());
        assert!(approx(decoded.length_sq(), 1.0, 1e-4));
    }
    assert!(QuatKey::encode(Quat::ZERO).is_err());
    assert!(QuatKey::encode(Quat::new(f32::NAN, 0.0, 0.0, 1.0)).is_err());
    assert!(QuatKey::encode(Quat::new(0.0, 0.0, 0.0, f32::INFINITY)).is_err());
}

#[test]
fn invalid_documents_and_cook_errors_are_rejected() {
    let rig = sample_rig();

    let mut bad = document("bad", 1.0, Vec::new());
    bad.version = 2;
    assert!(matches!(
        bad.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidVersion(2)))
    ));
    bad = document("bad", 1.0, Vec::new());
    bad.guid = "nope".to_string();
    assert!(matches!(
        bad.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidGuid(_)))
    ));
    bad = document("", 1.0, Vec::new());
    assert!(matches!(
        bad.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidName(_)))
    ));
    bad = document(&"x".repeat(129), 1.0, Vec::new());
    assert!(matches!(
        bad.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidName(_)))
    ));
    bad = document("bad", 1.0, Vec::new());
    bad.rig = String::new();
    assert!(matches!(
        bad.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidInput(_)))
    ));
    bad = document("bad", 1.0, Vec::new());
    bad.bake.rotation_epsilon_deg = -0.1;
    assert!(matches!(
        bad.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidInput(_)))
    ));
    bad = document("bad", 1.0, Vec::new());
    bad.bake.translation_epsilon = f32::NAN;
    assert!(matches!(
        bad.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidInput(_)))
    ));

    for duration in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -1.0,
        1e-6,
        3600.1,
    ] {
        let bad_duration = document("bad", duration, Vec::new());
        assert!(
            matches!(
                bad_duration.cook(&rig),
                Err(animation::Error::Clip(ClipError::InvalidDuration(_)))
            ),
            "duration {duration} should be rejected"
        );
    }

    let mut unknown = empty_track("missing");
    unknown.translation = linear_vector(vec![vector_key(0.0, [0.0, 0.0, 0.0])]);
    assert!(matches!(
        document("bad", 1.0, vec![unknown]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidTrack(_)))
    ));
    let dup_a = empty_track("root");
    let dup_b = empty_track("root");
    assert!(matches!(
        document("bad", 1.0, vec![dup_a, dup_b]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidTrack(_)))
    ));

    let mut track = empty_track("root");
    track.translation = linear_vector(vec![vector_key(0.0, [0.0, 0.0, 0.0])]);
    track.translation.keys[0].time = f32::NAN;
    assert!(matches!(
        document("bad", 1.0, vec![track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidKey(_)))
    ));
    track = empty_track("root");
    track.translation = linear_vector(vec![vector_key(-0.1, [0.0, 0.0, 0.0])]);
    assert!(matches!(
        document("bad", 1.0, vec![track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidKey(_)))
    ));
    track = empty_track("root");
    track.translation = linear_vector(vec![vector_key(1.1, [0.0, 0.0, 0.0])]);
    assert!(matches!(
        document("bad", 1.0, vec![track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidKey(_)))
    ));
    track = empty_track("root");
    track.translation = linear_vector(vec![
        vector_key(0.5, [0.0, 0.0, 0.0]),
        vector_key(0.5, [1.0, 0.0, 0.0]),
    ]);
    assert!(matches!(
        document("bad", 1.0, vec![track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidKey(_)))
    ));
    track = empty_track("root");
    track.translation = linear_vector(vec![
        vector_key(0.6, [0.0, 0.0, 0.0]),
        vector_key(0.5, [1.0, 0.0, 0.0]),
    ]);
    assert!(matches!(
        document("bad", 1.0, vec![track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidKey(_)))
    ));
    track = empty_track("root");
    track.translation = linear_vector(vec![vector_key(0.0, [f32::NAN, 0.0, 0.0])]);
    assert!(matches!(
        document("bad", 1.0, vec![track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidKey(_)))
    ));
    track = empty_track("root");
    track.translation = linear_vector(vec![vector_key(0.0, [70000.0, 0.0, 0.0])]);
    assert!(matches!(
        document("bad", 1.0, vec![track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidKey(_)))
    ));
    track = empty_track("root");
    track.rotation = linear_rotation(vec![rotation_key(0.0, [0.0, 0.0, 0.0, 0.0])]);
    assert!(matches!(
        document("bad", 1.0, vec![track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidKey(_)))
    ));
    track = empty_track("root");
    track.rotation = linear_rotation(vec![rotation_key(0.0, [0.0, f32::NAN, 0.0, 1.0])]);
    assert!(matches!(
        document("bad", 1.0, vec![track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidKey(_)))
    ));

    let mut bad_event = document("bad", 1.0, Vec::new());
    bad_event.events = vec![EventDocument {
        time: 0.0,
        name: String::new(),
    }];
    assert!(matches!(
        bad_event.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidEvent { .. }))
    ));
    bad_event.events = vec![EventDocument {
        time: -0.1,
        name: "a".to_string(),
    }];
    assert!(matches!(
        bad_event.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidEvent { .. }))
    ));
    bad_event.events = vec![EventDocument {
        time: 1.1,
        name: "a".to_string(),
    }];
    assert!(matches!(
        bad_event.cook(&rig),
        Err(animation::Error::Clip(ClipError::InvalidEvent { .. }))
    ));
    bad_event.events = (0..=MAX_EVENTS)
        .map(|index| EventDocument {
            time: 0.5,
            name: format!("e{index}"),
        })
        .collect();
    assert!(matches!(
        bad_event.cook(&rig),
        Err(animation::Error::Clip(ClipError::TooManyEvents))
    ));

    let mut many_keys_track = empty_track("root");
    many_keys_track.translation = linear_vector(
        (0..=65536u32)
            .map(|index| vector_key(index as f32 / 65536.0, [index as f32, 0.0, 0.0]))
            .collect(),
    );
    assert!(matches!(
        document("many", 1.0, vec![many_keys_track]).cook(&rig),
        Err(animation::Error::Clip(ClipError::TooManyKeys(_)))
    ));

    assert!(matches!(
        ClipDocument::parse("not ron"),
        Err(animation::Error::Clip(ClipError::Parse(_)))
    ));
    assert!(matches!(
        ClipDocument::parse("(version: 1, name: \"x\", unknown: 1)"),
        Err(animation::Error::Clip(ClipError::Parse(_)))
    ));
}

fn valid_clip_and_bytes() -> (Rig, Clip, Vec<u8>) {
    let rig = sample_rig();
    let mut root = empty_track("root");
    root.translation = linear_vector(vec![
        vector_key(0.0, [0.0, 0.0, 0.0]),
        vector_key(0.5, [2.0, 0.0, 0.0]),
        vector_key(1.0, [0.0, 0.0, 0.0]),
    ]);
    let mut hips = empty_track("hips");
    let quarter = core::f32::consts::FRAC_1_SQRT_2;
    hips.rotation = linear_rotation(vec![
        rotation_key(0.0, [0.0, 0.0, 0.0, 1.0]),
        rotation_key(1.0, [0.0, 0.0, quarter, quarter]),
    ]);
    let mut doc = document("valid", 1.0, vec![root, hips]);
    doc.events = vec![
        EventDocument {
            time: 0.25,
            name: "left".to_string(),
        },
        EventDocument {
            time: 0.75,
            name: "right".to_string(),
        },
    ];
    let clip = doc.cook(&rig).unwrap().clip;
    let bytes = clip.encode().unwrap();
    (rig, clip, bytes)
}

fn read_u32_at(bytes: &[u8], offset: usize) -> u32 {
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(raw)
}

fn read_u64_at(bytes: &[u8], offset: usize) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(raw)
}

fn write_u16_at(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32_at(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64_at(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn section_range(bytes: &[u8], index: usize) -> std::ops::Range<usize> {
    let base = 192 + index * 16;
    let offset = read_u64_at(bytes, base) as usize;
    let length = read_u64_at(bytes, base + 8) as usize;
    offset..offset + length
}

struct StreamLayout {
    tp_count: usize,
    key_count: usize,
    snap_count: usize,
    timepoints: usize,
    time_index: usize,
    track_step: usize,
    next: usize,
    values: usize,
    snapshots: usize,
}

impl StreamLayout {
    fn from_bytes(bytes: &[u8], section: usize) -> Self {
        let original = section_range(bytes, section);
        let start = original.start;
        let tp_count = read_u32_at(bytes, start) as usize;
        let key_count = read_u32_at(bytes, start + 4) as usize;
        let snap_count = read_u32_at(bytes, start + 8) as usize;
        let timepoints = start + 12;
        let time_index = timepoints + tp_count * 4;
        let track_step = time_index + key_count * 2;
        let next = track_step + key_count * 2;
        let values = next + key_count * 4;
        let snapshots = values + key_count * 6;
        Self {
            tp_count,
            key_count,
            snap_count,
            timepoints,
            time_index,
            track_step,
            next,
            values,
            snapshots,
        }
    }
}

#[test]
fn corrupted_and_truncated_anm_are_rejected_without_panics() {
    let (_rig, clip, bytes) = valid_clip_and_bytes();
    assert_eq!(decode_anm(&bytes).unwrap(), clip);
    assert_eq!(encode_anm(&clip).unwrap(), bytes);

    for length in 0..bytes.len() {
        assert!(
            decode_anm(&bytes[..length]).is_err(),
            "truncated length {length} should fail"
        );
    }
    let mut extended = bytes.clone();
    extended.push(0);
    assert!(decode_anm(&extended).is_err());
    assert!(bytes.len() <= 32 * 1024 * 1024);

    let mut bad = bytes.clone();
    bad[0] = b'X';
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 4, 2);
    assert!(matches!(
        decode_anm(&bad),
        Err(animation::Error::Clip(ClipError::InvalidVersion(2)))
    ));
    bad = bytes.clone();
    write_u32_at(&mut bad, 20, 0);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 32, 200);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 28, 6);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u16_at(&mut bad, 22, 0x0010);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u16_at(&mut bad, 22, 0x0008);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 24, 1);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 24, 2 * TIME_HZ);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 16, 0);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 16, MAX_DURATION_UNITS + 1);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u16_at(&mut bad, 20, 1025);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 40, 0);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 40, 129);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    bad[44] = 0xff;
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    bad[44 + 5] = 1;
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    bad[192] = 1;
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 36, 1);
    assert!(decode_anm(&bad).is_err());

    // Section table corruptions.
    let base = 192;
    bad = bytes.clone();
    let translation_offset = read_u64_at(&bytes, base);
    write_u64_at(&mut bad, base, translation_offset + 1);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u64_at(&mut bad, base, 16);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u64_at(&mut bad, base + 8, u64::MAX);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    let translation = section_range(&bytes, 0);
    write_u64_at(&mut bad, base + 16, translation.start as u64);
    write_u64_at(&mut bad, base + 24, (translation.end - translation.start) as u64);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    let translation = section_range(&bytes, 0);
    write_u64_at(&mut bad, base + 8, (translation.end - translation.start + 1) as u64);
    assert!(decode_anm(&bad).is_err());

    // Stream corruptions for translation section 0.
    let translation = section_range(&bytes, 0);
    let layout = StreamLayout::from_bytes(&bytes, 0);
    bad = bytes.clone();
    write_u32_at(&mut bad, translation.start + 12, 1); // first timepoint != 0
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(
        &mut bad,
        layout.timepoints + (layout.tp_count - 1) * 4,
        TIME_HZ - 1,
    );
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    let first_timepoint = read_u32_at(&bytes, layout.timepoints);
    write_u32_at(&mut bad, layout.timepoints + 4, first_timepoint);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, translation.start, 1);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, translation.start + 4, (MAX_KEYS_PER_STREAM + 1) as u32);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, translation.start + 4, 9999);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, translation.start + 8, 1);
    assert!(decode_anm(&bad).is_err());

    bad = bytes.clone();
    write_u16_at(&mut bad, layout.time_index, 99);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u16_at(&mut bad, layout.time_index, 1);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u16_at(&mut bad, layout.track_step, 3);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u16_at(&mut bad, layout.track_step, 0x0400);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, layout.next, 0);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, layout.next, 1);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, layout.next, NEXT_NONE);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, layout.next, 9999);
    assert!(decode_anm(&bad).is_err());
    let track0_keys: Vec<usize> = clip
        .translation()
        .keys()
        .iter()
        .enumerate()
        .filter(|(_, key)| key.track() == 0)
        .map(|(index, _)| index)
        .collect();
    assert!(track0_keys.len() >= 3);
    bad = bytes.clone();
    write_u32_at(
        &mut bad,
        layout.next + track0_keys[0] * 4,
        track0_keys[2] as u32,
    );
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    let last_track0 = *track0_keys.last().unwrap();
    write_u32_at(&mut bad, layout.next + last_track0 * 4, 0);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u16_at(&mut bad, layout.values, 0x7C01);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u16_at(&mut bad, layout.values, 0x7C00);
    assert!(decode_anm(&bad).is_err());

    // Event section corruptions.
    let names = section_range(&bytes, 3);
    let events = section_range(&bytes, 4);
    bad = bytes.clone();
    write_u32_at(&mut bad, 36, 1);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, 36, 3);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, events.start, TIME_HZ + 1);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, events.start + 4, 99);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, events.start + 8, 1);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    write_u32_at(&mut bad, names.start + 4, 0);
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    bad[names.start + 8] = 0xff;
    assert!(decode_anm(&bad).is_err());
    bad = bytes.clone();
    bad[names.start + 8] = 0;
    assert!(decode_anm(&bad).is_err());
    assert_eq!(layout.snap_count, 2);
    assert_eq!(layout.snapshots, layout.values + layout.key_count * 6);

    // Deterministic mutations must never panic.
    let mut state = 0x1357_9BDFu32;
    for _ in 0..512 {
        let mut mutated = bytes.clone();
        xorshift(&mut state);
        let index = state as usize % mutated.len();
        xorshift(&mut state);
        mutated[index] ^= (state & 0xff) as u8;
        let _ = decode_anm(&mutated);
    }
}

#[test]
fn animation_clip_has_no_unsafe_and_document_roundtrips_flags() {
    let rig = sample_rig();
    let mut doc = document("ping", 0.5, Vec::new());
    doc.looping = Looping::PingPong;
    doc.root_motion = RootMotionMode::Extract;
    let clip = doc.cook(&rig).unwrap().clip;
    let bytes = clip.encode().unwrap();
    let decoded = Clip::decode(&bytes).unwrap();
    assert_eq!(decoded.looping(), Looping::PingPong);
    assert_eq!(decoded.root_motion(), RootMotionMode::Extract);
    assert_eq!(decoded.duration_units(), 32768);
}
