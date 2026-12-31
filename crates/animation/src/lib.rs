//! Deterministic animation math core, rig/pose/skinning reference pipeline and
//! cooked animation formats.

pub mod det_math;
pub mod doc;
pub mod error;
pub mod format;
pub mod math;
pub mod pose;
pub mod rig;
pub mod skin;

pub use doc::rig::{
    JointDocument, RIG_DOCUMENT_VERSION, RigDocument, format_rig_document, parse_rig_document,
};
pub use error::{Error, RigError};
pub use math::{
    Mat4, Quat, Quatx4, Transform, Transformx4, Vec3, Vec3x4, affine_inverse, local_matrix, nlerp,
    normal_matrix, normal_matrix_checked, quat_canonical, quat_conjugate, quat_from_axis_angle,
    quat_from_cos_angle, quat_from_vectors, quat_mul, quat_normalize_or, quat_positive_w,
    rotation_matrix,
};
pub use pose::{
    Pose, PosePair, PoseScratch, local_to_model, local_to_model_range, local_to_model_subtree,
};
pub use rig::{MAX_JOINT_NAME_BYTES, MAX_JOINTS, PARENT_NONE, Rig, RigJoint, SOFT_JOINT_LIMIT};
pub use skin::{SkinMatrix, SkinPalette, SkinVertex, skin_normal, skin_position, skin_tangent};

pub use format::rig::{
    RIG_ALIGN, RIG_HEADER_SIZE, RIG_MAGIC, RIG_SECTION_COUNT, RIG_VERSION, decode_rig, encode_rig,
};
