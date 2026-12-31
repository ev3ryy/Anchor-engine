use animation::SkinMatrix;
use glam::Vec3;
use scene::Entity;

use crate::culling::Bounds;

/// Total palette entries in the per-frame skin buffer (4 MiB at 128 bytes per entry).
pub const MAX_SKIN_JOINTS: usize = 32_768;
/// `InstanceData::skin_base` value for static draws and the identity fallback.
pub const SKIN_NONE: u32 = 0xFFFF_FFFF;
pub const SKIN_PALETTE_CAPACITY: usize = MAX_SKIN_JOINTS;

/// Monotonic allocator for per-frame palette bases. Overflow leaves the cursor untouched so
/// remaining draws keep the same fallback path (identity skinning, bind bounds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SkinPaletteCursor {
    next: usize,
}

impl SkinPaletteCursor {
    pub(crate) const fn new() -> Self {
        Self { next: 0 }
    }

    #[cfg(test)]
    pub(crate) fn next(&self) -> usize {
        self.next
    }

    pub(crate) fn allocate(&mut self, joints: usize) -> Option<u32> {
        let end = self.next.checked_add(joints)?;
        if end > SKIN_PALETTE_CAPACITY {
            return None;
        }
        let base = u32::try_from(self.next).ok()?;
        self.next = end;
        Some(base)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinBounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl SkinBounds {
    pub(crate) fn to_bounds(self) -> Bounds {
        Bounds::from_min_max(self.min, self.max)
    }
}

/// Conservative local bounds for a skinned mesh: the union of the bind AABB
/// transformed by every skin matrix (all 8 corners each).
pub fn skin_bounds(
    palette: &[SkinMatrix],
    bind_min: [f32; 3],
    bind_max: [f32; 3],
) -> SkinBounds {
    if palette.is_empty() {
        return SkinBounds {
            min: bind_min,
            max: bind_max,
        };
    }
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(f32::MIN);
    let mut any = false;
    for entry in palette {
        let matrix = entry.skin.to_glam();
        for x in [bind_min[0], bind_max[0]] {
            for y in [bind_min[1], bind_max[1]] {
                for z in [bind_min[2], bind_max[2]] {
                    let point = matrix.transform_point3(Vec3::new(x, y, z));
                    if point.is_finite() {
                        lo = lo.min(point);
                        hi = hi.max(point);
                        any = true;
                    }
                }
            }
        }
    }
    if any {
        SkinBounds {
            min: lo.to_array(),
            max: hi.to_array(),
        }
    } else {
        SkinBounds {
            min: bind_min,
            max: bind_max,
        }
    }
}

#[derive(Clone, Copy)]
pub struct SkinEntry<'a> {
    pub entity: Entity,
    pub palette: &'a [SkinMatrix],
    pub bounds: Option<SkinBounds>,
}

#[derive(Clone, Copy)]
pub struct SkinFrame<'a> {
    pub entries: &'a [SkinEntry<'a>],
}

impl<'a> SkinFrame<'a> {
    pub const fn empty() -> Self {
        Self { entries: &[] }
    }

    pub const fn new(entries: &'a [SkinEntry<'a>]) -> Self {
        Self { entries }
    }
}

impl Default for SkinFrame<'_> {
    fn default() -> Self {
        Self::empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkinDiagnostics {
    pub skinned_draws: u32,
    pub palette_joints: u32,
    pub palette_fallbacks: u32,
    pub palette_overflows: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SkinDraw {
    pub base: u32,
    pub bounds: Option<Bounds>,
}

impl SkinDraw {
    pub(crate) fn static_draw() -> Self {
        Self {
            base: SKIN_NONE,
            bounds: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use animation::{
        Mat4 as AnimMat4, SkinMatrix, SkinPalette, Vec3 as AnimVec3,
        skin_normal as reference_normal, skin_position as reference_position, normal_matrix,
    };

    use super::{MAX_SKIN_JOINTS, SKIN_PALETTE_CAPACITY, skin_bounds};

    const SKINNED_PASS_SHADERS: &[&str] = &[
        "visibility_skinned",
        "visibility_cutout_skinned",
        "shadow_skinned",
        "shadow_cutout_skinned",
        "silhouette_skinned",
    ];

    fn palette(scale: f32, offset: [f32; 3]) -> Vec<SkinMatrix> {
        let matrix = AnimMat4::from_cols([
            [scale, 0.0, 0.0, 0.0],
            [0.0, scale, 0.0, 0.0],
            [0.0, 0.0, scale, 0.0],
            [offset[0], offset[1], offset[2], 1.0],
        ]);
        vec![SkinMatrix {
            skin: matrix,
            normal: normal_matrix(matrix),
        }]
    }

    #[test]
    fn bounds_are_the_union_of_transformed_corners() {
        let palette = palette(2.0, [1.0, 0.0, 0.0]);
        let bounds = skin_bounds(&palette, [-0.5, -0.5, -0.5], [0.5, 0.5, 0.5]);
        assert_eq!(bounds.min, [0.0, -1.0, -1.0]);
        assert_eq!(bounds.max, [2.0, 1.0, 1.0]);
    }

    #[test]
    fn empty_or_nonfinite_palette_falls_back_to_bind_bounds() {
        let fallback = skin_bounds(&[], [-1.0, -2.0, -3.0], [4.0, 5.0, 6.0]);
        assert_eq!(fallback.min, [-1.0, -2.0, -3.0]);
        assert_eq!(fallback.max, [4.0, 5.0, 6.0]);
    }

    #[test]
    fn palette_capacity_matches_the_frame_budget() {
        assert_eq!(MAX_SKIN_JOINTS, 32_768);
        assert_eq!(SKIN_PALETTE_CAPACITY, MAX_SKIN_JOINTS);
        assert_eq!(MAX_SKIN_JOINTS * std::mem::size_of::<SkinMatrix>(), 4 * 1024 * 1024);
        assert_eq!(super::SKIN_NONE, u32::MAX);
    }

    #[test]
    fn palette_cursor_fills_to_capacity_and_rejects_overflow() {
        let mut cursor = super::SkinPaletteCursor::new();
        assert_eq!(cursor.allocate(1024), Some(0));
        assert_eq!(cursor.allocate(1024), Some(1024));
        for expected in (2048..SKIN_PALETTE_CAPACITY).step_by(1024) {
            assert_eq!(cursor.allocate(1024), Some(expected as u32));
        }
        assert_eq!(cursor.next(), SKIN_PALETTE_CAPACITY);
        assert_eq!(cursor.allocate(1), None);
        assert_eq!(cursor.next(), SKIN_PALETTE_CAPACITY);
        assert_eq!(cursor.allocate(usize::MAX), None);
        assert_eq!(cursor.next(), SKIN_PALETTE_CAPACITY);

        let mut partial = super::SkinPaletteCursor::new();
        assert_eq!(partial.allocate(SKIN_PALETTE_CAPACITY - 1), Some(0));
        assert_eq!(partial.allocate(2), None);
        assert_eq!(partial.next(), SKIN_PALETTE_CAPACITY - 1);
        assert_eq!(partial.allocate(1), Some((SKIN_PALETTE_CAPACITY - 1) as u32));
    }

    #[test]
    fn every_skinned_pass_uses_the_shared_skin_library() {
        for name in SKINNED_PASS_SHADERS {
            let source = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("shaders")
                    .join(format!("{name}.slang")),
            )
            .expect("skinned shader");
            assert!(
                source.contains("skin_lib.slang"),
                "{name} must include skin_lib.slang"
            );
            assert!(
                source.contains("skin_position("),
                "{name} must skin positions"
            );
        }
        let shade_lib = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders/shade_lib.slang"),
        )
        .expect("shade_lib");
        assert!(shade_lib.contains("skin_lib.slang"));
        assert!(shade_lib.contains("skin_position("));
        assert!(shade_lib.contains("skin_normal("));
        let skin_lib = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders/skin_lib.slang"),
        )
        .expect("skin_lib");
        assert!(skin_lib.contains("skin_position"));
        assert!(skin_lib.contains("skin_normal"));
        assert!(skin_lib.contains("binding(6, 0)"));
    }

    #[test]
    fn reference_skinning_matches_the_shader_formula() {
        // CPU equivalent of skin_lib.slang: fixed weight order, normalize after the sum.
        fn shader_position(palette: &[SkinMatrix], joints: [u16; 4], weights: [u8; 4], p: [f32; 3]) -> [f32; 3] {
            let mut accumulated = [0.0f32; 3];
            for index in 0..4 {
                let matrix = palette[joints[index] as usize].skin.to_glam();
                let w = f32::from(weights[index]) / 255.0;
                let point = matrix.transform_point3(glam::Vec3::from(p));
                for axis in 0..3 {
                    accumulated[axis] += point[axis] * w;
                }
            }
            accumulated
        }
        fn shader_normal(palette: &[SkinMatrix], joints: [u16; 4], weights: [u8; 4], n: [f32; 3]) -> [f32; 3] {
            let mut accumulated = glam::Vec3::ZERO;
            for index in 0..4 {
                let matrix = palette[joints[index] as usize].normal.to_glam();
                let w = f32::from(weights[index]) / 255.0;
                accumulated += matrix.transform_vector3(glam::Vec3::from(n)) * w;
            }
            let len2 = accumulated.length_squared();
            if len2 < 1.0e-12 {
                return n;
            }
            (accumulated * len2.sqrt().recip()).to_array()
        }

        let rig = animation::Rig::from_joints(
            "fixture",
            vec![
                animation::RigJoint {
                    name: "root".into(),
                    parent: None,
                    rest: animation::Transform::IDENTITY,
                },
                animation::RigJoint {
                    name: "child".into(),
                    parent: Some("root".into()),
                    rest: animation::Transform {
                        translation: AnimVec3::new(0.0, 1.0, 0.0),
                        rotation: animation::Quat::IDENTITY,
                        scale: AnimVec3::ONE,
                    },
                },
            ],
        )
        .expect("rig");
        let mut models = rig.rest_model_matrices();
        models[0] = animation::Mat4::from_cols([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.70710677, 0.70710677, 0.0],
            [0.0, -0.70710677, 0.70710677, 0.0],
            [0.25, 0.5, -0.25, 1.0],
        ]);
        models[1] = animation::Mat4::from_cols([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 1.5, 0.0, 1.0],
        ]);
        let mut palette = SkinPalette::new(2);
        palette.compute(&rig, &models).expect("palette");
        let skin_vertex = animation::SkinVertex {
            joints: [0, 1, 0, 0],
            weights: [128, 127, 0, 0],
        };
        let position = AnimVec3::new(0.2, -0.3, 0.5);
        let normal = AnimVec3::new(0.0, 0.6, 0.8);
        let reference = reference_position(&palette, &skin_vertex, position);
        let reference = [reference.x, reference.y, reference.z];
        let got = shader_position(
            palette.entries(),
            skin_vertex.joints,
            skin_vertex.weights,
            [position.x, position.y, position.z],
        );
        for axis in 0..3 {
            assert!(
                (got[axis] - reference[axis]).abs() < 1.0e-4,
                "position axis {axis}: {} vs {}",
                got[axis],
                reference[axis]
            );
        }
        let reference_n = reference_normal(&palette, &skin_vertex, normal);
        let reference_n = [reference_n.x, reference_n.y, reference_n.z];
        let got_n = shader_normal(
            palette.entries(),
            skin_vertex.joints,
            skin_vertex.weights,
            [normal.x, normal.y, normal.z],
        );
        for axis in 0..3 {
            assert!(
                (got_n[axis] - reference_n[axis]).abs() < 1.0e-4,
                "normal axis {axis}: {} vs {}",
                got_n[axis],
                reference_n[axis]
            );
        }
    }
}
