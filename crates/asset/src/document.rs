use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use scene::Primitive;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub guid: String,
    pub nodes: Vec<Node>,
    /// Material guid → path relative to the scene file. Omitted when empty so older scenes stay valid.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub materials: BTreeMap<String, String>,
    /// Imported mesh guid → path relative to the scene file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meshes: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub transform: TransformValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<MeshValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<LightValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefab: Option<PrefabInstance>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TransformValue {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for TransformValue {
    fn default() -> Self {
        Self {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimitiveValue {
    #[default]
    Cube,
    Sphere,
    Cylinder,
    Capsule,
    Plane,
    Cone,
    Wedge,
}

impl PrimitiveValue {
    pub fn to_primitive(self) -> Primitive {
        match self {
            Self::Cube => Primitive::Cube,
            Self::Sphere => Primitive::Sphere,
            Self::Cylinder => Primitive::Cylinder,
            Self::Capsule => Primitive::Capsule,
            Self::Plane => Primitive::Plane,
            Self::Cone => Primitive::Cone,
            Self::Wedge => Primitive::Wedge,
        }
    }

    pub fn from_primitive(primitive: Primitive) -> Self {
        match primitive {
            Primitive::Cube => Self::Cube,
            Primitive::Sphere => Self::Sphere,
            Primitive::Cylinder => Self::Cylinder,
            Primitive::Capsule => Self::Capsule,
            Primitive::Plane => Self::Plane,
            Primitive::Cone => Self::Cone,
            Primitive::Wedge => Self::Wedge,
        }
    }
}

fn is_cube(primitive: &PrimitiveValue) -> bool {
    *primitive == PrimitiveValue::Cube
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeshValue {
    #[serde(default, skip_serializing_if = "is_cube")]
    pub primitive: PrimitiveValue,
    pub material: String,
    /// Guid of an imported MSH1 mesh. When set, `primitive` is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraValue {
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    #[default]
    Directional,
    Point,
    Spot,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LightValue {
    pub color: [f32; 3],
    pub intensity: f32,
    #[serde(default)]
    pub kind: LightKind,
    #[serde(default = "default_light_range")]
    pub range: f32,
    #[serde(default = "default_inner_cone")]
    pub inner_cone_cos: f32,
    #[serde(default = "default_outer_cone")]
    pub outer_cone_cos: f32,
}

fn default_light_range() -> f32 {
    8.0
}

fn default_inner_cone() -> f32 {
    0.93969262
}

fn default_outer_cone() -> f32 {
    0.81915206
}

fn default_skybox_intensity() -> f32 {
    1.0
}

fn is_default_skybox_intensity(value: &f32) -> bool {
    *value == 1.0
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnvironmentValue {
    pub sky: [f32; 3],
    pub ground: [f32; 3],
    pub ambient_intensity: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skybox: Option<String>,
    #[serde(
        default = "default_skybox_intensity",
        skip_serializing_if = "is_default_skybox_intensity"
    )]
    pub skybox_intensity: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skybox_rotation: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrefabInstance {
    pub source: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<Override>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Override {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<TransformValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<MeshValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<LightValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentValue>,
}

pub fn parse(text: &str) -> Result<Document, ron::error::SpannedError> {
    ron::from_str(text)
}

pub fn format(document: &Document) -> Result<String, ron::Error> {
    ron::ser::to_string_pretty(document, ron::ser::PrettyConfig::default())
}
