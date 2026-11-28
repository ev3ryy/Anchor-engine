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
    let mut order: Vec<usize> = (0..lights.len().min(LIGHT_CAPACITY as usize)).collect();
    order.sort_by_key(|&index| match lights[index].light_type {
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
    for (slot, &index) in order.iter().enumerate() {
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
        count: order.len() as u32,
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
        let corners = frustum_corners(camera, aspect, split_near, split);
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
    let inverse = (Mat4::perspective_rh(camera.fov_y(), aspect, near, far) * camera.view()).inverse();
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
    let center = corners.iter().copied().sum::<Vec3>() / 8.0;
    let view = Mat4::look_to_rh(center, direction, up);
    let mut minimum = Vec3::splat(f32::MAX);
    let mut maximum = Vec3::splat(f32::MIN);
    for corner in corners {
        let light = view.transform_point3(*corner);
        minimum = minimum.min(light);
        maximum = maximum.max(light);
    }
    let z_pad = (maximum.z - minimum.z).max(1.0);
    let matrix = vulkan_y(Mat4::orthographic_rh(
        minimum.x,
        maximum.x,
        minimum.y,
        maximum.y,
        minimum.z - z_pad,
        maximum.z + z_pad,
    )) * view;
    let texel = (maximum.x - minimum.x).abs().max(1.0e-4) / CSM_SIZE;
    (matrix, texel)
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
    projection.y_axis.y *= -1.0;
    projection
}

#[cfg(test)]
mod tests {
    use super::point_matrices;
    use glam::{Mat4, Vec3};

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
        assert!(camera_look.dot(look) > 0.99, "look {camera_look} expected {look}");
        assert!(
            camera_right.dot(right) > 0.99,
            "right {camera_right} expected {right}"
        );
        assert!(
            camera_up.dot(image_up) > 0.99,
            "up {camera_up} expected {image_up}"
        );
        assert!(projection.y_axis.y > 0.0, "point faces do not flip projection Y");
    }
}
