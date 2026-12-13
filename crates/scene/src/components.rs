use std::fmt;

use glam::{Mat4, Quat, Vec3};

use crate::{Entity, Error, Scene};

const AXIS_EPSILON: f32 = 1.0e-8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u32)]
pub enum Primitive {
    Cube = 0,
    Sphere = 1,
    Cylinder = 2,
    Capsule = 3,
    Plane = 4,
    Cone = 5,
    Wedge = 6,
}

impl Primitive {
    pub const ALL: [Self; 7] = [
        Self::Cube,
        Self::Sphere,
        Self::Cylinder,
        Self::Capsule,
        Self::Plane,
        Self::Cone,
        Self::Wedge,
    ];

    pub const fn kind(self) -> u32 {
        self as u32
    }

    pub const fn from_kind(kind: u32) -> Option<Self> {
        match kind {
            0 => Some(Self::Cube),
            1 => Some(Self::Sphere),
            2 => Some(Self::Cylinder),
            3 => Some(Self::Capsule),
            4 => Some(Self::Plane),
            5 => Some(Self::Cone),
            6 => Some(Self::Wedge),
            _ => None,
        }
    }
}

/// What a mesh component draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Model {
    Primitive(Primitive),
    /// Imported triangle mesh. The id is the MSH1 asset.
    Mesh(AssetId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MaterialRef {
    pub index: u32,
    pub generation: u32,
}

#[repr(C)]
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, bytemuck::Pod, bytemuck::Zeroable,
)]
pub struct AssetId(pub [u8; 16]);

/// Placeholder id for the editor's built-in grey material, used by meshes that name no material.
/// `app` maps it to that material; it is never written into a scene's material table.
pub const DEFAULT_MATERIAL: AssetId = AssetId([
    0xc0, 0xff, 0xee, 0x00, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
]);

impl AssetId {
    pub fn parse(text: &str) -> Option<Self> {
        let hyphenated = text.len() == 36;
        if hyphenated {
            let bytes = text.as_bytes();
            if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
                return None;
            }
        }
        let hex: Vec<u8> = text.bytes().filter(|byte| *byte != b'-').collect();
        if hex.len() != 32 {
            return None;
        }
        let mut bytes = [0; 16];
        for index in 0..16 {
            let pair = std::str::from_utf8(&hex[index * 2..index * 2 + 2]).ok()?;
            bytes[index] = u8::from_str_radix(pair, 16).ok()?;
        }
        Some(Self(bytes))
    }

    pub fn canonical(self) -> String {
        format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            self.0[0],
            self.0[1],
            self.0[2],
            self.0[3],
            self.0[4],
            self.0[5],
            self.0[6],
            self.0[7],
            self.0[8],
            self.0[9],
            self.0[10],
            self.0[11],
            self.0[12],
            self.0[13],
            self.0[14],
            self.0[15],
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshRenderer {
    pub model: Model,
    pub material: AssetId,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Environment {
    pub sky: Vec3,
    pub ground: Vec3,
    pub ambient_intensity: f32,
    pub skybox: Option<AssetId>,
    pub skybox_intensity: f32,
    /// Yaw around +Y, in radians.
    pub skybox_rotation: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Light {
    Directional {
        color: Vec3,
        intensity: f32,
    },
    Point {
        color: Vec3,
        intensity: f32,
        range: f32,
    },
    Spot {
        color: Vec3,
        intensity: f32,
        range: f32,
        inner_cone_cos: f32,
        outer_cone_cos: f32,
    },
}

/// Shape of a collider in the entity's local space. Lengths are metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColliderShape {
    Box {
        half_extent: Vec3,
    },
    Sphere {
        radius: f32,
    },
    /// `half_height` is half the cylindrical section, excluding the caps.
    Capsule {
        half_height: f32,
        radius: f32,
    },
    Cylinder {
        half_height: f32,
        radius: f32,
    },
    /// Solid half-space: `normal · p + constant < 0`. Static bodies only.
    Plane {
        normal: Vec3,
        constant: f32,
    },
}

impl ColliderShape {
    /// The shape in world units. `scale` is a world scale, so its components are taken as
    /// absolute values; a non-uniform scale is approximated for the round shapes, which Jolt can
    /// only represent uniformly. `Plane` ignores the scale: its half-space is in world units.
    pub fn scaled_by(self, scale: Vec3) -> Self {
        let scale = scale.abs();
        match self {
            Self::Box { half_extent } => Self::Box {
                half_extent: half_extent * scale,
            },
            Self::Sphere { radius } => Self::Sphere {
                radius: radius * scale.max_element(),
            },
            Self::Capsule {
                half_height,
                radius,
            } => Self::Capsule {
                half_height: half_height * scale.y,
                radius: radius * scale.x.max(scale.z),
            },
            Self::Cylinder {
                half_height,
                radius,
            } => Self::Cylinder {
                half_height: half_height * scale.y,
                radius: radius * scale.x.max(scale.z),
            },
            Self::Plane { .. } => self,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Collider {
    pub shape: ColliderShape,
    /// Shape origin in the entity's local space.
    pub offset: Vec3,
    pub rotation: Quat,
    pub sensor: bool,
    pub layer: CollisionLayer,
}

impl Collider {
    /// Matches the unit-sized meshes built by `render::primitive::build`.
    pub fn from_primitive(primitive: Primitive) -> Self {
        let shape = match primitive {
            Primitive::Cube => ColliderShape::Box {
                half_extent: Vec3::splat(0.5),
            },
            Primitive::Sphere => ColliderShape::Sphere { radius: 0.5 },
            Primitive::Capsule => ColliderShape::Capsule {
                half_height: 0.5,
                radius: 0.5,
            },
            Primitive::Cylinder => ColliderShape::Cylinder {
                half_height: 0.5,
                radius: 0.5,
            },
            Primitive::Plane => ColliderShape::Plane {
                normal: Vec3::Y,
                constant: 0.0,
            },
            Primitive::Cone | Primitive::Wedge => ColliderShape::Box {
                half_extent: Vec3::splat(0.5),
            },
        };
        Self {
            shape,
            layer: match primitive {
                Primitive::Plane => CollisionLayer::World,
                _ => CollisionLayer::Prop,
            },
            ..Self::default()
        }
    }
}

impl Default for Collider {
    fn default() -> Self {
        Self {
            shape: ColliderShape::Box {
                half_extent: Vec3::splat(0.5),
            },
            offset: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            sensor: false,
            layer: CollisionLayer::Prop,
        }
    }
}

/// Which bodies a collider may collide with. Static level geometry uses [`Self::World`], which
/// does not collide with itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CollisionLayer {
    /// Static level geometry.
    World,
    /// Dynamic and kinematic props.
    Prop,
    /// Player and NPC bodies.
    Character,
}

impl CollisionLayer {
    pub const ALL: [Self; 3] = [Self::World, Self::Prop, Self::Character];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MotionType {
    Static,
    Kinematic,
    Dynamic,
}

impl MotionType {
    pub const ALL: [Self; 3] = [Self::Static, Self::Kinematic, Self::Dynamic];
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RigidBody {
    pub motion: MotionType,
    /// `None` lets the physics backend derive mass from the collider volume.
    pub mass: Option<f32>,
    pub friction: f32,
    pub restitution: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_factor: f32,
    pub allow_sleeping: bool,
    /// Continuous collision detection. Costs more; use it for fast small bodies.
    pub continuous: bool,
}

impl Default for RigidBody {
    fn default() -> Self {
        Self {
            motion: MotionType::Dynamic,
            mass: None,
            friction: 0.2,
            restitution: 0.0,
            linear_damping: 0.05,
            angular_damping: 0.05,
            gravity_factor: 1.0,
            allow_sleeping: true,
            continuous: false,
        }
    }
}

impl RigidBody {
    pub fn new(motion: MotionType) -> Self {
        Self {
            motion,
            ..Self::default()
        }
    }
}

/// A player or NPC driven by a kinematic character controller rather than by rigid-body dynamics.
///
/// Lengths are metres, speeds metres per second. The entity's world position is the character's
/// feet; the controller never tips over, so only yaw is simulated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Character {
    pub height: f32,
    pub radius: f32,
    /// Eye height above the feet, used to place a first-person camera.
    pub eye_height: f32,
    pub walk_speed: f32,
    pub sprint_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
}

impl Default for Character {
    fn default() -> Self {
        Self {
            height: 1.8,
            radius: 0.3,
            eye_height: 1.6,
            walk_speed: 5.0,
            sprint_speed: 8.0,
            jump_speed: 5.5,
            gravity: 9.81,
        }
    }
}

/// A script instance bound to an entity. `module` is a `.luau` path relative to the scene file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Script {
    pub module: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    value: String,
}

impl Name {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.value
    }
}

impl From<&str> for Name {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for Name {
    fn from(value: String) -> Self {
        Self { value }
    }
}

impl AsRef<str> for Name {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PartialEq<str> for Name {
    fn eq(&self, other: &str) -> bool {
        self.value == other
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ComponentId {
    Name = 1 << 0,
    Mesh = 1 << 1,
    Camera = 1 << 2,
    Light = 1 << 3,
    Environment = 1 << 4,
    Collider = 1 << 5,
    RigidBody = 1 << 6,
    Character = 1 << 7,
    Script = 1 << 8,
}

const COMPONENT_IDS: [ComponentId; 9] = [
    ComponentId::Name,
    ComponentId::Mesh,
    ComponentId::Camera,
    ComponentId::Light,
    ComponentId::Environment,
    ComponentId::Collider,
    ComponentId::RigidBody,
    ComponentId::Character,
    ComponentId::Script,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComponentMask(pub(crate) u32);

impl ComponentMask {
    pub const EMPTY: Self = Self(0);

    pub const fn contains(self, id: ComponentId) -> bool {
        self.0 & (id as u32) != 0
    }

    pub const fn iter(self) -> ComponentMaskIter {
        ComponentMaskIter {
            mask: self.0,
            bit: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ComponentMaskIter {
    mask: u32,
    bit: usize,
}

impl Iterator for ComponentMaskIter {
    type Item = ComponentId;

    fn next(&mut self) -> Option<Self::Item> {
        while self.bit < COMPONENT_IDS.len() {
            let id = COMPONENT_IDS[self.bit];
            self.bit += 1;
            if self.mask & (id as u32) != 0 {
                return Some(id);
            }
        }
        None
    }
}

mod sealed {
    use super::{Entity, Scene};

    pub trait Sealed {}

    pub trait Ops: Sealed + Sized {
        fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self>;
        fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self>;
        fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self>;
        fn remove(scene: &mut Scene, entity: Entity) -> Option<Self>;
        fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
        where
            Self: 'a;
        fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
        where
            Self: 'a;
    }
}

pub trait Component: sealed::Ops {
    const ID: ComponentId;
    const MASK: ComponentMask;
}

impl sealed::Sealed for Name {}

impl sealed::Ops for Name {
    fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self> {
        scene.names.insert(entity, value)
    }

    fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self> {
        scene.names.get(entity)
    }

    fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self> {
        scene.names.get_mut(entity)
    }

    fn remove(scene: &mut Scene, entity: Entity) -> Option<Self> {
        scene.names.remove(entity)
    }

    fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
    where
        Self: 'a,
    {
        scene.names.iter()
    }

    fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
    where
        Self: 'a,
    {
        scene.names.iter_mut()
    }
}

impl Component for Name {
    const ID: ComponentId = ComponentId::Name;
    const MASK: ComponentMask = ComponentMask(ComponentId::Name as u32);
}

impl sealed::Sealed for MeshRenderer {}

impl sealed::Ops for MeshRenderer {
    fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self> {
        scene.meshes.insert(entity, value)
    }

    fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self> {
        scene.meshes.get(entity)
    }

    fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self> {
        scene.meshes.get_mut(entity)
    }

    fn remove(scene: &mut Scene, entity: Entity) -> Option<Self> {
        scene.meshes.remove(entity)
    }

    fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
    where
        Self: 'a,
    {
        scene.meshes.iter()
    }

    fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
    where
        Self: 'a,
    {
        scene.meshes.iter_mut()
    }
}

impl Component for MeshRenderer {
    const ID: ComponentId = ComponentId::Mesh;
    const MASK: ComponentMask = ComponentMask(ComponentId::Mesh as u32);
}

impl sealed::Sealed for Camera {}

impl sealed::Ops for Camera {
    fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self> {
        scene.cameras.insert(entity, value)
    }

    fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self> {
        scene.cameras.get(entity)
    }

    fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self> {
        scene.cameras.get_mut(entity)
    }

    fn remove(scene: &mut Scene, entity: Entity) -> Option<Self> {
        scene.cameras.remove(entity)
    }

    fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
    where
        Self: 'a,
    {
        scene.cameras.iter()
    }

    fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
    where
        Self: 'a,
    {
        scene.cameras.iter_mut()
    }
}

impl Component for Camera {
    const ID: ComponentId = ComponentId::Camera;
    const MASK: ComponentMask = ComponentMask(ComponentId::Camera as u32);
}

impl sealed::Sealed for Light {}

impl sealed::Ops for Light {
    fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self> {
        scene.lights.insert(entity, value)
    }

    fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self> {
        scene.lights.get(entity)
    }

    fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self> {
        scene.lights.get_mut(entity)
    }

    fn remove(scene: &mut Scene, entity: Entity) -> Option<Self> {
        scene.lights.remove(entity)
    }

    fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
    where
        Self: 'a,
    {
        scene.lights.iter()
    }

    fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
    where
        Self: 'a,
    {
        scene.lights.iter_mut()
    }
}

impl Component for Light {
    const ID: ComponentId = ComponentId::Light;
    const MASK: ComponentMask = ComponentMask(ComponentId::Light as u32);
}

impl sealed::Sealed for Environment {}

impl sealed::Ops for Environment {
    fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self> {
        scene.environments.insert(entity, value)
    }

    fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self> {
        scene.environments.get(entity)
    }

    fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self> {
        scene.environments.get_mut(entity)
    }

    fn remove(scene: &mut Scene, entity: Entity) -> Option<Self> {
        scene.environments.remove(entity)
    }

    fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
    where
        Self: 'a,
    {
        scene.environments.iter()
    }

    fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
    where
        Self: 'a,
    {
        scene.environments.iter_mut()
    }
}

impl Component for Environment {
    const ID: ComponentId = ComponentId::Environment;
    const MASK: ComponentMask = ComponentMask(ComponentId::Environment as u32);
}

impl sealed::Sealed for Collider {}

impl sealed::Ops for Collider {
    fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self> {
        scene.colliders.insert(entity, value)
    }

    fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self> {
        scene.colliders.get(entity)
    }

    fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self> {
        scene.colliders.get_mut(entity)
    }

    fn remove(scene: &mut Scene, entity: Entity) -> Option<Self> {
        scene.colliders.remove(entity)
    }

    fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
    where
        Self: 'a,
    {
        scene.colliders.iter()
    }

    fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
    where
        Self: 'a,
    {
        scene.colliders.iter_mut()
    }
}

impl Component for Collider {
    const ID: ComponentId = ComponentId::Collider;
    const MASK: ComponentMask = ComponentMask(ComponentId::Collider as u32);
}

impl sealed::Sealed for RigidBody {}

impl sealed::Ops for RigidBody {
    fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self> {
        scene.bodies.insert(entity, value)
    }

    fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self> {
        scene.bodies.get(entity)
    }

    fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self> {
        scene.bodies.get_mut(entity)
    }

    fn remove(scene: &mut Scene, entity: Entity) -> Option<Self> {
        scene.bodies.remove(entity)
    }

    fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
    where
        Self: 'a,
    {
        scene.bodies.iter()
    }

    fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
    where
        Self: 'a,
    {
        scene.bodies.iter_mut()
    }
}

impl Component for RigidBody {
    const ID: ComponentId = ComponentId::RigidBody;
    const MASK: ComponentMask = ComponentMask(ComponentId::RigidBody as u32);
}

impl sealed::Sealed for Character {}

impl sealed::Ops for Character {
    fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self> {
        scene.characters.insert(entity, value)
    }

    fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self> {
        scene.characters.get(entity)
    }

    fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self> {
        scene.characters.get_mut(entity)
    }

    fn remove(scene: &mut Scene, entity: Entity) -> Option<Self> {
        scene.characters.remove(entity)
    }

    fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
    where
        Self: 'a,
    {
        scene.characters.iter()
    }

    fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
    where
        Self: 'a,
    {
        scene.characters.iter_mut()
    }
}

impl Component for Character {    const ID: ComponentId = ComponentId::Character;
    const MASK: ComponentMask = ComponentMask(ComponentId::Character as u32);
}

impl sealed::Sealed for Script {}

impl sealed::Ops for Script {
    fn insert(scene: &mut Scene, entity: Entity, value: Self) -> Option<Self> {
        scene.scripts.insert(entity, value)
    }

    fn get<'a>(scene: &'a Scene, entity: Entity) -> Option<&'a Self> {
        scene.scripts.get(entity)
    }

    fn get_mut<'a>(scene: &'a mut Scene, entity: Entity) -> Option<&'a mut Self> {
        scene.scripts.get_mut(entity)
    }

    fn remove(scene: &mut Scene, entity: Entity) -> Option<Self> {
        scene.scripts.remove(entity)
    }

    fn iter<'a>(scene: &'a Scene) -> impl Iterator<Item = (Entity, &'a Self)>
    where
        Self: 'a,
    {
        scene.scripts.iter()
    }

    fn iter_mut<'a>(scene: &'a mut Scene) -> impl Iterator<Item = (Entity, &'a mut Self)>
    where
        Self: 'a,
    {
        scene.scripts.iter_mut()
    }
}

impl Component for Script {
    const ID: ComponentId = ComponentId::Script;
    const MASK: ComponentMask = ComponentMask(ComponentId::Script as u32);
}

impl Scene {
    pub fn insert<T: Component>(&mut self, entity: Entity, value: T) -> Result<Option<T>, Error> {
        let slot = self.slot(entity)?;
        let previous = <T as sealed::Ops>::insert(self, entity, value);
        self.masks[slot] |= T::MASK.0;
        Ok(previous)
    }

    pub fn get<T: Component>(&self, entity: Entity) -> Result<Option<&T>, Error> {
        self.slot(entity)?;
        Ok(<T as sealed::Ops>::get(self, entity))
    }

    pub fn get_mut<T: Component>(&mut self, entity: Entity) -> Result<Option<&mut T>, Error> {
        self.slot(entity)?;
        Ok(<T as sealed::Ops>::get_mut(self, entity))
    }

    pub fn remove<T: Component>(&mut self, entity: Entity) -> Result<Option<T>, Error> {
        let slot = self.slot(entity)?;
        let value = <T as sealed::Ops>::remove(self, entity);
        if value.is_some() {
            self.masks[slot] &= !T::MASK.0;
        }
        Ok(value)
    }

    pub fn iter<'a, T: Component + 'a>(&'a self) -> impl Iterator<Item = (Entity, &'a T)> + 'a {
        <T as sealed::Ops>::iter(self)
    }

    pub fn iter_mut<'a, T: Component + 'a>(
        &'a mut self,
    ) -> impl Iterator<Item = (Entity, &'a mut T)> + 'a {
        <T as sealed::Ops>::iter_mut(self)
    }

    pub fn has<T: Component>(&self, entity: Entity) -> Result<bool, Error> {
        let slot = self.slot(entity)?;
        Ok(self.masks[slot] & T::MASK.0 != 0)
    }

    pub fn components(&self, entity: Entity) -> Result<ComponentMask, Error> {
        let slot = self.slot(entity)?;
        Ok(ComponentMask(self.masks[slot]))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Draw {
    pub entity: Entity,
    pub world: Mat4,
    pub model: Model,
    pub material: MaterialRef,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtractedCamera {
    pub entity: Entity,
    pub position: Vec3,
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub z_axis: Vec3,
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtractedLight {
    pub entity: Entity,
    pub position: Vec3,
    pub direction: Vec3,
    pub color: Vec3,
    pub intensity: f32,
    pub light_type: u32,
    pub range: f32,
    pub inner_cone_cos: f32,
    pub outer_cone_cos: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtractedEnvironment {
    pub entity: Entity,
    pub sky: Vec3,
    pub ground: Vec3,
    pub ambient_intensity: f32,
    pub skybox: Option<AssetId>,
    pub skybox_intensity: f32,
    pub skybox_rotation: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Extract {
    pub draws: Vec<Draw>,
    pub cameras: Vec<ExtractedCamera>,
    pub lights: Vec<ExtractedLight>,
    pub environment: Option<ExtractedEnvironment>,
}

pub(crate) fn basis(world: Mat4) -> Option<(Vec3, Vec3, Vec3)> {
    let x = world.x_axis.truncate();
    let y = world.y_axis.truncate();
    let z = world.z_axis.truncate();
    if x.length_squared() < AXIS_EPSILON
        || y.length_squared() < AXIS_EPSILON
        || z.length_squared() < AXIS_EPSILON
    {
        return None;
    }
    let z_axis = z.normalize();
    let mut y_axis = y - z_axis * y.dot(z_axis);
    if y_axis.length_squared() < AXIS_EPSILON {
        return None;
    }
    y_axis = y_axis.normalize();
    let x_axis = y_axis.cross(z_axis);
    Some((x_axis, y_axis, z_axis))
}
