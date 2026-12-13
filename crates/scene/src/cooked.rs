use std::mem::{align_of, size_of};

use bytemuck::{Pod, Zeroable, bytes_of, try_cast_slice, try_from_bytes};
use glam::Mat4;

use crate::{
    AssetId, Camera, Character, Collider, ColliderShape, CollisionLayer, ComponentId, Environment,
    Light, MeshRenderer, Model, MotionType, Name, Primitive, Quat, RigidBody, Scene, Script,
    Transform, Vec3,
};

pub const ALIGN: usize = 64;
pub const HEADER_SIZE: usize = 128;
pub const NONE: u32 = u32::MAX;
pub const MAGIC: u32 = u32::from_le_bytes(*b"SCN1");
pub const VERSION: u32 = 4;
pub const MESH_CUBE: u32 = 0;
pub const MESH_SPHERE: u32 = 1;
pub const MESH_CYLINDER: u32 = 2;
pub const MESH_CAPSULE: u32 = 3;
pub const MESH_PLANE: u32 = 4;
pub const MESH_CONE: u32 = 5;
pub const MESH_WEDGE: u32 = 6;
pub const LIGHT_DIRECTIONAL: u32 = 0;
pub const LIGHT_POINT: u32 = 1;
pub const LIGHT_SPOT: u32 = 2;
pub const COLLIDER_BOX: u32 = 0;
pub const COLLIDER_SPHERE: u32 = 1;
pub const COLLIDER_CAPSULE: u32 = 2;
pub const COLLIDER_CYLINDER: u32 = 3;
pub const COLLIDER_PLANE: u32 = 4;
pub const MOTION_STATIC: u32 = 0;
pub const MOTION_KINEMATIC: u32 = 1;
pub const MOTION_DYNAMIC: u32 = 2;
pub const LAYER_WORLD: u32 = 0;
pub const LAYER_PROP: u32 = 1;
pub const LAYER_CHARACTER: u32 = 2;

/// Every flag bit the current cooked format can carry; a mask with any other bit is corrupt.
///
/// Bit `n` is component id `n`. The engine's own ids are frozen, so the mask is folded from
/// [`ComponentId::engine_ids`] rather than hand-listed; a project component is never cooked.
const KNOWN_MASK: u32 = {
    let mut mask = 0;
    let mut index = 0;
    while index < ComponentId::ENGINE.len() {
        mask |= 1u32 << ComponentId::ENGINE[index].raw();
        index += 1;
    }
    mask
};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Header {
    pub magic: u32,
    pub version: u32,
    pub entity_count: u32,
    pub mesh_count: u32,
    pub camera_count: u32,
    pub light_count: u32,
    pub string_count: u32,
    pub string_bytes: u32,
    pub first_root: u32,
    pub entities: u32,
    pub locals: u32,
    pub worlds: u32,
    pub meshes: u32,
    pub cameras: u32,
    pub lights: u32,
    pub strings: u32,
    pub string_data: u32,
    pub environment_count: u32,
    pub environments: u32,
    pub collider_count: u32,
    pub colliders: u32,
    pub rigid_body_count: u32,
    pub rigid_bodies: u32,
    pub character_count: u32,
    pub characters: u32,
    pub script_count: u32,
    pub scripts: u32,
    /// Zero in files written before scripts existed; the old pads were always written as zero.
    pub _pad1: [u8; 12],
    pub _pad2: [u8; 4],
    pub _pad3: [u8; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct CookedEntity {
    pub parent: u32,
    pub first_child: u32,
    pub next_sibling: u32,
    pub name: u32,
    pub mask: u32,
    pub _pad0: u32,
    pub _pad1: u32,
    pub _pad2: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CookedTransform {
    pub translation: [f32; 4],
    pub rotation: [f32; 4],
    pub scale: [f32; 4],
}

impl CookedTransform {
    pub fn from_transform(transform: Transform) -> Self {
        let translation = transform.translation;
        let rotation = transform.rotation;
        let scale = transform.scale;
        Self {
            translation: [translation.x, translation.y, translation.z, 0.0],
            rotation: [rotation.x, rotation.y, rotation.z, rotation.w],
            scale: [scale.x, scale.y, scale.z, 1.0],
        }
    }

    pub fn to_transform(self) -> Transform {
        Transform {
            translation: Vec3::new(
                self.translation[0],
                self.translation[1],
                self.translation[2],
            ),
            rotation: Quat::from_xyzw(
                self.rotation[0],
                self.rotation[1],
                self.rotation[2],
                self.rotation[3],
            ),
            scale: Vec3::new(self.scale[0], self.scale[1], self.scale[2]),
        }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct CookedMesh {
    pub entity: u32,
    pub kind: u32,
    pub _pad: [u8; 8],
    pub material: [u8; 16],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CookedCamera {
    pub entity: u32,
    pub _pad0: u32,
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
    pub _pad1: [f32; 3],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CookedLight {
    pub entity: u32,
    pub kind: u32,
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    pub inner_cone_cos: f32,
    pub outer_cone_cos: f32,
    pub _pad: [f32; 3],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CookedEnvironment {
    pub entity: u32,
    pub _pad0: u32,
    pub sky: [f32; 3],
    pub ambient_intensity: f32,
    pub ground: [f32; 3],
    pub skybox_intensity: f32,
    pub skybox: [u8; 16],
    pub skybox_rotation: f32,
    pub _pad1: f32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CookedCollider {
    pub entity: u32,
    pub kind: u32,
    /// Box half extent, sphere radius, capsule/cylinder half height and radius, plane constant.
    pub params: [f32; 4],
    /// Plane normal; zero for every other kind.
    pub normal: [f32; 4],
    pub offset: [f32; 4],
    pub rotation: [f32; 4],
    /// Bit 0 — sensor, bits 1..3 — [`CollisionLayer`].
    pub flags: u32,
    pub _pad: u32,
}

impl CookedCollider {
    pub fn from_collider(entity: u32, collider: &Collider) -> Self {
        let (kind, params, normal) = match collider.shape {
            ColliderShape::Box { half_extent } => (
                COLLIDER_BOX,
                [half_extent.x, half_extent.y, half_extent.z, 0.0],
                [0.0; 4],
            ),
            ColliderShape::Sphere { radius } => {
                (COLLIDER_SPHERE, [radius, 0.0, 0.0, 0.0], [0.0; 4])
            }
            ColliderShape::Capsule {
                half_height,
                radius,
            } => (
                COLLIDER_CAPSULE,
                [half_height, radius, 0.0, 0.0],
                [0.0; 4],
            ),
            ColliderShape::Cylinder {
                half_height,
                radius,
            } => (
                COLLIDER_CYLINDER,
                [half_height, radius, 0.0, 0.0],
                [0.0; 4],
            ),
            ColliderShape::Plane { normal, constant } => (
                COLLIDER_PLANE,
                [constant, 0.0, 0.0, 0.0],
                [normal.x, normal.y, normal.z, 0.0],
            ),
        };
        let layer = match collider.layer {
            CollisionLayer::World => LAYER_WORLD,
            CollisionLayer::Prop => LAYER_PROP,
            CollisionLayer::Character => LAYER_CHARACTER,
        };
        Self {
            entity,
            kind,
            params,
            normal,
            offset: [collider.offset.x, collider.offset.y, collider.offset.z, 0.0],
            rotation: [
                collider.rotation.x,
                collider.rotation.y,
                collider.rotation.z,
                collider.rotation.w,
            ],
            flags: u32::from(collider.sensor) | layer << 1,
            _pad: 0,
        }
    }

    pub fn to_collider(self) -> Option<Collider> {
        let shape = match self.kind {
            COLLIDER_BOX => ColliderShape::Box {
                half_extent: Vec3::new(self.params[0], self.params[1], self.params[2]),
            },
            COLLIDER_SPHERE => ColliderShape::Sphere {
                radius: self.params[0],
            },
            COLLIDER_CAPSULE => ColliderShape::Capsule {
                half_height: self.params[0],
                radius: self.params[1],
            },
            COLLIDER_CYLINDER => ColliderShape::Cylinder {
                half_height: self.params[0],
                radius: self.params[1],
            },
            COLLIDER_PLANE => ColliderShape::Plane {
                normal: Vec3::new(self.normal[0], self.normal[1], self.normal[2]),
                constant: self.params[0],
            },
            _ => return None,
        };
        let layer = match (self.flags >> 1) & 0b11 {
            LAYER_WORLD => CollisionLayer::World,
            LAYER_PROP => CollisionLayer::Prop,
            LAYER_CHARACTER => CollisionLayer::Character,
            _ => return None,
        };
        Some(Collider {
            shape,
            offset: Vec3::new(self.offset[0], self.offset[1], self.offset[2]),
            rotation: Quat::from_xyzw(
                self.rotation[0],
                self.rotation[1],
                self.rotation[2],
                self.rotation[3],
            ),
            sensor: self.flags & 1 != 0,
            layer,
        })
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CookedRigidBody {
    pub entity: u32,
    pub motion: u32,
    /// Negative — mass derived from the collider volume.
    pub mass: f32,
    pub friction: f32,
    pub restitution: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_factor: f32,
    /// Bit 0 — allow sleeping, bit 1 — continuous collision.
    pub flags: u32,
    pub _pad: [u32; 3],
}

impl CookedRigidBody {
    pub fn from_rigid_body(entity: u32, body: &RigidBody) -> Self {
        let motion = match body.motion {
            MotionType::Static => MOTION_STATIC,
            MotionType::Kinematic => MOTION_KINEMATIC,
            MotionType::Dynamic => MOTION_DYNAMIC,
        };
        Self {
            entity,
            motion,
            mass: body.mass.unwrap_or(-1.0),
            friction: body.friction,
            restitution: body.restitution,
            linear_damping: body.linear_damping,
            angular_damping: body.angular_damping,
            gravity_factor: body.gravity_factor,
            flags: u32::from(body.allow_sleeping) | u32::from(body.continuous) << 1,
            _pad: [0; 3],
        }
    }

    pub fn to_rigid_body(self) -> Option<RigidBody> {
        let motion = match self.motion {
            MOTION_STATIC => MotionType::Static,
            MOTION_KINEMATIC => MotionType::Kinematic,
            MOTION_DYNAMIC => MotionType::Dynamic,
            _ => return None,
        };
        Some(RigidBody {
            motion,
            mass: (self.mass >= 0.0).then_some(self.mass),
            friction: self.friction,
            restitution: self.restitution,
            linear_damping: self.linear_damping,
            angular_damping: self.angular_damping,
            gravity_factor: self.gravity_factor,
            allow_sleeping: self.flags & 1 != 0,
            continuous: self.flags & 2 != 0,
        })
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CookedCharacter {
    pub entity: u32,
    pub height: f32,
    pub radius: f32,
    pub eye_height: f32,
    pub walk_speed: f32,
    pub sprint_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    pub _pad: [u32; 4],
}

impl CookedCharacter {
    pub fn from_character(entity: u32, character: &Character) -> Self {
        Self {
            entity,
            height: character.height,
            radius: character.radius,
            eye_height: character.eye_height,
            walk_speed: character.walk_speed,
            sprint_speed: character.sprint_speed,
            jump_speed: character.jump_speed,
            gravity: character.gravity,
            _pad: [0; 4],
        }
    }

    pub fn to_character(self) -> Character {
        Character {
            height: self.height,
            radius: self.radius,
            eye_height: self.eye_height,
            walk_speed: self.walk_speed,
            sprint_speed: self.sprint_speed,
            jump_speed: self.jump_speed,
            gravity: self.gravity,
        }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct CookedScript {
    pub entity: u32,
    /// Index into the string table. Never `NONE`: a script with no module is invalid.
    pub module: u32,
    pub _pad: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct CookedStr {
    pub offset: u32,
    pub len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Misaligned,
    Magic,
    Version,
    Truncated,
    Overflow,
    Overlap,
    Range,
    Hierarchy,
    Mask,
    Column,
    Kind,
    Utf8,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Misaligned => write!(f, "cooked scene is misaligned"),
            Self::Magic => write!(f, "cooked scene magic"),
            Self::Version => write!(f, "cooked scene version"),
            Self::Truncated => write!(f, "cooked scene is truncated"),
            Self::Overflow => write!(f, "cooked scene section overflows"),
            Self::Overlap => write!(f, "cooked scene sections overlap"),
            Self::Range => write!(f, "cooked scene index is out of range"),
            Self::Hierarchy => write!(f, "cooked scene hierarchy"),
            Self::Mask => write!(f, "cooked scene component mask"),
            Self::Column => write!(f, "cooked scene column"),
            Self::Kind => write!(f, "cooked scene component kind"),
            Self::Utf8 => write!(f, "cooked scene string is not utf-8"),
        }
    }
}

impl std::error::Error for Error {}

const _: () = assert!(size_of::<Header>() == HEADER_SIZE);
const _: () = assert!(align_of::<Header>() <= ALIGN);
const _: () = assert!(size_of::<CookedEntity>() == 32 && align_of::<CookedEntity>() == 16);
const _: () = assert!(size_of::<CookedTransform>() == 48 && align_of::<CookedTransform>() == 16);
const _: () = assert!(Primitive::Cube.kind() == MESH_CUBE);
const _: () = assert!(Primitive::Sphere.kind() == MESH_SPHERE);
const _: () = assert!(Primitive::Cylinder.kind() == MESH_CYLINDER);
const _: () = assert!(Primitive::Capsule.kind() == MESH_CAPSULE);
const _: () = assert!(Primitive::Plane.kind() == MESH_PLANE);
const _: () = assert!(Primitive::Cone.kind() == MESH_CONE);
const _: () = assert!(Primitive::Wedge.kind() == MESH_WEDGE);
const _: () = assert!(size_of::<CookedMesh>() == 32 && align_of::<CookedMesh>() == 16);
const _: () = assert!(std::mem::offset_of!(CookedMesh, material) == 16);
const _: () = assert!(size_of::<CookedCamera>() == 32 && align_of::<CookedCamera>() == 16);
const _: () = assert!(size_of::<CookedLight>() == 48 && align_of::<CookedLight>() == 16);
const _: () =
    assert!(size_of::<CookedEnvironment>() == 64 && align_of::<CookedEnvironment>() == 16);
const _: () = assert!(size_of::<CookedCollider>() == 80 && align_of::<CookedCollider>() == 16);
const _: () = assert!(size_of::<CookedRigidBody>() == 48 && align_of::<CookedRigidBody>() == 16);
const _: () = assert!(size_of::<CookedCharacter>() == 48 && align_of::<CookedCharacter>() == 16);
const _: () = assert!(size_of::<CookedScript>() == 16 && align_of::<CookedScript>() == 16);
const _: () = assert!(size_of::<CookedStr>() == 8 && align_of::<CookedStr>() == 4);
const _: () = assert!(size_of::<Mat4>() == 64 && align_of::<Mat4>() == 16);

#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct Chunk([u8; ALIGN]);

pub struct AlignedBytes {
    chunks: Vec<Chunk>,
    len: usize,
}

impl AlignedBytes {
    pub fn from_slice(bytes: &[u8]) -> Self {
        let mut aligned = Self::with_len(bytes.len());
        aligned.as_mut_slice().copy_from_slice(bytes);
        aligned
    }

    pub fn with_len(len: usize) -> Self {
        let chunks = len.div_ceil(ALIGN);
        Self {
            chunks: vec![Chunk([0; ALIGN]); chunks],
            len,
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.storage()[..self.len]
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        let len = self.len;
        &mut self.storage_mut()[..len]
    }

    fn storage(&self) -> &[u8] {
        // `Chunk` is 64-aligned, so the allocation and this byte view share that alignment.
        unsafe {
            std::slice::from_raw_parts(self.chunks.as_ptr().cast(), self.chunks.len() * ALIGN)
        }
    }

    fn storage_mut(&mut self) -> &mut [u8] {
        unsafe {
            std::slice::from_raw_parts_mut(
                self.chunks.as_mut_ptr().cast(),
                self.chunks.len() * ALIGN,
            )
        }
    }
}

#[derive(Clone, Copy)]
pub struct Flat<'a> {
    pub first_root: u32,
    pub entities: &'a [CookedEntity],
    pub locals: &'a [CookedTransform],
    pub worlds: &'a [Mat4],
    pub meshes: &'a [CookedMesh],
    pub cameras: &'a [CookedCamera],
    pub lights: &'a [CookedLight],
    pub environments: &'a [CookedEnvironment],
    pub colliders: &'a [CookedCollider],
    pub rigid_bodies: &'a [CookedRigidBody],
    pub characters: &'a [CookedCharacter],
    pub scripts: &'a [CookedScript],
    pub strings: &'a [CookedStr],
    pub string_bytes: &'a [u8],
}

pub fn write(flat: &Flat<'_>) -> Result<AlignedBytes, Error> {
    if flat.locals.len() != flat.entities.len() || flat.worlds.len() != flat.entities.len() {
        return Err(Error::Range);
    }
    let mut buf = vec![0u8; HEADER_SIZE];
    let entities = write_section(&mut buf, align_of::<CookedEntity>(), flat.entities)?;
    let locals = write_section(&mut buf, align_of::<CookedTransform>(), flat.locals)?;
    let worlds = write_section(&mut buf, align_of::<Mat4>(), flat.worlds)?;
    let meshes = write_section(&mut buf, align_of::<CookedMesh>(), flat.meshes)?;
    let cameras = write_section(&mut buf, align_of::<CookedCamera>(), flat.cameras)?;
    let lights = write_section(&mut buf, align_of::<CookedLight>(), flat.lights)?;
    let environments = write_section(&mut buf, align_of::<CookedEnvironment>(), flat.environments)?;
    let colliders = write_section(&mut buf, align_of::<CookedCollider>(), flat.colliders)?;
    let rigid_bodies = write_section(&mut buf, align_of::<CookedRigidBody>(), flat.rigid_bodies)?;
    let characters = write_section(&mut buf, align_of::<CookedCharacter>(), flat.characters)?;
    let scripts = write_section(&mut buf, align_of::<CookedScript>(), flat.scripts)?;
    let strings = write_section(&mut buf, align_of::<CookedStr>(), flat.strings)?;
    let string_data = write_raw(&mut buf, flat.string_bytes)?;
    let header = Header {
        magic: MAGIC,
        version: VERSION,
        entity_count: count(flat.entities)?,
        mesh_count: count(flat.meshes)?,
        camera_count: count(flat.cameras)?,
        light_count: count(flat.lights)?,
        string_count: count(flat.strings)?,
        string_bytes: count(flat.string_bytes)?,
        first_root: flat.first_root,
        entities,
        locals,
        worlds,
        meshes,
        cameras,
        lights,
        strings,
        string_data,
        environment_count: count(flat.environments)?,
        environments,
        collider_count: count(flat.colliders)?,
        colliders,
        rigid_body_count: count(flat.rigid_bodies)?,
        rigid_bodies,
        character_count: count(flat.characters)?,
        characters,
        script_count: count(flat.scripts)?,
        scripts,
        _pad1: [0; 12],
        _pad2: [0; 4],
        _pad3: [0; 4],
    };
    buf[..HEADER_SIZE].copy_from_slice(bytes_of(&header));
    Ok(AlignedBytes::from_slice(&buf))
}

fn write_section<T: Pod>(buf: &mut Vec<u8>, align: usize, items: &[T]) -> Result<u32, Error> {
    if items.is_empty() {
        return Ok(0);
    }
    pad(buf, align);
    let offset = count_usize(buf.len())?;
    buf.extend_from_slice(try_cast_slice(items).map_err(|_| Error::Misaligned)?);
    Ok(offset)
}

fn write_raw(buf: &mut Vec<u8>, bytes: &[u8]) -> Result<u32, Error> {
    if bytes.is_empty() {
        return Ok(0);
    }
    let offset = count_usize(buf.len())?;
    buf.extend_from_slice(bytes);
    Ok(offset)
}

fn pad(buf: &mut Vec<u8>, align: usize) {
    let extra = (align - (buf.len() % align)) % align;
    buf.extend(std::iter::repeat_n(0, extra));
}

fn count<T>(items: &[T]) -> Result<u32, Error> {
    count_usize(items.len())
}

fn count_usize(len: usize) -> Result<u32, Error> {
    u32::try_from(len).map_err(|_| Error::Overflow)
}

pub struct CookedScene<'a> {
    entities: &'a [CookedEntity],
    locals: &'a [CookedTransform],
    worlds: &'a [Mat4],
    meshes: &'a [CookedMesh],
    cameras: &'a [CookedCamera],
    lights: &'a [CookedLight],
    environments: &'a [CookedEnvironment],
    colliders: &'a [CookedCollider],
    rigid_bodies: &'a [CookedRigidBody],
    characters: &'a [CookedCharacter],
    scripts: &'a [CookedScript],
    strings: &'a [CookedStr],
    string_bytes: &'a [u8],
}

impl<'a> CookedScene<'a> {
    pub fn validate(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() < HEADER_SIZE {
            return Err(Error::Truncated);
        }
        if bytes.as_ptr() as usize % ALIGN != 0 {
            return Err(Error::Misaligned);
        }
        let header: &Header =
            try_from_bytes(&bytes[..HEADER_SIZE]).map_err(|_| Error::Misaligned)?;
        if header.magic != MAGIC {
            return Err(Error::Magic);
        }
        if header.version != VERSION {
            return Err(Error::Version);
        }
        let len = bytes.len() as u64;
        let mut spans = vec![(0u64, HEADER_SIZE as u64)];
        let entities =
            section::<CookedEntity>(bytes, header.entities, header.entity_count, &mut spans, len)?;
        let locals =
            section::<CookedTransform>(bytes, header.locals, header.entity_count, &mut spans, len)?;
        let worlds = section::<Mat4>(bytes, header.worlds, header.entity_count, &mut spans, len)?;
        let meshes =
            section::<CookedMesh>(bytes, header.meshes, header.mesh_count, &mut spans, len)?;
        let cameras =
            section::<CookedCamera>(bytes, header.cameras, header.camera_count, &mut spans, len)?;
        let lights =
            section::<CookedLight>(bytes, header.lights, header.light_count, &mut spans, len)?;
        let environments = section::<CookedEnvironment>(
            bytes,
            header.environments,
            header.environment_count,
            &mut spans,
            len,
        )?;
        let strings =
            section::<CookedStr>(bytes, header.strings, header.string_count, &mut spans, len)?;
        let colliders = section::<CookedCollider>(
            bytes,
            header.colliders,
            header.collider_count,
            &mut spans,
            len,
        )?;
        let rigid_bodies = section::<CookedRigidBody>(
            bytes,
            header.rigid_bodies,
            header.rigid_body_count,
            &mut spans,
            len,
        )?;
        let characters = section::<CookedCharacter>(
            bytes,
            header.characters,
            header.character_count,
            &mut spans,
            len,
        )?;
        let scripts = section::<CookedScript>(
            bytes,
            header.scripts,
            header.script_count,
            &mut spans,
            len,
        )?;
        let string_bytes = raw_section(
            bytes,
            header.string_data,
            header.string_bytes,
            &mut spans,
            len,
        )?;
        disjoint(&mut spans)?;
        link_index(header.first_root, header.entity_count)?;
        let mut masks = vec![0u32; entities.len()];
        for (index, entity) in entities.iter().enumerate() {
            link_index(entity.parent, header.entity_count)?;
            link_index(entity.first_child, header.entity_count)?;
            link_index(entity.next_sibling, header.entity_count)?;
            if entity.parent != NONE && entity.parent >= index as u32 {
                return Err(Error::Hierarchy);
            }
            if entity.name == NONE {
                continue;
            }
            if entity.name >= header.string_count {
                return Err(Error::Range);
            }
            masks[index] |= 1 << ComponentId::Name.raw();
        }
        column(
            meshes,
            header.entity_count,
            1 << ComponentId::Mesh.raw(),
            &mut masks,
        )?;
        column(
            cameras,
            header.entity_count,
            1 << ComponentId::Camera.raw(),
            &mut masks,
        )?;
        column(
            lights,
            header.entity_count,
            1 << ComponentId::Light.raw(),
            &mut masks,
        )?;
        column(
            environments,
            header.entity_count,
            1 << ComponentId::Environment.raw(),
            &mut masks,
        )?;
        column(
            colliders,
            header.entity_count,
            1 << ComponentId::Collider.raw(),
            &mut masks,
        )?;
        column(
            rigid_bodies,
            header.entity_count,
            1 << ComponentId::RigidBody.raw(),
            &mut masks,
        )?;
        column(
            characters,
            header.entity_count,
            1 << ComponentId::Character.raw(),
            &mut masks,
        )?;
        column(
            scripts,
            header.entity_count,
            1 << ComponentId::Script.raw(),
            &mut masks,
        )?;
        for mesh in meshes {
            if Primitive::from_kind(mesh.kind).is_none() {
                return Err(Error::Kind);
            }
        }
        for script in scripts {
            if script.module >= header.string_count {
                return Err(Error::Range);
            }
        }
        for collider in colliders {
            if collider.to_collider().is_none() {
                return Err(Error::Kind);
            }
        }
        for body in rigid_bodies {
            if body.to_rigid_body().is_none() {
                return Err(Error::Kind);
            }
        }
        for light in lights {
            if light.kind != LIGHT_DIRECTIONAL
                && light.kind != LIGHT_POINT
                && light.kind != LIGHT_SPOT
            {
                return Err(Error::Kind);
            }
        }
        for (index, entity) in entities.iter().enumerate() {
            if entity.mask & !KNOWN_MASK != 0 || entity.mask != masks[index] {
                return Err(Error::Mask);
            }
        }
        for string in strings {
            let start = string.offset as u64;
            let end = start
                .checked_add(string.len as u64)
                .ok_or(Error::Overflow)?;
            if end > string_bytes.len() as u64 {
                return Err(Error::Range);
            }
            let start = string.offset as usize;
            let end = end as usize;
            if std::str::from_utf8(&string_bytes[start..end]).is_err() {
                return Err(Error::Utf8);
            }
        }
        hierarchy(entities, header.first_root)?;
        Ok(Self {
            entities,
            locals,
            worlds,
            meshes,
            cameras,
            lights,
            environments,
            colliders,
            rigid_bodies,
            characters,
            scripts,
            strings,
            string_bytes,
        })
    }

    pub fn entities(&self) -> &'a [CookedEntity] {
        self.entities
    }

    pub fn locals(&self) -> &'a [CookedTransform] {
        self.locals
    }

    pub fn worlds(&self) -> &'a [Mat4] {
        self.worlds
    }

    pub fn meshes(&self) -> &'a [CookedMesh] {
        self.meshes
    }

    pub fn cameras(&self) -> &'a [CookedCamera] {
        self.cameras
    }

    pub fn lights(&self) -> &'a [CookedLight] {
        self.lights
    }

    pub fn colliders(&self) -> &'a [CookedCollider] {
        self.colliders
    }

    pub fn rigid_bodies(&self) -> &'a [CookedRigidBody] {
        self.rigid_bodies
    }

    pub fn characters(&self) -> &'a [CookedCharacter] {
        self.characters
    }

    pub fn scripts(&self) -> &'a [CookedScript] {
        self.scripts
    }

    pub fn name(&self, entity: u32) -> Option<&'a str> {
        let index = self.entities.get(entity as usize)?.name;
        self.string(index)
    }

    pub fn instantiate(&self) -> Scene {
        let mut scene = Scene::new();
        let mut spawned = Vec::with_capacity(self.entities.len());
        for (index, entity) in self.entities.iter().enumerate() {
            let spawned_entity = if entity.parent == NONE {
                scene.spawn()
            } else {
                scene
                    .spawn_child(spawned[entity.parent as usize])
                    .expect("parent is live")
            };
            let local = self.locals[index].to_transform();
            scene
                .set_local_position(spawned_entity, local.translation)
                .expect("fresh entity");
            scene
                .set_local_rotation(spawned_entity, local.rotation)
                .expect("fresh entity");
            scene
                .set_local_scale(spawned_entity, local.scale)
                .expect("fresh entity");
            if let Some(name) = self.string(entity.name) {
                scene
                    .insert(spawned_entity, Name::new(name))
                    .expect("fresh entity");
            }
            spawned.push(spawned_entity);
        }
        for mesh in self.meshes {
            scene
                .insert(
                    spawned[mesh.entity as usize],
                    MeshRenderer {
                        model: Model::Primitive(
                            Primitive::from_kind(mesh.kind).expect("validated primitive"),
                        ),
                        material: AssetId(mesh.material),
                    },
                )
                .expect("fresh entity");
        }
        for camera in self.cameras {
            scene
                .insert(
                    spawned[camera.entity as usize],
                    Camera {
                        fov_y: camera.fov_y,
                        near: camera.near,
                        far: camera.far,
                    },
                )
                .expect("fresh entity");
        }
        for light in self.lights {
            scene
                .insert(
                    spawned[light.entity as usize],
                    match light.kind {
                        LIGHT_POINT => Light::Point {
                            color: Vec3::new(light.color[0], light.color[1], light.color[2]),
                            intensity: light.intensity,
                            range: light.range,
                        },
                        LIGHT_SPOT => Light::Spot {
                            color: Vec3::new(light.color[0], light.color[1], light.color[2]),
                            intensity: light.intensity,
                            range: light.range,
                            inner_cone_cos: light.inner_cone_cos,
                            outer_cone_cos: light.outer_cone_cos,
                        },
                        _ => Light::Directional {
                            color: Vec3::new(light.color[0], light.color[1], light.color[2]),
                            intensity: light.intensity,
                        },
                    },
                )
                .expect("fresh entity");
        }
        for environment in self.environments {
            scene
                .insert(
                    spawned[environment.entity as usize],
                    Environment {
                        sky: Vec3::new(environment.sky[0], environment.sky[1], environment.sky[2]),
                        ground: Vec3::new(
                            environment.ground[0],
                            environment.ground[1],
                            environment.ground[2],
                        ),
                        ambient_intensity: environment.ambient_intensity,
                        skybox: skybox_id(environment.skybox),
                        skybox_intensity: environment.skybox_intensity,
                        skybox_rotation: environment.skybox_rotation,
                    },
                )
                .expect("fresh entity");
        }
        for collider in self.colliders {
            scene
                .insert(
                    spawned[collider.entity as usize],
                    collider.to_collider().expect("validated collider"),
                )
                .expect("fresh entity");
        }
        for body in self.rigid_bodies {
            scene
                .insert(
                    spawned[body.entity as usize],
                    body.to_rigid_body().expect("validated rigid body"),
                )
                .expect("fresh entity");
        }
        for character in self.characters {
            scene
                .insert(spawned[character.entity as usize], character.to_character())
                .expect("fresh entity");
        }
        for script in self.scripts {
            scene
                .insert(
                    spawned[script.entity as usize],
                    Script {
                        module: self
                            .string(script.module)
                            .expect("validated script module")
                            .to_string(),
                    },
                )
                .expect("fresh entity");
        }
        scene.update();
        scene
    }

    fn string(&self, index: u32) -> Option<&'a str> {
        if index == NONE {
            return None;
        }
        let string = self.strings.get(index as usize)?;
        let start = string.offset as usize;
        let end = start + string.len as usize;
        std::str::from_utf8(&self.string_bytes[start..end]).ok()
    }
}

fn section<'a, T: Pod>(
    bytes: &'a [u8],
    offset: u32,
    count: u32,
    spans: &mut Vec<(u64, u64)>,
    len: u64,
) -> Result<&'a [T], Error> {
    let Some((start, end)) = span(offset, count, size_of::<T>(), align_of::<T>(), len)? else {
        return Ok(&[]);
    };
    let pointer = bytes.as_ptr() as usize + start as usize;
    if pointer % align_of::<T>() != 0 {
        return Err(Error::Misaligned);
    }
    spans.push((start, end));
    try_cast_slice(&bytes[start as usize..end as usize]).map_err(|_| Error::Misaligned)
}

fn raw_section<'a>(
    bytes: &'a [u8],
    offset: u32,
    count: u32,
    spans: &mut Vec<(u64, u64)>,
    len: u64,
) -> Result<&'a [u8], Error> {
    let Some((start, end)) = span(offset, count, 1, 1, len)? else {
        return Ok(&[]);
    };
    spans.push((start, end));
    Ok(&bytes[start as usize..end as usize])
}

fn span(
    offset: u32,
    count: u32,
    stride: usize,
    align: usize,
    len: u64,
) -> Result<Option<(u64, u64)>, Error> {
    if count == 0 {
        if offset != 0 {
            return Err(Error::Range);
        }
        return Ok(None);
    }
    if offset as usize % align != 0 {
        return Err(Error::Misaligned);
    }
    let bytes = (count as u64)
        .checked_mul(stride as u64)
        .ok_or(Error::Overflow)?;
    let start = offset as u64;
    let end = start.checked_add(bytes).ok_or(Error::Overflow)?;
    if start < HEADER_SIZE as u64 {
        return Err(Error::Overlap);
    }
    if end > len {
        return Err(Error::Truncated);
    }
    Ok(Some((start, end)))
}

fn disjoint(spans: &mut [(u64, u64)]) -> Result<(), Error> {
    spans.sort_by_key(|span| span.0);
    for pair in spans.windows(2) {
        if pair[1].0 < pair[0].1 {
            return Err(Error::Overlap);
        }
    }
    Ok(())
}

fn link_index(value: u32, count: u32) -> Result<(), Error> {
    if value == NONE || value < count {
        Ok(())
    } else {
        Err(Error::Range)
    }
}

fn column<T: ColumnRecord>(
    records: &[T],
    entities: u32,
    bit: u32,
    masks: &mut [u32],
) -> Result<(), Error> {
    let mut previous = None;
    for record in records {
        let entity = record.entity();
        if entity >= entities {
            return Err(Error::Range);
        }
        if previous.is_some_and(|index| entity <= index) {
            return Err(Error::Column);
        }
        previous = Some(entity);
        masks[entity as usize] |= bit;
    }
    Ok(())
}

trait ColumnRecord {
    fn entity(&self) -> u32;
}

impl ColumnRecord for CookedMesh {
    fn entity(&self) -> u32 {
        self.entity
    }
}

impl ColumnRecord for CookedCamera {
    fn entity(&self) -> u32 {
        self.entity
    }
}

impl ColumnRecord for CookedLight {
    fn entity(&self) -> u32 {
        self.entity
    }
}

impl ColumnRecord for CookedEnvironment {
    fn entity(&self) -> u32 {
        self.entity
    }
}

impl ColumnRecord for CookedCollider {
    fn entity(&self) -> u32 {
        self.entity
    }
}

impl ColumnRecord for CookedRigidBody {
    fn entity(&self) -> u32 {
        self.entity
    }
}

impl ColumnRecord for CookedCharacter {
    fn entity(&self) -> u32 {
        self.entity
    }
}

impl ColumnRecord for CookedScript {
    fn entity(&self) -> u32 {
        self.entity
    }
}

pub(crate) fn skybox_id(bytes: [u8; 16]) -> Option<AssetId> {
    if bytes == [0; 16] {
        None
    } else {
        Some(AssetId(bytes))
    }
}

fn hierarchy(entities: &[CookedEntity], first_root: u32) -> Result<(), Error> {
    let mut seen = vec![false; entities.len()];
    let mut stack = vec![(first_root, NONE)];
    let mut visited = 0usize;
    while let Some((mut cursor, expected_parent)) = stack.pop() {
        while cursor != NONE {
            if visited == entities.len() {
                return Err(Error::Hierarchy);
            }
            let index = cursor as usize;
            if index >= entities.len() || seen[index] {
                return Err(Error::Hierarchy);
            }
            seen[index] = true;
            visited += 1;
            let entity = &entities[index];
            if entity.parent != expected_parent {
                return Err(Error::Hierarchy);
            }
            if entity.first_child != NONE {
                stack.push((entity.first_child, cursor));
            }
            cursor = entity.next_sibling;
        }
    }
    if visited != entities.len() {
        Err(Error::Hierarchy)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use glam::Mat4;

    use super::*;
    use crate::{MeshRenderer, Model, Name, Primitive, Scene, Vec3};

    fn sample() -> (Scene, AssetId) {
        let mut scene = Scene::new();
        let root = scene.spawn();
        scene.insert(root, Name::new("Root")).unwrap();
        let child = scene.spawn_child(root).unwrap();
        scene.set_local_position(child, Vec3::X).unwrap();
        let material = AssetId([9; 16]);
        scene
            .insert(
                child,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Cube),
                    material,
                },
            )
            .unwrap();
        scene.update();
        (scene, material)
    }

    fn flat_from(
        scene: &Scene,
    ) -> (
        Vec<CookedEntity>,
        Vec<CookedTransform>,
        Vec<Mat4>,
        Vec<CookedMesh>,
        Vec<CookedStr>,
        Vec<u8>,
        u32,
    ) {
        let mut order = Vec::new();
        fn walk(scene: &Scene, entity: crate::Entity, order: &mut Vec<crate::Entity>) {
            order.push(entity);
            for child in scene.children(entity).unwrap() {
                walk(scene, child, order);
            }
        }
        for root in scene.roots() {
            walk(scene, root, &mut order);
        }
        let mut index_of = std::collections::HashMap::new();
        for (index, entity) in order.iter().enumerate() {
            index_of.insert(*entity, index as u32);
        }
        let mut strings = Vec::new();
        let mut string_bytes = Vec::new();
        let mut entities = Vec::new();
        let mut locals = Vec::new();
        let mut worlds = Vec::new();
        let mut meshes = Vec::new();
        let mut child_lists = vec![Vec::new(); order.len()];
        let mut roots = Vec::new();
        for (index, entity) in order.iter().enumerate() {
            match scene.parent(*entity).unwrap() {
                Some(parent) => child_lists[index_of[&parent] as usize].push(index as u32),
                None => roots.push(index as u32),
            }
        }
        for (index, entity) in order.iter().enumerate() {
            let name = scene.get::<Name>(*entity).unwrap().map(|name| {
                let offset = string_bytes.len() as u32;
                let bytes = name.as_str().as_bytes();
                string_bytes.extend_from_slice(bytes);
                let string = strings.len() as u32;
                strings.push(CookedStr {
                    offset,
                    len: bytes.len() as u32,
                });
                string
            });
            let mut mask = 0;
            if name.is_some() {
                mask |= 1 << ComponentId::Name.raw();
            }
            if scene.get::<MeshRenderer>(*entity).unwrap().is_some() {
                mask |= 1 << ComponentId::Mesh.raw();
            }
            let first_child = child_lists[index].first().copied().unwrap_or(NONE);
            entities.push(CookedEntity {
                parent: scene
                    .parent(*entity)
                    .unwrap()
                    .map(|parent| index_of[&parent])
                    .unwrap_or(NONE),
                first_child,
                next_sibling: NONE,
                name: name.unwrap_or(NONE),
                mask,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
            });
            locals.push(CookedTransform::from_transform(
                scene.local(*entity).unwrap(),
            ));
            worlds.push(scene.world(*entity).unwrap());
            if let Some(mesh) = scene.get::<MeshRenderer>(*entity).unwrap() {
                let Model::Primitive(primitive) = mesh.model else {
                    panic!("cooked scenes do not store imported meshes");
                };
                meshes.push(CookedMesh {
                    entity: index as u32,
                    kind: primitive.kind(),
                    _pad: [0; 8],
                    material: mesh.material.0,
                });
            }
        }
        let first_root = roots.first().copied().unwrap_or(NONE);
        link_siblings(&mut entities, &roots);
        for children in &child_lists {
            link_siblings(&mut entities, children);
        }
        (
            entities,
            locals,
            worlds,
            meshes,
            strings,
            string_bytes,
            first_root,
        )
    }

    #[test]
    fn pod_layout_matches_the_blob() {
        assert_eq!(size_of::<Header>(), 128);
        assert_eq!(size_of::<CookedTransform>(), 48);
        assert_eq!(size_of::<CookedCollider>(), 80);
        assert_eq!(size_of::<CookedRigidBody>(), 48);
        assert_eq!(size_of::<CookedCharacter>(), 48);
        assert_eq!(std::mem::offset_of!(CookedMesh, material), 16);
    }

    #[test]
    fn validate_reads_worlds_and_instantiate_keeps_material() {
        let (scene, material) = sample();
        let (entities, locals, worlds, meshes, strings, string_bytes, first_root) =
            flat_from(&scene);
        let bytes = write(&Flat {
            first_root,
            entities: &entities,
            locals: &locals,
            worlds: &worlds,
            meshes: &meshes,
            cameras: &[],
            lights: &[],
            environments: &[],
            colliders: &[],
            rigid_bodies: &[],
            characters: &[],
            scripts: &[],
            strings: &strings,
            string_bytes: &string_bytes,
        })
        .unwrap();
        assert_eq!(bytes.as_slice().as_ptr() as usize % ALIGN, 0);
        let cooked = CookedScene::validate(bytes.as_slice()).unwrap();
        assert_eq!(cooked.worlds(), worlds.as_slice());
        assert_eq!(cooked.name(0), Some("Root"));
        let loaded = cooked.instantiate();
        let child = loaded
            .children(loaded.roots().next().unwrap())
            .unwrap()
            .next()
            .unwrap();
        assert_eq!(
            loaded.get::<MeshRenderer>(child).unwrap().unwrap().material,
            material
        );
        assert_eq!(
            loaded.get::<MeshRenderer>(child).unwrap().unwrap().model,
            Model::Primitive(Primitive::Cube)
        );
        assert_eq!(
            loaded.world(child).unwrap(),
            scene
                .world(
                    scene
                        .children(scene.roots().next().unwrap())
                        .unwrap()
                        .next()
                        .unwrap()
                )
                .unwrap()
        );
    }

    #[test]
    fn sphere_and_wedge_roundtrip() {
        let mut scene = Scene::new();
        let sphere = scene.spawn();
        let wedge = scene.spawn_child(sphere).unwrap();
        let sphere_material = AssetId([3; 16]);
        let wedge_material = AssetId([4; 16]);
        scene
            .insert(
                sphere,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Sphere),
                    material: sphere_material,
                },
            )
            .unwrap();
        scene
            .insert(
                wedge,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Wedge),
                    material: wedge_material,
                },
            )
            .unwrap();
        scene.update();
        let (entities, locals, worlds, meshes, strings, string_bytes, first_root) =
            flat_from(&scene);
        assert_eq!(meshes[0].kind, MESH_SPHERE);
        assert_eq!(meshes[1].kind, MESH_WEDGE);
        let bytes = write(&Flat {
            first_root,
            entities: &entities,
            locals: &locals,
            worlds: &worlds,
            meshes: &meshes,
            cameras: &[],
            lights: &[],
            environments: &[],
            colliders: &[],
            rigid_bodies: &[],
            characters: &[],
            scripts: &[],
            strings: &strings,
            string_bytes: &string_bytes,
        })
        .unwrap();
        let loaded = CookedScene::validate(bytes.as_slice())
            .unwrap()
            .instantiate();
        let root = loaded.roots().next().unwrap();
        assert_eq!(
            loaded.get::<MeshRenderer>(root).unwrap().unwrap().model,
            Model::Primitive(Primitive::Sphere)
        );
        let child = loaded.children(root).unwrap().next().unwrap();
        assert_eq!(
            loaded.get::<MeshRenderer>(child).unwrap().unwrap().model,
            Model::Primitive(Primitive::Wedge)
        );
    }

    #[test]
    fn shifted_slice_is_misaligned() {
        let (scene, _) = sample();
        let (entities, locals, worlds, meshes, strings, string_bytes, first_root) =
            flat_from(&scene);
        let bytes = write(&Flat {
            first_root,
            entities: &entities,
            locals: &locals,
            worlds: &worlds,
            meshes: &meshes,
            cameras: &[],
            lights: &[],
            environments: &[],
            colliders: &[],
            rigid_bodies: &[],
            characters: &[],
            scripts: &[],
            strings: &strings,
            string_bytes: &string_bytes,
        })
        .unwrap();
        let mut prefixed = vec![0u8];
        prefixed.extend_from_slice(bytes.as_slice());
        let aligned = AlignedBytes::from_slice(&prefixed);
        let shifted = &aligned.as_slice()[1..];
        assert_eq!(shifted.as_ptr() as usize % ALIGN, 1);
        assert!(matches!(
            CookedScene::validate(shifted),
            Err(Error::Misaligned)
        ));
    }

    #[test]
    fn overlapping_sections_are_rejected() {
        let (scene, _) = sample();
        let (entities, locals, worlds, meshes, strings, string_bytes, first_root) =
            flat_from(&scene);
        let mut bytes = write(&Flat {
            first_root,
            entities: &entities,
            locals: &locals,
            worlds: &worlds,
            meshes: &meshes,
            cameras: &[],
            lights: &[],
            environments: &[],
            colliders: &[],
            rigid_bodies: &[],
            characters: &[],
            scripts: &[],
            strings: &strings,
            string_bytes: &string_bytes,
        })
        .unwrap();
        let entities_off = u32::from_le_bytes(bytes.as_slice()[36..40].try_into().unwrap());
        bytes.as_mut_slice()[48..52].copy_from_slice(&entities_off.to_le_bytes());
        bytes.as_mut_slice()[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert!(matches!(
            CookedScene::validate(bytes.as_slice()),
            Err(Error::Overlap)
        ));
    }

    #[test]
    fn sibling_cycle_and_unreachable_entity_are_rejected() {
        let (entities, locals, worlds) = pair();
        let mut cycled = entities.clone();
        cycled[1].next_sibling = 1;
        let bytes = write(&empty_flat(&cycled, &locals, &worlds, 0)).unwrap();
        assert!(matches!(
            CookedScene::validate(bytes.as_slice()),
            Err(Error::Hierarchy)
        ));
        let mut orphan = entities.clone();
        orphan[0].first_child = NONE;
        orphan[1].parent = NONE;
        let bytes = write(&empty_flat(&orphan, &locals, &worlds, 0)).unwrap();
        assert!(matches!(
            CookedScene::validate(bytes.as_slice()),
            Err(Error::Hierarchy)
        ));
    }

    #[test]
    fn unsorted_column_unknown_kind_and_bad_utf8_are_rejected() {
        let (mut entities, locals, worlds) = pair();
        entities[0].mask |= 1 << ComponentId::Mesh.raw();
        entities[1].mask |= 1 << ComponentId::Mesh.raw();
        let meshes = [
            CookedMesh {
                entity: 1,
                kind: MESH_CUBE,
                _pad: [0; 8],
                material: [1; 16],
            },
            CookedMesh {
                entity: 0,
                kind: MESH_CUBE,
                _pad: [0; 8],
                material: [2; 16],
            },
        ];
        let bytes = write(&Flat {
            first_root: 0,
            entities: &entities,
            locals: &locals,
            worlds: &worlds,
            meshes: &meshes,
            cameras: &[],
            lights: &[],
            environments: &[],
            colliders: &[],
            rigid_bodies: &[],
            characters: &[],
            scripts: &[],
            strings: &[],
            string_bytes: &[],
        })
        .unwrap();
        assert!(matches!(
            CookedScene::validate(bytes.as_slice()),
            Err(Error::Column)
        ));
        let meshes = [CookedMesh {
            entity: 1,
            kind: 7,
            _pad: [0; 8],
            material: [1; 16],
        }];
        entities[0].mask = 0;
        let bytes = write(&Flat {
            first_root: 0,
            entities: &entities,
            locals: &locals,
            worlds: &worlds,
            meshes: &meshes,
            cameras: &[],
            lights: &[],
            environments: &[],
            colliders: &[],
            rigid_bodies: &[],
            characters: &[],
            scripts: &[],
            strings: &[],
            string_bytes: &[],
        })
        .unwrap();
        assert!(matches!(
            CookedScene::validate(bytes.as_slice()),
            Err(Error::Kind)
        ));
        entities[0].mask = 1 << ComponentId::Name.raw();
        entities[0].name = 0;
        entities[1].mask = 0;
        let strings = [CookedStr { offset: 0, len: 1 }];
        let bytes = write(&Flat {
            first_root: 0,
            entities: &entities,
            locals: &locals,
            worlds: &worlds,
            meshes: &[],
            cameras: &[],
            lights: &[],
            environments: &[],
            colliders: &[],
            rigid_bodies: &[],
            characters: &[],
            scripts: &[],
            strings: &strings,
            string_bytes: &[0xff],
        })
        .unwrap();
        assert!(matches!(
            CookedScene::validate(bytes.as_slice()),
            Err(Error::Utf8)
        ));
    }

    fn link_siblings(entities: &mut [CookedEntity], chain: &[u32]) {
        for (index, entity) in chain.iter().enumerate() {
            entities[*entity as usize].next_sibling = chain.get(index + 1).copied().unwrap_or(NONE);
        }
    }

    fn pair() -> (Vec<CookedEntity>, Vec<CookedTransform>, Vec<Mat4>) {
        let entities = vec![
            CookedEntity {
                parent: NONE,
                first_child: 1,
                next_sibling: NONE,
                name: NONE,
                mask: 0,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
            },
            CookedEntity {
                parent: 0,
                first_child: NONE,
                next_sibling: NONE,
                name: NONE,
                mask: 0,
                _pad0: 0,
                _pad1: 0,
                _pad2: 0,
            },
        ];
        let local = CookedTransform::from_transform(Transform::default());
        let locals = vec![local, local];
        let worlds = vec![Mat4::IDENTITY, Mat4::IDENTITY];
        (entities, locals, worlds)
    }

    #[test]
    fn script_column_roundtrips_with_its_module_string() {
        let entities = [CookedEntity {
            parent: NONE,
            first_child: NONE,
            next_sibling: NONE,
            name: NONE,
            mask: 1 << ComponentId::Script.raw(),
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        }];
        let module = "door.luau";
        let strings = [CookedStr {
            offset: 0,
            len: module.len() as u32,
        }];
        let bytes = write(&Flat {
            scripts: &[CookedScript {
                entity: 0,
                module: 0,
                _pad: [0; 8],
            }],
            strings: &strings,
            string_bytes: module.as_bytes(),
            ..empty_flat(
                &entities,
                &[CookedTransform::from_transform(Transform::default())],
                &[Mat4::IDENTITY],
                0,
            )
        })
        .unwrap();
        let cooked = CookedScene::validate(bytes.as_slice()).unwrap();
        assert_eq!(cooked.scripts().len(), 1);
        let scene = cooked.instantiate();
        let entity = scene.roots().next().unwrap();
        assert_eq!(
            scene.get::<Script>(entity).unwrap().map(|s| s.module.as_str()),
            Some(module)
        );
    }

    fn empty_flat<'a>(
        entities: &'a [CookedEntity],
        locals: &'a [CookedTransform],
        worlds: &'a [Mat4],
        first_root: u32,
    ) -> Flat<'a> {
        Flat {
            first_root,
            entities,
            locals,
            worlds,
            meshes: &[],
            cameras: &[],
            lights: &[],
            environments: &[],
            colliders: &[],
            rigid_bodies: &[],
            characters: &[],
            scripts: &[],
            strings: &[],
            string_bytes: &[],
        }
    }
}
