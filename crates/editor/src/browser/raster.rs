use glam::{Mat4, Vec2, Vec3};

use scene::{MeshData, MeshVertex};

/// How the mesh is lit and tinted. Materials pass their own colour and albedo through it; a mesh
/// tile uses the default grey so its shape reads.
#[derive(Clone, Debug)]
pub(crate) struct Shade {
    pub color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub albedo: Option<asset::Preview>,
}

impl Default for Shade {
    fn default() -> Self {
        Self {
            color: [0.8, 0.8, 0.8, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            albedo: None,
        }
    }
}

/// Renders `mesh` into an `size` × `size` RGBA8 buffer, centred and scaled to fill it.
///
/// Pure: no clock, no RNG, so two calls with the same arguments are byte-identical. The eye sits
/// on +Z looking at the origin, and the model is rotated by `yaw` around +Y then `pitch` around +X.
pub(crate) fn render(
    mesh: &MeshData,
    yaw: f32,
    pitch: f32,
    size: u32,
    shade: &Shade,
) -> Vec<u8> {
    let mut color = vec![0u8; (size * size * 4) as usize];
    if size == 0 || mesh.vertices.is_empty() || mesh.indices.len() < 3 {
        return color;
    }
    let rotation = Mat4::from_rotation_y(yaw) * Mat4::from_rotation_x(pitch);
    let centre = Vec3::new(
        (mesh.aabb.min[0] + mesh.aabb.max[0]) * 0.5,
        (mesh.aabb.min[1] + mesh.aabb.max[1]) * 0.5,
        (mesh.aabb.min[2] + mesh.aabb.max[2]) * 0.5,
    );
    let extent = mesh.aabb.max.iter().zip(mesh.aabb.min).fold(0.0f32, |longest, (max, min)| {
        longest.max(max - min)
    });
    let scale = if extent > 1.0e-6 { 0.86 / extent } else { 1.0 };

    let placed: Vec<Screen> = mesh
        .vertices
        .iter()
        .map(|vertex| project(vertex, rotation, centre, scale, size))
        .collect();

    let mut depth = vec![f32::INFINITY; (size * size) as usize];
    let light = Vec3::new(0.45, 0.75, 0.5).normalize();
    let view = Vec3::Z;
    for triangle in mesh.indices.chunks_exact(3) {
        let a = placed[triangle[0] as usize];
        let b = placed[triangle[1] as usize];
        let c = placed[triangle[2] as usize];
        let min_x = a.x.min(b.x).min(c.x).max(0.0).floor() as u32;
        let max_x = (a.x.max(b.x).max(c.x).ceil() as u32).min(size);
        let min_y = a.y.min(b.y).min(c.y).max(0.0).floor() as u32;
        let max_y = (a.y.max(b.y).max(c.y).ceil() as u32).min(size);
        if min_x >= max_x || min_y >= max_y {
            continue;
        }
        let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
        if area.abs() < 1.0e-6 {
            continue;
        }
        for y in min_y..max_y {
            for x in min_x..max_x {
                let pixel = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let wa = edge(b, c, pixel);
                let wb = edge(c, a, pixel);
                let wc = edge(a, b, pixel);
                let inside = if area > 0.0 {
                    wa >= 0.0 && wb >= 0.0 && wc >= 0.0
                } else {
                    wa <= 0.0 && wb <= 0.0 && wc <= 0.0
                };
                if !inside {
                    continue;
                }
                let bary = [wa / area, wb / area, wc / area];
                let z = a.z * bary[0] + b.z * bary[1] + c.z * bary[2];
                let index = (y * size + x) as usize;
                if z >= depth[index] {
                    continue;
                }
                let normal = (a.normal * bary[0] + b.normal * bary[1] + c.normal * bary[2])
                    .normalize_or_zero();
                let uv = a.uv * bary[0] + b.uv * bary[1] + c.uv * bary[2];
                depth[index] = z;
                let rgb = shade_pixel(normal, uv, shade, light, view);
                let at = index * 4;
                color[at] = rgb[0];
                color[at + 1] = rgb[1];
                color[at + 2] = rgb[2];
                color[at + 3] = 255;
            }
        }
    }
    color
}

#[derive(Clone, Copy)]
struct Screen {
    x: f32,
    y: f32,
    z: f32,
    normal: Vec3,
    uv: Vec2,
}

fn project(vertex: &MeshVertex, rotation: Mat4, centre: Vec3, scale: f32, size: u32) -> Screen {
    let position = rotation.transform_point3(Vec3::from(vertex.position) - centre) * scale;
    let normal = rotation.transform_vector3(Vec3::from(vertex.normal));
    // The camera is at +Z looking down -Z; a larger world z is nearer the eye.
    let half = size as f32 * 0.5;
    Screen {
        x: half + position.x * half,
        y: half - position.y * half,
        z: -position.z,
        normal,
        uv: Vec2::from(vertex.uv),
    }
}

fn edge(a: Screen, b: Screen, point: Vec2) -> f32 {
    (b.x - a.x) * (point.y - a.y) - (b.y - a.y) * (point.x - a.x)
}

fn shade_pixel(normal: Vec3, uv: Vec2, shade: &Shade, light: Vec3, view: Vec3) -> [u8; 3] {
    let albedo = sample_albedo(uv, shade.albedo.as_ref());
    let base = [
        albedo[0] * shade.color[0],
        albedo[1] * shade.color[1],
        albedo[2] * shade.color[2],
    ];
    let lambert = normal.dot(light).max(0.0);
    let ambient = 0.28;
    let specular = if normal.dot(view) > 0.0 {
        let half = (light + view).normalize_or_zero();
        let gloss = (1.0 - shade.roughness.clamp(0.0, 1.0)).powi(2) * 0.9
            + shade.metallic * 0.5;
        normal.dot(half).max(0.0).powf(8.0 + gloss * 56.0) * gloss
    } else {
        0.0
    };
    [
        encode(base[0] * (ambient + lambert * 0.95) + specular),
        encode(base[1] * (ambient + lambert * 0.95) + specular),
        encode(base[2] * (ambient + lambert * 0.95) + specular),
    ]
}

fn sample_albedo(uv: Vec2, albedo: Option<&asset::Preview>) -> [f32; 3] {
    let Some(albedo) = albedo.filter(|preview| preview.width > 0 && preview.height > 0) else {
        return [1.0, 1.0, 1.0];
    };
    let u = uv.x.rem_euclid(1.0);
    let v = uv.y.rem_euclid(1.0);
    let x = ((u * albedo.width as f32) as u32).min(albedo.width - 1);
    let y = ((v * albedo.height as f32) as u32).min(albedo.height - 1);
    let at = ((y * albedo.width + x) * 4) as usize;
    let linear = |channel: u8| {
        let s = channel as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let rgba = &albedo.rgba;
    if at + 3 <= rgba.len() {
        [
            linear(rgba[at]),
            linear(rgba[at + 1]),
            linear(rgba[at + 2]),
        ]
    } else {
        [1.0, 1.0, 1.0]
    }
}

fn encode(linear: f32) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let encoded = if linear <= 0.0031308 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

/// The `MeshData` for a built-in primitive, for a material preview sphere.
pub(crate) fn primitive(primitive: scene::Primitive) -> MeshData {
    let cpu = render::primitive::build(primitive);
    let vertices = cpu
        .vertices
        .into_iter()
        .map(|vertex| MeshVertex {
            position: vertex.position,
            normal: vertex.normal,
            uv: vertex.uv,
        })
        .collect();
    MeshData::from_parts(vertices, cpu.indices).expect("a primitive is a valid mesh")
}

#[cfg(test)]
mod tests {
    use super::{Shade, render};
    use scene::{Aabb, MeshData, MeshVertex};


    fn triangle() -> MeshData {
        MeshData {
            vertices: vec![
                MeshVertex {
                    position: [-1.0, -1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                },
                MeshVertex {
                    position: [1.0, -1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [1.0, 0.0],
                },
                MeshVertex {
                    position: [0.0, 1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [0.5, 1.0],
                },
            ],
            indices: vec![0, 1, 2],
            aabb: Aabb {
                min: [-1.0, -1.0, 0.0],
                max: [1.0, 1.0, 0.0],
            },
        }
    }

    #[test]
    fn the_centre_pixel_is_covered_and_the_corner_is_not() {
        let pixels = render(&triangle(), 0.0, 0.0, 32, &Shade::default());
        let centre = ((16 * 32) + 16) * 4;
        assert_eq!(pixels[centre + 3], 255);
        assert!(pixels[centre] > 0);
        assert_eq!(pixels[3], 0, "the top-left corner stays transparent");
    }

    #[test]
    fn rendering_is_deterministic() {
        let mesh = triangle();
        let first = render(&mesh, 0.4, 0.2, 24, &Shade::default());
        let second = render(&mesh, 0.4, 0.2, 24, &Shade::default());
        assert_eq!(first, second);
    }

    #[test]
    fn the_material_colour_tints_the_surface() {
        let mesh = triangle();
        let grey = render(&mesh, 0.0, 0.0, 16, &Shade::default());
        let red = render(
            &mesh,
            0.0,
            0.0,
            16,
            &Shade {
                color: [1.0, 0.0, 0.0, 1.0],
                ..Shade::default()
            },
        );
        let centre = ((8 * 16) + 8) * 4;
        assert!(red[centre] > grey[centre]);
        assert!(red[centre + 1] < grey[centre + 1]);
    }
}
