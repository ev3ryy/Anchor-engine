//! Deterministic animation math core: fixed-order scalar and SoA4 operations for
//! simulation poses, plus a platform-independent trigonometry module.

pub mod det_math;
pub mod error;
pub mod math;

pub use error::Error;
pub use math::{
    Mat4, Quat, Quatx4, Transform, Transformx4, Vec3, Vec3x4, local_matrix, nlerp, normal_matrix,
    quat_canonical, quat_conjugate, quat_from_axis_angle, quat_from_cos_angle, quat_from_vectors,
    quat_mul, quat_normalize_or, quat_positive_w, rotation_matrix,
};
