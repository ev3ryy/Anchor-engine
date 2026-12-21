use std::fmt;
use std::sync::OnceLock;

use glam::{Mat4, Quat, Vec3};

use crate::{
    Component, ComponentKey, ComponentSchema, Entity, Field, FieldKind, FieldSchema, FieldValue,
    FieldValueError,
};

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

#[derive(Clone, Copy, Debug, Default, PartialEq, crate::Component)]
#[component(name = "camera", crate = crate)]
pub struct Camera {
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, crate::Component)]
#[component(name = "environment", crate = crate)]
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

impl Field for CollisionLayer {
    const KIND: FieldKind = FieldKind::Enum;
    const VARIANTS: &'static [&'static str] = &["world", "prop", "character"];

    fn to_value(&self) -> FieldValue {
        FieldValue::Enum(match self {
            Self::World => 0,
            Self::Prop => 1,
            Self::Character => 2,
        })
    }

    fn from_value(value: &FieldValue) -> Option<Self> {
        let FieldValue::Enum(kind) = value else {
            return None;
        };
        Some(match kind {
            0 => Self::World,
            1 => Self::Prop,
            2 => Self::Character,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MotionType {
    Static,
    Kinematic,
    Dynamic,
}

impl MotionType {
    pub const ALL: [Self; 3] = [Self::Static, Self::Kinematic, Self::Dynamic];

    /// Discriminant used by the schema's [`crate::FieldKind::Enum`] representation.
    pub const fn kind(self) -> u32 {
        match self {
            Self::Static => 0,
            Self::Kinematic => 1,
            Self::Dynamic => 2,
        }
    }

    pub const fn from_kind(kind: u32) -> Option<Self> {
        match kind {
            0 => Some(Self::Static),
            1 => Some(Self::Kinematic),
            2 => Some(Self::Dynamic),
            _ => None,
        }
    }
}

impl Field for MotionType {
    const KIND: FieldKind = FieldKind::Enum;
    const VARIANTS: &'static [&'static str] = &["static", "kinematic", "dynamic"];

    fn to_value(&self) -> FieldValue {
        FieldValue::Enum(self.kind())
    }

    fn from_value(value: &FieldValue) -> Option<Self> {
        let FieldValue::Enum(kind) = value else {
            return None;
        };
        Self::from_kind(*kind)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, crate::Component)]
#[component(name = "rigid_body", crate = crate, default = true)]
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

/// A kinematic capsule the project moves by setting a velocity each tick.
///
/// The engine owns collision, grounding and step handling; it has no notion of input, walking or
/// jumping. Lengths are metres. The entity's world position is the capsule's feet, and the
/// controller never tips over.
#[derive(Clone, Copy, Debug, PartialEq, crate::Component)]
#[component(name = "character", crate = crate, default = true)]
pub struct Character {
    pub height: f32,
    pub radius: f32,
}

impl Default for Character {
    fn default() -> Self {
        Self {
            height: 1.8,
            radius: 0.3,
        }
    }
}

/// A script instance bound to an entity. `module` is a `.luau` path relative to the scene file.
#[derive(Clone, Debug, Default, PartialEq, Eq, crate::Component)]
#[component(name = "script", crate = crate)]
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

/// `Name`'s schema is the derived one; the impls below only exist because the string field is
/// private and the derive cannot see it.
impl Component for MeshRenderer {
    const KEY: ComponentKey = ComponentKey::new("mesh");
    const FIELDS: &'static [FieldSchema] = &[
        FieldSchema::new("model", FieldKind::Enum).variants(&[
            "cube", "sphere", "cylinder", "capsule", "plane", "cone", "wedge",
        ]),
        FieldSchema::new("mesh", FieldKind::AssetId).optional(),
        FieldSchema::new("material", FieldKind::AssetId),
    ];

    fn schema() -> &'static ComponentSchema {
        static SCHEMA: OnceLock<ComponentSchema> = OnceLock::new();
        SCHEMA.get_or_init(|| ComponentSchema::new("mesh", Self::VERSION, Self::FIELDS))
    }

    fn get_field(&self, field: &'static FieldSchema) -> Option<FieldValue> {
        match field.name {
            "model" => match self.model {
                Model::Primitive(primitive) => Some(FieldValue::Enum(primitive.kind())),
                Model::Mesh(_) => None,
            },
            "mesh" => match self.model {
                Model::Mesh(id) => Some(some(FieldValue::AssetId(id))),
                Model::Primitive(_) => None,
            },
            "material" => Some(FieldValue::AssetId(self.material)),
            _ => None,
        }
    }

    fn set_field(
        &mut self,
        field: &'static FieldSchema,
        value: &FieldValue,
    ) -> Result<(), FieldValueError> {
        match field.name {
            "model" => self.model = model_of_value(value).ok_or(FieldValueError::Kind)?,
            "mesh" => {
                self.model = match unwrap_optional(value) {
                    Some(inner) => Model::Mesh(asset_id_of_value(inner).ok_or(FieldValueError::Kind)?),
                    None => Model::Primitive(Primitive::Cube),
                };
            }
            "material" => self.material = asset_id_of_value(value).ok_or(FieldValueError::Kind)?,
            _ => return Err(FieldValueError::UnknownField),
        }
        Ok(())
    }
}

fn unwrap_optional(value: &FieldValue) -> Option<&FieldValue> {
    match value {
        FieldValue::Option(inner) => inner.as_deref(),
        other => Some(other),
    }
}

fn some(value: FieldValue) -> FieldValue {
    FieldValue::Option(Some(Box::new(value)))
}



fn model_of_value(value: &FieldValue) -> Option<Model> {
    let FieldValue::Enum(kind) = value else {
        return None;
    };
    Some(Model::Primitive(Primitive::from_kind(*kind)?))
}

fn asset_id_of_value(value: &FieldValue) -> Option<AssetId> {
    match value {
        FieldValue::AssetId(id) => Some(*id),
        _ => None,
    }
}





impl Component for Light {
    const KEY: ComponentKey = ComponentKey::new("light");
    const FIELDS: &'static [FieldSchema] = &[
        FieldSchema::new("kind", FieldKind::Enum)
            .variants(&["directional", "point", "spot"]),
        FieldSchema::new("color", FieldKind::Vec3),
        FieldSchema::new("intensity", FieldKind::F32),
        FieldSchema::new("range", FieldKind::F32).optional(),
        FieldSchema::new("inner_cone_cos", FieldKind::F32).optional(),
        FieldSchema::new("outer_cone_cos", FieldKind::F32).optional(),
    ];

    fn schema() -> &'static ComponentSchema {
        static SCHEMA: OnceLock<ComponentSchema> = OnceLock::new();
        SCHEMA.get_or_init(|| ComponentSchema::new("light", Self::VERSION, Self::FIELDS))
    }

    fn get_field(&self, field: &'static FieldSchema) -> Option<FieldValue> {
        Some(match (field.name, self) {
            ("kind", Light::Directional { .. }) => FieldValue::Enum(0),
            ("kind", Light::Point { .. }) => FieldValue::Enum(1),
            ("kind", Light::Spot { .. }) => FieldValue::Enum(2),
            ("color", Light::Directional { color, .. }) => FieldValue::Vec3(*color),
            ("intensity", Light::Directional { intensity, .. }) => FieldValue::F32(*intensity),
            ("color", Light::Point { color, .. }) => FieldValue::Vec3(*color),
            ("intensity", Light::Point { intensity, .. }) => FieldValue::F32(*intensity),
            ("range", Light::Point { range, .. }) => FieldValue::F32(*range),
            ("color", Light::Spot { color, .. }) => FieldValue::Vec3(*color),
            ("intensity", Light::Spot { intensity, .. }) => FieldValue::F32(*intensity),
            ("range", Light::Spot { range, .. }) => FieldValue::F32(*range),
            ("inner_cone_cos", Light::Spot { inner_cone_cos, .. }) => {
                FieldValue::F32(*inner_cone_cos)
            }
            ("outer_cone_cos", Light::Spot { outer_cone_cos, .. }) => {
                FieldValue::F32(*outer_cone_cos)
            }
            _ => return None,
        })
    }

    fn set_field(
        &mut self,
        field: &'static FieldSchema,
        value: &FieldValue,
    ) -> Result<(), FieldValueError> {
        let current = *self;
        let Some(value) = unwrap_optional(value) else {
            return Err(FieldValueError::Kind);
        };
        let current_kind = match self {
            Light::Directional { .. } => 0,
            Light::Point { .. } => 1,
            Light::Spot { .. } => 2,
        };
        let mut kind = current_kind;
        let (mut color, mut intensity, mut range, mut inner, mut outer) = match current {
            Light::Directional { color, intensity } => (color, intensity, 8.0, 0.0, 0.0),
            Light::Point {
                color,
                intensity,
                range,
            } => (color, intensity, range, 0.0, 0.0),
            Light::Spot {
                color,
                intensity,
                range,
                inner_cone_cos,
                outer_cone_cos,
            } => (color, intensity, range, inner_cone_cos, outer_cone_cos),
        };
        match field.name {
            "kind" => kind = match value {
                FieldValue::Enum(kind) => *kind,
                _ => return Err(FieldValueError::Kind),
            },
            "color" => color = vec3_of_value(value).ok_or(FieldValueError::Kind)?,
            "intensity" => intensity = f32_of_value(value)?,
            "range" => range = f32_of_value(value)?,
            "inner_cone_cos" => inner = f32_of_value(value)?,
            "outer_cone_cos" => outer = f32_of_value(value)?,
            _ => return Err(FieldValueError::UnknownField),
        }
        *self = match kind {
            0 => Light::Directional { color, intensity },
            1 => Light::Point {
                color,
                intensity,
                range,
            },
            2 => Light::Spot {
                color,
                intensity,
                range,
                inner_cone_cos: inner,
                outer_cone_cos: outer,
            },
            _ => return Err(FieldValueError::Kind),
        };
        Ok(())
    }
}

impl Component for Collider {
    const KEY: ComponentKey = ComponentKey::new("collider");
    const FIELDS: &'static [FieldSchema] = &[
        FieldSchema::new("shape", FieldKind::Enum)
            .variants(&["box", "sphere", "capsule", "cylinder", "plane"]),
        FieldSchema::new("half_extent", FieldKind::Vec3).optional(),
        FieldSchema::new("radius", FieldKind::F32).optional(),
        FieldSchema::new("half_height", FieldKind::F32).optional(),
        FieldSchema::new("normal", FieldKind::Vec3).optional(),
        FieldSchema::new("constant", FieldKind::F32).optional(),
        FieldSchema::new("offset", FieldKind::Vec3),
        FieldSchema::new("rotation", FieldKind::Quat),
        FieldSchema::new("sensor", FieldKind::Bool),
        FieldSchema::new("layer", FieldKind::Enum).variants(&["world", "prop", "character"]),
    ];

    fn schema() -> &'static ComponentSchema {
        static SCHEMA: OnceLock<ComponentSchema> = OnceLock::new();
        SCHEMA.get_or_init(|| ComponentSchema::new("collider", Self::VERSION, Self::FIELDS))
    }

    fn get_field(&self, field: &'static FieldSchema) -> Option<FieldValue> {
        Some(match field.name {
            "shape" => FieldValue::Enum(collider_shape_kind(self.shape)),
            "half_extent" => match self.shape {
                ColliderShape::Box { half_extent } => some(FieldValue::Vec3(half_extent)),
                _ => return None,
            },
            "radius" => match self.shape {
                ColliderShape::Sphere { radius }
                | ColliderShape::Capsule { radius, .. }
                | ColliderShape::Cylinder { radius, .. } => some(FieldValue::F32(radius)),
                _ => return None,
            },
            "half_height" => match self.shape {
                ColliderShape::Capsule { half_height, .. }
                | ColliderShape::Cylinder { half_height, .. } => {
                    some(FieldValue::F32(half_height))
                }
                _ => return None,
            },
            "normal" => match self.shape {
                ColliderShape::Plane { normal, .. } => some(FieldValue::Vec3(normal)),
                _ => return None,
            },
            "constant" => match self.shape {
                ColliderShape::Plane { constant, .. } => some(FieldValue::F32(constant)),
                _ => return None,
            },
            "offset" => FieldValue::Vec3(self.offset),
            "rotation" => FieldValue::Quat(self.rotation),
            "sensor" => FieldValue::Bool(self.sensor),
            "layer" => FieldValue::Enum(collider_layer_kind(self.layer)),
            _ => return None,
        })
    }

    fn set_field(
        &mut self,
        field: &'static FieldSchema,
        value: &FieldValue,
    ) -> Result<(), FieldValueError> {
        let value = unwrap_optional(value).ok_or(FieldValueError::Kind)?;
        match field.name {
            "shape" => {
                let next = collider_shape_of_value(value).ok_or(FieldValueError::Kind)?;
                self.shape = switch_collider_shape(self.shape, next);
            }
            "half_extent" => {
                let half_extent = vec3_of_value(value).ok_or(FieldValueError::Kind)?;
                self.shape = match self.shape {
                    ColliderShape::Box { .. } => ColliderShape::Box { half_extent },
                    _ => return Err(FieldValueError::Kind),
                };
            }
            "radius" => {
                let radius = f32_of_value(value)?;
                self.shape = match self.shape {
                    ColliderShape::Sphere { .. } => ColliderShape::Sphere { radius },
                    ColliderShape::Capsule { half_height, .. } => ColliderShape::Capsule {
                        half_height,
                        radius,
                    },
                    ColliderShape::Cylinder { half_height, .. } => ColliderShape::Cylinder {
                        half_height,
                        radius,
                    },
                    _ => return Err(FieldValueError::Kind),
                };
            }
            "half_height" => {
                let half_height = f32_of_value(value)?;
                self.shape = match self.shape {
                    ColliderShape::Capsule { radius, .. } => ColliderShape::Capsule {
                        half_height,
                        radius,
                    },
                    ColliderShape::Cylinder { radius, .. } => ColliderShape::Cylinder {
                        half_height,
                        radius,
                    },
                    _ => return Err(FieldValueError::Kind),
                };
            }
            "normal" => {
                let normal = vec3_of_value(value).ok_or(FieldValueError::Kind)?;
                self.shape = match self.shape {
                    ColliderShape::Plane { constant, .. } => ColliderShape::Plane { normal, constant },
                    _ => return Err(FieldValueError::Kind),
                };
            }
            "constant" => {
                let constant = f32_of_value(value)?;
                self.shape = match self.shape {
                    ColliderShape::Plane { normal, .. } => ColliderShape::Plane { normal, constant },
                    _ => return Err(FieldValueError::Kind),
                };
            }
            "offset" => self.offset = vec3_of_value(value).ok_or(FieldValueError::Kind)?,
            "rotation" => {
                let FieldValue::Quat(rotation) = value else {
                    return Err(FieldValueError::Kind);
                };
                self.rotation = *rotation;
            }
            "sensor" => {
                let FieldValue::Bool(sensor) = value else {
                    return Err(FieldValueError::Kind);
                };
                self.sensor = *sensor;
            }
            "layer" => self.layer = collider_layer_of_value(value).ok_or(FieldValueError::Kind)?,
            _ => return Err(FieldValueError::UnknownField),
        }
        Ok(())
    }
}

fn switch_collider_shape(current: ColliderShape, next: ColliderShape) -> ColliderShape {
    if collider_shape_kind(current) == collider_shape_kind(next) {
        return current;
    }
    match next {
        ColliderShape::Box { .. } => ColliderShape::Box {
            half_extent: match current {
                ColliderShape::Box { half_extent } => half_extent,
                ColliderShape::Sphere { radius }
                | ColliderShape::Capsule { radius, .. }
                | ColliderShape::Cylinder { radius, .. } => Vec3::splat(radius),
                ColliderShape::Plane { .. } => Vec3::splat(0.5),
            },
        },
        ColliderShape::Sphere { .. } => ColliderShape::Sphere {
            radius: match current {
                ColliderShape::Box { half_extent } => {
                    half_extent.x.max(half_extent.y).max(half_extent.z)
                }
                ColliderShape::Sphere { radius }
                | ColliderShape::Capsule { radius, .. }
                | ColliderShape::Cylinder { radius, .. } => radius,
                ColliderShape::Plane { .. } => 0.5,
            },
        },
        ColliderShape::Capsule { .. } | ColliderShape::Cylinder { .. } => {
            let (half_height, radius) = match current {
                ColliderShape::Capsule {
                    half_height,
                    radius,
                }
                | ColliderShape::Cylinder {
                    half_height,
                    radius,
                } => (half_height, radius),
                ColliderShape::Sphere { radius } => (0.5, radius),
                _ => (0.5, 0.5),
            };
            match next {
                ColliderShape::Capsule { .. } => ColliderShape::Capsule {
                    half_height,
                    radius,
                },
                _ => ColliderShape::Cylinder {
                    half_height,
                    radius,
                },
            }
        }
        ColliderShape::Plane { .. } => ColliderShape::Plane {
            normal: Vec3::Y,
            constant: 0.0,
        },
    }
}

fn collider_shape_kind(shape: ColliderShape) -> u32 {
    match shape {
        ColliderShape::Box { .. } => 0,
        ColliderShape::Sphere { .. } => 1,
        ColliderShape::Capsule { .. } => 2,
        ColliderShape::Cylinder { .. } => 3,
        ColliderShape::Plane { .. } => 4,
    }
}

fn collider_shape_of_value(value: &FieldValue) -> Option<ColliderShape> {
    let FieldValue::Enum(kind) = value else {
        return None;
    };
    Some(match kind {
        0 => ColliderShape::Box {
            half_extent: Vec3::splat(0.5),
        },
        1 => ColliderShape::Sphere { radius: 0.5 },
        2 => ColliderShape::Capsule {
            half_height: 0.5,
            radius: 0.5,
        },
        3 => ColliderShape::Cylinder {
            half_height: 0.5,
            radius: 0.5,
        },
        4 => ColliderShape::Plane {
            normal: Vec3::Y,
            constant: 0.0,
        },
        _ => return None,
    })
}

fn collider_layer_kind(layer: CollisionLayer) -> u32 {
    match layer {
        CollisionLayer::World => 0,
        CollisionLayer::Prop => 1,
        CollisionLayer::Character => 2,
    }
}

fn collider_layer_of_value(value: &FieldValue) -> Option<CollisionLayer> {
    let FieldValue::Enum(kind) = value else {
        return None;
    };
    Some(match kind {
        0 => CollisionLayer::World,
        1 => CollisionLayer::Prop,
        2 => CollisionLayer::Character,
        _ => return None,
    })
}







fn f32_of_value(value: &FieldValue) -> Result<f32, FieldValueError> {
    match value {
        FieldValue::F32(number) => Ok(*number),
        _ => Err(FieldValueError::Kind),
    }
}

fn vec3_of_value(value: &FieldValue) -> Option<Vec3> {
    match value {
        FieldValue::Vec3(vector) => Some(*vector),
        _ => None,
    }
}

impl Component for Name {
    const KEY: ComponentKey = ComponentKey::new("name");
    const FIELDS: &'static [FieldSchema] = &[FieldSchema::new("value", FieldKind::String)];

    fn schema() -> &'static ComponentSchema {
        static SCHEMA: OnceLock<ComponentSchema> = OnceLock::new();
        SCHEMA.get_or_init(|| ComponentSchema::new("name", Self::VERSION, Self::FIELDS))
    }

    fn get_field(&self, field: &'static FieldSchema) -> Option<FieldValue> {
        match field.name {
            "value" => Some(FieldValue::String(self.value.clone())),
            _ => None,
        }
    }

    fn set_field(
        &mut self,
        field: &'static FieldSchema,
        value: &FieldValue,
    ) -> Result<(), FieldValueError> {
        let FieldValue::String(text) = value else {
            return Err(FieldValueError::Kind);
        };
        match field.name {
            "value" => self.value = text.clone(),
            _ => return Err(FieldValueError::UnknownField),
        }
        Ok(())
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
