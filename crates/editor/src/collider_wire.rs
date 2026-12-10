use glam::{Mat4, Vec3};
use scene::{ColliderShape, Scene};

const SEGMENTS: usize = 24;
const BOX_COLOR: egui::Color32 = egui::Color32::from_rgb(120, 210, 255);
const SPHERE_COLOR: egui::Color32 = egui::Color32::from_rgb(140, 255, 160);
const CAPSULE_COLOR: egui::Color32 = egui::Color32::from_rgb(255, 210, 120);
const CYLINDER_COLOR: egui::Color32 = egui::Color32::from_rgb(255, 160, 220);
const PLANE_COLOR: egui::Color32 = egui::Color32::from_rgb(200, 200, 255);
const PLANE_HALF_SIZE: f32 = 4.0;

/// World-space wireframe of one collider. `pose` carries the entity's world rotation and
/// translation only, and `shape` is already scaled into world units, so the result matches the
/// Jolt shape the body was built from.
pub(crate) fn segments(pose: Mat4, shape: &ColliderShape) -> Vec<[Vec3; 2]> {
    match *shape {
        ColliderShape::Box { half_extent } => box_edges(pose, half_extent),
        ColliderShape::Sphere { radius } => {
            let center = pose.w_axis.truncate();
            sphere_rings(center, radius)
        }
        ColliderShape::Capsule {
            half_height,
            radius,
        } => capsule(pose, half_height, radius),
        ColliderShape::Cylinder {
            half_height,
            radius,
        } => cylinder(pose, half_height, radius),
        ColliderShape::Plane { normal, constant } => plane(pose, normal, constant),
    }
}

fn box_edges(world: Mat4, half: Vec3) -> Vec<[Vec3; 2]> {
    let mut corners = [Vec3::ZERO; 8];
    for (index, corner) in corners.iter_mut().enumerate() {
        let sign = Vec3::new(
            if index & 1 == 0 { -1.0 } else { 1.0 },
            if index & 2 == 0 { -1.0 } else { 1.0 },
            if index & 4 == 0 { -1.0 } else { 1.0 },
        );
        *corner = world.transform_point3(sign * half);
    }
    let pairs = [
        (0, 1),
        (0, 2),
        (0, 4),
        (1, 3),
        (1, 5),
        (2, 3),
        (2, 6),
        (3, 7),
        (4, 5),
        (4, 6),
        (5, 7),
        (6, 7),
    ];
    pairs
        .iter()
        .map(|&(a, b)| [corners[a], corners[b]])
        .collect()
}

/// Three great circles: one per local axis, rotated into world space.
fn sphere_rings(center: Vec3, radius: f32) -> Vec<[Vec3; 2]> {
    let mut segments = Vec::with_capacity(SEGMENTS * 3);
    for axis in 0..3 {
        let (u, v) = match axis {
            0 => (Vec3::Y, Vec3::Z),
            1 => (Vec3::X, Vec3::Z),
            _ => (Vec3::X, Vec3::Y),
        };
        push_ring(&mut segments, |angle| {
            center + (u * angle.cos() + v * angle.sin()) * radius
        });
    }
    segments
}

fn capsule(pose: Mat4, half_height: f32, radius: f32) -> Vec<[Vec3; 2]> {
    let (_, rotation, translation) = pose.to_scale_rotation_translation();
    let axis = rotation * Vec3::Y;
    let top = translation + axis * half_height;
    let bottom = translation - axis * half_height;
    let mut segments = Vec::new();
    push_ring(&mut segments, |angle| {
        rotation * Vec3::new(angle.cos() * radius, half_height, angle.sin() * radius) + translation
    });
    push_ring(&mut segments, |angle| {
        rotation * Vec3::new(angle.cos() * radius, -half_height, angle.sin() * radius) + translation
    });
    for side in 0..4 {
        let angle = side as f32 * std::f32::consts::FRAC_PI_2;
        let offset = rotation * Vec3::new(angle.cos() * radius, 0.0, angle.sin() * radius);
        segments.push([top + offset, bottom + offset]);
    }
    for (center, pole) in [(top, 1.0), (bottom, -1.0)] {
        for arc in 0..2 {
            let base = arc as f32 * std::f32::consts::FRAC_PI_2;
            push_polyline(&mut segments, |step| {
                let angle = std::f32::consts::FRAC_PI_2 * (step as f32 / (SEGMENTS / 2) as f32);
                let local = Vec3::new(
                    angle.cos() * base.cos() * radius,
                    pole * angle.sin() * radius,
                    angle.cos() * base.sin() * radius,
                );
                rotation * local + center
            });
        }
    }
    segments
}

fn cylinder(pose: Mat4, half_height: f32, radius: f32) -> Vec<[Vec3; 2]> {
    let (_, rotation, translation) = pose.to_scale_rotation_translation();
    let mut segments = Vec::new();
    for height in [half_height, -half_height] {
        push_ring(&mut segments, |angle| {
            rotation * Vec3::new(angle.cos() * radius, height, angle.sin() * radius) + translation
        });
    }
    for side in 0..4 {
        let angle = side as f32 * std::f32::consts::FRAC_PI_2;
        let offset = rotation * Vec3::new(angle.cos() * radius, 0.0, angle.sin() * radius);
        segments.push([
            translation + offset + rotation * Vec3::Y * half_height,
            translation + offset - rotation * Vec3::Y * half_height,
        ]);
    }
    segments
}

/// A half-space has no bounded extent; the wireframe is a square on the plane.
fn plane(pose: Mat4, normal: Vec3, constant: f32) -> Vec<[Vec3; 2]> {
    if !normal.is_finite() || !constant.is_finite() || normal.length_squared() < 1.0e-12 {
        return Vec::new();
    }
    let normal = normal.normalize();
    let anchor = pose.w_axis.truncate();
    let distance = normal.dot(anchor) + constant;
    let origin = anchor - normal * distance;
    let tangent = if normal.x.abs() < 0.9 {
        normal.cross(Vec3::X).normalize()
    } else {
        normal.cross(Vec3::Y).normalize()
    };
    let bitangent = normal.cross(tangent).normalize();
    let half = PLANE_HALF_SIZE;
    let corners = [
        origin - tangent * half - bitangent * half,
        origin + tangent * half - bitangent * half,
        origin + tangent * half + bitangent * half,
        origin - tangent * half + bitangent * half,
    ];
    (0..4)
        .map(|index| [corners[index], corners[(index + 1) % 4]])
        .collect()
}

fn push_ring(segments: &mut Vec<[Vec3; 2]>, point: impl Fn(f32) -> Vec3) {
    let mut previous = point(0.0);
    for step in 1..=SEGMENTS {
        let angle = step as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        let next = point(angle);
        segments.push([previous, next]);
        previous = next;
    }
}

fn push_polyline(segments: &mut Vec<[Vec3; 2]>, point: impl Fn(usize) -> Vec3) {
    let mut previous = point(0);
    for step in 1..=SEGMENTS / 2 {
        let next = point(step);
        segments.push([previous, next]);
        previous = next;
    }
}

fn clip_to_rect(ndc: Vec3, rect: egui::Rect) -> Option<egui::Pos2> {
    // The scene flips Y for Vulkan and the editor texture shows that image as-is, so the
    // unflipped camera NDC maps straight onto the viewport rect.
    let x = rect.min.x + (ndc.x * 0.5 + 0.5) * rect.width();
    let y = rect.min.y + (0.5 - ndc.y * 0.5) * rect.height();
    egui::pos2(x, y).is_finite().then_some(egui::pos2(x, y))
}

pub(crate) fn paint(
    painter: &egui::Painter,
    rect: egui::Rect,
    camera: &render::Camera,
    world: &Scene,
    selection: &crate::selection::Selection,
) {
    let view_proj = camera.projection(rect.aspect_ratio()) * camera.view();
    let line = |a: Vec3, b: Vec3, color: egui::Color32| {
        let Some(a) = clip_to_rect(project(view_proj, a), rect) else {
            return;
        };
        let Some(b) = clip_to_rect(project(view_proj, b), rect) else {
            return;
        };
        painter.line_segment([a, b], egui::Stroke::new(1.0, color));
    };
    for entity in selection.entities() {
        let Ok(Some(collider)) = world.get::<scene::Collider>(*entity) else {
            continue;
        };
        let Ok(pose) = world.world(*entity) else {
            continue;
        };
        let scale = scene::world_scale(pose);
        if !scale.is_finite() || scale.min_element() <= 0.0 {
            continue;
        }
        let shape = collider.shape.scaled_by(scale);
        let (_, rotation, translation) = pose.to_scale_rotation_translation();
        let pose = Mat4::from_rotation_translation(rotation, translation)
            * Mat4::from_rotation_translation(collider.rotation, collider.offset * scale);
        if !pose.is_finite() {
            continue;
        }
        let color = match collider.shape {
            ColliderShape::Box { .. } => BOX_COLOR,
            ColliderShape::Sphere { .. } => SPHERE_COLOR,
            ColliderShape::Capsule { .. } => CAPSULE_COLOR,
            ColliderShape::Cylinder { .. } => CYLINDER_COLOR,
            ColliderShape::Plane { .. } => PLANE_COLOR,
        };
        for [a, b] in segments(pose, &shape) {
            line(a, b, color);
        }
    }
}

/// Draws script debug lines: `(a, b, rgba)` in world space.
pub(crate) fn paint_lines(
    painter: &egui::Painter,
    rect: egui::Rect,
    camera: &render::Camera,
    lines: &[(Vec3, Vec3, [f32; 4])],
) {
    let view_proj = camera.projection(rect.aspect_ratio()) * camera.view();
    for (a, b, rgba) in lines {
        let Some(a) = clip_to_rect(project(view_proj, *a), rect) else {
            continue;
        };
        let Some(b) = clip_to_rect(project(view_proj, *b), rect) else {
            continue;
        };
        let color = egui::Color32::from_rgba_unmultiplied(
            (rgba[0].clamp(0.0, 1.0) * 255.0) as u8,
            (rgba[1].clamp(0.0, 1.0) * 255.0) as u8,
            (rgba[2].clamp(0.0, 1.0) * 255.0) as u8,
            (rgba[3].clamp(0.0, 1.0) * 255.0) as u8,
        );
        painter.line_segment([a, b], egui::Stroke::new(1.0, color));
    }
}

fn project(view_proj: Mat4, point: Vec3) -> Vec3 {    let clip = view_proj * point.extend(1.0);
    if clip.w.abs() < 1.0e-6 {
        return Vec3::splat(f32::NAN);
    }
    clip.truncate() / clip.w
}

#[cfg(test)]
mod tests {
    use glam::Vec3;
    use scene::ColliderShape;

    use super::segments;

    fn finite(points: &[[Vec3; 2]]) -> bool {
        points
            .iter()
            .flatten()
            .all(|point| point.is_finite() && point.length() < 1.0e6)
    }

    #[test]
    fn every_shape_yields_world_space_segments() {
        let pose = glam::Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        let shapes = [
            ColliderShape::Box {
                half_extent: Vec3::new(0.5, 1.0, 0.25),
            },
            ColliderShape::Sphere { radius: 0.5 },
            ColliderShape::Capsule {
                half_height: 0.5,
                radius: 0.3,
            },
            ColliderShape::Cylinder {
                half_height: 0.7,
                radius: 0.4,
            },
            ColliderShape::Plane {
                normal: Vec3::Y,
                constant: 0.0,
            },
        ];
        for shape in shapes {
            let points = segments(pose, &shape);
            assert!(!points.is_empty(), "{shape:?}");
            assert!(finite(&points), "{shape:?}");
        }
    }

    #[test]
    fn scaled_capsule_follows_the_scale() {
        let scale = Vec3::new(2.0, 3.0, 2.0);
        let shape = ColliderShape::Capsule {
            half_height: 1.0,
            radius: 0.5,
        }
        .scaled_by(scale);
        let points = segments(glam::Mat4::IDENTITY, &shape);
        let top = points
            .iter()
            .flatten()
            .map(|p| p.y)
            .fold(f32::MIN, f32::max);
        let bottom = points
            .iter()
            .flatten()
            .map(|p| p.y)
            .fold(f32::MAX, f32::min);
        // Cylinder half height plus the hemisphere radius, both scaled on Y here.
        assert!((top - 4.0).abs() < 1.0e-4, "{top}");
        assert!((bottom + 4.0).abs() < 1.0e-4, "{bottom}");
    }

    #[test]
    fn plane_wireframe_sits_on_the_plane() {
        let points = segments(
            glam::Mat4::IDENTITY,
            &ColliderShape::Plane {
                normal: Vec3::new(0.0, 1.0, 0.0),
                constant: -2.0,
            },
        );
        for point in points.iter().flatten() {
            // normal · p + constant = 0, so the plane sits at y = 2.
            assert!((point.y - 2.0).abs() < 1.0e-4, "{point}");
        }
    }
}
