use glam::{Mat4, Vec3, Vec4};

/// World or local box stored as a center and positive extents.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    pub center: Vec3,
    pub extents: Vec3,
}

impl Bounds {
    pub(crate) fn from_min_max(min: [f32; 3], max: [f32; 3]) -> Self {
        let min = Vec3::from(min);
        let max = Vec3::from(max);
        let lo = min.min(max);
        let hi = min.max(max);
        Self {
            center: (lo + hi) * 0.5,
            extents: (hi - lo) * 0.5,
        }
    }

    pub(crate) fn from_points(points: impl IntoIterator<Item = [f32; 3]>) -> Self {
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        let mut any = false;
        for point in points {
            let point = Vec3::from(point);
            lo = lo.min(point);
            hi = hi.max(point);
            any = true;
        }
        if !any {
            return Self {
                center: Vec3::ZERO,
                extents: Vec3::ZERO,
            };
        }
        Self::from_min_max(lo.to_array(), hi.to_array())
    }

    /// Fail-open box used when a mesh has no stored bounds.
    pub(crate) fn infinite() -> Self {
        Self {
            center: Vec3::ZERO,
            extents: Vec3::splat(1.0e16),
        }
    }
}

/// Six inward planes, `(n, d)` with `dot(n, p) + d >= 0` inside.
/// Order: left, right, bottom, top, near, far.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frustum {
    pub planes: [Vec4; 6],
}

/// One shadow atlas layer. `sphere` is the point-light range reject.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayerCull {
    pub matrix: Option<Mat4>,
    pub sphere: Option<(Vec3, f32)>,
}

impl LayerCull {
    pub(crate) fn none() -> Self {
        Self {
            matrix: None,
            sphere: None,
        }
    }
}

pub(crate) const SHADOW_LAYERS: usize = crate::lighting::CASCADE_COUNT
    + crate::lighting::SPOT_CAPACITY
    + crate::lighting::POINT_CAPACITY * 6;

pub(crate) fn transform_bounds(local: Bounds, world: Mat4) -> Bounds {
    let center = world.transform_point3(local.center);
    let extents = world.x_axis.truncate().abs() * local.extents.x
        + world.y_axis.truncate().abs() * local.extents.y
        + world.z_axis.truncate().abs() * local.extents.z;
    Bounds { center, extents }
}

/// Vulkan clip (`z` in `[0, 1]`). Near is `row2` (`clip.z >= 0`), not OpenGL `row3 + row2`.
pub(crate) fn frustum_from_matrix(matrix: Mat4) -> Frustum {
    let rows = matrix_rows(matrix);
    Frustum {
        planes: [
            normalize_plane(rows[3] + rows[0]),
            normalize_plane(rows[3] - rows[0]),
            normalize_plane(rows[3] + rows[1]),
            normalize_plane(rows[3] - rows[1]),
            normalize_plane(rows[2]),
            normalize_plane(rows[3] - rows[2]),
        ],
    }
}

pub(crate) fn intersects_frustum(bounds: &Bounds, frustum: &Frustum) -> bool {
    frustum
        .planes
        .iter()
        .all(|plane| !outside_plane(bounds, *plane))
}

pub(crate) fn intersects_sphere(bounds: &Bounds, center: Vec3, radius: f32) -> bool {
    let outside = (bounds.center - center).abs() - bounds.extents;
    outside.max(Vec3::ZERO).length_squared() <= radius * radius
}

/// Point lights reject on range before the face frustum. Other layers use the matrix only.
pub(crate) fn visible_to_layer(bounds: &Bounds, layer: &LayerCull) -> bool {
    let Some(matrix) = layer.matrix else {
        return false;
    };
    if let Some((center, radius)) = layer.sphere
        && !intersects_sphere(bounds, center, radius)
    {
        return false;
    }
    intersects_frustum(bounds, &frustum_from_matrix(matrix))
}

fn outside_plane(bounds: &Bounds, plane: Vec4) -> bool {
    let normal = plane.truncate();
    let radius = bounds.extents.dot(normal.abs());
    normal.dot(bounds.center) + plane.w + radius < 0.0
}

pub(crate) fn matrix_rows(matrix: Mat4) -> [Vec4; 4] {
    let transposed = matrix.transpose();
    [
        transposed.x_axis,
        transposed.y_axis,
        transposed.z_axis,
        transposed.w_axis,
    ]
}

pub(crate) fn normalize_plane(plane: Vec4) -> Vec4 {
    let length = plane.truncate().length();
    if length > 1.0e-8 {
        plane / length
    } else {
        Vec4::ZERO
    }
}

#[cfg(test)]
mod tests {
    use ash::vk;
    use glam::{Mat4, Quat, Vec3, Vec4};

    use scene::{ExtractedLight, Scene};

    use crate::camera::Camera;
    use crate::lighting;
    use crate::material::{LIGHT_DIRECTIONAL, LIGHT_POINT};

    use super::{
        Bounds, LayerCull, frustum_from_matrix, intersects_frustum, intersects_sphere, matrix_rows,
        normalize_plane, transform_bounds, visible_to_layer,
    };

    fn extent() -> vk::Extent2D {
        vk::Extent2D {
            width: 1280,
            height: 720,
        }
    }

    fn unproject(matrix: Mat4, ndc: Vec3) -> Vec3 {
        let world = matrix.inverse() * Vec4::new(ndc.x, ndc.y, ndc.z, 1.0);
        world.truncate() / world.w
    }

    fn approx(left: Vec4, right: Vec4) -> bool {
        (left - right).abs().max_element() < 1.0e-4
    }

    fn entity() -> scene::Entity {
        Scene::new().spawn()
    }

    #[test]
    fn vulkan_near_is_clip_z_not_opengl() {
        let camera = Camera::new();
        let view_proj = camera.view_proj(extent());
        let frustum = frustum_from_matrix(view_proj);
        let rows = matrix_rows(view_proj);
        assert!(
            approx(frustum.planes[4], normalize_plane(rows[2])),
            "near plane must be row2"
        );
        assert!(
            !approx(frustum.planes[4], normalize_plane(rows[3] + rows[2])),
            "OpenGL near (row3 + row2) is a different plane"
        );

        let on_near = unproject(view_proj, Vec3::new(0.0, 0.0, 0.0));
        let before_near = unproject(view_proj, Vec3::new(0.0, 0.0, -0.5));
        let inside = unproject(view_proj, Vec3::new(0.0, 0.0, 0.5));
        let near = frustum.planes[4];
        let on_plane = near.truncate().dot(on_near) + near.w;
        assert!(on_plane.abs() < 1.0e-3, "on-near distance {on_plane}");
        assert!(!intersects_frustum(
            &Bounds {
                center: before_near,
                extents: Vec3::splat(0.01),
            },
            &frustum
        ));
        assert!(intersects_frustum(
            &Bounds {
                center: inside,
                extents: Vec3::splat(0.01),
            },
            &frustum
        ));
        assert!(
            intersects_frustum(
                &Bounds {
                    center: on_near,
                    extents: Vec3::splat(0.25),
                },
                &frustum
            ),
            "a box that crosses the near plane stays visible"
        );
    }

    #[test]
    fn center_extents_match_transformed_corners() {
        let local = Bounds {
            center: Vec3::new(0.2, -0.4, 0.1),
            extents: Vec3::new(0.5, 1.25, 0.3),
        };
        let world = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 0.5, 1.5),
            Quat::from_euler(glam::EulerRot::XYZ, 0.4, 1.2, -0.3),
            Vec3::new(3.0, -1.0, 4.0),
        );
        let transformed = transform_bounds(local, world);
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for x in [-1.0_f32, 1.0] {
            for y in [-1.0_f32, 1.0] {
                for z in [-1.0_f32, 1.0] {
                    let point =
                        world.transform_point3(local.center + local.extents * Vec3::new(x, y, z));
                    lo = lo.min(point);
                    hi = hi.max(point);
                }
            }
        }
        let corners = Bounds::from_min_max(lo.to_array(), hi.to_array());
        assert!((transformed.center - corners.center).abs().max_element() < 1.0e-4);
        assert!((transformed.extents - corners.extents).abs().max_element() < 1.0e-4);
    }

    #[test]
    fn cascade_rejects_the_side_and_past_the_padded_near() {
        let direction = Vec3::new(0.2, -0.9, 0.1).normalize();
        let light = ExtractedLight {
            entity: entity(),
            position: Vec3::ZERO,
            direction,
            color: Vec3::ONE,
            intensity: 1.0,
            light_type: LIGHT_DIRECTIONAL,
            range: 0.0,
            inner_cone_cos: 0.0,
            outer_cone_cos: 0.0,
        };
        let camera = Camera::new();
        let prepared = lighting::prepare(std::slice::from_ref(&light), &camera, extent());
        let frustum = frustum_from_matrix(prepared.csm[0]);
        let look = camera
            .view()
            .inverse()
            .transform_vector3(Vec3::NEG_Z)
            .normalize();
        let ahead = camera.position() + look * 2.0;
        assert!(
            intersects_frustum(
                &Bounds {
                    center: ahead,
                    extents: Vec3::splat(0.05),
                },
                &frustum
            ),
            "a point in the first camera slice belongs in cascade 0"
        );
        assert!(
            !intersects_frustum(
                &Bounds {
                    center: ahead + Vec3::X * 500.0,
                    extents: Vec3::splat(0.05),
                },
                &frustum
            ),
            "a box beside the ortho volume is rejected"
        );

        let mut left = None;
        for step in 1..40 {
            let center = ahead - direction * (step as f32 * 10.0);
            if !intersects_frustum(
                &Bounds {
                    center,
                    extents: Vec3::splat(0.05),
                },
                &frustum,
            ) {
                let clip = prepared.csm[0] * Vec4::new(center.x, center.y, center.z, 1.0);
                left = Some(clip.truncate() / clip.w);
                break;
            }
        }
        let ndc = left.expect("walking toward the light leaves cascade 0");
        assert!(
            ndc.x.abs() <= 1.05 && ndc.y.abs() <= 1.05 && ndc.z < 0.0,
            "the exit should be the near plane, got {ndc}"
        );
    }

    #[test]
    fn point_range_miss_rejects_before_the_face() {
        let far = Bounds {
            center: Vec3::new(100.0, 0.0, 0.0),
            extents: Vec3::splat(0.1),
        };
        let matrix = Mat4::from_scale(Vec3::splat(0.001));
        assert!(
            intersects_frustum(&far, &frustum_from_matrix(matrix)),
            "the stand-in face frustum contains the far box"
        );
        let layer = LayerCull {
            matrix: Some(matrix),
            sphere: Some((Vec3::ZERO, 2.0)),
        };
        assert!(!visible_to_layer(&far, &layer));
        assert!(!intersects_sphere(&far, Vec3::ZERO, 2.0));

        let light = ExtractedLight {
            entity: entity(),
            position: Vec3::ZERO,
            direction: Vec3::NEG_Z,
            color: Vec3::ONE,
            intensity: 1.0,
            light_type: LIGHT_POINT,
            range: 5.0,
            inner_cone_cos: 0.0,
            outer_cone_cos: 0.0,
        };
        let camera = Camera::new();
        let prepared = lighting::prepare(std::slice::from_ref(&light), &camera, extent());
        let face = LayerCull {
            matrix: Some(prepared.point_faces[0]),
            sphere: Some((Vec3::ZERO, light.range)),
        };
        assert!(visible_to_layer(
            &Bounds {
                center: Vec3::X,
                extents: Vec3::splat(0.1),
            },
            &face
        ));
    }
}
