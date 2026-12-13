use glam::{Mat4, Quat, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}

pub(crate) fn local_matrix(transform: &Transform) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        transform.scale,
        transform.rotation,
        transform.translation,
    )
}

/// World scale of an affine matrix: the lengths of its basis columns.
///
/// Unlike `Mat4::to_scale_rotation_translation`, this never divides by the determinant, so a
/// degenerate matrix yields zeros rather than `NaN`. A sheared matrix (a rotated child under a
/// non-uniformly scaled parent) has no single scale; the column lengths overestimate it.
pub fn world_scale(matrix: Mat4) -> Vec3 {
    Vec3::new(
        matrix.x_axis.length(),
        matrix.y_axis.length(),
        matrix.z_axis.length(),
    )
}
