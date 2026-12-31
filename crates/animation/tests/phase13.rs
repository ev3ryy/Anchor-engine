use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use animation::{
    AimIk, AnimationCommand, BakeDocument, BlendContext, ChannelDocument, Clip, ClipDocument,
    ClipError, Error, EventDocument, IkConstraint, InterpolationDocument, JointMask, LayerRef,
    Looping, Mat4, MAX_COOKED_CLIP_BYTES, MAX_EVENTS, MAX_KEYS_PER_STREAM, MAX_TIMEPOINTS, Pose,
    Quat, RangePlan, Rig, RigJoint, RootMotionDelta, RootMotionMode, RotationChannelDocument,
    RotationKeyDocument, Runtime, SamplingCache, SceneDescriptor, SkinPalette, SkinVertex,
    TrackDocument, Transform, TwoBoneIk, Vec3, VectorChannelDocument, VectorKeyDocument,
    WeightedLayer, apply_ik_constraint, clip_root_motion_delta, compose_root_motion,
    decode_anm, local_to_model, skin_normal, skin_position,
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

const Q_ID: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const Q_Y90: [f32; 4] = [0.0, 0.707_106_77, 0.0, 0.707_106_77];
const Q_Z90: [f32; 4] = [0.0, 0.0, 0.707_106_77, 0.707_106_77];
const Q_DIAG: [f32; 4] = [0.5, 0.5, 0.5, 0.5];
const GUID: &str = "11111111-1111-4111-8111-111111111111";

fn xorshift(state: &mut u32) -> u32 {
    let mut value = *state;
    value ^= value << 13;
    value ^= value >> 17;
    value ^= value << 5;
    *state = value;
    value
}

fn hash_u32s(values: &[u32]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for value in values {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn hash_parts(parts: &[u64]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for part in parts {
        for byte in part.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn push_f32(bits: &mut Vec<u32>, value: f32) {
    bits.push(value.to_bits());
}

fn push_vec3(bits: &mut Vec<u32>, value: Vec3) {
    push_f32(bits, value.x);
    push_f32(bits, value.y);
    push_f32(bits, value.z);
}

fn push_quat(bits: &mut Vec<u32>, value: Quat) {
    push_f32(bits, value.x);
    push_f32(bits, value.y);
    push_f32(bits, value.z);
    push_f32(bits, value.w);
}

fn push_transform(bits: &mut Vec<u32>, value: Transform) {
    push_vec3(bits, value.translation);
    push_quat(bits, value.rotation);
    push_vec3(bits, value.scale);
}

fn push_pose_bits(bits: &mut Vec<u32>, pose: &Pose) {
    for block in pose.blocks() {
        for lane in 0..4 {
            push_transform(bits, block.lane(lane));
        }
    }
}

fn push_mat4(bits: &mut Vec<u32>, matrix: Mat4) {
    for col in matrix.cols {
        for value in col {
            push_f32(bits, value);
        }
    }
}

fn orders(shard_count: usize) -> Vec<(String, Vec<usize>)> {
    let forward: Vec<usize> = (0..shard_count).collect();
    let mut reverse = forward.clone();
    reverse.reverse();
    let mut shuffled = forward.clone();
    let mut seed = 0x9E37_79B9u32 ^ (shard_count as u32).wrapping_mul(0x85EB_CA6B);
    for index in (1..shuffled.len()).rev() {
        let swap = (xorshift(&mut seed) as usize) % (index + 1);
        shuffled.swap(index, swap);
    }
    vec![
        ("forward".to_string(), forward),
        ("reverse".to_string(), reverse),
        ("shuffled".to_string(), shuffled),
    ]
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

fn step_vector_channel(keys: Vec<(f32, [f32; 3])>) -> VectorChannelDocument {
    ChannelDocument {
        interpolation: InterpolationDocument::Step,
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

fn track(
    joint: &str,
    translation: VectorChannelDocument,
    rotation: RotationChannelDocument,
    scale: VectorChannelDocument,
) -> TrackDocument {
    TrackDocument {
        joint: joint.to_string(),
        translation,
        rotation,
        scale,
    }
}

fn document(
    name: &str,
    duration: f32,
    looping: Looping,
    root_motion: RootMotionMode,
    additive: bool,
    events: Vec<EventDocument>,
    tracks: Vec<TrackDocument>,
) -> ClipDocument {
    ClipDocument {
        version: 1,
        guid: GUID.to_string(),
        name: name.to_string(),
        rig: "fixture.rig.ron".to_string(),
        duration,
        looping,
        root_motion,
        additive,
        additive_reference: None,
        bake: BakeDocument::default(),
        events,
        tracks,
    }
}

fn joint(name: &str, parent: Option<&str>, rest: Transform) -> RigJoint {
    RigJoint {
        name: name.to_string(),
        parent: parent.map(str::to_string),
        rest,
    }
}

fn matrix_rig(joint_count: usize) -> Arc<Rig> {
    let mut joints = Vec::with_capacity(joint_count);
    joints.push(joint("j0", None, Transform::IDENTITY));
    for index in 1..joint_count {
        let value = index as f32;
        let rotation = match index % 4 {
            0 => Quat::IDENTITY,
            1 => Quat::new(Q_Y90[0], Q_Y90[1], Q_Y90[2], Q_Y90[3]),
            2 => Quat::new(Q_DIAG[0], Q_DIAG[1], Q_DIAG[2], Q_DIAG[3]),
            _ => Quat::new(Q_Z90[0], Q_Z90[1], Q_Z90[2], Q_Z90[3]),
        };
        joints.push(joint(
            &format!("j{index}"),
            Some("j0"),
            Transform {
                translation: Vec3::new(0.1 * value, 1.0 + 0.05 * value, -0.03 * value),
                rotation,
                scale: Vec3::new(1.0 + 0.01 * value, 1.0 - 0.005 * value, 1.0 + 0.015 * value),
            },
        ));
    }
    Arc::new(Rig::from_joints("fixture", joints).unwrap())
}

fn rich_clip(rig: &Rig) -> Clip {
    let mut tracks = Vec::new();
    for index in 1..rig.joint_count() {
        let value = index as f32;
        let mut translation = vector_channel(vec![
            (0.0, [0.0, 1.0, 0.0]),
            (0.1 + 0.01 * value, [0.4 * value, 1.2, -0.2]),
            (0.3, [-0.3, 0.8 + 0.05 * value, 0.5]),
            (0.5, [0.0, 1.0, 0.0]),
        ]);
        if index == 1 {
            translation = step_vector_channel(vec![
                (0.0, [0.0, 1.0, 0.0]),
                (0.1, [0.5, 1.4, -0.3]),
                (0.3, [-0.2, 0.9, 0.4]),
                (0.5, [0.0, 1.0, 0.0]),
            ]);
        }
        let rotation = rotation_channel(vec![
            (0.0, Q_ID),
            (0.05 + 0.02 * value, if index % 2 == 0 { Q_Y90 } else { Q_Z90 }),
            (0.3, Q_DIAG),
            (0.5, Q_ID),
        ]);
        let scale = vector_channel(vec![
            (0.0, [1.0, 1.0, 1.0]),
            (0.2 + 0.01 * value, [1.1, 0.9, 1.05]),
            (0.5, [1.0, 1.0, 1.0]),
        ]);
        tracks.push(track(
            &format!("j{index}"),
            translation,
            rotation,
            scale,
        ));
    }
    let events = vec![
        EventDocument {
            time: 0.0,
            name: "start".to_string(),
        },
        EventDocument {
            time: 0.1,
            name: "early".to_string(),
        },
        EventDocument {
            time: 0.25,
            name: "mid".to_string(),
        },
        EventDocument {
            time: 0.5,
            name: "end".to_string(),
        },
    ];
    document("rich", 0.5, Looping::Loop, RootMotionMode::None, false, events, tracks)
        .cook(rig)
        .unwrap()
        .clip
}

fn root_clip(rig: &Rig) -> Clip {
    let tracks = vec![
        track(
            "j0",
            vector_channel(vec![
                (0.0, [0.0, 0.0, 0.0]),
                (0.25, [0.4, 0.1, 0.2]),
                (0.5, [1.0, 0.0, 0.5]),
            ]),
            rotation_channel(vec![(0.0, Q_ID), (0.25, Q_Y90), (0.5, Q_Z90)]),
            VectorChannelDocument::default(),
        ),
        track(
            "j2",
            vector_channel(vec![(0.0, [0.1, 1.0, 0.0]), (0.5, [0.1, 2.0, 0.3])]),
            RotationChannelDocument::default(),
            VectorChannelDocument::default(),
        ),
    ];
    document(
        "root_motion",
        0.5,
        Looping::Loop,
        RootMotionMode::Extract,
        false,
        Vec::new(),
        tracks,
    )
    .cook(rig)
    .unwrap()
    .clip
}

fn poser(count: usize, make: impl Fn(usize) -> Transform) -> Pose {
    let mut pose = Pose::new(count);
    for index in 0..count {
        pose.set_joint(index, make(index));
    }
    pose
}

// ---------------------------------------------------------------------------
// Determinism matrix fixtures
// ---------------------------------------------------------------------------

fn sampling_matrix(clip: &Clip, max_shards: usize, order: &[usize]) -> (u64, Vec<u32>) {
    let joint_count = clip.joint_count();
    let block_count = joint_count.div_ceil(4);
    let plan = RangePlan::new(block_count, max_shards);
    let duration = clip.duration_units();
    let times = [
        0,
        1,
        duration / 7,
        duration / 3,
        duration / 2,
        duration - 1,
        duration,
        duration / 5,
        duration / 2,
        13,
        duration,
    ];
    let mut cache = SamplingCache::new();
    let mut out = Pose::new(joint_count);
    let mut bits = Vec::new();
    for time in times {
        let time = time.min(duration);
        cache.begin_sample(clip, time).unwrap();
        for &shard in order {
            if let Some(range) = plan.range(shard) {
                cache
                    .sample_block_range(clip, time, range, &mut out)
                    .unwrap();
            }
        }
        push_pose_bits(&mut bits, &out);
    }
    (hash_u32s(&bits), bits)
}

fn blend_matrix(
    rig: &Rig,
    layers: &[WeightedLayer<'_>],
    max_shards: usize,
    order: &[usize],
) -> (u64, Vec<u32>) {
    let plan = RangePlan::new(rig.joint_count().div_ceil(4), max_shards);
    let mut context = BlendContext::from_rig(rig);
    let mut out = Pose::new(rig.joint_count());
    for &shard in order {
        if let Some(range) = plan.range(shard) {
            context.run_block_range(layers, range, &mut out).unwrap();
        }
    }
    let mut bits = Vec::new();
    push_pose_bits(&mut bits, &out);
    (hash_u32s(&bits), bits)
}

fn ik_rig() -> Arc<Rig> {
    let mut joints = vec![joint("root", None, Transform::IDENTITY)];
    for chain in 0..4 {
        let start = format!("chain{chain}_start");
        let mid = format!("chain{chain}_mid");
        let end = format!("chain{chain}_end");
        joints.push(joint(
            &start,
            Some("root"),
            Transform {
                translation: Vec3::new(2.0 * chain as f32, 1.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        ));
        joints.push(joint(
            &mid,
            Some(&start),
            Transform {
                translation: Vec3::new(0.0, 1.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        ));
        joints.push(joint(
            &end,
            Some(&mid),
            Transform {
                translation: Vec3::new(0.0, 1.0, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        ));
    }
    joints.push(joint(
        "aim",
        Some("root"),
        Transform {
            translation: Vec3::new(0.0, 3.0, 0.0),
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        },
    ));
    Arc::new(Rig::from_joints("ik_fixture", joints).unwrap())
}

fn ik_constraints() -> Vec<IkConstraint> {
    let mut constraints = Vec::new();
    for chain in 0..4usize {
        let base = 1 + chain * 3;
        let start = (base as u16, (base + 1) as u16, (base + 2) as u16);
        let target = Vec3::new(2.0 * chain as f32 + 0.3, 2.2, 0.5);
        constraints.push(IkConstraint::TwoBone(TwoBoneIk {
            start: start.0,
            mid: start.1,
            end: start.2,
            target,
            pole: Vec3::new(0.0, 0.0, 1.0),
            mid_axis: Vec3::X,
            soften: if chain % 2 == 0 { 1.0 } else { 0.5 },
            twist: 0.1 * chain as f32,
            weight: 0.85,
        }));
    }
    let aim = AimIk {
        joint: 13,
        forward: Vec3::new(0.0, 0.0, -1.0),
        offset: Vec3::new(0.0, 0.1, -0.2),
        target: Vec3::new(0.8, 4.0, -1.5),
        up: Vec3::Y,
        pole: Vec3::X,
        twist: 0.25,
        weight: 0.9,
    };
    constraints.push(IkConstraint::Aim(aim));
    constraints
}

fn ik_matrix(
    rig: &Rig,
    constraints: &[IkConstraint],
    max_shards: usize,
    order: &[usize],
) -> (u64, Vec<u32>) {
    let plan = RangePlan::new(constraints.len(), max_shards);
    let mut pose = Pose::from_rest(rig);
    let mut models = rig.rest_model_matrices();
    local_to_model(rig, &pose, Mat4::IDENTITY, &mut models).unwrap();
    let mut reached = vec![false; constraints.len()];
    for &shard in order {
        if let Some(range) = plan.range(shard) {
            for index in range {
                let report = apply_ik_constraint(rig, &mut pose, &mut models, &constraints[index])
                    .unwrap();
                reached[index] = report.reached;
            }
        }
    }
    let mut bits = Vec::new();
    push_pose_bits(&mut bits, &pose);
    for model in &models {
        push_mat4(&mut bits, *model);
    }
    for flag in reached {
        bits.push(u32::from(flag));
    }
    (hash_u32s(&bits), bits)
}

struct SkinningFixture {
    palette: SkinPalette,
    vertices: Vec<SkinVertex>,
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
}

fn skinning_fixture(rig: &Rig) -> SkinningFixture {
    let joint_count = rig.joint_count();
    let pose = poser(joint_count, |index| {
        let value = index as f32;
        Transform {
            translation: Vec3::new(0.05 * value, 0.1 * value, -0.02 * value),
            rotation: Quat::new(Q_Y90[0], Q_Y90[1], Q_Y90[2], Q_Y90[3]),
            scale: Vec3::new(1.0, 1.0, 1.0),
        }
    });
    let mut models = vec![Mat4::IDENTITY; joint_count];
    local_to_model(rig, &pose, Mat4::IDENTITY, &mut models).unwrap();
    let mut palette = SkinPalette::new(joint_count);
    palette.compute(rig, &models).unwrap();
    let weight_patterns = [
        [255u8, 0, 0, 0],
        [128, 127, 0, 0],
        [90, 80, 50, 35],
        [60, 60, 60, 75],
        [1, 254, 0, 0],
        [200, 30, 20, 5],
    ];
    let vertex_count = 97usize;
    let mut vertices = Vec::with_capacity(vertex_count);
    let mut positions = Vec::with_capacity(vertex_count);
    let mut normals = Vec::with_capacity(vertex_count);
    for index in 0..vertex_count {
        let weights = weight_patterns[index % weight_patterns.len()];
        let empty = |slot: usize| weights[slot] == 0;
        let joints = [
            if empty(0) { 0 } else { (index * 3) % joint_count as usize } as u16,
            if empty(1) { 0 } else { (index * 5 + 1) % joint_count as usize } as u16,
            if empty(2) { 0 } else { (index * 7 + 2) % joint_count as usize } as u16,
            if empty(3) { 0 } else { (index * 11 + 3) % joint_count as usize } as u16,
        ];
        vertices.push(SkinVertex { joints, weights });
        let value = index as f32;
        positions.push(Vec3::new(0.01 * value, 1.0 + 0.02 * value, -0.5 + 0.03 * value));
        normals.push(Vec3::new(0.1 * value - 0.3, 0.6 + 0.01 * value, 0.2 - 0.005 * value));
    }
    SkinningFixture {
        palette,
        vertices,
        positions,
        normals,
    }
}

fn skinning_matrix(fixture: &SkinningFixture, max_shards: usize, order: &[usize]) -> (u64, Vec<u32>) {
    let plan = RangePlan::new(fixture.vertices.len(), max_shards);
    let mut output = vec![[0u32; 6]; fixture.vertices.len()];
    for &shard in order {
        if let Some(range) = plan.range(shard) {
            for index in range {
                let position = skin_position(
                    &fixture.palette,
                    &fixture.vertices[index],
                    fixture.positions[index],
                );
                let normal = skin_normal(
                    &fixture.palette,
                    &fixture.vertices[index],
                    fixture.normals[index],
                );
                output[index] = [
                    position.x.to_bits(),
                    position.y.to_bits(),
                    position.z.to_bits(),
                    normal.x.to_bits(),
                    normal.y.to_bits(),
                    normal.z.to_bits(),
                ];
            }
        }
    }
    let bits: Vec<u32> = output.into_iter().flatten().collect();
    (hash_u32s(&bits), bits)
}

#[derive(Clone, Copy)]
struct RootJob {
    looping: Looping,
    start: i64,
    step: i64,
    ticks: usize,
}

fn root_jobs() -> Vec<RootJob> {
    vec![
        RootJob {
            looping: Looping::Loop,
            start: 0,
            step: 1024,
            ticks: 40,
        },
        RootJob {
            looping: Looping::Loop,
            start: 32_768,
            step: -1024,
            ticks: 40,
        },
        RootJob {
            looping: Looping::PingPong,
            start: 0,
            step: 1024,
            ticks: 70,
        },
        RootJob {
            looping: Looping::PingPong,
            start: 30_000,
            step: -1024,
            ticks: 55,
        },
        RootJob {
            looping: Looping::Once,
            start: 0,
            step: 1024,
            ticks: 45,
        },
        RootJob {
            looping: Looping::Once,
            start: 32_768,
            step: -1024,
            ticks: 45,
        },
        RootJob {
            looping: Looping::Loop,
            start: 1234,
            step: 341,
            ticks: 60,
        },
        RootJob {
            looping: Looping::Loop,
            start: 1234,
            step: 343,
            ticks: 60,
        },
        RootJob {
            looping: Looping::PingPong,
            start: 65_536,
            step: 777,
            ticks: 50,
        },
    ]
}

fn root_motion_matrix(
    clip: &Clip,
    jobs: &[RootJob],
    max_shards: usize,
    order: &[usize],
) -> (u64, Vec<u32>) {
    let plan = RangePlan::new(jobs.len(), max_shards);
    let mut output = vec![[0u32; 7]; jobs.len()];
    for &shard in order {
        if let Some(range) = plan.range(shard) {
            for index in range {
                let job = jobs[index];
                let mut total = RootMotionDelta::IDENTITY;
                let mut position = job.start;
                for _ in 0..job.ticks {
                    let next = position + job.step;
                    let delta = clip_root_motion_delta(clip, job.looping, position, next);
                    total = compose_root_motion(total, delta);
                    position = next;
                }
                output[index] = [
                    total.translation.x.to_bits(),
                    total.translation.y.to_bits(),
                    total.translation.z.to_bits(),
                    total.rotation.x.to_bits(),
                    total.rotation.y.to_bits(),
                    total.rotation.z.to_bits(),
                    total.rotation.w.to_bits(),
                ];
            }
        }
    }
    let bits: Vec<u32> = output.into_iter().flatten().collect();
    (hash_u32s(&bits), bits)
}

// ---------------------------------------------------------------------------
// Runtime fixture
// ---------------------------------------------------------------------------

fn runtime_base_clip(rig: &Rig) -> Arc<Clip> {
    let tracks = vec![
        track(
            "chain1_mid",
            vector_channel(vec![
                (0.0, [0.0, 1.0, 0.0]),
                (0.25, [0.4, 1.3, -0.2]),
                (0.5, [0.0, 1.0, 0.0]),
            ]),
            rotation_channel(vec![(0.0, Q_ID), (0.25, Q_Y90), (0.5, Q_ID)]),
            vector_channel(vec![(0.0, [1.0, 1.0, 1.0]), (0.25, [1.2, 0.9, 1.0]), (0.5, [1.0, 1.0, 1.0])]),
        ),
        track(
            "aim",
            vector_channel(vec![(0.0, [0.0, 3.0, 0.0]), (0.5, [0.0, 3.2, 0.0])]),
            rotation_channel(vec![(0.0, Q_ID), (0.3, Q_DIAG), (0.5, Q_ID)]),
            VectorChannelDocument::default(),
        ),
    ];
    Arc::new(
        document(
            "base",
            0.5,
            Looping::Loop,
            RootMotionMode::None,
            false,
            vec![
                EventDocument {
                    time: 0.0,
                    name: "start".to_string(),
                },
                EventDocument {
                    time: 0.25,
                    name: "mid".to_string(),
                },
                EventDocument {
                    time: 0.5,
                    name: "end".to_string(),
                },
            ],
            tracks,
        )
        .cook(rig)
        .unwrap()
        .clip,
    )
}

fn runtime_root_clip(rig: &Rig) -> Arc<Clip> {
    let tracks = vec![
        track(
            "root",
            vector_channel(vec![(0.0, [0.0, 0.0, 0.0]), (0.5, [0.0, 0.0, 1.0])]),
            rotation_channel(vec![(0.0, Q_ID), (0.5, Q_Y90)]),
            VectorChannelDocument::default(),
        ),
        track(
            "chain2_mid",
            vector_channel(vec![(0.0, [0.0, 1.0, 0.0]), (0.5, [0.2, 1.5, 0.0])]),
            RotationChannelDocument::default(),
            VectorChannelDocument::default(),
        ),
    ];
    Arc::new(
        document(
            "root",
            0.5,
            Looping::Loop,
            RootMotionMode::Extract,
            false,
            Vec::new(),
            tracks,
        )
        .cook(rig)
        .unwrap()
        .clip,
    )
}

fn runtime_additive_clip(rig: &Rig) -> Arc<Clip> {
    let tracks = vec![track(
        "chain3_mid",
        vector_channel(vec![
            (0.0, [0.0, 0.0, 0.0]),
            (0.25, [0.1, -0.1, 0.05]),
            (0.5, [0.0, 0.0, 0.0]),
        ]),
        rotation_channel(vec![(0.0, Q_ID), (0.25, Q_Z90), (0.5, Q_ID)]),
        vector_channel(vec![
            (0.0, [1.0, 1.0, 1.0]),
            (0.25, [1.04, 0.98, 1.01]),
            (0.5, [1.0, 1.0, 1.0]),
        ]),
    )];
    Arc::new(
        document(
            "additive",
            0.5,
            Looping::Loop,
            RootMotionMode::None,
            true,
            Vec::new(),
            tracks,
        )
        .cook(rig)
        .unwrap()
        .clip,
    )
}

fn matrix_named(rig: &Rig, name: &str) -> usize {
    rig.find_joint(name).unwrap()
}

fn runtime_fixture() -> (Arc<Rig>, Arc<Clip>, Arc<Clip>, Arc<Clip>) {
    let rig = ik_rig();
    let base = runtime_base_clip(&rig);
    let root = runtime_root_clip(&rig);
    let additive = runtime_additive_clip(&rig);
    (rig, base, root, additive)
}

fn runtime_sequence(
    max_shards: usize,
    order: &[usize],
) -> (u64, u64, u64, Vec<u32>) {
    let (rig, base, root, additive) = runtime_fixture();
    let joint_count = rig.joint_count();
    let mut runtime = Runtime::with_capacity(16);
    let rig_handle = runtime.register_rig(Arc::clone(&rig));
    let base_handle = runtime.register_clip(base);
    let root_handle = runtime.register_clip(root);
    let additive_handle = runtime.register_clip(additive);
    let mask_values: Vec<f32> = (0..joint_count).map(|index| (index % 5) as f32 * 0.25).collect();
    let mask_handle = runtime.register_mask(JointMask::from_f32(&mask_values).unwrap());
    let aim_joint = matrix_named(&rig, "aim") as u16;
    let entity_count = 11usize;
    let mut descriptors = Vec::with_capacity(entity_count);
    for index in 0..entity_count {
        let handle = if index % 3 == 0 { root_handle } else { base_handle };
        let mut descriptor = SceneDescriptor::new(1000 + index as u64, Some(rig_handle), Some(handle))
            .with_speed(if index % 4 == 0 {
                0.5
            } else if index == 5 {
                1.0 / 3.0
            } else {
                1.0
            })
            .with_looping(Some(Looping::Loop))
            .with_world(Mat4::IDENTITY);
        if index % 3 == 0 {
            descriptor = descriptor.with_root_motion(RootMotionMode::Extract);
        }
        descriptors.push(descriptor);
    }
    runtime.sync_scene(&descriptors);
    let ids: Vec<_> = (0..entity_count)
        .map(|index| runtime.instance_id_for_entity(1000 + index as u64).unwrap())
        .collect();
    let two_bone = IkConstraint::TwoBone(TwoBoneIk {
        start: matrix_named(&rig, "chain0_start") as u16,
        mid: matrix_named(&rig, "chain0_mid") as u16,
        end: matrix_named(&rig, "chain0_end") as u16,
        target: Vec3::new(0.4, 2.2, 0.5),
        pole: Vec3::new(0.0, 0.0, 1.0),
        mid_axis: Vec3::X,
        soften: 0.7,
        twist: 0.2,
        weight: 0.9,
    });
    let aim_goal = IkConstraint::Aim(AimIk {
        joint: aim_joint,
        forward: Vec3::new(0.0, 0.0, -1.0),
        offset: Vec3::new(0.0, 0.1, -0.2),
        target: Vec3::new(0.6, 3.8, -1.2),
        up: Vec3::Y,
        pole: Vec3::X,
        twist: 0.1,
        weight: 0.8,
    });
    let mut tick_hashes = Vec::new();
    for tick in 0..48u64 {
        match tick {
            2 => {
                runtime
                    .queue_command(AnimationCommand::CrossFade {
                        instance: ids[0],
                        clip: base_handle,
                        duration_ticks: 12,
                        looping: Some(Looping::Loop),
                        speed: 1.0,
                    })
                    .unwrap();
            }
            3 => {
                runtime
                    .queue_command(AnimationCommand::AddAdditive {
                        instance: ids[1],
                        clip: additive_handle,
                        weight: 0.6,
                        mask: Some(mask_handle),
                        looping: Some(Looping::Loop),
                        speed: 1.0,
                        tag: 7,
                    })
                    .unwrap();
            }
            4 => {
                runtime
                    .queue_command(AnimationCommand::SetIkGoal {
                        instance: ids[2],
                        goal: two_bone,
                    })
                    .unwrap();
            }
            5 => {
                runtime
                    .queue_command(AnimationCommand::SetIkGoal {
                        instance: ids[3],
                        goal: aim_goal,
                    })
                    .unwrap();
            }
            6 => {
                runtime
                    .queue_command(AnimationCommand::SetSpeed {
                        instance: ids[4],
                        speed: 0.5,
                    })
                    .unwrap();
            }
            8 => {
                runtime
                    .queue_command(AnimationCommand::Pause {
                        instance: ids[5],
                        paused: true,
                    })
                    .unwrap();
            }
            9 => {
                runtime
                    .queue_command(AnimationCommand::Pause {
                        instance: ids[5],
                        paused: false,
                    })
                    .unwrap();
            }
            10 => {
                runtime
                    .queue_command(AnimationCommand::SetLayerMask {
                        instance: ids[2],
                        layer: LayerRef::Normal(0),
                        mask: Some(mask_handle),
                    })
                    .unwrap();
            }
            12 => {
                runtime
                    .queue_command(AnimationCommand::SetWeight {
                        instance: ids[1],
                        layer: LayerRef::Additive(0),
                        weight: -0.25,
                    })
                    .unwrap();
            }
            14 => {
                runtime
                    .queue_command(AnimationCommand::ClearIkGoal {
                        instance: ids[2],
                        joint: two_bone.joint(),
                    })
                    .unwrap();
            }
            16 => {
                runtime
                    .queue_command(AnimationCommand::ClearTaggedAdditive {
                        instance: ids[1],
                        tag: 7,
                    })
                    .unwrap();
            }
            20 => {
                runtime
                    .queue_command(AnimationCommand::CrossFade {
                        instance: ids[6],
                        clip: root_handle,
                        duration_ticks: 8,
                        looping: Some(Looping::Loop),
                        speed: 1.0,
                    })
                    .unwrap();
            }
            _ => {}
        }
        runtime
            .step_tick_with_order(tick, max_shards, order)
            .unwrap();
        runtime.prepare_render((tick % 16) as f32 / 16.0);
        tick_hashes.push(runtime.state_hash());
    }
    let tick_hash = hash_parts(&tick_hashes);
    let state_hash = runtime.state_hash();
    let mut render_bits = Vec::new();
    let mut pose_bits = Vec::new();
    let count = runtime.active_count();
    for position in 0..count {
        let Some(id) = runtime.active_instance_id(position) else {
            continue;
        };
        let Some(instance) = runtime.instance(id) else {
            continue;
        };
        push_pose_bits(&mut pose_bits, instance.local_pose());
        push_pose_bits(&mut render_bits, instance.render_pose());
        for entry in instance.render_palette().entries() {
            push_mat4(&mut render_bits, entry.skin);
            push_mat4(&mut render_bits, entry.normal);
        }
    }
    let render_hash = hash_parts(&[hash_u32s(&render_bits), hash_u32s(&pose_bits)]);
    (state_hash, tick_hash, render_hash, pose_bits)
}

fn golden_values() -> [(&'static str, u64); 6] {
    let rig = matrix_rig(11);
    let clip = rich_clip(&rig);
    let sampling_plan = RangePlan::new(rig.joint_count().div_ceil(4), 3);
    let sampling_order: Vec<usize> = (0..sampling_plan.shard_count()).collect();
    let sampling = sampling_matrix(&clip, 3, &sampling_order).0;

    let base = poser(rig.joint_count(), |index| {
        let value = index as f32;
        Transform {
            translation: Vec3::new(value, 1.0, -value),
            rotation: Quat::new(Q_Y90[0], Q_Y90[1], Q_Y90[2], Q_Y90[3]),
            scale: Vec3::new(1.1, 0.9, 1.05),
        }
    });
    let second = poser(rig.joint_count(), |index| {
        let value = index as f32;
        Transform {
            translation: Vec3::new(-value, 2.0 + value, 0.5),
            rotation: Quat::new(Q_Z90[0], Q_Z90[1], Q_Z90[2], Q_Z90[3]),
            scale: Vec3::new(0.95, 1.2, 1.0),
        }
    });
    let additive = poser(rig.joint_count(), |index| {
        let value = index as f32;
        Transform {
            translation: Vec3::new(0.25 * value, -0.5, 1.0),
            rotation: Quat::new(Q_DIAG[0], Q_DIAG[1], Q_DIAG[2], Q_DIAG[3]),
            scale: Vec3::new(1.1, 0.95, 1.05),
        }
    });
    let mask_values: Vec<f32> = (0..rig.joint_count()).map(|index| (index % 3) as f32 * 0.5).collect();
    let mask = JointMask::from_f32(&mask_values).unwrap();
    let layers = [
        WeightedLayer::new(&base, 0.7),
        WeightedLayer::with_mask(&second, 0.4, &mask),
        WeightedLayer::additive(&additive, 0.6),
    ];
    let blend_plan = RangePlan::new(rig.joint_count().div_ceil(4), 2);
    let blend_order: Vec<usize> = (0..blend_plan.shard_count()).collect();
    let blend = blend_matrix(&rig, &layers, 2, &blend_order).0;

    let ik_rig = ik_rig();
    let constraints = ik_constraints();
    let ik_plan = RangePlan::new(constraints.len(), 2);
    let ik_order: Vec<usize> = (0..ik_plan.shard_count()).collect();
    let ik = ik_matrix(&ik_rig, &constraints, 2, &ik_order).0;

    let fixture = skinning_fixture(&rig);
    let skin_plan = RangePlan::new(fixture.vertices.len(), 3);
    let skin_order: Vec<usize> = (0..skin_plan.shard_count()).collect();
    let skin = skinning_matrix(&fixture, 3, &skin_order).0;

    let root_clip = root_clip(&rig);
    let jobs = root_jobs();
    let root_plan = RangePlan::new(jobs.len(), 3);
    let root_order: Vec<usize> = (0..root_plan.shard_count()).collect();
    let root_motion = root_motion_matrix(&root_clip, &jobs, 3, &root_order).0;

    let runtime_order: Vec<usize> = (0..3).collect();
    let (state_hash, tick_hash, render_hash, _) = runtime_sequence(3, &runtime_order);
    let runtime_hash = hash_parts(&[state_hash, tick_hash, render_hash]);
    [
        ("sampling", sampling),
        ("blend", blend),
        ("ik", ik),
        ("skinning", skin),
        ("root_motion", root_motion),
        ("runtime", runtime_hash),
    ]
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn determinism_matrix_sampling_blend_ik_skinning_root_motion() {
    let rig = matrix_rig(11);
    let clip = rich_clip(&rig);
    let block_count = rig.joint_count().div_ceil(4);
    let sampling_reference = {
        let plan = RangePlan::new(block_count, 1);
        let order: Vec<usize> = (0..plan.shard_count()).collect();
        sampling_matrix(&clip, 1, &order)
    };
    for max_shards in [1usize, 2, 3, 7] {
        let plan = RangePlan::new(block_count, max_shards);
        for (name, order) in orders(plan.shard_count()) {
            let (hash, bits) = sampling_matrix(&clip, max_shards, &order);
            assert_eq!(bits, sampling_reference.1, "sampling max_shards {max_shards} {name}");
            assert_eq!(hash, sampling_reference.0, "sampling hash max_shards {max_shards} {name}");
        }
    }

    let base = poser(rig.joint_count(), |index| {
        let value = index as f32;
        Transform {
            translation: Vec3::new(value, 1.0, -value),
            rotation: Quat::new(Q_Y90[0], Q_Y90[1], Q_Y90[2], Q_Y90[3]),
            scale: Vec3::new(1.1, 0.9, 1.05),
        }
    });
    let second = poser(rig.joint_count(), |index| {
        let value = index as f32;
        Transform {
            translation: Vec3::new(-value, 2.0 + value, 0.5),
            rotation: Quat::new(Q_Z90[0], Q_Z90[1], Q_Z90[2], Q_Z90[3]),
            scale: Vec3::new(0.95, 1.2, 1.0),
        }
    });
    let additive = poser(rig.joint_count(), |index| {
        let value = index as f32;
        Transform {
            translation: Vec3::new(0.25 * value, -0.5, 1.0),
            rotation: Quat::new(Q_DIAG[0], Q_DIAG[1], Q_DIAG[2], Q_DIAG[3]),
            scale: Vec3::new(1.1, 0.95, 1.05),
        }
    });
    let mask_values: Vec<f32> = (0..rig.joint_count()).map(|index| (index % 3) as f32 * 0.5).collect();
    let mask = JointMask::from_f32(&mask_values).unwrap();
    let layers = [
        WeightedLayer::new(&base, 0.7),
        WeightedLayer::with_mask(&second, 0.4, &mask),
        WeightedLayer::additive(&additive, 0.6),
    ];
    let blend_reference = {
        let plan = RangePlan::new(block_count, 1);
        let order: Vec<usize> = (0..plan.shard_count()).collect();
        blend_matrix(&rig, &layers, 1, &order)
    };
    for max_shards in [1usize, 2, 3, 7] {
        let plan = RangePlan::new(block_count, max_shards);
        for (name, order) in orders(plan.shard_count()) {
            let (hash, bits) = blend_matrix(&rig, &layers, max_shards, &order);
            assert_eq!(bits, blend_reference.1, "blend max_shards {max_shards} {name}");
            assert_eq!(hash, blend_reference.0, "blend hash max_shards {max_shards} {name}");
        }
    }

    let ik_rig = ik_rig();
    let constraints = ik_constraints();
    let ik_reference = {
        let plan = RangePlan::new(constraints.len(), 1);
        let order: Vec<usize> = (0..plan.shard_count()).collect();
        ik_matrix(&ik_rig, &constraints, 1, &order)
    };
    for max_shards in [1usize, 2, 3, 7] {
        let plan = RangePlan::new(constraints.len(), max_shards);
        for (name, order) in orders(plan.shard_count()) {
            let (hash, bits) = ik_matrix(&ik_rig, &constraints, max_shards, &order);
            assert_eq!(bits, ik_reference.1, "ik max_shards {max_shards} {name}");
            assert_eq!(hash, ik_reference.0, "ik hash max_shards {max_shards} {name}");
        }
    }

    let skinning = skinning_fixture(&rig);
    let skin_reference = {
        let plan = RangePlan::new(skinning.vertices.len(), 1);
        let order: Vec<usize> = (0..plan.shard_count()).collect();
        skinning_matrix(&skinning, 1, &order)
    };
    for max_shards in [1usize, 2, 3, 7] {
        let plan = RangePlan::new(skinning.vertices.len(), max_shards);
        for (name, order) in orders(plan.shard_count()) {
            let (hash, bits) = skinning_matrix(&skinning, max_shards, &order);
            assert_eq!(bits, skin_reference.1, "skinning max_shards {max_shards} {name}");
            assert_eq!(hash, skin_reference.0, "skinning hash max_shards {max_shards} {name}");
        }
    }

    let root_clip = root_clip(&rig);
    let jobs = root_jobs();
    let root_reference = {
        let plan = RangePlan::new(jobs.len(), 1);
        let order: Vec<usize> = (0..plan.shard_count()).collect();
        root_motion_matrix(&root_clip, &jobs, 1, &order)
    };
    for max_shards in [1usize, 2, 3, 7] {
        let plan = RangePlan::new(jobs.len(), max_shards);
        for (name, order) in orders(plan.shard_count()) {
            let (hash, bits) = root_motion_matrix(&root_clip, &jobs, max_shards, &order);
            assert_eq!(bits, root_reference.1, "root motion max_shards {max_shards} {name}");
            assert_eq!(hash, root_reference.0, "root motion hash max_shards {max_shards} {name}");
        }
    }
}

#[test]
fn determinism_matrix_runtime_shards_and_orders() {
    let reference_order: Vec<usize> = vec![0];
    let reference = runtime_sequence(1, &reference_order);
    assert_eq!(reference.0, runtime_sequence(1, &reference_order).0);
    for max_shards in [1usize, 2, 3, 7] {
        let shard_count = max_shards.min(11);
        for (name, order) in orders(shard_count) {
            let result = runtime_sequence(max_shards, &order);
            assert_eq!(
                result.0, reference.0,
                "runtime state hash max_shards {max_shards} {name}"
            );
            assert_eq!(
                result.1, reference.1,
                "runtime tick hash max_shards {max_shards} {name}"
            );
            assert_eq!(
                result.2, reference.2,
                "runtime render hash max_shards {max_shards} {name}"
            );
            assert_eq!(
                result.3, reference.3,
                "runtime pose bits max_shards {max_shards} {name}"
            );
        }
    }
}

#[test]
fn golden_hashes_are_pinned() {
    let expected = [
        ("sampling", 0xc693_9154_18a9_3955u64),
        ("blend", 0x5f64_6c46_7bc1_9220u64),
        ("ik", 0x57dc_ca9d_95f8_2c2au64),
        ("skinning", 0xfcc5_1cc5_bf64_e6f8u64),
        ("root_motion", 0xa017_8444_3e80_5889u64),
        ("runtime", 0x92ca_d920_88c1_7173u64),
    ];
    let actual = golden_values();
    for ((name, expected), (actual_name, actual)) in expected.iter().zip(actual) {
        assert_eq!(name, &actual_name);
        assert_eq!(
            *expected, actual,
            "golden hash for {name}: expected {expected:#018x}, got {actual:#018x}"
        );
    }
}

#[test]
#[ignore = "manual cross-platform golden hash readout"]
fn print_golden_hashes_for_manual_cross_platform_check() {
    for (name, value) in golden_values() {
        println!("{name}: {value:#018x}");
    }
}

#[test]
fn simulation_passes_do_not_allocate_after_warmup() {
    let (rig, base, root, additive) = runtime_fixture();
    let mask_values: Vec<f32> = (0..rig.joint_count()).map(|index| (index % 5) as f32 * 0.25).collect();
    let mask = JointMask::from_f32(&mask_values).unwrap();
    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(Arc::clone(&rig));
    let base_handle = runtime.register_clip(base);
    let root_handle = runtime.register_clip(root);
    let additive_handle = runtime.register_clip(additive);
    let mask_handle = runtime.register_mask(mask.clone());
    runtime.sync_scene(&[
        SceneDescriptor::new(1, Some(rig_handle), Some(base_handle))
            .with_looping(Some(Looping::Loop)),
        SceneDescriptor::new(2, Some(rig_handle), Some(root_handle))
            .with_root_motion(RootMotionMode::Extract)
            .with_looping(Some(Looping::Loop)),
    ]);
    let id1 = runtime.instance_id_for_entity(1).unwrap();
    let id2 = runtime.instance_id_for_entity(2).unwrap();
    let two_bone = IkConstraint::TwoBone(TwoBoneIk {
        start: 1,
        mid: 2,
        end: 3,
        target: Vec3::new(0.4, 2.2, 0.5),
        pole: Vec3::new(0.0, 0.0, 1.0),
        mid_axis: Vec3::X,
        soften: 0.7,
        twist: 0.2,
        weight: 0.9,
    });
    for tick in 0..4u64 {
        runtime
            .step_tick_with_order(tick, 1, &[0])
            .unwrap();
        runtime.prepare_render(0.5);
    }
    // Warm every buffer used by the passes below and queue valid commands that will be
    // applied inside the tracked step_tick.
    runtime
        .queue_command(AnimationCommand::CrossFade {
            instance: id1,
            clip: base_handle,
            duration_ticks: 20,
            looping: Some(Looping::Loop),
            speed: 1.0,
        })
        .unwrap();
    runtime
        .queue_command(AnimationCommand::AddAdditive {
            instance: id1,
            clip: additive_handle,
            weight: 0.5,
            mask: Some(mask_handle),
            looping: Some(Looping::Loop),
            speed: 1.0,
            tag: 0,
        })
        .unwrap();
    runtime
        .queue_command(AnimationCommand::SetIkGoal {
            instance: id1,
            goal: two_bone,
        })
        .unwrap();
    runtime
        .queue_command(AnimationCommand::SetSpeed {
            instance: id2,
            speed: 0.5,
        })
        .unwrap();
    runtime
        .queue_command(AnimationCommand::SetLayerMask {
            instance: id1,
            layer: LayerRef::Normal(0),
            mask: Some(mask_handle),
        })
        .unwrap();

    let mut blend_context = BlendContext::from_rig(&rig);
    let layer_pose = Pose::from_rest(&rig);
    let additive_pose = poser(rig.joint_count(), |index| Transform {
        translation: Vec3::new(0.1 * index as f32, 0.0, 0.0),
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    });
    let layers = [
        WeightedLayer::new(&layer_pose, 0.75),
        WeightedLayer::with_mask(&additive_pose, 0.5, &mask),
    ];
    let mut blend_out = Pose::new(rig.joint_count());
    blend_context.run(&layers, &mut blend_out).unwrap();

    let mut ik_pose = Pose::from_rest(&rig);
    let mut ik_models = rig.rest_model_matrices();
    local_to_model(&rig, &ik_pose, Mat4::IDENTITY, &mut ik_models).unwrap();
    let constraints = ik_constraints();
    for constraint in &constraints {
        apply_ik_constraint(&rig, &mut ik_pose, &mut ik_models, constraint).unwrap();
    }
    let fixture = skinning_fixture(&rig);
    let _ = skin_position(&fixture.palette, &fixture.vertices[0], fixture.positions[0]);
    let _ = skin_normal(&fixture.palette, &fixture.vertices[0], fixture.normals[0]);

    TRACK_ALLOCS.with(|track| track.set(true));
    ALLOC_COUNT.with(|count| count.set(0));
    runtime.step_tick_with_order(4, 2, &[1, 0]).unwrap();
    runtime.prepare_render(0.25);
    blend_context.run(&layers, &mut blend_out).unwrap();
    for constraint in &constraints {
        apply_ik_constraint(&rig, &mut ik_pose, &mut ik_models, constraint).unwrap();
    }
    TRACK_ALLOCS.with(|track| track.set(false));
    let allocations = ALLOC_COUNT.with(|count| count.get());
    assert_eq!(allocations, 0, "simulation passes allocated {allocations} times after warmup");
}

#[test]
fn prepare_render_reuses_pose_and_palette_buffers() {
    let (rig, base, _, _) = runtime_fixture();
    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(rig);
    let clip_handle = runtime.register_clip(base);
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(clip_handle))
        .with_looping(Some(Looping::Loop))]);
    let id = runtime.instance_id_for_entity(1).unwrap();
    runtime.step_tick(0).unwrap();
    runtime.prepare_render(0.0);
    let (pose_ptr, palette_ptr, retained) = {
        let instance = runtime.instance(id).unwrap();
        (
            instance.render_pose().blocks().as_ptr(),
            instance.render_palette().entries().as_ptr(),
            instance.retained_bytes(),
        )
    };
    assert!(retained > 0);
    for tick in 1..16u64 {
        runtime.step_tick(tick).unwrap();
        runtime.prepare_render((tick % 8) as f32 / 8.0);
        let instance = runtime.instance(id).unwrap();
        assert_eq!(
            instance.render_pose().blocks().as_ptr(),
            pose_ptr,
            "render pose buffer was reallocated on tick {tick}"
        );
        assert_eq!(
            instance.render_palette().entries().as_ptr(),
            palette_ptr,
            "render palette buffer was reallocated on tick {tick}"
        );
        assert_eq!(
            instance.retained_bytes(),
            retained,
            "instance buffers changed size on tick {tick}"
        );
    }
}

#[test]
fn limits_and_degradation_return_errors_without_panics() {
    // 1024-joint rig works end to end; 1025 is rejected.
    let mut joints = vec![joint("j0", None, Transform::IDENTITY)];
    for index in 1..1024usize {
        joints.push(joint(
            &format!("j{index}"),
            Some("j0"),
            Transform {
                translation: Vec3::new(0.01 * (index % 64) as f32, 0.01 * (index / 64) as f32, 0.0),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        ));
    }
    let big_rig = Arc::new(Rig::from_joints("big", joints.clone()).unwrap());
    assert_eq!(big_rig.joint_count(), 1024);
    let encoded_rig = big_rig.encode().unwrap();
    let decoded_rig = Rig::decode(&encoded_rig).unwrap();
    assert_eq!(decoded_rig.rig_hash(), big_rig.rig_hash());
    assert_eq!(decoded_rig.joint_count(), 1024);
    let big_clip = document(
        "big",
        0.25,
        Looping::Loop,
        RootMotionMode::None,
        false,
        Vec::new(),
        vec![track(
            "j1",
            vector_channel(vec![(0.0, [0.0, 0.0, 0.0]), (0.25, [1.0, 0.0, 0.0])]),
            RotationChannelDocument::default(),
            VectorChannelDocument::default(),
        )],
    )
    .cook(&big_rig)
    .unwrap()
    .clip;
    let encoded_clip = big_clip.encode().unwrap();
    let decoded_clip = Clip::decode(&encoded_clip).unwrap();
    assert_eq!(decoded_clip.rig_hash(), big_rig.rig_hash());
    assert_eq!(decoded_clip.joint_count(), 1024);
    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(Arc::clone(&big_rig));
    let clip_handle = runtime.register_clip(Arc::new(big_clip));
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(clip_handle))]);
    for tick in 0..4u64 {
        runtime.step_tick(tick).unwrap();
    }
    runtime.prepare_render(0.5);
    let id = runtime.instance_id_for_entity(1).unwrap();
    assert_eq!(runtime.instance(id).unwrap().render_palette().len(), 1024);
    let mut too_many = joints;
    too_many.push(joint(
        "j1024",
        Some("j0"),
        Transform::IDENTITY,
    ));
    let err = Rig::from_joints("too_many", too_many).err().expect("1025 joints must fail");
    assert!(matches!(err, Error::Rig(animation::RigError::TooManyJoints)));

    // Clip limits: >4096 events rejected by cook; malformed stream counters rejected by decode.
    let small_rig = matrix_rig(4);
    let mut doc = document(
        "events",
        0.25,
        Looping::Once,
        RootMotionMode::None,
        false,
        (0..=MAX_EVENTS)
            .map(|index| EventDocument {
                time: 0.0,
                name: format!("e{index}"),
            })
            .collect(),
        Vec::new(),
    );
    let err = doc.cook(&small_rig).err().expect("too many events");
    assert!(matches!(err, Error::Clip(ClipError::TooManyEvents)));
    doc.events.clear();

    let valid_clip = rich_clip(&small_rig);
    let valid_bytes = valid_clip.encode().unwrap();
    let section_offset = |bytes: &[u8], section: usize| -> usize {
        let base = 192 + section * 16;
        let raw: [u8; 8] = bytes[base..base + 8].try_into().unwrap();
        u64::from_le_bytes(raw) as usize
    };
    let mut bad_timepoints = valid_bytes.clone();
    let translation = section_offset(&bad_timepoints, 0);
    bad_timepoints[translation..translation + 4]
        .copy_from_slice(&((MAX_TIMEPOINTS + 1) as u32).to_le_bytes());
    assert!(decode_anm(&bad_timepoints).is_err());

    let mut bad_keys = valid_bytes.clone();
    let translation = section_offset(&bad_keys, 0);
    bad_keys[translation + 4..translation + 8]
        .copy_from_slice(&((MAX_KEYS_PER_STREAM + 1) as u32).to_le_bytes());
    assert!(decode_anm(&bad_keys).is_err());

    let mut bad_events = valid_bytes.clone();
    bad_events[36..40].copy_from_slice(&((MAX_EVENTS + 1) as u32).to_le_bytes());
    assert!(decode_anm(&bad_events).is_err());

    let oversized = vec![0u8; MAX_COOKED_CLIP_BYTES + 1];
    assert!(decode_anm(&oversized).is_err());

    // Layer, IK goal and palette budget boundaries reject deterministically.
    let (rig, base, _, additive) = runtime_fixture();
    let mut runtime = Runtime::with_capacity(4);
    let rig_handle = runtime.register_rig(Arc::clone(&rig));
    let base_handle = runtime.register_clip(base);
    let additive_handle = runtime.register_clip(additive);
    runtime.sync_scene(&[SceneDescriptor::new(1, Some(rig_handle), Some(base_handle))
        .with_looping(Some(Looping::Loop))]);
    let id = runtime.instance_id_for_entity(1).unwrap();
    for index in 0..4u8 {
        runtime
            .queue_command(AnimationCommand::AddAdditive {
                instance: id,
                clip: additive_handle,
                weight: 0.25,
                mask: None,
                looping: None,
                speed: 1.0,
                tag: index as u64 + 1,
            })
            .unwrap();
    }
    runtime
        .queue_command(AnimationCommand::AddAdditive {
            instance: id,
            clip: additive_handle,
            weight: 0.25,
            mask: None,
            looping: None,
            speed: 1.0,
            tag: 99,
        })
        .unwrap();
    runtime.step_tick(0).unwrap();
    assert_eq!(
        runtime.instance(id).unwrap().active_additive_layers(),
        4
    );
    assert_eq!(runtime.command_rejections(), 1);

    for _ in 0..3 {
        runtime
            .queue_command(AnimationCommand::CrossFade {
                instance: id,
                clip: base_handle,
                duration_ticks: 30,
                looping: Some(Looping::Loop),
                speed: 1.0,
            })
            .unwrap();
    }
    runtime
        .queue_command(AnimationCommand::CrossFade {
            instance: id,
            clip: base_handle,
            duration_ticks: 30,
            looping: Some(Looping::Loop),
            speed: 1.0,
        })
        .unwrap();
    runtime.step_tick(1).unwrap();
    assert_eq!(runtime.instance(id).unwrap().active_normal_layers(), 4);
    assert_eq!(runtime.command_rejections(), 2);

    for index in 0..8u16 {
        runtime
            .queue_command(AnimationCommand::SetIkGoal {
                instance: id,
                goal: IkConstraint::Aim(AimIk {
                    joint: index,
                    forward: Vec3::new(0.0, 0.0, -1.0),
                    offset: Vec3::ZERO,
                    target: Vec3::new(1.0, 2.0, 3.0),
                    up: Vec3::Y,
                    pole: Vec3::X,
                    twist: 0.0,
                    weight: 1.0,
                }),
            })
            .unwrap();
    }
    runtime
        .queue_command(AnimationCommand::SetIkGoal {
            instance: id,
            goal: IkConstraint::Aim(AimIk {
                joint: 8,
                forward: Vec3::new(0.0, 0.0, -1.0),
                offset: Vec3::ZERO,
                target: Vec3::new(1.0, 2.0, 3.0),
                up: Vec3::Y,
                pole: Vec3::X,
                twist: 0.0,
                weight: 1.0,
            }),
        })
        .unwrap();
    runtime.step_tick(2).unwrap();
    assert_eq!(
        runtime.instance(id).unwrap().ik_constraints().iter().flatten().count(),
        8
    );
    assert_eq!(runtime.command_rejections(), 3);
}
