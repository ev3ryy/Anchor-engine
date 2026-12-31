//! The cooked scene container.
//!
//! A cooked scene is a fixed 144-byte header, the entity hierarchy and per-entity transforms, one
//! typed section per engine component, then — from version 5 — a component table and one
//! string-interning blob per project component. A project component is stored by stable name,
//! schema version and a hash of its schema shape; a field the reader's schema lacks is skipped
//! and a field the blob omits reads as the field type's `Default`.
//!
//! Version 4 files (engine sections only) still load. An entity's `mask` covers the engine's ids
//! only: a project component's presence is defined by its blob, because project ids start at 32
//! and the mask is a `u32`.
//!
//! A reader whose registry disagrees with a blob's schema hash gets [`Error::SchemaHash`] and the
//! caller rebuilds the scene from the `.ron` document; a disagreeing schema version is
//! [`Error::SchemaVersion`].

use std::mem::{align_of, size_of};

use bytemuck::{Pod, Zeroable, bytes_of, try_cast_slice, try_from_bytes};
use glam::Mat4;

use crate::component::{ComponentId, FieldSchema, FieldValue, Registry};
use crate::{
    AssetId, AudioBus, AudioListener, AudioSource, Camera, Character, Collider, ColliderShape,
    CollisionLayer, Entity, Environment, Light, MeshRenderer, Model, MotionType, Name, Primitive,
    Quat, RigidBody, Scene, Script, Transform, Vec2, Vec3, Vec4, with_registry,
};

pub const ALIGN: usize = 64;
pub const HEADER_SIZE: usize = 144;
pub const NONE: u32 = u32::MAX;
pub const MAGIC: u32 = u32::from_le_bytes(*b"SCN1");
/// The format this writer emits.
///
/// Version 7 adds the audio source and listener sections. An older blob is rebuilt from its
/// `.ron` document (see `asset::instantiate_or_recook`), not read as v7.
pub const VERSION: u32 = 7;
/// The last format without a component table; still readable.
pub const VERSION_V4: u32 = 4;

/// Whether `bytes` is a header of the format this build writes. A blob from another version (or
/// one too short to hold a header) cannot be trusted, so a reader rebuilds it from the document
/// instead of misreading engine sections whose layout moved.
pub fn is_current(bytes: &[u8]) -> bool {
    if bytes.len() < HEADER_SIZE || bytes.as_ptr() as usize % ALIGN != 0 {
        return false;
    }
    let Ok(header) = try_from_bytes::<Header>(&bytes[..HEADER_SIZE]) else {
        return false;
    };
    header.magic == MAGIC && header.version == VERSION
}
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

/// Every flag bit the entity mask can carry; bit `n` is engine component id `n`.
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
    /// Version 7: audio source and listener section offsets and counts.
    pub audio_source_count: u32,
    pub audio_sources: u32,
    pub audio_listener_count: u32,
    pub audio_listeners: u32,
    /// Version 5: rows in the component table.
    pub component_count: u32,
    /// Version 5: byte offset of the [`ComponentEntry`] table.
    pub components: u32,
    /// Version 5: byte offset of the blob section.
    pub blob_start: u32,
    /// Version 5: byte length of the blob section.
    pub blob_bytes: u32,
    pub _pad: u32,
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
            } => (COLLIDER_CAPSULE, [half_height, radius, 0.0, 0.0], [0.0; 4]),
            ColliderShape::Cylinder {
                half_height,
                radius,
            } => (COLLIDER_CYLINDER, [half_height, radius, 0.0, 0.0], [0.0; 4]),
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
    pub _pad0: u32,
    pub height: f32,
    pub radius: f32,
    pub _pad: [u32; 8],
}

impl CookedCharacter {
    pub fn from_character(entity: u32, character: &Character) -> Self {
        Self {
            entity,
            _pad0: 0,
            height: character.height,
            radius: character.radius,
            _pad: [0; 8],
        }
    }

    pub fn to_character(self) -> Character {
        Character {
            height: self.height,
            radius: self.radius,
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

const AUDIO_LOOPING: u32 = 1 << 0;
const AUDIO_AUTOPLAY: u32 = 1 << 1;
const AUDIO_SPATIAL: u32 = 1 << 2;
const AUDIO_HAS_CLIP: u32 = 1 << 3;
const AUDIO_FLAGS: u32 = AUDIO_LOOPING | AUDIO_AUTOPLAY | AUDIO_SPATIAL | AUDIO_HAS_CLIP;

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CookedAudioSource {
    pub entity: u32,
    pub bus: u32,
    pub flags: u32,
    pub priority: u32,
    pub volume: f32,
    pub pitch: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub rolloff: f32,
    pub clip: [u8; 16],
    pub _pad: [u32; 3],
}

impl CookedAudioSource {
    pub fn from_audio_source(entity: u32, source: &AudioSource) -> Self {
        let mut flags = 0;
        if source.looping {
            flags |= AUDIO_LOOPING;
        }
        if source.autoplay {
            flags |= AUDIO_AUTOPLAY;
        }
        if source.spatial {
            flags |= AUDIO_SPATIAL;
        }
        let clip = match source.clip {
            Some(id) => {
                flags |= AUDIO_HAS_CLIP;
                id.0
            }
            None => [0; 16],
        };
        Self {
            entity,
            bus: source.bus.index(),
            flags,
            priority: source.priority,
            volume: source.volume,
            pitch: source.pitch,
            min_distance: source.min_distance,
            max_distance: source.max_distance,
            rolloff: source.rolloff,
            clip,
            _pad: [0; 3],
        }
    }

    pub fn to_audio_source(self) -> Option<AudioSource> {
        if self.flags & !AUDIO_FLAGS != 0 {
            return None;
        }
        let bus = AudioBus::from_index(self.bus)?;
        Some(AudioSource {
            clip: (self.flags & AUDIO_HAS_CLIP != 0).then_some(AssetId(self.clip)),
            bus,
            volume: self.volume,
            pitch: self.pitch,
            looping: self.flags & AUDIO_LOOPING != 0,
            autoplay: self.flags & AUDIO_AUTOPLAY != 0,
            spatial: self.flags & AUDIO_SPATIAL != 0,
            min_distance: self.min_distance,
            max_distance: self.max_distance,
            rolloff: self.rolloff,
            priority: self.priority,
        })
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct CookedAudioListener {
    pub entity: u32,
    /// `0` or `1`.
    pub enabled: u32,
    pub _pad: [u32; 2],
}

impl CookedAudioListener {
    pub fn from_audio_listener(entity: u32, listener: &AudioListener) -> Self {
        Self {
            entity,
            enabled: u32::from(listener.enabled),
            _pad: [0; 2],
        }
    }

    pub fn to_audio_listener(self) -> Option<AudioListener> {
        match self.enabled {
            0 => Some(AudioListener { enabled: false }),
            1 => Some(AudioListener { enabled: true }),
            _ => None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct CookedStr {
    pub offset: u32,
    pub len: u32,
}

/// One row of the version 5 component table.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct ComponentEntry {
    /// String table index of the component's stable name.
    pub name: u32,
    pub version: u16,
    pub _pad0: u16,
    pub schema_hash: u64,
    /// Offset of this component's blob, relative to [`Header::blob_start`].
    pub blob: u32,
    /// Bytes of this component's blob.
    pub blob_len: u32,
    /// Entity records in the blob.
    pub count: u32,
    pub _pad1: u32,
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
    /// The component table, a blob or a value is malformed.
    Component,
    /// The blob was written against another schema; rebuild from `.ron`.
    SchemaHash,
    /// The blob was written against another schema version: an explicit error naming both.
    SchemaVersion {
        component: &'static str,
        live: u16,
        file: u16,
    },
    /// The scene holds a component the format cannot store.
    NotCookable,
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
            Self::Component => write!(f, "cooked scene component data"),
            Self::SchemaHash => write!(f, "cooked scene schema hash"),
            Self::SchemaVersion {
                component,
                live,
                file,
            } => write!(
                f,
                "cooked scene schema version: {component} is version {live}, the file has {file}"
            ),
            Self::NotCookable => write!(f, "cooked scene cannot store this component"),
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
const _: () =
    assert!(size_of::<CookedAudioSource>() == 64 && align_of::<CookedAudioSource>() == 16);
const _: () =
    assert!(size_of::<CookedAudioListener>() == 16 && align_of::<CookedAudioListener>() == 16);
const _: () = assert!(size_of::<CookedStr>() == 8 && align_of::<CookedStr>() == 4);
const _: () = assert!(size_of::<ComponentEntry>() == 32 && align_of::<ComponentEntry>() == 8);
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

/// Engine sections of a version 4 file, for writing the older format in a compatibility test.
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

/// Writes a version 4 file. Only the version 4 compatibility test uses it.
#[allow(dead_code)]
pub fn write_v4(flat: &Flat<'_>) -> Result<AlignedBytes, Error> {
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
        version: VERSION_V4,
        entity_count: count(flat.entities),
        mesh_count: count(flat.meshes),
        camera_count: count(flat.cameras),
        light_count: count(flat.lights),
        string_count: count(flat.strings),
        string_bytes: count(flat.string_bytes),
        first_root: flat.first_root,
        entities,
        locals,
        worlds,
        meshes,
        cameras,
        lights,
        strings,
        string_data,
        environment_count: count(flat.environments),
        environments,
        collider_count: count(flat.colliders),
        colliders,
        rigid_body_count: count(flat.rigid_bodies),
        rigid_bodies,
        character_count: count(flat.characters),
        characters,
        script_count: count(flat.scripts),
        scripts,
        audio_source_count: 0,
        audio_sources: 0,
        audio_listener_count: 0,
        audio_listeners: 0,
        component_count: 0,
        components: 0,
        blob_start: 0,
        blob_bytes: 0,
        _pad: 0,
    };
    buf[..HEADER_SIZE].copy_from_slice(bytes_of(&header));
    Ok(AlignedBytes::from_slice(&buf))
}

/// Serializes `scene` as version 5.
///
/// Deterministic: entities are written in depth-first root order, engine sections in that order,
/// project components in registry id order with records sorted by entity.
pub fn write_scene(scene: &Scene) -> Result<AlignedBytes, Error> {
    // Snapshot the registry first: building the blob calls back into the scene, which takes the
    // same lock for `T::id()`.
    let entries: Vec<Registered> = with_registry(|registry| {
        registry
            .iter()
            .map(|(id, schema)| (id, schema, registry.make_column(id)))
            .collect()
    });
    write_scene_registered(scene, &entries)
}

pub fn write_scene_with(scene: &Scene, registry: &Registry) -> Result<AlignedBytes, Error> {
    let entries: Vec<Registered> = registry
        .iter()
        .map(|(id, schema)| (id, schema, registry.make_column(id)))
        .collect();
    write_scene_registered(scene, &entries)
}

fn write_scene_registered(scene: &Scene, registry: &[Registered]) -> Result<AlignedBytes, Error> {
    let order = scene_order(scene);
    let index_of = index_map(&order);
    let mut strings = Strings::default();
    let mut entities = Vec::with_capacity(order.len());
    let mut locals = Vec::with_capacity(order.len());
    let mut worlds = Vec::with_capacity(order.len());
    let mut child_lists = vec![Vec::new(); order.len()];
    let mut roots = Vec::new();
    for (index, entity) in order.iter().enumerate() {
        match scene.parent(*entity).map_err(|_| Error::Range)? {
            Some(parent) => match index_of.get(&parent) {
                Some(parent) => child_lists[*parent as usize].push(index as u32),
                None => return Err(Error::Hierarchy),
            },
            None => roots.push(index as u32),
        }
    }
    for (index, entity) in order.iter().enumerate() {
        let name = scene
            .entity_name(*entity)
            .map_err(|_| Error::Range)?
            .map(|name| strings.intern(&name))
            .unwrap_or(NONE);
        entities.push(CookedEntity {
            parent: scene
                .parent(*entity)
                .map_err(|_| Error::Range)?
                .and_then(|parent| index_of.get(&parent).copied())
                .unwrap_or(NONE),
            first_child: child_lists[index].first().copied().unwrap_or(NONE),
            next_sibling: NONE,
            name,
            mask: engine_mask(scene, *entity),
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        });
        locals.push(CookedTransform::from_transform(
            scene.local(*entity).map_err(|_| Error::Range)?,
        ));
        worlds.push(scene.world(*entity).map_err(|_| Error::Range)?);
    }
    link(&mut entities, &roots);
    for children in &child_lists {
        link(&mut entities, children);
    }

    let mut meshes = Vec::new();
    let mut cameras = Vec::new();
    let mut lights = Vec::new();
    let mut environments = Vec::new();
    let mut colliders = Vec::new();
    let mut rigid_bodies = Vec::new();
    let mut characters = Vec::new();
    let mut scripts = Vec::new();
    let mut audio_sources = Vec::new();
    let mut audio_listeners = Vec::new();
    for (index, entity) in order.iter().enumerate() {
        let index = index as u32;
        if let Some(mesh) = scene
            .get::<MeshRenderer>(*entity)
            .map_err(|_| Error::Range)?
        {
            let Model::Primitive(primitive) = mesh.model else {
                return Err(Error::NotCookable);
            };
            meshes.push(CookedMesh {
                entity: index,
                kind: primitive.kind(),
                _pad: [0; 8],
                material: mesh.material.0,
            });
        }
        if let Some(camera) = scene.get::<Camera>(*entity).map_err(|_| Error::Range)? {
            cameras.push(CookedCamera {
                entity: index,
                _pad0: 0,
                fov_y: camera.fov_y,
                near: camera.near,
                far: camera.far,
                _pad1: [0.0; 3],
            });
        }
        if let Some(light) = scene.get::<Light>(*entity).map_err(|_| Error::Range)? {
            let (kind, color, intensity, range, inner_cone_cos, outer_cone_cos) = match *light {
                Light::Directional { color, intensity } => {
                    (LIGHT_DIRECTIONAL, color, intensity, 0.0, 0.0, 0.0)
                }
                Light::Point {
                    color,
                    intensity,
                    range,
                } => (LIGHT_POINT, color, intensity, range, 0.0, 0.0),
                Light::Spot {
                    color,
                    intensity,
                    range,
                    inner_cone_cos,
                    outer_cone_cos,
                } => (
                    LIGHT_SPOT,
                    color,
                    intensity,
                    range,
                    inner_cone_cos,
                    outer_cone_cos,
                ),
            };
            lights.push(CookedLight {
                entity: index,
                kind,
                color: color.to_array(),
                intensity,
                range,
                inner_cone_cos,
                outer_cone_cos,
                _pad: [0.0; 3],
            });
        }
        if let Some(environment) = scene
            .get::<Environment>(*entity)
            .map_err(|_| Error::Range)?
        {
            environments.push(CookedEnvironment {
                entity: index,
                _pad0: 0,
                sky: environment.sky.to_array(),
                ambient_intensity: environment.ambient_intensity,
                ground: environment.ground.to_array(),
                skybox_intensity: environment.skybox_intensity,
                skybox: environment.skybox.map(|id| id.0).unwrap_or([0; 16]),
                skybox_rotation: environment.skybox_rotation,
                _pad1: 0.0,
            });
        }
        if let Some(collider) = scene.get::<Collider>(*entity).map_err(|_| Error::Range)? {
            colliders.push(CookedCollider::from_collider(index, collider));
        }
        if let Some(body) = scene.get::<RigidBody>(*entity).map_err(|_| Error::Range)? {
            rigid_bodies.push(CookedRigidBody::from_rigid_body(index, body));
        }
        if let Some(character) = scene.get::<Character>(*entity).map_err(|_| Error::Range)? {
            characters.push(CookedCharacter::from_character(index, character));
        }
        if let Some(script) = scene.get::<Script>(*entity).map_err(|_| Error::Range)? {
            scripts.push(CookedScript {
                entity: index,
                module: strings.intern(&script.module),
                _pad: [0; 8],
            });
        }
        if let Some(audio) = scene
            .get::<AudioSource>(*entity)
            .map_err(|_| Error::Range)?
        {
            audio_sources.push(CookedAudioSource::from_audio_source(index, audio));
        }
        if let Some(listener) = scene
            .get::<AudioListener>(*entity)
            .map_err(|_| Error::Range)?
        {
            audio_listeners.push(CookedAudioListener::from_audio_listener(index, listener));
        }
    }

    let (mut entries, blob_bytes) = project_entries(scene, &index_of, registry, &mut strings)?;
    let mut blob_offset = 0u32;
    for entry in &mut entries {
        entry.blob = blob_offset;
        blob_offset = blob_offset
            .checked_add(entry.blob_len)
            .ok_or(Error::Overflow)?;
    }

    let counts = Header {
        magic: MAGIC,
        version: VERSION,
        entity_count: count_usize(order.len())?,
        mesh_count: count_usize(meshes.len())?,
        camera_count: count_usize(cameras.len())?,
        light_count: count_usize(lights.len())?,
        string_count: count_usize(strings.entries.len())?,
        string_bytes: count_usize(strings.bytes.len())?,
        first_root: roots.first().copied().unwrap_or(NONE),
        entities: 0,
        locals: 0,
        worlds: 0,
        meshes: 0,
        cameras: 0,
        lights: 0,
        strings: 0,
        string_data: 0,
        environment_count: count_usize(environments.len())?,
        environments: 0,
        collider_count: count_usize(colliders.len())?,
        colliders: 0,
        rigid_body_count: count_usize(rigid_bodies.len())?,
        rigid_bodies: 0,
        character_count: count_usize(characters.len())?,
        characters: 0,
        script_count: count_usize(scripts.len())?,
        scripts: 0,
        audio_source_count: count_usize(audio_sources.len())?,
        audio_sources: 0,
        audio_listener_count: count_usize(audio_listeners.len())?,
        audio_listeners: 0,
        component_count: count_usize(entries.len())?,
        components: 0,
        blob_start: 0,
        blob_bytes: count_usize(blob_bytes.len())?,
        _pad: 0,
    };
    let mut header = counts;
    let mut buf = vec![0u8; HEADER_SIZE];
    header.entities = write_section(&mut buf, align_of::<CookedEntity>(), &entities)?;
    header.locals = write_section(&mut buf, align_of::<CookedTransform>(), &locals)?;
    header.worlds = write_section(&mut buf, align_of::<Mat4>(), &worlds)?;
    header.meshes = write_section(&mut buf, align_of::<CookedMesh>(), &meshes)?;
    header.cameras = write_section(&mut buf, align_of::<CookedCamera>(), &cameras)?;
    header.lights = write_section(&mut buf, align_of::<CookedLight>(), &lights)?;
    header.environments = write_section(&mut buf, align_of::<CookedEnvironment>(), &environments)?;
    header.colliders = write_section(&mut buf, align_of::<CookedCollider>(), &colliders)?;
    header.rigid_bodies = write_section(&mut buf, align_of::<CookedRigidBody>(), &rigid_bodies)?;
    header.characters = write_section(&mut buf, align_of::<CookedCharacter>(), &characters)?;
    header.scripts = write_section(&mut buf, align_of::<CookedScript>(), &scripts)?;
    header.audio_sources =
        write_section(&mut buf, align_of::<CookedAudioSource>(), &audio_sources)?;
    header.audio_listeners = write_section(
        &mut buf,
        align_of::<CookedAudioListener>(),
        &audio_listeners,
    )?;
    header.components = write_section(&mut buf, align_of::<ComponentEntry>(), &entries)?;
    if !blob_bytes.is_empty() {
        header.blob_start = count_usize(buf.len())?;
        buf.extend_from_slice(&blob_bytes);
    }
    header.strings = write_section(&mut buf, align_of::<CookedStr>(), &strings.entries)?;
    header.string_data = write_raw(&mut buf, &strings.bytes)?;
    buf[..HEADER_SIZE].copy_from_slice(bytes_of(&header));
    Ok(AlignedBytes::from_slice(&buf))
}

fn scene_order(scene: &Scene) -> Vec<Entity> {
    let mut order = Vec::with_capacity(scene.len());
    fn walk(scene: &Scene, entity: Entity, order: &mut Vec<Entity>) {
        order.push(entity);
        if let Ok(children) = scene.children(entity) {
            for child in children {
                walk(scene, child, order);
            }
        }
    }
    for root in scene.roots() {
        walk(scene, root, &mut order);
    }
    order
}

fn index_map(order: &[Entity]) -> std::collections::HashMap<Entity, u32> {
    order
        .iter()
        .enumerate()
        .map(|(index, entity)| (*entity, index as u32))
        .collect()
}

fn engine_mask(scene: &Scene, entity: Entity) -> u32 {
    let Ok(components) = scene.components(entity) else {
        return 0;
    };
    let mut mask = 0;
    for id in components.iter() {
        if id.is_engine() {
            mask |= 1u32 << id.raw();
        }
    }
    mask
}

/// One blob per project component present in the scene, and the concatenated blobs.
type Registered = (
    ComponentId,
    &'static crate::ComponentSchema,
    Option<fn() -> Box<dyn crate::ErasedColumn>>,
);

fn project_entries(
    scene: &Scene,
    index_of: &std::collections::HashMap<Entity, u32>,
    registry: &[Registered],
    strings: &mut Strings,
) -> Result<(Vec<ComponentEntry>, Vec<u8>), Error> {
    let mut entries = Vec::new();
    let mut blobs = Vec::new();
    for (id, schema, _) in registry {
        // Field-bearing engine components added after the fixed sections use the schema table, so
        // their `ComponentKey` and schema hash follow every other field-bearing component.
        if id.is_engine()
            && !matches!(
                *id,
                ComponentId::ParticleEmitter
                    | ComponentId::Animator
                    | ComponentId::JointAttachment
            )
        {
            continue;
        }
        let Some(column) = scene.erased_column(*id) else {
            continue;
        };
        if column.len() == 0 {
            continue;
        }
        let mut records: Vec<(u32, Vec<u8>)> = Vec::with_capacity(column.len());
        for dense in 0..column.len() {
            let Some(entity) = column.entity_at(dense) else {
                continue;
            };
            let Some(cooked) = index_of.get(&entity).copied() else {
                continue;
            };
            let mut fields: Vec<(u32, Vec<u8>)> = Vec::new();
            for field in schema.fields {
                let Some(value) = column.get_field(entity, field) else {
                    continue;
                };
                let name = strings.intern(field.name);
                let mut bytes = Vec::new();
                encode_value(&value, strings, index_of, &mut bytes);
                fields.push((name, bytes));
            }
            let mut record = Vec::new();
            record.extend_from_slice(&cooked.to_le_bytes());
            record.extend_from_slice(&count_usize(fields.len())?.to_le_bytes());
            for (name, bytes) in fields {
                record.extend_from_slice(&name.to_le_bytes());
                record.extend_from_slice(&bytes);
            }
            records.push((cooked, record));
        }
        records.sort_by_key(|(cooked, _)| *cooked);
        let mut blob = Vec::new();
        let count = count_usize(records.len())?;
        blob.extend_from_slice(&count.to_le_bytes());
        for (_, record) in records {
            blob.extend_from_slice(&record);
        }
        entries.push(ComponentEntry {
            name: strings.intern(schema.name),
            version: schema.version,
            _pad0: 0,
            _pad1: 0,
            schema_hash: schema.hash(),
            blob: 0,
            blob_len: count_usize(blob.len())?,
            count,
        });
        blobs.extend_from_slice(&blob);
    }
    Ok((entries, blobs))
}

fn count_usize(len: usize) -> Result<u32, Error> {
    u32::try_from(len).map_err(|_| Error::Overflow)
}

fn count<T>(items: &[T]) -> u32 {
    u32::try_from(items.len()).unwrap_or(u32::MAX)
}

fn encode_value(
    value: &FieldValue,
    strings: &mut Strings,
    index_of: &std::collections::HashMap<Entity, u32>,
    out: &mut Vec<u8>,
) {
    match value {
        FieldValue::Bool(inner) => {
            out.push(0);
            out.push(u8::from(*inner));
        }
        FieldValue::I32(inner) => {
            out.push(1);
            out.extend_from_slice(&inner.to_le_bytes());
        }
        FieldValue::U32(inner) => {
            out.push(2);
            out.extend_from_slice(&inner.to_le_bytes());
        }
        FieldValue::F32(inner) => {
            out.push(3);
            out.extend_from_slice(&inner.to_bits().to_le_bytes());
        }
        FieldValue::Vec2(inner) => {
            out.push(4);
            out.extend_from_slice(&inner.x.to_bits().to_le_bytes());
            out.extend_from_slice(&inner.y.to_bits().to_le_bytes());
        }
        FieldValue::Vec3(inner) => {
            out.push(5);
            for part in [inner.x, inner.y, inner.z] {
                out.extend_from_slice(&part.to_bits().to_le_bytes());
            }
        }
        FieldValue::Vec4(inner) => {
            out.push(6);
            for part in [inner.x, inner.y, inner.z, inner.w] {
                out.extend_from_slice(&part.to_bits().to_le_bytes());
            }
        }
        FieldValue::Quat(inner) => {
            out.push(7);
            for part in [inner.x, inner.y, inner.z, inner.w] {
                out.extend_from_slice(&part.to_bits().to_le_bytes());
            }
        }
        FieldValue::String(inner) => {
            out.push(8);
            out.extend_from_slice(&strings.intern(inner).to_le_bytes());
        }
        FieldValue::AssetId(inner) => {
            out.push(9);
            out.extend_from_slice(&inner.0);
        }
        FieldValue::Entity(inner) => {
            out.push(10);
            out.extend_from_slice(&index_of.get(inner).copied().unwrap_or(NONE).to_le_bytes());
        }
        FieldValue::Enum(inner) => {
            out.push(11);
            out.extend_from_slice(&inner.to_le_bytes());
        }
        FieldValue::Option(inner) => {
            out.push(12);
            match inner {
                Some(inner) => {
                    out.push(1);
                    encode_value(inner, strings, index_of, out);
                }
                None => out.push(0),
            }
        }
    }
}

fn decode_value(
    blob: &[u8],
    cursor: &mut usize,
    strings: &[CookedStr],
    string_bytes: &[u8],
) -> Result<FieldValue, Error> {
    let tag = *blob.get(*cursor).ok_or(Error::Truncated)?;
    *cursor += 1;
    match tag {
        0 => {
            let inner = take_u8(blob, cursor)? != 0;
            Ok(FieldValue::Bool(inner))
        }
        1 => Ok(FieldValue::I32(read_u32(blob, cursor)? as i32)),
        2 => Ok(FieldValue::U32(read_u32(blob, cursor)?)),
        3 => Ok(FieldValue::F32(f32::from_bits(read_u32(blob, cursor)?))),
        4 => Ok(FieldValue::Vec2(Vec2::new(
            read_f32(blob, cursor)?,
            read_f32(blob, cursor)?,
        ))),
        5 => Ok(FieldValue::Vec3(Vec3::new(
            read_f32(blob, cursor)?,
            read_f32(blob, cursor)?,
            read_f32(blob, cursor)?,
        ))),
        6 => Ok(FieldValue::Vec4(Vec4::new(
            read_f32(blob, cursor)?,
            read_f32(blob, cursor)?,
            read_f32(blob, cursor)?,
            read_f32(blob, cursor)?,
        ))),
        7 => Ok(FieldValue::Quat(Quat::from_xyzw(
            read_f32(blob, cursor)?,
            read_f32(blob, cursor)?,
            read_f32(blob, cursor)?,
            read_f32(blob, cursor)?,
        ))),
        8 => {
            let index = read_u32(blob, cursor)?;
            let text = string_at(index, strings, string_bytes).ok_or(Error::Range)?;
            Ok(FieldValue::String(text.to_string()))
        }
        9 => {
            let end = cursor.checked_add(16).ok_or(Error::Overflow)?;
            let raw = blob.get(*cursor..end).ok_or(Error::Truncated)?;
            *cursor = end;
            let mut id = [0u8; 16];
            id.copy_from_slice(raw);
            Ok(FieldValue::AssetId(AssetId(id)))
        }
        10 => {
            let index = read_u32(blob, cursor)?;
            // A generation of zero is never live, so this placeholder cannot be mistaken for a
            // real entity before the caller maps it.
            Ok(FieldValue::Entity(Entity::new(index, 0)))
        }
        11 => Ok(FieldValue::Enum(read_u32(blob, cursor)?)),
        12 => {
            let present = take_u8(blob, cursor)? != 0;
            if present {
                let inner = decode_value(blob, cursor, strings, string_bytes)?;
                Ok(FieldValue::Option(Some(Box::new(inner))))
            } else {
                Ok(FieldValue::Option(None))
            }
        }
        _ => Err(Error::Component),
    }
}

fn take_u8(blob: &[u8], cursor: &mut usize) -> Result<u8, Error> {
    let byte = *blob.get(*cursor).ok_or(Error::Truncated)?;
    *cursor += 1;
    Ok(byte)
}

fn read_u32(blob: &[u8], cursor: &mut usize) -> Result<u32, Error> {
    let end = cursor.checked_add(4).ok_or(Error::Overflow)?;
    let raw = blob.get(*cursor..end).ok_or(Error::Truncated)?;
    *cursor = end;
    Ok(u32::from_le_bytes(
        raw.try_into().map_err(|_| Error::Truncated)?,
    ))
}

fn read_f32(blob: &[u8], cursor: &mut usize) -> Result<f32, Error> {
    read_u32(blob, cursor).map(f32::from_bits)
}

/// Decodes entity-valued fields once the scene has spawned every cooked entity.
fn remap_entities(value: &mut FieldValue, spawned: &[Entity]) {
    match value {
        FieldValue::Entity(entity) => {
            if entity.index() == NONE {
                return;
            }
            if let Some(mapped) = spawned.get(entity.index() as usize) {
                *entity = *mapped;
            }
        }
        // A stale or out-of-range saved target stays a placeholder handle, which scene calls
        // reject: it is never silently retargeted.
        FieldValue::Option(Some(inner)) => remap_entities(inner, spawned),
        _ => {}
    }
}

struct ResolvedEntry {
    id: ComponentId,
    version: u16,
    hash: u64,
    make: fn() -> Box<dyn crate::ErasedColumn>,
    schema: &'static crate::ComponentSchema,
}

pub struct CookedScene<'a> {
    version: u32,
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
    audio_sources: &'a [CookedAudioSource],
    audio_listeners: &'a [CookedAudioListener],
    components: &'a [ComponentEntry],
    blobs: &'a [u8],
    strings: &'a [CookedStr],
    string_bytes: &'a [u8],
    names: Vec<Option<&'a str>>,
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
        if header.version != VERSION && header.version != VERSION_V4 {
            return Err(Error::Version);
        }
        if header.version == VERSION_V4
            && (header.component_count != 0
                || header.components != 0
                || header.blob_bytes != 0
                || header.audio_source_count != 0
                || header.audio_sources != 0
                || header.audio_listener_count != 0
                || header.audio_listeners != 0)
        {
            return Err(Error::Component);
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
        let scripts =
            section::<CookedScript>(bytes, header.scripts, header.script_count, &mut spans, len)?;
        let audio_sources = section::<CookedAudioSource>(
            bytes,
            header.audio_sources,
            header.audio_source_count,
            &mut spans,
            len,
        )?;
        let audio_listeners = section::<CookedAudioListener>(
            bytes,
            header.audio_listeners,
            header.audio_listener_count,
            &mut spans,
            len,
        )?;
        let components = section::<ComponentEntry>(
            bytes,
            header.components,
            header.component_count,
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
        let blobs = blob_section(bytes, header.blob_start, header.blob_bytes, &mut spans, len)?;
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
        column_of(
            meshes,
            header.entity_count,
            1 << ComponentId::Mesh.raw(),
            &mut masks,
        )?;
        column_of(
            cameras,
            header.entity_count,
            1 << ComponentId::Camera.raw(),
            &mut masks,
        )?;
        column_of(
            lights,
            header.entity_count,
            1 << ComponentId::Light.raw(),
            &mut masks,
        )?;
        column_of(
            environments,
            header.entity_count,
            1 << ComponentId::Environment.raw(),
            &mut masks,
        )?;
        column_of(
            colliders,
            header.entity_count,
            1 << ComponentId::Collider.raw(),
            &mut masks,
        )?;
        column_of(
            rigid_bodies,
            header.entity_count,
            1 << ComponentId::RigidBody.raw(),
            &mut masks,
        )?;
        column_of(
            characters,
            header.entity_count,
            1 << ComponentId::Character.raw(),
            &mut masks,
        )?;
        column_of(
            scripts,
            header.entity_count,
            1 << ComponentId::Script.raw(),
            &mut masks,
        )?;
        column_of(
            audio_sources,
            header.entity_count,
            1 << ComponentId::AudioSource.raw(),
            &mut masks,
        )?;
        column_of(
            audio_listeners,
            header.entity_count,
            1 << ComponentId::AudioListener.raw(),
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
        for source in audio_sources {
            if source.to_audio_source().is_none() {
                return Err(Error::Kind);
            }
        }
        for listener in audio_listeners {
            if listener.enabled > 1 {
                return Err(Error::Kind);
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
            if std::str::from_utf8(&string_bytes[start as usize..end as usize]).is_err() {
                return Err(Error::Utf8);
            }
        }
        hierarchy(entities, header.first_root)?;
        for entry in components {
            if entry.name >= header.string_count {
                return Err(Error::Range);
            }
            let end = entry
                .blob
                .checked_add(entry.blob_len)
                .ok_or(Error::Overflow)?;
            if end > header.blob_bytes {
                return Err(Error::Range);
            }
            let name = string_at(entry.name, strings, string_bytes).ok_or(Error::Range)?;
            let engine_mask = match ComponentId::for_engine_name(name) {
                Some(id)
                    if matches!(
                        id,
                        ComponentId::ParticleEmitter
                            | ComponentId::Animator
                            | ComponentId::JointAttachment
                    ) =>
                {
                    1u32 << id.raw()
                }
                Some(_) => return Err(Error::Component),
                None => 0,
            };
            validate_blob(
                &blobs[entry.blob as usize..end as usize],
                header.entity_count,
                entry.count,
                strings,
                string_bytes,
                engine_mask,
                &mut masks,
            )?;
        }
        for (index, entity) in entities.iter().enumerate() {
            if entity.mask & !KNOWN_MASK != 0 || entity.mask != masks[index] {
                return Err(Error::Mask);
            }
        }
        let mut names = vec![None; entities.len()];
        for (index, entity) in entities.iter().enumerate() {
            names[index] = string_at(entity.name, strings, string_bytes);
        }
        Ok(Self {
            version: header.version,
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
            audio_sources,
            audio_listeners,
            components,
            blobs,
            strings,
            string_bytes,
            names,
        })
    }

    pub fn version(&self) -> u32 {
        self.version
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

    pub fn audio_sources(&self) -> &'a [CookedAudioSource] {
        self.audio_sources
    }

    pub fn audio_listeners(&self) -> &'a [CookedAudioListener] {
        self.audio_listeners
    }

    /// The project components this file carries; empty for version 4.
    pub fn component_entries(&self) -> &'a [ComponentEntry] {
        self.components
    }

    /// The name of a component table row.
    pub fn component_name(&self, entry: &ComponentEntry) -> Option<&'a str> {
        self.string_at_index(entry.name)
    }

    pub fn name(&self, entity: u32) -> Option<&'a str> {
        self.names.get(entity as usize).copied().flatten()
    }

    /// Checks every table row against `registry`: a name the registry lacks is
    /// [`Error::Component`], another schema version is [`Error::SchemaVersion`] naming both, and
    /// another schema hash is [`Error::SchemaHash`].
    pub fn schema_status(&self, registry: &Registry) -> Result<(), Error> {
        for entry in self.components {
            let Some(name) = self.component_name(entry) else {
                return Err(Error::Range);
            };
            let Some(id) = registry.id_named(name) else {
                return Err(Error::Component);
            };
            let Some(schema) = registry.schema(id) else {
                return Err(Error::Component);
            };
            if schema.version != entry.version {
                return Err(Error::SchemaVersion {
                    component: schema.name,
                    live: schema.version,
                    file: entry.version,
                });
            }
            if schema.hash() != entry.schema_hash {
                return Err(Error::SchemaHash);
            }
        }
        Ok(())
    }

    /// The scene this file describes, against the process registry.
    pub fn instantiate(&self) -> Result<Scene, Error> {
        // Snapshot the registry: building the scene calls typed `insert`, which takes the same
        // lock for `T::id()`, so the borrow must not live across the build.
        let entries: Vec<Option<ResolvedEntry>> = with_registry(|registry| {
            self.components
                .iter()
                .map(|entry| {
                    let name = self.component_name(entry)?;
                    let id = registry.id_named(name)?;
                    let schema = registry.schema(id)?;
                    let make = registry.make_column(id)?;
                    Some(ResolvedEntry {
                        id,
                        version: schema.version,
                        hash: schema.hash(),
                        make,
                        schema,
                    })
                })
                .collect()
        });
        self.instantiate_entries(&entries)
    }

    /// The scene this file describes, against an explicit registry.
    ///
    /// A table row whose type the registry cannot construct is [`Error::Component`]; the caller
    /// that produced the file is expected to rebuild it from `.ron` instead.
    pub fn instantiate_with(&self, registry: &Registry) -> Result<Scene, Error> {
        let entries: Vec<Option<ResolvedEntry>> = self
            .components
            .iter()
            .map(|entry| {
                let name = self.component_name(entry)?;
                let id = registry.id_named(name)?;
                let schema = registry.schema(id)?;
                let make = registry.make_column(id)?;
                Some(ResolvedEntry {
                    id,
                    version: schema.version,
                    hash: schema.hash(),
                    make,
                    schema,
                })
            })
            .collect();
        self.instantiate_entries(&entries)
    }

    fn instantiate_entries(&self, entries: &[Option<ResolvedEntry>]) -> Result<Scene, Error> {
        let mut scene = Scene::new();
        let mut spawned = Vec::with_capacity(self.entities.len());
        for (index, entity) in self.entities.iter().enumerate() {
            let spawned_entity = if entity.parent == NONE {
                scene.spawn()
            } else {
                scene
                    .spawn_child(spawned[entity.parent as usize])
                    .map_err(|_| Error::Range)?
            };
            let local = self.locals[index].to_transform();
            scene
                .set_local_position(spawned_entity, local.translation)
                .map_err(|_| Error::Range)?;
            scene
                .set_local_rotation(spawned_entity, local.rotation)
                .map_err(|_| Error::Range)?;
            scene
                .set_local_scale(spawned_entity, local.scale)
                .map_err(|_| Error::Range)?;
            if let Some(name) = self.name(index as u32) {
                scene
                    .insert(spawned_entity, Name::new(name))
                    .map_err(|_| Error::Range)?;
            }
            spawned.push(spawned_entity);
        }
        for mesh in self.meshes {
            scene
                .insert(
                    spawned[mesh.entity as usize],
                    MeshRenderer {
                        model: Model::Primitive(
                            Primitive::from_kind(mesh.kind).ok_or(Error::Kind)?,
                        ),
                        material: AssetId(mesh.material),
                    },
                )
                .map_err(|_| Error::Range)?;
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
                .map_err(|_| Error::Range)?;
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
                .map_err(|_| Error::Range)?;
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
                .map_err(|_| Error::Range)?;
        }
        for collider in self.colliders {
            scene
                .insert(
                    spawned[collider.entity as usize],
                    collider.to_collider().ok_or(Error::Kind)?,
                )
                .map_err(|_| Error::Range)?;
        }
        for body in self.rigid_bodies {
            scene
                .insert(
                    spawned[body.entity as usize],
                    body.to_rigid_body().ok_or(Error::Kind)?,
                )
                .map_err(|_| Error::Range)?;
        }
        for character in self.characters {
            scene
                .insert(spawned[character.entity as usize], character.to_character())
                .map_err(|_| Error::Range)?;
        }
        for script in self.scripts {
            scene
                .insert(
                    spawned[script.entity as usize],
                    Script {
                        module: self
                            .string_at_index(script.module)
                            .ok_or(Error::Range)?
                            .to_string(),
                    },
                )
                .map_err(|_| Error::Range)?;
        }
        for source in self.audio_sources {
            scene
                .insert(
                    spawned[source.entity as usize],
                    source.to_audio_source().ok_or(Error::Kind)?,
                )
                .map_err(|_| Error::Range)?;
        }
        for listener in self.audio_listeners {
            scene
                .insert(
                    spawned[listener.entity as usize],
                    listener.to_audio_listener().ok_or(Error::Kind)?,
                )
                .map_err(|_| Error::Range)?;
        }
        for (entry, registered) in self.components.iter().zip(entries) {
            let registered = registered.as_ref().ok_or(Error::Component)?;
            if registered.version != entry.version {
                return Err(Error::SchemaVersion {
                    component: registered.schema.name,
                    live: registered.version,
                    file: entry.version,
                });
            }
            if registered.hash != entry.schema_hash {
                return Err(Error::SchemaHash);
            }
            let start = entry.blob as usize;
            let end = start + entry.blob_len as usize;
            let blob = &self.blobs[start..end];
            let mut cursor = 4;
            for _ in 0..entry.count {
                let cooked = read_u32(blob, &mut cursor)? as usize;
                let entity = *spawned.get(cooked).ok_or(Error::Range)?;
                let field_count = read_u32(blob, &mut cursor)? as usize;
                let mut fields: Vec<(&'static FieldSchema, FieldValue)> = Vec::new();
                for _ in 0..field_count {
                    let field_name = read_u32(blob, &mut cursor)?;
                    let field_name = self.string_at_index(field_name).ok_or(Error::Range)?;
                    let mut value =
                        decode_value(blob, &mut cursor, self.strings, self.string_bytes)?;
                    if let Some(field) = registered.schema.field(field_name) {
                        remap_entities(&mut value, &spawned);
                        fields.push((field, value));
                    }
                }
                scene
                    .insert_value_with(entity, registered.id, registered.make, &fields)
                    .map_err(|_| Error::Range)?;
            }
        }
        scene.update();
        Ok(scene)
    }

    fn string_at_index(&self, index: u32) -> Option<&'a str> {
        string_at(index, self.strings, self.string_bytes)
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_blob(
    blob: &[u8],
    entity_count: u32,
    count: u32,
    strings: &[CookedStr],
    string_bytes: &[u8],
    engine_mask: u32,
    masks: &mut [u32],
) -> Result<(), Error> {
    let mut cursor = 0;
    if read_u32(blob, &mut cursor)? != count {
        return Err(Error::Component);
    }
    let mut previous = None;
    for _ in 0..count {
        let entity = read_u32(blob, &mut cursor)?;
        if entity >= entity_count {
            return Err(Error::Range);
        }
        if previous.is_some_and(|index| entity <= index) {
            return Err(Error::Column);
        }
        previous = Some(entity);
        if engine_mask != 0 {
            masks[entity as usize] |= engine_mask;
        }
        let field_count = read_u32(blob, &mut cursor)?;
        for _ in 0..field_count {
            let field = read_u32(blob, &mut cursor)?;
            if string_at(field, strings, string_bytes).is_none() {
                return Err(Error::Range);
            }
            skip_value(blob, &mut cursor, strings, string_bytes)?;
        }
    }
    if cursor != blob.len() {
        return Err(Error::Component);
    }
    Ok(())
}

fn skip_value(
    blob: &[u8],
    cursor: &mut usize,
    strings: &[CookedStr],
    string_bytes: &[u8],
) -> Result<(), Error> {
    let tag = take_u8(blob, cursor)?;
    let width = match tag {
        0 => 1,
        1..=3 | 10 | 11 => 4,
        4 => 8,
        5 => 12,
        6 | 7 | 9 => 16,
        8 => {
            let index = read_u32(blob, cursor)?;
            if string_at(index, strings, string_bytes).is_none() {
                return Err(Error::Range);
            }
            return Ok(());
        }
        12 => {
            if take_u8(blob, cursor)? != 0 {
                return skip_value(blob, cursor, strings, string_bytes);
            }
            return Ok(());
        }
        _ => return Err(Error::Component),
    };
    let end = cursor.checked_add(width).ok_or(Error::Overflow)?;
    if end > blob.len() {
        return Err(Error::Truncated);
    }
    *cursor = end;
    Ok(())
}

fn blob_section<'a>(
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

fn column_of<T: ColumnRecord>(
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

macro_rules! column_record {
    ($($type:ty),+) => {
        $(impl ColumnRecord for $type {
            fn entity(&self) -> u32 {
                self.entity
            }
        })+
    };
}

column_record!(
    CookedMesh,
    CookedCamera,
    CookedLight,
    CookedEnvironment,
    CookedCollider,
    CookedRigidBody,
    CookedCharacter,
    CookedScript,
    CookedAudioSource,
    CookedAudioListener
);

pub(crate) fn skybox_id(bytes: [u8; 16]) -> Option<AssetId> {
    if bytes == [0; 16] {
        None
    } else {
        Some(AssetId(bytes))
    }
}

fn string_at<'a>(index: u32, strings: &[CookedStr], string_bytes: &'a [u8]) -> Option<&'a str> {
    if index == NONE {
        return None;
    }
    let string = strings.get(index as usize)?;
    let start = string.offset as usize;
    let end = start + string.len as usize;
    std::str::from_utf8(string_bytes.get(start..end)?).ok()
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

fn link(entities: &mut [CookedEntity], chain: &[u32]) {
    for (index, entity) in chain.iter().enumerate() {
        entities[*entity as usize].next_sibling = chain.get(index + 1).copied().unwrap_or(NONE);
    }
}

#[derive(Default)]
struct Strings {
    entries: Vec<CookedStr>,
    bytes: Vec<u8>,
    index: std::collections::HashMap<String, u32>,
}

impl Strings {
    fn intern(&mut self, value: &str) -> u32 {
        if let Some(index) = self.index.get(value) {
            return *index;
        }
        let offset = self.bytes.len() as u32;
        self.bytes.extend_from_slice(value.as_bytes());
        let index = self.entries.len() as u32;
        self.entries.push(CookedStr {
            offset,
            len: value.len() as u32,
        });
        self.index.insert(value.to_string(), index);
        index
    }
}

#[cfg(test)]
mod tests;
