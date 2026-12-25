use ash::vk;
use glam::{Mat4, Vec3, Vec4};

use scene::ExtractedLight;

use crate::camera::Camera;
use crate::material::{GpuLight, LIGHT_CAPACITY, LIGHT_DIRECTIONAL, LIGHT_POINT, LIGHT_SPOT};

pub const CASCADE_COUNT: usize = 4;
pub const SPOT_CAPACITY: usize = 8;
pub const POINT_CAPACITY: usize = 4;
pub const CSM_SIZE: f32 = 2048.0;
pub const SPOT_SIZE: f32 = 1024.0;
pub const POINT_SIZE: f32 = 256.0;
const POINT_NEAR: f32 = 0.05;
/// Must match the blend width in `cascaded_shadow`.
const CASCADE_BLEND: f32 = 0.15;
/// Extra light-space depth in front of the camera slice, so casters between the light and the view stay in the map.
const CASTER_PAD: f32 = 64.0;

#[derive(Clone, Copy)]
pub struct PreparedLights {
    pub lights: [GpuLight; LIGHT_CAPACITY as usize],
    pub count: u32,
    pub dir_count: u32,
    pub csm: [Mat4; CASCADE_COUNT],
    pub splits: [f32; CASCADE_COUNT],
    pub texel_sizes: [f32; CASCADE_COUNT],
    pub spots: [Mat4; SPOT_CAPACITY],
    pub point_faces: [Mat4; POINT_CAPACITY * 6],
    pub point_params: [[f32; 4]; POINT_CAPACITY],
}

pub fn prepare(lights: &[ExtractedLight], camera: &Camera, extent: vk::Extent2D) -> PreparedLights {
    let count = lights.len().min(LIGHT_CAPACITY as usize);
    let mut order = [0usize; LIGHT_CAPACITY as usize];
    for (slot, entry) in order[..count].iter_mut().enumerate() {
        *entry = slot;
    }
    order[..count].sort_by_key(|&index| match lights[index].light_type {
        LIGHT_DIRECTIONAL => 0,
        LIGHT_POINT => 1,
        _ => 2,
    });

    let mut prepared = [GpuLight {
        position: [0.0; 3],
        light_type: 0,
        color: [0.0; 3],
        intensity: 0.0,
        direction: [0.0; 3],
        range: 0.0,
        inner_cone_cos: 0.0,
        outer_cone_cos: 0.0,
        shadow_index: -1,
        shadow_bias: 0.0,
    }; LIGHT_CAPACITY as usize];

    let mut dir_count = 0u32;
    let mut spot_count = 0u32;
    let mut point_count = 0u32;
    let mut csm = [Mat4::IDENTITY; CASCADE_COUNT];
    let mut splits = [camera.far(); CASCADE_COUNT];
    let mut texel_sizes = [1.0 / CSM_SIZE; CASCADE_COUNT];
    let mut spots = [Mat4::IDENTITY; SPOT_CAPACITY];
    let mut point_faces = [Mat4::IDENTITY; POINT_CAPACITY * 6];
    let mut point_params = [[POINT_NEAR, 1.0, 0.002, 0.0]; POINT_CAPACITY];

    let aspect = extent.width as f32 / extent.height.max(1) as f32;
    for (slot, &index) in order[..count].iter().enumerate() {
        let light = &lights[index];
        let mut gpu = GpuLight {
            position: light.position.to_array(),
            light_type: light.light_type,
            color: light.color.to_array(),
            intensity: light.intensity,
            direction: light.direction.to_array(),
            range: light.range,
            inner_cone_cos: light.inner_cone_cos,
            outer_cone_cos: light.outer_cone_cos,
            shadow_index: -1,
            shadow_bias: 0.002,
        };
        match light.light_type {
            LIGHT_DIRECTIONAL => {
                if dir_count == 0 {
                    let fit = fit_cascades(camera, aspect, light.direction);
                    csm = fit.matrices;
                    splits = fit.splits;
                    texel_sizes = fit.texel_sizes;
                    gpu.shadow_index = 0;
                }
                dir_count += 1;
            }
            LIGHT_SPOT => {
                if (spot_count as usize) < SPOT_CAPACITY {
                    spots[spot_count as usize] = spot_matrix(light);
                    gpu.shadow_index = spot_count as i32;
                    spot_count += 1;
                }
            }
            LIGHT_POINT => {
                if (point_count as usize) < POINT_CAPACITY {
                    let far = light.range.max(POINT_NEAR + 0.01);
                    let faces = point_matrices(light.position, far);
                    let base = point_count as usize * 6;
                    point_faces[base..base + 6].copy_from_slice(&faces);
                    point_params[point_count as usize] = [POINT_NEAR, far, 0.002, 0.0];
                    gpu.shadow_index = point_count as i32;
                    point_count += 1;
                }
            }
            _ => {}
        }
        prepared[slot] = gpu;
    }

    PreparedLights {
        lights: prepared,
        count: count as u32,
        dir_count,
        csm,
        splits,
        texel_sizes,
        spots,
        point_faces,
        point_params,
    }
}

struct CascadeFit {
    matrices: [Mat4; CASCADE_COUNT],
    splits: [f32; CASCADE_COUNT],
    texel_sizes: [f32; CASCADE_COUNT],
}

fn fit_cascades(camera: &Camera, aspect: f32, direction: Vec3) -> CascadeFit {
    let near = camera.near();
    let far = camera.far();
    let mut splits = [far; CASCADE_COUNT];
    let mut matrices = [Mat4::IDENTITY; CASCADE_COUNT];
    let mut texel_sizes = [1.0 / CSM_SIZE; CASCADE_COUNT];
    let direction = if direction.length_squared() > 1e-8 {
        direction.normalize()
    } else {
        Vec3::NEG_Z
    };
    for index in 0..CASCADE_COUNT {
        let ratio = (index + 1) as f32 / CASCADE_COUNT as f32;
        let log_split = near * (far / near).powf(ratio);
        let uniform_split = near + (far - near) * ratio;
        let split = log_split * 0.5 + uniform_split * 0.5;
        splits[index] = split;
        let split_near = if index == 0 { near } else { splits[index - 1] };
        let previous_near = if index < 2 { near } else { splits[index - 2] };
        let overlap = if index == 0 {
            0.0
        } else {
            (split_near - previous_near) * CASCADE_BLEND
        };
        let fit_near = (split_near - overlap).max(near);
        let corners = frustum_corners(camera, aspect, fit_near, split);
        let (matrix, texel) = ortho_fit(direction, &corners);
        matrices[index] = matrix;
        texel_sizes[index] = texel;
    }
    CascadeFit {
        matrices,
        splits,
        texel_sizes,
    }
}

fn frustum_corners(camera: &Camera, aspect: f32, near: f32, far: f32) -> [Vec3; 8] {
    let inverse =
        (Mat4::perspective_rh(camera.fov_y(), aspect, near, far) * camera.view()).inverse();
    let mut corners = [Vec3::ZERO; 8];
    let mut cursor = 0;
    for z in [0.0_f32, 1.0] {
        for y in [-1.0_f32, 1.0] {
            for x in [-1.0_f32, 1.0] {
                let clip = inverse * Vec4::new(x, y, z, 1.0);
                corners[cursor] = clip.truncate() / clip.w;
                cursor += 1;
            }
        }
    }
    corners
}

fn ortho_fit(direction: Vec3, corners: &[Vec3; 8]) -> (Mat4, f32) {
    let up = if direction.dot(Vec3::Y).abs() > 0.99 {
        Vec3::X
    } else {
        Vec3::Y
    };
    let view = Mat4::look_to_rh(Vec3::ZERO, direction, up);
    // A sphere, not a box: the slice turns with the camera, and an AABB around it grows, shrinks
    // and drifts sideways on every mouse move, so the texel size and grid origin change per frame
    // and the depth comparison flickers along shadow edges. The radius depends on the lens and the
    // split distances alone, so the map keeps its texel size while the camera turns.
    let center = corners.iter().copied().sum::<Vec3>() / 8.0;
    let radius = corners
        .iter()
        .map(|corner| corner.distance(center))
        .fold(0.0_f32, f32::max)
        .max(1.0e-4)
        * 1.02;
    let texel = 2.0 * radius / CSM_SIZE;
    let light_center = view.transform_point3(center);
    // Whole texels only: a fractional shift resamples the depth map for every receiver.
    let snapped_x = (light_center.x / texel).round() * texel;
    let snapped_y = (light_center.y / texel).round() * texel;
    // +Z points back toward the light. Keep casters in front of the slice inside the map.
    let minimum = Vec3::new(
        snapped_x - radius,
        snapped_y - radius,
        light_center.z - radius - 4.0,
    );
    let maximum = Vec3::new(
        snapped_x + radius,
        snapped_y + radius,
        light_center.z + radius + CASTER_PAD,
    );
    (light_ortho(minimum, maximum) * view, texel)
}

/// Light-view AABB to Vulkan NDC. `max.z` (toward the light) becomes depth 0.
fn light_ortho(min: Vec3, max: Vec3) -> Mat4 {
    let sx = 2.0 / (max.x - min.x);
    let sy = 2.0 / (max.y - min.y);
    let sz = 1.0 / (min.z - max.z);
    Mat4::from_cols(
        Vec4::new(sx, 0.0, 0.0, 0.0),
        Vec4::new(0.0, -sy, 0.0, 0.0),
        Vec4::new(0.0, 0.0, sz, 0.0),
        Vec4::new(
            -sx * (min.x + max.x) * 0.5,
            -1.0 + sy * max.y,
            -sz * max.z,
            1.0,
        ),
    )
}

fn spot_matrix(light: &ExtractedLight) -> Mat4 {
    let direction = if light.direction.length_squared() > 1e-8 {
        light.direction.normalize()
    } else {
        Vec3::NEG_Z
    };
    let up = if direction.dot(Vec3::Y).abs() > 0.99 {
        Vec3::X
    } else {
        Vec3::Y
    };
    let cone = light.outer_cone_cos.clamp(-1.0, 0.999).acos() * 2.0;
    let far = light.range.max(0.1);
    let projection = vulkan_y(Mat4::perspective_rh(cone.max(0.05), 1.0, 0.05, far));
    projection * Mat4::look_to_rh(light.position, direction, up)
}

fn point_matrices(position: Vec3, far: f32) -> [Mat4; 6] {
    let projection = Mat4::perspective_rh(90.0_f32.to_radians(), 1.0, POINT_NEAR, far);
    let faces = [
        (Vec3::X, Vec3::NEG_Y),
        (Vec3::NEG_X, Vec3::NEG_Y),
        (Vec3::Y, Vec3::Z),
        (Vec3::NEG_Y, Vec3::NEG_Z),
        (Vec3::Z, Vec3::NEG_Y),
        (Vec3::NEG_Z, Vec3::NEG_Y),
    ];
    let mut matrices = [Mat4::IDENTITY; 6];
    for (index, (direction, up)) in faces.into_iter().enumerate() {
        matrices[index] = projection * Mat4::look_to_rh(position, direction, up);
    }
    matrices
}

fn vulkan_y(mut projection: Mat4) -> Mat4 {
    // Flip the whole clip-Y row. Scale alone shifts an off-center window off the map.
    projection.y_axis.y = -projection.y_axis.y;
    projection.w_axis.y = -projection.w_axis.y;
    projection
}

#[cfg(test)]
mod tests {
    use super::{fit_cascades, frustum_corners, point_matrices};
    use crate::camera::Camera;
    use ash::vk;
    use glam::{Mat4, Vec3, Vec4};

    #[test]
    fn point_z_faces_are_not_mirrored() {
        let faces = point_matrices(Vec3::ZERO, 10.0);
        let projection = Mat4::perspective_rh(90.0_f32.to_radians(), 1.0, 0.05, 10.0);
        assert_face(
            faces[4],
            projection,
            Vec3::Z,
            Vec3::NEG_Y,
            Vec3::Z,
            Vec3::X,
            Vec3::Y,
        );
        assert_face(
            faces[5],
            projection,
            Vec3::NEG_Z,
            Vec3::NEG_Y,
            Vec3::NEG_Z,
            Vec3::NEG_X,
            Vec3::Y,
        );
    }

    fn assert_face(
        matrix: Mat4,
        projection: Mat4,
        direction: Vec3,
        up: Vec3,
        look: Vec3,
        right: Vec3,
        image_up: Vec3,
    ) {
        let view = Mat4::look_to_rh(Vec3::ZERO, direction, up);
        let built = projection * view;
        for column in 0..4 {
            let delta = (matrix.col(column) - built.col(column)).abs().max_element();
            assert!(delta < 1.0e-4, "matrix column {column} delta {delta}");
        }
        let inverse = view.inverse();
        let camera_look = inverse.transform_vector3(Vec3::NEG_Z).normalize();
        let camera_right = inverse.transform_vector3(Vec3::X).normalize();
        let camera_up = inverse.transform_vector3(Vec3::NEG_Y).normalize();
        assert!(
            camera_look.dot(look) > 0.99,
            "look {camera_look} expected {look}"
        );
        assert!(
            camera_right.dot(right) > 0.99,
            "right {camera_right} expected {right}"
        );
        assert!(
            camera_up.dot(image_up) > 0.99,
            "up {camera_up} expected {image_up}"
        );
        assert!(
            projection.y_axis.y > 0.0,
            "point faces do not flip projection Y"
        );
    }

    #[test]
    fn each_cascade_contains_its_frustum_and_the_blend_band() {
        let camera = Camera::new();
        let mut pitched = camera;
        pitched.fly([0.0, 0.0, 0.0], [30.0, -80.0], 0.0, 1.0);
        let views = [
            (camera, 16.0 / 9.0, Vec3::new(-0.45, -0.75, -0.35)),
            (camera, 0.5, Vec3::new(0.05, -0.99, 0.08)),
            (pitched, 1.6, Vec3::new(0.2, -0.3, 0.9)),
        ];
        for (camera, aspect, direction) in views {
            let direction = direction.normalize();
            cover_view(
                &camera,
                aspect,
                direction,
                &fit_cascades(&camera, aspect, direction),
            );
        }
    }

    fn cover_view(camera: &Camera, aspect: f32, direction: Vec3, fit: &super::CascadeFit) {
        for index in 0..super::CASCADE_COUNT {
            let split_near = if index == 0 {
                camera.near()
            } else {
                fit.splits[index - 1]
            };
            let split_far = fit.splits[index];
            assert_contained(camera, aspect, fit, direction, index, split_near, split_far);
            if index + 1 < super::CASCADE_COUNT {
                let band = split_far - (split_far - split_near) * super::CASCADE_BLEND;
                assert_contained(camera, aspect, fit, direction, index + 1, band, split_far);
            }
        }
        let center = frustum_corners(camera, aspect, camera.near(), fit.splits[0])
            .into_iter()
            .sum::<Vec3>()
            / 8.0;
        let caster = center - direction * 20.0;
        let caster_ndc = project(fit.matrices[0], caster);
        assert!(
            caster_ndc.x.abs() <= 1.0
                && caster_ndc.y.abs() <= 1.0
                && (0.0..=1.0).contains(&caster_ndc.z),
            "caster 20m toward the light fell out of cascade 0: {caster_ndc}"
        );
    }

    fn assert_contained(
        camera: &Camera,
        aspect: f32,
        fit: &super::CascadeFit,
        direction: Vec3,
        cascade: usize,
        near: f32,
        far: f32,
    ) {
        let corners = frustum_corners(camera, aspect, near, far);
        for (corner_index, corner) in corners.iter().enumerate() {
            let ndc = project(fit.matrices[cascade], *corner);
            assert!(
                ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0 && (0.0..=1.0).contains(&ndc.z),
                "cascade {cascade} corner {corner_index} ndc {ndc} near {near} far {far}"
            );
        }
        let before = project(fit.matrices[cascade], corners[4]);
        let after = project(fit.matrices[cascade], corners[4] + direction);
        assert!(
            after.z > before.z,
            "cascade {cascade} depth does not increase along the light"
        );
    }

    fn project(matrix: Mat4, point: Vec3) -> Vec3 {
        let clip = matrix * Vec4::new(point.x, point.y, point.z, 1.0);
        clip.truncate() / clip.w
    }

    /// A camera that turns must not resample the cascade: the texel size holds, and a fixed world
    /// point moves by whole texels only. A fractional step resamples the depth map and the PCF
    /// kernel, which is what makes shadow edges shimmer and drop out.
    #[test]
    fn turning_the_camera_moves_the_cascade_grid_by_whole_texels() {
        let direction = Vec3::new(-0.45, -0.75, -0.35).normalize();
        let aspect = 16.0 / 9.0;
        let point = Vec3::new(2.0, 0.0, 0.0);
        let mut base = None;
        for step in 0..8 {
            let mut camera = Camera::new();
            camera.fly([0.0; 3], [step as f32 * 4.0, 0.0], 0.0, 1.0);
            let fit = fit_cascades(&camera, aspect, direction);
            let texel = fit.texel_sizes[0];
            let pixel = project(fit.matrices[0], point).truncate() * super::CSM_SIZE;
            let (base_texel, base_pixel) = *base.get_or_insert((texel, pixel));
            assert!(
                (texel - base_texel).abs() < 1.0e-6,
                "step {step}: texel size moved {base_texel} -> {texel}"
            );
            let shift = pixel - base_pixel;
            assert!(
                (shift.x - shift.x.round()).abs() < 1.0e-2
                    && (shift.y - shift.y.round()).abs() < 1.0e-2,
                "step {step}: fixed point moved a fraction of a texel: {shift}"
            );
        }
    }

    /// `shade_lib.slang` rebuilds the surface point under a pixel from the eye ray and the
    /// triangle's plane. Screen-space barycentrics, which it used before, are only valid while
    /// every corner is in front of the eye; a 100 m floor at a grazing angle has corners behind
    /// it, and the rebuilt point then sits metres off. Shadows are sampled from that point, so
    /// the error showed up as flickering, vanishing shadow on the floor.
    #[test]
    fn eye_ray_reconstruction_is_exact_with_corners_behind_the_camera() {
        let mut camera = Camera::new();
        camera.fly([0.0; 3], [-380.0, 250.0], 0.0, 1.0);
        let aspect = 1280.0 / 720.0;
        let view = camera.view();
        let view_proj = camera.view_proj(vk::Extent2D {
            width: 1280,
            height: 720,
        });
        let inverse_proj = camera.projection(aspect).inverse();
        let quad = [
            Vec3::new(-50.0, -0.25, 50.0),
            Vec3::new(50.0, -0.25, 50.0),
            Vec3::new(50.0, -0.25, -50.0),
            Vec3::new(-50.0, -0.25, -50.0),
        ];
        let behind = quad
            .iter()
            .filter(|corner| (view_proj * Vec4::new(corner.x, corner.y, corner.z, 1.0)).w <= 0.0)
            .count();
        assert!(
            behind > 0,
            "the scene must reproduce the case: a corner behind the camera"
        );

        let plane_normal = (quad[1] - quad[0]).cross(quad[2] - quad[0]);
        let mut worst = 0.0_f32;
        for y in (40..720).step_by(40) {
            for x in (40..1280).step_by(40) {
                let pixel = Vec3::new(x as f32 + 0.5, y as f32 + 0.5, 0.0);
                let ndc = Vec4::new(
                    pixel.x / 1280.0 * 2.0 - 1.0,
                    -(pixel.y / 720.0 * 2.0 - 1.0),
                    1.0,
                    1.0,
                );
                let view_dir = inverse_proj * ndc;
                let view_dir = view_dir.truncate() / view_dir.w;
                // The view matrix is world -> view; its rotation is orthonormal.
                let world_dir = (view.transpose() * view_dir.extend(0.0))
                    .truncate()
                    .normalize();
                let hit = camera.position()
                    + world_dir
                        * (plane_normal.dot(quad[0] - camera.position())
                            / plane_normal.dot(world_dir));
                let exact =
                    camera.position() + world_dir * ((-0.25 - camera.position().y) / world_dir.y);
                worst = worst.max((hit - exact).length());
            }
        }
        assert!(worst < 1.0e-3, "reconstructed point is {worst} m off");
    }
}
