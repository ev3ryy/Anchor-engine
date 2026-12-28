use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::curve::{convert_color_points, validate_color_curve, validate_scalar_curve};

pub const EFFECT_VERSION: u32 = 1;
pub const MAX_EMITTERS: usize = 16;
pub const MAX_MODULES_PER_EMITTER: usize = 64;
pub const MAX_PARTICLES_PER_EFFECT: u32 = 65_536;
pub const MAX_ATLAS_DIM: u32 = 16;
pub const MAX_ATLAS_FRAMES: u32 = MAX_ATLAS_DIM * MAX_ATLAS_DIM;
pub const MAX_BURSTS: usize = 8;
pub const MAX_NAME_BYTES: usize = 63;
pub const MAX_TEXTURE_PATH_BYTES: usize = 255;
pub const MAX_TURBULENCE_OCTAVES: u8 = 3;
pub const MAX_CONTACTS_LIMIT: u8 = 8;
pub const MAX_EMITTER_RATE: f32 = 1_000_000.0;
pub const MAX_LIFETIME: f32 = 3_600.0;
pub const MAX_ROTATION_SPEED: f32 = 1_000_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimulationMode {
    #[default]
    Gpu,
    Auto,
    Cpu,
}

impl SimulationMode {
    pub const fn code(self) -> u32 {
        match self {
            Self::Gpu => 0,
            Self::Auto => 1,
            Self::Cpu => 2,
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Gpu),
            1 => Some(Self::Auto),
            2 => Some(Self::Cpu),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    #[default]
    Alpha,
    Additive,
}

impl BlendMode {
    pub const fn code(self) -> u32 {
        match self {
            Self::Alpha => 0,
            Self::Additive => 1,
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Alpha),
            1 => Some(Self::Additive),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderMode {
    #[default]
    Billboard,
    Stretch,
}

impl RenderMode {
    pub const fn code(self) -> u32 {
        match self {
            Self::Billboard => 0,
            Self::Stretch => 1,
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Billboard),
            1 => Some(Self::Stretch),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightingMode {
    #[default]
    Unlit,
    Lit,
}

impl LightingMode {
    pub const fn code(self) -> u32 {
        match self {
            Self::Unlit => 0,
            Self::Lit => 1,
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Unlit),
            1 => Some(Self::Lit),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionLayerSpec {
    World,
    Prop,
    Character,
}

impl CollisionLayerSpec {
    pub const fn bit(self) -> u32 {
        match self {
            Self::World => 1,
            Self::Prop => 2,
            Self::Character => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    Point,
    Sphere,
    Hemisphere,
    Cone,
    Box,
}

impl ShapeKind {
    pub const fn code(self) -> u32 {
        match self {
            Self::Point => 0,
            Self::Sphere => 1,
            Self::Hemisphere => 2,
            Self::Cone => 3,
            Self::Box => 4,
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Point),
            1 => Some(Self::Sphere),
            2 => Some(Self::Hemisphere),
            3 => Some(Self::Cone),
            4 => Some(Self::Box),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VelocityKind {
    Cone,
    Sphere,
}

impl VelocityKind {
    pub const fn code(self) -> u32 {
        match self {
            Self::Cone => 0,
            Self::Sphere => 1,
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Cone),
            1 => Some(Self::Sphere),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameMode {
    #[default]
    Random,
    Sequence,
}

impl FrameMode {
    pub const fn code(self) -> u32 {
        match self {
            Self::Random => 0,
            Self::Sequence => 1,
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Random),
            1 => Some(Self::Sequence),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionMode {
    #[default]
    Bounce,
    Kill,
}

impl CollisionMode {
    pub const fn code(self) -> u32 {
        match self {
            Self::Bounce => 0,
            Self::Kill => 1,
        }
    }

    pub fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Bounce),
            1 => Some(Self::Kill),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Collision,
    Death,
}

impl EventKind {
    pub const fn bit(self) -> u32 {
        match self {
            Self::Collision => 1,
            Self::Death => 2,
        }
    }
}

fn default_version() -> u32 {
    EFFECT_VERSION
}

fn default_deterministic() -> bool {
    false
}

fn default_simulation() -> SimulationMode {
    SimulationMode::Gpu
}

fn default_blend() -> BlendMode {
    BlendMode::Alpha
}

fn default_render() -> RenderMode {
    RenderMode::Billboard
}

fn default_lighting() -> LightingMode {
    LightingMode::Unlit
}

fn default_priority() -> i32 {
    0
}

fn default_columns() -> u32 {
    1
}

fn default_rows() -> u32 {
    1
}

fn default_atlas_count() -> u32 {
    1
}

fn default_soft_distance() -> f32 {
    0.0
}

fn default_layers() -> Vec<CollisionLayerSpec> {
    vec![CollisionLayerSpec::World, CollisionLayerSpec::Prop]
}

fn default_direction() -> Vec<f32> {
    vec![0.0, 1.0, 0.0]
}

fn default_half_extents() -> Vec<f32> {
    vec![0.0; 3]
}

fn default_speed() -> Vec<f32> {
    vec![0.0; 2]
}

fn default_one_f32() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetSpec {
    #[serde(default = "default_priority")]
    pub priority: i32,
}

impl Default for BudgetSpec {
    fn default() -> Self {
        Self {
            priority: default_priority(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtlasSpec {
    #[serde(default = "default_columns")]
    pub columns: u32,
    #[serde(default = "default_rows")]
    pub rows: u32,
    #[serde(default = "default_atlas_count")]
    pub count: u32,
}

impl Default for AtlasSpec {
    fn default() -> Self {
        Self {
            columns: default_columns(),
            rows: default_rows(),
            count: default_atlas_count(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BurstSpec {
    pub time: f32,
    pub count: u32,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpawnDocumentSpec {
    #[serde(default)]
    pub rate: f32,
    #[serde(default)]
    pub bursts: Vec<BurstSpec>,
    #[serde(default = "default_one_f32")]
    pub duration: f32,
    #[serde(default = "default_true", rename = "loop")]
    pub looped: bool,
    #[serde(default)]
    pub delay: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeSpec {
    pub kind: ShapeKind,
    #[serde(default)]
    pub radius: f32,
    #[serde(default = "default_half_extents")]
    pub half_extents: Vec<f32>,
    #[serde(default)]
    pub angle_deg: f32,
    #[serde(default)]
    pub surface: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VelocitySpec {
    pub kind: VelocityKind,
    #[serde(default = "default_direction")]
    pub direction: Vec<f32>,
    #[serde(default)]
    pub angle_deg: f32,
    #[serde(default = "default_speed")]
    pub speed: Vec<f32>,
    #[serde(default)]
    pub radial: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KillPlaneSpec {
    pub normal: Vec<f32>,
    pub offset: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleSpec {
    Gravity {
        scale: f32,
    },
    Drag {
        linear: f32,
    },
    Wind {
        vector: Vec<f32>,
    },
    Turbulence {
        strength: f32,
        frequency: f32,
        octaves: u8,
    },
    Collision {
        mode: CollisionMode,
        restitution: f32,
        friction: f32,
        max_contacts: u8,
    },
    KillPlanes(Vec<KillPlaneSpec>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmitterSpec {
    pub name: String,
    pub max_particles: u32,
    pub spawn: SpawnDocumentSpec,
    pub shape: ShapeSpec,
    pub velocity: VelocitySpec,
    pub lifetime: (f32, f32),
    pub size: Vec<(f32, f32)>,
    pub color: Vec<(f32, Vec<f32>)>,
    #[serde(default)]
    pub rotation: (f32, f32),
    #[serde(default)]
    pub frame: FrameMode,
    #[serde(default)]
    pub modules: Vec<ModuleSpec>,
    #[serde(default)]
    pub events: Vec<EventKind>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectDocument {
    #[serde(default = "default_version")]
    pub version: u32,
    pub guid: String,
    #[serde(default = "default_simulation")]
    pub simulation: SimulationMode,
    #[serde(default = "default_deterministic")]
    pub deterministic: bool,
    #[serde(default)]
    pub budget: BudgetSpec,
    #[serde(default = "default_blend")]
    pub blend: BlendMode,
    #[serde(default = "default_render")]
    pub render: RenderMode,
    #[serde(default = "default_lighting")]
    pub lighting: LightingMode,
    pub texture: String,
    #[serde(default)]
    pub atlas: AtlasSpec,
    #[serde(default = "default_soft_distance")]
    pub soft_distance: f32,
    #[serde(default = "default_layers")]
    pub collision_layers: Vec<CollisionLayerSpec>,
    pub emitters: Vec<EmitterSpec>,
}

impl EffectDocument {
    pub fn validate(&self) -> Result<(), Error> {
        if self.version != EFFECT_VERSION {
            return Err(Error::Validation(format!(
                "unsupported effect version {}, expected {EFFECT_VERSION}",
                self.version
            )));
        }
        scene::AssetId::parse(&self.guid)
            .ok_or_else(|| Error::Guid(format!("invalid effect guid {:?}", self.guid)))?;
        if self.deterministic && self.simulation != SimulationMode::Cpu {
            return Err(Error::Validation(
                "deterministic effects must use simulation: cpu".to_string(),
            ));
        }
        check_finite("soft_distance", self.soft_distance)?;
        if self.soft_distance < 0.0 || self.soft_distance > 1000.0 {
            return Err(Error::Validation(format!(
                "soft_distance {} outside 0..=1000",
                self.soft_distance
            )));
        }
        validate_relative_path(&self.texture, "texture")?;
        if self.texture.len() > MAX_TEXTURE_PATH_BYTES {
            return Err(Error::Validation(format!(
                "texture path is {} bytes, limit {MAX_TEXTURE_PATH_BYTES}",
                self.texture.len()
            )));
        }
        if self.atlas.columns == 0
            || self.atlas.columns > MAX_ATLAS_DIM
            || self.atlas.rows == 0
            || self.atlas.rows > MAX_ATLAS_DIM
        {
            return Err(Error::Validation(format!(
                "atlas grid {}x{} outside 1..={MAX_ATLAS_DIM}",
                self.atlas.columns, self.atlas.rows
            )));
        }
        let capacity = self
            .atlas
            .columns
            .checked_mul(self.atlas.rows)
            .ok_or_else(|| Error::Validation("atlas grid overflow".to_string()))?;
        if self.atlas.count == 0
            || self.atlas.count > capacity
            || self.atlas.count > MAX_ATLAS_FRAMES
        {
            return Err(Error::Validation(format!(
                "atlas frame count {} outside 1..={capacity}",
                self.atlas.count
            )));
        }
        let mut layer_bits = 0u32;
        for layer in &self.collision_layers {
            if layer_bits & layer.bit() != 0 {
                return Err(Error::Validation(format!(
                    "duplicate collision layer {layer:?}"
                )));
            }
            layer_bits |= layer.bit();
        }
        if self.emitters.is_empty() || self.emitters.len() > MAX_EMITTERS {
            return Err(Error::Validation(format!(
                "effect has {} emitters, expected 1..={MAX_EMITTERS}",
                self.emitters.len()
            )));
        }
        let mut total = 0u64;
        for (index, emitter) in self.emitters.iter().enumerate() {
            validate_emitter(self.deterministic, index, emitter)?;
            total += u64::from(emitter.max_particles);
        }
        if total == 0 || total > u64::from(MAX_PARTICLES_PER_EFFECT) {
            return Err(Error::Validation(format!(
                "effect working limit {total} outside 1..={MAX_PARTICLES_PER_EFFECT}"
            )));
        }
        Ok(())
    }

    pub fn working_limit(&self) -> Result<u32, Error> {
        let total: u64 = self
            .emitters
            .iter()
            .map(|emitter| u64::from(emitter.max_particles))
            .sum();
        u32::try_from(total)
            .map_err(|_| Error::Validation("effect working limit overflows u32".to_string()))
    }
}

fn validate_emitter(deterministic: bool, index: usize, emitter: &EmitterSpec) -> Result<(), Error> {
    if emitter.name.is_empty() || emitter.name.len() > MAX_NAME_BYTES || emitter.name.contains('\0')
    {
        return Err(Error::Validation(format!(
            "emitter {index}: name must be 1..={MAX_NAME_BYTES} non-NUL bytes"
        )));
    }
    if emitter.max_particles == 0 || emitter.max_particles > MAX_PARTICLES_PER_EFFECT {
        return Err(Error::Validation(format!(
            "emitter {index}: max_particles {} outside 1..={MAX_PARTICLES_PER_EFFECT}",
            emitter.max_particles
        )));
    }
    validate_spawn(index, &emitter.spawn)?;
    validate_shape(index, &emitter.shape)?;
    validate_velocity(index, &emitter.velocity)?;
    let (life_min, life_max) = emitter.lifetime;
    check_finite_pair(index, "lifetime", life_min, life_max)?;
    if life_min < 0.0 || life_max <= 0.0 || life_max < life_min || life_max > MAX_LIFETIME {
        return Err(Error::Validation(format!(
            "emitter {index}: lifetime {life_min}..{life_max} invalid"
        )));
    }
    validate_scalar_curve(&emitter.size)
        .map_err(|error| Error::Validation(format!("emitter {index} size: {error}")))?;
    let color_points = convert_color_points(&emitter.color)
        .map_err(|error| Error::Validation(format!("emitter {index} color: {error}")))?;
    validate_color_curve(&color_points)
        .map_err(|error| Error::Validation(format!("emitter {index} color: {error}")))?;
    for &(_time, value) in &emitter.size {
        if value < 0.0 {
            return Err(Error::Validation(format!(
                "emitter {index}: size curve value {value} is negative"
            )));
        }
    }
    let (spin_min, spin_max) = emitter.rotation;
    check_finite_pair(index, "rotation", spin_min, spin_max)?;
    if spin_min > spin_max {
        return Err(Error::Validation(format!(
            "emitter {index}: rotation range {spin_min}..{spin_max} is reversed"
        )));
    }
    if spin_min.abs() > MAX_ROTATION_SPEED || spin_max.abs() > MAX_ROTATION_SPEED {
        return Err(Error::Validation(format!(
            "emitter {index}: rotation range {spin_min}..{spin_max} exceeds {MAX_ROTATION_SPEED}"
        )));
    }
    if emitter.modules.len() > MAX_MODULES_PER_EMITTER {
        return Err(Error::Validation(format!(
            "emitter {index}: {} modules, limit {MAX_MODULES_PER_EMITTER}",
            emitter.modules.len()
        )));
    }
    for (module_index, module) in emitter.modules.iter().enumerate() {
        validate_module(index, module_index, module)?;
    }
    if !deterministic && !emitter.events.is_empty() {
        return Err(Error::Validation(format!(
            "emitter {index}: events require a deterministic effect"
        )));
    }
    Ok(())
}

fn validate_spawn(index: usize, spawn: &SpawnDocumentSpec) -> Result<(), Error> {
    check_finite("spawn.rate", spawn.rate)?;
    if spawn.rate < 0.0 || spawn.rate > MAX_EMITTER_RATE {
        return Err(Error::Validation(format!(
            "emitter {index}: spawn rate {} outside 0..={MAX_EMITTER_RATE}",
            spawn.rate
        )));
    }
    check_finite("spawn.duration", spawn.duration)?;
    if spawn.duration <= 0.0 || spawn.duration > MAX_LIFETIME {
        return Err(Error::Validation(format!(
            "emitter {index}: spawn duration {} invalid",
            spawn.duration
        )));
    }
    check_finite("spawn.delay", spawn.delay)?;
    if spawn.delay < 0.0 || spawn.delay > MAX_LIFETIME {
        return Err(Error::Validation(format!(
            "emitter {index}: spawn delay {} invalid",
            spawn.delay
        )));
    }
    if spawn.bursts.len() > MAX_BURSTS {
        return Err(Error::Validation(format!(
            "emitter {index}: {} bursts, limit {MAX_BURSTS}",
            spawn.bursts.len()
        )));
    }
    for (burst_index, burst) in spawn.bursts.iter().enumerate() {
        check_finite("burst.time", burst.time)?;
        if burst.time < 0.0 || burst.time > spawn.duration {
            return Err(Error::Validation(format!(
                "emitter {index} burst {burst_index}: time {} outside 0..={}",
                burst.time, spawn.duration
            )));
        }
        if burst.count == 0 || burst.count > MAX_PARTICLES_PER_EFFECT {
            return Err(Error::Validation(format!(
                "emitter {index} burst {burst_index}: count {} invalid",
                burst.count
            )));
        }
    }
    Ok(())
}

fn validate_shape(index: usize, shape: &ShapeSpec) -> Result<(), Error> {
    check_finite("shape.radius", shape.radius)?;
    check_finite("shape.angle_deg", shape.angle_deg)?;
    if shape.half_extents.len() != 3 || shape.half_extents.iter().any(|value| !value.is_finite()) {
        return Err(Error::Validation(format!(
            "emitter {index}: shape half_extents is not finite"
        )));
    }
    match shape.kind {
        ShapeKind::Point => {}
        ShapeKind::Sphere | ShapeKind::Hemisphere => {
            if shape.radius <= 0.0 || shape.radius > 1_000.0 {
                return Err(Error::Validation(format!(
                    "emitter {index}: {} radius {} outside 0..=1000",
                    shape.kind.kind_as_str(),
                    shape.radius
                )));
            }
        }
        ShapeKind::Cone => {
            if shape.radius <= 0.0 || shape.radius > 1_000.0 {
                return Err(Error::Validation(format!(
                    "emitter {index}: cone radius {} outside 0..=1000",
                    shape.radius
                )));
            }
            if shape.angle_deg <= 0.0 || shape.angle_deg > 180.0 {
                return Err(Error::Validation(format!(
                    "emitter {index}: cone angle {} outside 0..=180",
                    shape.angle_deg
                )));
            }
        }
        ShapeKind::Box => {
            if shape
                .half_extents
                .iter()
                .any(|value| *value <= 0.0 || *value > 1_000.0)
            {
                return Err(Error::Validation(format!(
                    "emitter {index}: box half_extents {:?} outside 0..=1000",
                    shape.half_extents
                )));
            }
        }
    }
    Ok(())
}

trait ShapeKindName {
    fn kind_as_str(&self) -> &'static str;
}

impl ShapeKindName for ShapeKind {
    fn kind_as_str(&self) -> &'static str {
        match self {
            Self::Point => "point",
            Self::Sphere => "sphere",
            Self::Hemisphere => "hemisphere",
            Self::Cone => "cone",
            Self::Box => "box",
        }
    }
}

fn validate_velocity(index: usize, velocity: &VelocitySpec) -> Result<(), Error> {
    if velocity.direction.len() != 3 || velocity.direction.iter().any(|value| !value.is_finite()) {
        return Err(Error::Validation(format!(
            "emitter {index}: velocity direction must be three finite numbers"
        )));
    }
    let length_sq: f32 = velocity.direction.iter().map(|value| value * value).sum();
    if length_sq <= 1.0e-12 {
        return Err(Error::Validation(format!(
            "emitter {index}: velocity direction is zero"
        )));
    }
    check_finite("velocity.angle_deg", velocity.angle_deg)?;
    if velocity.angle_deg < 0.0 || velocity.angle_deg > 180.0 {
        return Err(Error::Validation(format!(
            "emitter {index}: velocity angle {} outside 0..=180",
            velocity.angle_deg
        )));
    }
    if velocity.speed.len() != 2 {
        return Err(Error::Validation(format!(
            "emitter {index}: velocity speed must be two numbers"
        )));
    }
    let speed_min = velocity.speed[0];
    let speed_max = velocity.speed[1];
    check_finite_pair(index, "speed", speed_min, speed_max)?;
    if speed_min < 0.0 || speed_max < speed_min || speed_max > 1_000_000.0 {
        return Err(Error::Validation(format!(
            "emitter {index}: velocity speed {speed_min}..{speed_max} invalid"
        )));
    }
    check_finite("velocity.radial", velocity.radial)?;
    if velocity.radial.abs() > 1_000_000.0 {
        return Err(Error::Validation(format!(
            "emitter {index}: radial velocity {} out of range",
            velocity.radial
        )));
    }
    Ok(())
}

fn validate_module(index: usize, module_index: usize, module: &ModuleSpec) -> Result<(), Error> {
    let label = |message: &str| {
        Error::Validation(format!("emitter {index} module {module_index}: {message}"))
    };
    match module {
        ModuleSpec::Gravity { scale } => {
            check_finite("gravity.scale", *scale)?;
            if scale.abs() > 1_000.0 {
                return Err(label("gravity scale out of range"));
            }
        }
        ModuleSpec::Drag { linear } => {
            check_finite("drag.linear", *linear)?;
            if *linear < 0.0 || *linear > 1_000.0 {
                return Err(label("drag linear coefficient outside 0..=1000"));
            }
        }
        ModuleSpec::Wind { vector } => {
            if vector.len() != 3
                || vector
                    .iter()
                    .any(|value| !value.is_finite() || value.abs() > 1_000.0)
            {
                return Err(label("wind vector must be three finite values in range"));
            }
        }
        ModuleSpec::Turbulence {
            strength,
            frequency,
            octaves,
        } => {
            check_finite("turbulence.strength", *strength)?;
            check_finite("turbulence.frequency", *frequency)?;
            if *strength < 0.0 || *strength > 1_000.0 {
                return Err(label("turbulence strength outside 0..=1000"));
            }
            if *frequency < 0.0 || *frequency > 1_000.0 {
                return Err(label("turbulence frequency outside 0..=1000"));
            }
            if *octaves == 0 || *octaves > MAX_TURBULENCE_OCTAVES {
                return Err(label("turbulence octaves outside 1..=3"));
            }
        }
        ModuleSpec::Collision {
            mode: _,
            restitution,
            friction,
            max_contacts,
        } => {
            check_finite("collision.restitution", *restitution)?;
            check_finite("collision.friction", *friction)?;
            if !(0.0..=1.0).contains(restitution) {
                return Err(label("collision restitution outside 0..=1"));
            }
            if !(0.0..=1.0).contains(friction) {
                return Err(label("collision friction outside 0..=1"));
            }
            if *max_contacts == 0 || *max_contacts > MAX_CONTACTS_LIMIT {
                return Err(label("collision max_contacts outside 1..=8"));
            }
        }
        ModuleSpec::KillPlanes(planes) => {
            if planes.is_empty() || planes.len() > 16 {
                return Err(label("kill_planes must contain 1..=16 planes"));
            }
            for (plane_index, plane) in planes.iter().enumerate() {
                check_finite("kill_plane.offset", plane.offset)?;
                if plane.normal.len() != 3 || plane.normal.iter().any(|value| !value.is_finite()) {
                    return Err(label("kill plane normal must be three finite numbers"));
                }
                let length_sq: f32 = plane.normal.iter().map(|value| value * value).sum();
                if length_sq <= 1.0e-12 {
                    return Err(Error::Validation(format!(
                        "emitter {index} module {module_index} plane {plane_index}: zero normal"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn check_finite(what: &str, value: f32) -> Result<(), Error> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(Error::Validation(format!("{what} is not finite")))
    }
}

fn check_finite_pair(index: usize, what: &str, min: f32, max: f32) -> Result<(), Error> {
    if min.is_finite() && max.is_finite() {
        Ok(())
    } else {
        Err(Error::Validation(format!(
            "emitter {index}: {what} is not finite"
        )))
    }
}

pub fn validate_relative_path(path: &str, what: &str) -> Result<(), Error> {
    if path.is_empty() {
        return Err(Error::Validation(format!("{what} path is empty")));
    }
    if path.contains('\0') {
        return Err(Error::Validation(format!("{what} path contains NUL")));
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(Error::Validation(format!(
            "{what} path {path:?} is absolute"
        )));
    }
    if path.as_bytes().get(1) == Some(&b':') {
        return Err(Error::Validation(format!(
            "{what} path {path:?} has a drive prefix"
        )));
    }
    let native = Path::new(path);
    if native.is_absolute() {
        return Err(Error::Validation(format!(
            "{what} path {path:?} is absolute"
        )));
    }
    for component in native.components() {
        match component {
            Component::Normal(part) => {
                let Some(part) = part.to_str() else {
                    return Err(Error::Validation(format!(
                        "{what} path {path:?} is not valid UTF-8"
                    )));
                };
                if part.contains(':')
                    || part.ends_with('.')
                    || part.ends_with(' ')
                    || part.trim().is_empty()
                {
                    return Err(Error::Validation(format!(
                        "{what} path {path:?} has an unsafe path component"
                    )));
                }
            }
            _ => {
                return Err(Error::Validation(format!(
                    "{what} path {path:?} leaves the asset root"
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn to_array2(values: &[f32], what: &str) -> Result<[f32; 2], Error> {
    let array: [f32; 2] = values
        .try_into()
        .map_err(|_| Error::Validation(format!("{what} must have 2 components")))?;
    Ok(array)
}

pub(crate) fn to_array3(values: &[f32], what: &str) -> Result<[f32; 3], Error> {
    let array: [f32; 3] = values
        .try_into()
        .map_err(|_| Error::Validation(format!("{what} must have 3 components")))?;
    Ok(array)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample_ron() -> &'static str {
        r#"(
            version: 1,
            guid: "11111111-1111-4111-8111-111111111111",
            simulation: gpu,
            deterministic: false,
            budget: (priority: 0),
            blend: alpha,
            render: billboard,
            lighting: unlit,
            texture: "textures/smoke.png",
            atlas: (columns: 4, rows: 1, count: 4),
            soft_distance: 0.35,
            collision_layers: [world, prop],
            emitters: [
                (
                    name: "smoke",
                    max_particles: 1024,
                    spawn: (rate: 60.0, bursts: [(time: 0.0, count: 8)], duration: 2.0, loop: true, delay: 0.0),
                    shape: (kind: sphere, radius: 0.25, surface: false),
                    velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 25.0, speed: [0.6, 1.4]),
                    lifetime: (0.8, 1.6),
                    size: [(0.0, 0.15), (0.3, 0.45), (1.0, 0.8)],
                    color: [(0.0, [0.8, 0.8, 0.8, 1.0]), (1.0, [0.25, 0.25, 0.25, 0.0])],
                    rotation: (0.0, 0.0),
                    frame: sequence,
                    modules: [
                        gravity(scale: 0.02),
                        drag(linear: 0.4),
                        wind(vector: [0.3, 0.0, 0.0]),
                        turbulence(strength: 0.2, frequency: 0.8, octaves: 2),
                        collision(mode: bounce, restitution: 0.1, friction: 0.5, max_contacts: 2),
                        kill_planes([(normal: [0, -1, 0], offset: -1.0)]),
                    ],
                    events: [],
                ),
            ],
        )"#
    }

    #[test]
    fn sample_document_parses_and_validates() {
        let doc = crate::parse_effect(sample_ron()).unwrap();
        doc.validate().unwrap();
        assert_eq!(doc.guid, "11111111-1111-4111-8111-111111111111");
        assert_eq!(doc.emitters.len(), 1);
        assert_eq!(doc.emitters[0].modules.len(), 6);
        assert_eq!(doc.working_limit().unwrap(), 1024);
        let formatted = crate::format_effect(&doc).unwrap();
        let again = crate::parse_effect(&formatted).unwrap();
        assert_eq!(doc, again);
    }

    #[test]
    fn unknown_fields_and_variants_are_errors() {
        let unknown = sample_ron().replacen("version: 1,", "version: 1, mystery: 1,", 1);
        assert!(crate::parse_effect(&unknown).is_err());
        let bad_variant = sample_ron().replacen("blend: alpha,", "blend: glow,", 1);
        assert!(crate::parse_effect(&bad_variant).is_err());
        let bad_module = sample_ron().replacen("gravity(scale: 0.02)", "mystery(scale: 0.02)", 1);
        assert!(crate::parse_effect(&bad_module).is_err());
        let unknown_field = sample_ron().replacen("rate: 60.0,", "rate: 60.0, extra: 1.0,", 1);
        assert!(crate::parse_effect(&unknown_field).is_err());
    }

    #[test]
    fn validation_rejects_invalid_combinations_and_limits() {
        let mut doc = crate::parse_effect(sample_ron()).unwrap();
        doc.deterministic = true;
        assert!(doc.validate().is_err());
        doc.simulation = SimulationMode::Cpu;
        doc.emitters[0].events.push(EventKind::Death);
        doc.validate().unwrap();

        let mut doc = crate::parse_effect(sample_ron()).unwrap();
        doc.texture = "../outside.png".to_string();
        assert!(doc.validate().is_err());
        doc.texture = "C:/absolute.png".to_string();
        assert!(doc.validate().is_err());
        doc.texture = "textures/smoke.png".to_string();

        doc.soft_distance = f32::NAN;
        assert!(doc.validate().is_err());
        doc.soft_distance = 0.35;
        doc.atlas.count = 5;
        assert!(doc.validate().is_err());
        doc.atlas.count = 4;
        doc.emitters[0].max_particles = MAX_PARTICLES_PER_EFFECT + 1;
        assert!(doc.validate().is_err());
        doc.emitters[0].max_particles = 16_384;
        let clone = doc.emitters[0].clone();
        doc.emitters.push(clone.clone());
        doc.emitters.push(clone.clone());
        doc.emitters.push(clone.clone());
        doc.emitters.push(clone.clone());
        assert!(doc.validate().is_err());
    }

    #[test]
    fn curves_are_strictly_increasing_and_bounded() {
        let mut doc = crate::parse_effect(sample_ron()).unwrap();
        doc.emitters[0].size = vec![(0.0, 0.2), (0.0, 0.4)];
        assert!(doc.validate().is_err());
        doc.emitters[0].size = vec![(0.0, 0.2); 9];
        assert!(doc.validate().is_err());
        doc.emitters[0].size = vec![(0.0, 0.2), (1.0, 0.4)];
        doc.emitters[0].size[1].0 = 1.1;
        assert!(doc.validate().is_err());
    }

    #[test]
    fn events_are_only_for_deterministic_effects() {
        let mut doc = crate::parse_effect(sample_ron()).unwrap();
        doc.emitters[0].events.push(EventKind::Collision);
        assert!(doc.validate().is_err());
    }

    #[test]
    fn module_count_and_rotation_speed_are_bounded() {
        let mut doc = crate::parse_effect(sample_ron()).unwrap();
        doc.emitters[0].modules = vec![
            ModuleSpec::Gravity { scale: 0.0 };
            crate::MAX_MODULES_PER_EMITTER + 1
        ];
        assert!(doc.validate().is_err());

        let mut doc = crate::parse_effect(sample_ron()).unwrap();
        doc.emitters[0].rotation = (0.0, crate::MAX_ROTATION_SPEED * 2.0);
        assert!(doc.validate().is_err());
    }
}
