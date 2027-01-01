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
    /// Audio asset guid → path relative to the scene file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sounds: BTreeMap<String, String>,
    /// Particle effect guid → path relative to the scene file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub particles: BTreeMap<String, String>,
    /// Rig guid → path relative to the scene file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rigs: BTreeMap<String, String>,
    /// Animation clip guid → path relative to the scene file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub animations: BTreeMap<String, String>,
    /// Node id of the camera the game renders from in play mode. Omitted when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_camera: Option<u32>,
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
    pub collider: Option<ColliderValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rigid_body: Option<RigidBodyValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<CharacterValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<ScriptValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_source: Option<AudioSourceValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_listener: Option<AudioListenerValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub particle_emitter: Option<ParticleEmitterValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animator: Option<AnimatorValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joint_attachment: Option<JointAttachmentValue>,
    /// Project components this node carries: component name → field name → value.
    ///
    /// The editor writes it from the schema; a name the loading process has not registered is
    /// kept in the file and reported when the scene loads.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, BTreeMap<String, ron::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefab: Option<PrefabInstance>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptValue {
    /// Module path relative to the scene file. Empty disables the script.
    #[serde(default)]
    pub module: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimatorLoopValue {
    #[default]
    Once,
    Loop,
    PingPong,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimatorRootMotionValue {
    #[default]
    None,
    Extract,
}

fn is_default_speed(value: &f32) -> bool {
    *value == 1.0
}

fn is_none_root_motion(value: &AnimatorRootMotionValue) -> bool {
    *value == AnimatorRootMotionValue::None
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimatorValue {
    /// Rig guid or path; shared by every skinned mesh under this node.
    pub rig: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<String>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub playing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looping: Option<AnimatorLoopValue>,
    #[serde(default = "default_one", skip_serializing_if = "is_default_speed")]
    pub speed: f32,
    #[serde(
        default,
        skip_serializing_if = "is_none_root_motion"
    )]
    pub root_motion: AnimatorRootMotionValue,
}

impl AnimatorValue {
    pub fn new(rig: impl Into<String>) -> Self {
        Self {
            rig: rig.into(),
            clip: None,
            playing: true,
            looping: None,
            speed: 1.0,
            root_motion: AnimatorRootMotionValue::None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JointAttachmentValue {
    /// Node id of the animator entity; `None` uses the nearest ancestor with an `Animator`.
    pub animator: Option<u32>,
    pub joint: String,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for JointAttachmentValue {
    fn default() -> Self {
        Self {
            animator: None,
            joint: String::new(),
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioBusValue {
    Master,
    Music,
    #[default]
    Sfx,
    Ui,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSourceValue {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<String>,
    pub bus: AudioBusValue,
    pub volume: f32,
    pub pitch: f32,
    pub looping: bool,
    pub autoplay: bool,
    pub spatial: bool,
    pub min_distance: f32,
    pub max_distance: f32,
    pub rolloff: f32,
    pub priority: u32,
}

impl Default for AudioSourceValue {
    fn default() -> Self {
        Self {
            clip: None,
            bus: AudioBusValue::Sfx,
            volume: 1.0,
            pitch: 1.0,
            looping: false,
            autoplay: false,
            spatial: true,
            min_distance: 1.0,
            max_distance: 50.0,
            rolloff: 1.0,
            priority: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioListenerValue {
    pub enabled: bool,
}

impl Default for AudioListenerValue {
    fn default() -> Self {
        Self { enabled: true }
    }
}

fn default_tint() -> [f32; 4] {
    [1.0, 1.0, 1.0, 1.0]
}

fn default_one() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParticleEmitterValue {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
    pub playing: bool,
    pub seed: u32,
    pub tint: [f32; 4],
    pub rate_scale: f32,
    pub time_scale: f32,
    pub size_scale: f32,
}

impl Default for ParticleEmitterValue {
    fn default() -> Self {
        Self {
            effect: None,
            playing: true,
            seed: 0,
            tint: default_tint(),
            rate_scale: default_one(),
            time_scale: default_one(),
            size_scale: default_one(),
        }
    }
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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColliderShapeValue {
    Box { half_extent: [f32; 3] },
    Sphere { radius: f32 },
    Capsule { half_height: f32, radius: f32 },
    Cylinder { half_height: f32, radius: f32 },
    Plane { normal: [f32; 3], constant: f32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionLayerValue {
    World,
    #[default]
    Prop,
    Character,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColliderValue {
    pub shape: ColliderShapeValue,
    #[serde(default, skip_serializing_if = "is_zero_vec3")]
    pub offset: [f32; 3],
    #[serde(default = "identity_quat", skip_serializing_if = "is_identity_quat")]
    pub rotation: [f32; 4],
    #[serde(default, skip_serializing_if = "is_false")]
    pub sensor: bool,
    #[serde(default, skip_serializing_if = "is_prop_layer")]
    pub layer: CollisionLayerValue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionTypeValue {
    Static,
    Kinematic,
    #[default]
    Dynamic,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RigidBodyValue {
    #[serde(default, skip_serializing_if = "is_dynamic_motion")]
    pub motion: MotionTypeValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mass: Option<f32>,
    #[serde(
        default = "default_friction",
        skip_serializing_if = "is_default_friction"
    )]
    pub friction: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub restitution: f32,
    #[serde(
        default = "default_damping",
        skip_serializing_if = "is_default_damping"
    )]
    pub linear_damping: f32,
    #[serde(
        default = "default_damping",
        skip_serializing_if = "is_default_damping"
    )]
    pub angular_damping: f32,
    #[serde(
        default = "default_gravity_factor",
        skip_serializing_if = "is_default_gravity_factor"
    )]
    pub gravity_factor: f32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub allow_sleeping: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub continuous: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CharacterValue {
    #[serde(default = "default_height", skip_serializing_if = "is_default_height")]
    pub height: f32,
    #[serde(default = "default_radius", skip_serializing_if = "is_default_radius")]
    pub radius: f32,
}

fn identity_quat() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}

fn is_identity_quat(value: &[f32; 4]) -> bool {
    *value == identity_quat()
}

fn is_zero_f32(value: &f32) -> bool {
    *value == 0.0
}

fn is_zero_vec3(value: &[f32; 3]) -> bool {
    *value == [0.0; 3]
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_true(value: &bool) -> bool {
    *value
}

fn default_true() -> bool {
    true
}

fn is_prop_layer(value: &CollisionLayerValue) -> bool {
    *value == CollisionLayerValue::Prop
}

fn is_dynamic_motion(value: &MotionTypeValue) -> bool {
    *value == MotionTypeValue::Dynamic
}

fn default_friction() -> f32 {
    0.2
}

fn is_default_friction(value: &f32) -> bool {
    *value == default_friction()
}

fn default_damping() -> f32 {
    0.05
}

fn is_default_damping(value: &f32) -> bool {
    *value == default_damping()
}

fn default_gravity_factor() -> f32 {
    1.0
}

fn is_default_gravity_factor(value: &f32) -> bool {
    *value == 1.0
}

fn default_height() -> f32 {
    1.8
}

fn is_default_height(value: &f32) -> bool {
    *value == default_height()
}

fn default_radius() -> f32 {
    0.3
}

fn is_default_radius(value: &f32) -> bool {
    *value == default_radius()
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
    #[serde(default, skip_serializing_if = "is_zero_f32")]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collider: Option<ColliderValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rigid_body: Option<RigidBodyValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<CharacterValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<ScriptValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_source: Option<AudioSourceValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_listener: Option<AudioListenerValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub particle_emitter: Option<ParticleEmitterValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animator: Option<AnimatorValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joint_attachment: Option<JointAttachmentValue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, BTreeMap<String, ron::Value>>,
}

pub fn parse(text: &str) -> Result<Document, ron::error::SpannedError> {
    ron::from_str(text)
}

pub fn format(document: &Document) -> Result<String, ron::Error> {
    ron::ser::to_string_pretty(document, ron::ser::PrettyConfig::default())
}

