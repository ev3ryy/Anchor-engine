//! Deterministic animation math core, rig/pose/skinning reference pipeline and
//! cooked animation formats.

pub mod blend;
pub mod clip;
pub mod controller;
pub mod cook;
pub mod det_math;
pub mod doc;
pub mod error;
pub mod events;
pub mod format;
pub mod ik;
pub mod jobs;
pub mod math;
pub mod motion;
pub mod pose;
pub mod quantization;
pub mod rig;
pub mod root_motion;
pub mod runtime;
pub mod sampler;
pub mod skin;

pub use blend::{
    BlendContext, BlendCounters, DEFAULT_WEIGHT_THRESHOLD, JointMask, MAX_RUST_ADDITIVE_WEIGHT,
    MIN_ADDITIVE_SCALE_DENOM, WeightedLayer,
};
pub use clip::{
    Clip, ClipEvent, ClipStream, ClipWarning, CookedClip, Looping, MAX_CLIP_NAME_BYTES,
    MAX_COOKED_CLIP_BYTES, MAX_DURATION_SECONDS, MAX_DURATION_UNITS, MAX_EVENT_NAME_BYTES,
    MAX_EVENTS, MAX_KEYS_PER_STREAM, MAX_SNAPSHOT_SECTION_BYTES, MAX_TIMEPOINTS, NEXT_NONE,
    RootMotionMode, STEP_BIT, Snapshot, StreamKey, TIME_HZ, TRACK_MASK, TRACK_RESERVED_MASK,
};
pub use cook::{cook_clip_document, cook_clip_document_with_reference};
pub use doc::clip::{
    BakeDocument, CLIP_DOCUMENT_VERSION, ChannelDocument, ClipDocument, EventDocument,
    InterpolationDocument, LARGE_ROTATION_GAP_DOT, RotationChannelDocument, RotationKeyDocument,
    TrackDocument, VectorChannelDocument, VectorKeyDocument, format_clip_document,
    parse_clip_document,
};
pub use controller::{
    AnimationCommand, AnimationInstance, ClipHandle, DEFAULT_MAX_INSTANCES, InstanceId, LayerRef,
    LayerView, MAX_ADDITIVE_LAYERS, MAX_IK_GOALS, MAX_NORMAL_LAYERS, MAX_PENDING_COMMANDS,
    MAX_TOTAL_LAYERS, MaskHandle, Playback, PlaybackAdvance, RigHandle, RootMotionHook,
    quantize_speed,
};
pub use ik::{
    AimIk, AimIkOutput, IkApplyReport, IkConstraint, TwoBoneIk, TwoBoneIkOutput,
    apply_ik_constraint, solve_aim_ik, solve_two_bone_ik,
};
pub use doc::rig::{
    JointDocument, RIG_DOCUMENT_VERSION, RigDocument, format_rig_document, parse_rig_document,
};
pub use error::{BlendError, ClipError, Error, RigError, RuntimeError};
pub use events::{AnimationEvent, MAX_EVENTS_PER_TICK};
pub use format::clip::{
    ANM_ALIGN, ANM_HEADER_SIZE, ANM_MAGIC, ANM_SECTION_COUNT, ANM_VERSION, decode_anm, encode_anm,
};
pub use format::rig::{
    RIG_ALIGN, RIG_HEADER_SIZE, RIG_MAGIC, RIG_SECTION_COUNT, RIG_VERSION, decode_rig, encode_rig,
};
pub use jobs::RangePlan;
pub use motion::{MotionBlending, MotionBlendingLayer, blend_motion};
pub use math::{
    Mat4, Quat, Quatx4, Transform, Transformx4, Vec3, Vec3x4, affine_inverse, local_matrix, nlerp,
    normal_matrix, normal_matrix_checked, quat_canonical, quat_conjugate, quat_from_axis_angle,
    quat_from_cos_angle, quat_from_vectors, quat_mul, quat_normalize_or, quat_positive_w,
    rotation_matrix,
};
pub use pose::{
    Pose, PosePair, PoseScratch, local_to_model, local_to_model_range, local_to_model_subtree,
};
pub use quantization::{
    F16_MAX_FINITE, FLOAT3_KEY_BYTES, Float3Key, QUAT_KEY_BYTES, QuatKey, decode_f16, encode_f16,
};
pub use rig::{MAX_JOINT_NAME_BYTES, MAX_JOINTS, PARENT_NONE, Rig, RigJoint, SOFT_JOINT_LIMIT};
pub use root_motion::{
    ROOT_STEP_ROTATION, ROOT_STEP_TRANSLATION, RootMotionDelta, RootMotionKey, RootMotionTrack,
    clip_root_motion_delta, compose_root_motion,
};
pub use runtime::{Runtime, SceneDescriptor, SyncReport};
pub use sampler::{SamplingCache, sample_reference};
pub use skin::{SkinMatrix, SkinPalette, SkinVertex, skin_normal, skin_position, skin_tangent};
