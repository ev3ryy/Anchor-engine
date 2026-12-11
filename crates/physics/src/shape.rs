use scene::ColliderShape;

use crate::Error;

/// A collider shape reduced to the values that define it, so equal shapes share one Jolt shape.
///
/// Values are post-scale: `Physics::sync` scales the collider by the entity's world scale
/// before building the key, so two entities with different local shapes but the same world
/// geometry share one Jolt shape.
///
/// Floats are stored as bit patterns: `f32` is not `Eq`/`Hash`, and the backend treats two
/// shapes with identical bits as identical. `offset` and `rotation` are part of the key because
/// they are baked into the Jolt shape rather than applied per body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShapeKey {
    Box {
        half_extent: [u32; 3],
        offset: [u32; 3],
        rotation: [u32; 4],
    },
    Sphere {
        radius: u32,
        offset: [u32; 3],
        rotation: [u32; 4],
    },
    Capsule {
        half_height: u32,
        radius: u32,
        offset: [u32; 3],
        rotation: [u32; 4],
    },
    Cylinder {
        half_height: u32,
        radius: u32,
        offset: [u32; 3],
        rotation: [u32; 4],
    },
    Plane {
        normal: [u32; 3],
        constant: u32,
    },
}

impl ShapeKey {
    pub fn new(shape: &ColliderShape, offset: scene::Vec3, rotation: scene::Quat) -> Self {
        let offset = bits3(offset);
        let rotation = bits4(rotation);
        match *shape {
            ColliderShape::Box { half_extent } => Self::Box {
                half_extent: bits3(half_extent),
                offset,
                rotation,
            },
            ColliderShape::Sphere { radius } => Self::Sphere {
                radius: radius.to_bits(),
                offset,
                rotation,
            },
            ColliderShape::Capsule {
                half_height,
                radius,
            } => Self::Capsule {
                half_height: half_height.to_bits(),
                radius: radius.to_bits(),
                offset,
                rotation,
            },
            ColliderShape::Cylinder {
                half_height,
                radius,
            } => Self::Cylinder {
                half_height: half_height.to_bits(),
                radius: radius.to_bits(),
                offset,
                rotation,
            },
            ColliderShape::Plane { normal, constant } => Self::Plane {
                normal: bits3(normal),
                constant: constant.to_bits(),
            },
        }
    }
}

/// Builds the Jolt shape for `key`. Shapes are immutable and shared by every body using them.
pub(crate) fn build(key: &ShapeKey) -> Result<oxijolt::Shape, Error> {
    let base = match *key {
        ShapeKey::Box { half_extent, .. } => oxijolt::Shape::new_box(vec3(unbits3(half_extent)))?,
        ShapeKey::Sphere { radius, .. } => oxijolt::Shape::new_sphere(unbits(radius))?,
        ShapeKey::Capsule {
            half_height,
            radius,
            ..
        } => oxijolt::Shape::new_capsule(unbits(half_height), unbits(radius))?,
        ShapeKey::Cylinder {
            half_height,
            radius,
            ..
        } => oxijolt::Shape::new_cylinder(unbits(half_height), unbits(radius))?,
        ShapeKey::Plane { normal, constant } => {
            oxijolt::Shape::new_plane(vec3(unbits3(normal)), unbits(constant), 1000.0)?
        }
    };
    let (offset, rotation) = match *key {
        ShapeKey::Box {
            offset, rotation, ..
        }
        | ShapeKey::Sphere {
            offset, rotation, ..
        }
        | ShapeKey::Capsule {
            offset, rotation, ..
        }
        | ShapeKey::Cylinder {
            offset, rotation, ..
        } => (unbits3(offset), unbits4(rotation)),
        ShapeKey::Plane { .. } => return Ok(base),
    };
    if offset == scene::Vec3::ZERO && rotation == scene::Quat::IDENTITY {
        return Ok(base);
    }
    // A single-child compound is how Jolt offsets and rotates a shape without a body offset.
    Ok(oxijolt::Shape::new_compound(&[oxijolt::CompoundChild {
        shape: &base,
        position: vec3(offset),
        rotation: quat(rotation),
        user_data: 0,
    }])?)
}

fn unbits(bits: u32) -> f32 {
    f32::from_bits(bits)
}

fn unbits3(bits: [u32; 3]) -> scene::Vec3 {
    scene::Vec3::new(unbits(bits[0]), unbits(bits[1]), unbits(bits[2]))
}

fn unbits4(bits: [u32; 4]) -> scene::Quat {
    scene::Quat::from_xyzw(
        unbits(bits[0]),
        unbits(bits[1]),
        unbits(bits[2]),
        unbits(bits[3]),
    )
}

fn bits3(value: scene::Vec3) -> [u32; 3] {
    [value.x.to_bits(), value.y.to_bits(), value.z.to_bits()]
}

fn bits4(value: scene::Quat) -> [u32; 4] {
    [
        value.x.to_bits(),
        value.y.to_bits(),
        value.z.to_bits(),
        value.w.to_bits(),
    ]
}

pub(crate) fn vec3(value: scene::Vec3) -> oxijolt::Vec3 {
    oxijolt::Vec3::new(value.x, value.y, value.z)
}

pub(crate) fn rvec3(value: scene::Vec3) -> oxijolt::RVec3 {
    oxijolt::RVec3::new(value.x, value.y, value.z)
}

pub(crate) fn quat(value: scene::Quat) -> oxijolt::Quat {
    oxijolt::Quat::from_xyzw(value.x, value.y, value.z, value.w)
}

pub(crate) fn scene_rvec3(value: oxijolt::RVec3) -> scene::Vec3 {
    scene::Vec3::new(value.x, value.y, value.z)
}

pub(crate) fn scene_vec3(value: oxijolt::Vec3) -> scene::Vec3 {
    scene::Vec3::new(value.x, value.y, value.z)
}

pub(crate) fn scene_quat(value: oxijolt::Quat) -> scene::Quat {
    scene::Quat::from_xyzw(value.x, value.y, value.z, value.w)
}
