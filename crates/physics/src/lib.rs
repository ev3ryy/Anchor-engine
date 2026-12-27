#[cfg(feature = "alloc-metrics")]
#[global_allocator]
static ANCHOR_ALLOC: profile::TrackingAllocator<std::alloc::System> =
    profile::TrackingAllocator::new(std::alloc::System);

pub mod abi;
mod backend;
mod body;
mod character;
mod cmd;
mod driver;
mod hook;
#[cfg(feature = "plugin")]
mod plugin;
mod query;
mod service;
mod shape;
mod tick;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt;

pub use abi::{
    AnchorPhysics, AnchorPhysicsBody, AnchorPhysicsCommand, AnchorPhysicsContact, AnchorPhysicsHit,
    AnchorPhysicsPose, AnchorPhysicsQuery, AnchorPhysicsSettings, AnchorPhysicsShape,
    AnchorPhysicsStats, AnchorPhysicsWorldConfig,
};
pub use body::{BodyEntry, Pose};
pub use character::{CharacterPose, CharacterState, CharacterTuning};
pub use cmd::BodyCommand;
pub use hook::{SimView, TickHook};
pub use shape::ShapeKey;
pub use tick::Tick;

use abi::*;
use scene::{Collider, CommandBuffer, Entity, MotionType, RigidBody, Scene, Vec3};

/// Simulation rate. Every step advances the world by exactly [`TICK_INTERVAL`].
pub const TICK_HZ: u32 = 64;
pub const TICK_INTERVAL: f32 = 1.0 / TICK_HZ as f32;

/// Object layer for static props, kept in Jolt's `NON_MOVING` broad phase.
const STATIC_PROP_LAYER: oxijolt::ObjectLayer = oxijolt::ObjectLayer::new(3);

const DEFAULT_CAPACITY_BODIES: u64 = 256;
const DEFAULT_CAPACITY_CHARACTERS: u64 = 32;
const DEFAULT_CAPACITY_CONTACTS: u64 = 4096;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PhysicsSettings {
    pub enabled: bool,
    pub gravity: [f32; 3],
    /// Upper bound on fixed steps per rendered frame; further time is discarded.
    pub max_steps_per_frame: u32,
    /// Jolt worker threads. `1` is single-threaded and bit-identical to any other count.
    pub worker_threads: u32,
}

impl Default for PhysicsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            gravity: [0.0, -9.81, 0.0],
            max_steps_per_frame: 4,
            worker_threads: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    World(oxijolt::WorldError),
    Shape(oxijolt::ShapeError),
    Body(oxijolt::BodyError),
    Step(oxijolt::StepError),
    Character(oxijolt::CharacterError),
    Scene(scene::Error),
    /// A collider or body setting the backend rejects before it reaches Jolt.
    Invalid(&'static str),
    /// The scoped physics service returned an error status.
    Backend(&'static str),
    /// A caller-provided output buffer was too small for a step result.
    Overflow(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::World(err) => write!(f, "physics world: {err}"),
            Self::Shape(err) => write!(f, "physics shape: {err}"),
            Self::Body(err) => write!(f, "physics body: {err}"),
            Self::Step(err) => write!(f, "physics step: {err}"),
            Self::Character(err) => write!(f, "physics character: {err}"),
            Self::Scene(err) => write!(f, "physics scene: {err}"),
            Self::Invalid(what) => write!(f, "physics: {what}"),
            Self::Backend(what) => write!(f, "physics backend: {what}"),
            Self::Overflow(what) => write!(f, "physics: {what} buffer overflow"),
        }
    }
}

impl std::error::Error for Error {}

impl From<oxijolt::WorldError> for Error {
    fn from(err: oxijolt::WorldError) -> Self {
        Self::World(err)
    }
}

impl From<oxijolt::ShapeError> for Error {
    fn from(err: oxijolt::ShapeError) -> Self {
        Self::Shape(err)
    }
}

impl From<oxijolt::BodyError> for Error {
    fn from(err: oxijolt::BodyError) -> Self {
        Self::Body(err)
    }
}

impl From<oxijolt::StepError> for Error {
    fn from(err: oxijolt::StepError) -> Self {
        Self::Step(err)
    }
}

impl From<oxijolt::CharacterError> for Error {
    fn from(err: oxijolt::CharacterError) -> Self {
        Self::Character(err)
    }
}

impl From<scene::Error> for Error {
    fn from(err: scene::Error) -> Self {
        Self::Scene(err)
    }
}

fn status_error(status: Status, what: &'static str) -> Error {
    match status {
        INVALID => Error::Invalid(what),
        OVERFLOW => Error::Overflow(what),
        _ => Error::Backend(what),
    }
}

struct BackendHandle {
    ops: &'static AnchorPhysics,
    state: *mut c_void,
    /// Non-null only for the in-process Rust adapter, whose root this handle owns.
    owned_root: Option<*mut service::PhysicsServiceRoot>,
}

impl BackendHandle {
    fn close(&mut self) {
        if !self.state.is_null() {
            // SAFETY: the provider state is live for the whole Physics lifetime.
            let status = unsafe { (self.ops.close_world)(self.state) };
            if status != OK {
                eprintln!("physics: close_world returned {status}");
            }
        }
        if let Some(root) = self.owned_root.take() {
            // SAFETY: root came from allocate_root and close_world released the backend.
            unsafe { service::free_root(root) };
        }
    }
}

impl Drop for BackendHandle {
    fn drop(&mut self) {
        self.close();
    }
}

fn raw_settings(settings: &PhysicsSettings, event_contacts: bool) -> AnchorPhysicsSettings {
    AnchorPhysicsSettings {
        struct_size: std::mem::size_of::<AnchorPhysicsSettings>() as u32,
        enabled: u32::from(settings.enabled),
        worker_threads: settings.worker_threads,
        max_steps_per_frame: settings.max_steps_per_frame,
        event_contacts: u32::from(event_contacts),
        reserved: 0,
        gravity: settings.gravity,
    }
}

fn raw_config(settings: &PhysicsSettings, event_contacts: bool) -> AnchorPhysicsWorldConfig {
    AnchorPhysicsWorldConfig {
        struct_size: std::mem::size_of::<AnchorPhysicsWorldConfig>() as u32,
        enabled: u32::from(settings.enabled),
        worker_threads: settings.worker_threads,
        event_contacts: u32::from(event_contacts),
        gravity: settings.gravity,
    }
}

fn default_capacity() -> AnchorPhysicsCapacity {
    AnchorPhysicsCapacity {
        struct_size: std::mem::size_of::<AnchorPhysicsCapacity>() as u32,
        reserved: 0,
        bodies: DEFAULT_CAPACITY_BODIES,
        characters: DEFAULT_CAPACITY_CHARACTERS,
        contacts: DEFAULT_CAPACITY_CONTACTS,
    }
}

/// Scene-side character mirror. The backend owns the controller id; this side keeps the tuning,
/// feet state and interpolation poses.
struct SceneCharacter {
    entity: Entity,
    tuning: CharacterTuning,
    state: CharacterState,
    /// Feet before the last step, so a frame between ticks can blend the two.
    previous: Vec3,
    last_pose: Pose,
    written: Pose,
}

impl SceneCharacter {
    fn pose(&self) -> CharacterPose {
        CharacterPose {
            position: self.state.position,
            on_ground: self.state.on_ground,
        }
    }
}

/// One exported body pose and velocity for diagnostics. Solver-internal state is not included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodySnapshot {
    pub entity: Entity,
    pub motion: MotionType,
    pub last_pose: Pose,
    pub previous_pose: Pose,
    pub target: Pose,
    /// Backend linear velocity; `None` when the facade cannot read one.
    pub velocity: Option<Vec3>,
}

/// One exported character pose and velocity for diagnostics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterSnapshot {
    pub entity: Entity,
    pub position: Vec3,
    pub velocity: Vec3,
    pub previous: Vec3,
    pub on_ground: bool,
}

/// Read-only physics state exported through the facade at a diagnostics point.
#[derive(Clone, Debug, PartialEq)]
pub struct PhysicsSnapshot {
    pub tick: u64,
    pub enabled: bool,
    pub gravity: [f32; 3],
    pub bodies: Vec<BodySnapshot>,
    pub characters: Vec<CharacterSnapshot>,
    pub contacts: Vec<scene::Contact>,
    pub queued_commands: Vec<BodyCommand>,
}

impl Physics {
    /// Snapshot of the exported physics state at a tick/frame boundary. Contacts are sorted by
    /// `(a, b, began, sensor)`; bodies and characters by packed entity handle. Queued commands
    /// keep application order.
    pub fn snapshot_state(&self) -> PhysicsSnapshot {
        let mut bodies: Vec<BodySnapshot> = self
            .bodies
            .iter()
            .map(|entry| BodySnapshot {
                entity: entry.entity,
                motion: entry.rigid.motion,
                last_pose: entry.last_pose,
                previous_pose: entry.previous_pose,
                target: entry.target,
                velocity: self.linear_velocity(entry.entity),
            })
            .collect();
        bodies.sort_unstable_by_key(|body| body.entity.packed());
        let mut characters: Vec<CharacterSnapshot> = self
            .characters
            .iter()
            .map(|entry| CharacterSnapshot {
                entity: entry.entity,
                position: entry.state.position,
                velocity: entry.state.velocity,
                previous: entry.previous,
                on_ground: entry.state.on_ground,
            })
            .collect();
        characters.sort_unstable_by_key(|character| character.entity.packed());
        let mut contacts = self.contacts.clone();
        contacts.sort_unstable_by_key(|contact| {
            (
                contact.a.packed(),
                contact.b.packed(),
                contact.began,
                contact.sensor,
            )
        });
        PhysicsSnapshot {
            tick: self.tick.0,
            enabled: self.settings.enabled,
            gravity: self.settings.gravity,
            bodies,
            characters,
            contacts,
            queued_commands: self.body_commands.clone(),
        }
    }
}

/// Owns one physics world behind the scoped backend contract and mirrors scene physics components
/// into it as deltas. The crate itself links no scene state into the backend: the same vtable is
/// implemented by the in-process Rust adapter and the `physics` plugin.
pub struct Physics {
    backend: BackendHandle,
    bodies: Vec<BodyEntry>,
    lookup: HashMap<Entity, u32>,
    characters: Vec<SceneCharacter>,
    character_lookup: HashMap<Entity, u32>,
    /// Reused scratch for the full scan path and incremental candidate collection.
    scratch: Vec<Entity>,
    character_scratch: Vec<Entity>,
    candidate_scratch: Vec<Entity>,
    new_bodies: Vec<Entity>,
    new_chars: Vec<Entity>,
    removals: Vec<u64>,
    upserts: Vec<AnchorPhysicsBody>,
    body_commands: Vec<BodyCommand>,
    hook_commands: Vec<BodyCommand>,
    command_scratch: Vec<AnchorPhysicsCommand>,
    structural: CommandBuffer,
    step_poses: Vec<AnchorPhysicsPose>,
    step_contacts: Vec<AnchorPhysicsContact>,
    contacts: Vec<scene::Contact>,
    driver: driver::Driver,
    tick: Tick,
    settings: PhysicsSettings,
    event_contacts: bool,
    last_epoch: Option<u64>,
    query_hits: std::cell::RefCell<Vec<AnchorPhysicsHit>>,
}

fn entity_bits(entity: Entity) -> (u32, u32) {
    let packed = entity.packed();
    (packed as u32, (packed >> 32) as u32)
}

fn is_character(scene: &Scene, entity: Entity) -> bool {
    scene
        .get::<scene::Character>(entity)
        .ok()
        .flatten()
        .is_some()
}

fn valid_scale(scale: Vec3) -> bool {
    scale.is_finite() && scale.min_element() > 1.0e-6
}

fn encode_shape(shape: scene::ColliderShape) -> (u32, [f32; 4]) {
    match shape {
        scene::ColliderShape::Box { half_extent } => {
            (SHAPE_BOX, [half_extent.x, half_extent.y, half_extent.z, 0.0])
        }
        scene::ColliderShape::Sphere { radius } => (SHAPE_SPHERE, [radius, 0.0, 0.0, 0.0]),
        scene::ColliderShape::Capsule {
            half_height,
            radius,
        } => (SHAPE_CAPSULE, [half_height, radius, 0.0, 0.0]),
        scene::ColliderShape::Cylinder {
            half_height,
            radius,
        } => (SHAPE_CYLINDER, [half_height, radius, 0.0, 0.0]),
        scene::ColliderShape::Plane { normal, constant } => {
            (SHAPE_PLANE, [normal.x, normal.y, normal.z, constant])
        }
    }
}

fn motion_raw(motion: MotionType) -> u32 {
    match motion {
        MotionType::Static => MOTION_STATIC,
        MotionType::Kinematic => MOTION_KINEMATIC,
        MotionType::Dynamic => MOTION_DYNAMIC,
    }
}

fn layer_raw(layer: scene::CollisionLayer) -> u32 {
    match layer {
        scene::CollisionLayer::World => LAYER_WORLD,
        scene::CollisionLayer::Prop => LAYER_PROP,
        scene::CollisionLayer::Character => LAYER_CHARACTER,
    }
}

fn describe_body(entry: &BodyEntry, pose: Pose) -> AnchorPhysicsBody {
    let scaled = entry.collider.shape.scaled_by(entry.scale);
    let (shape_kind, shape_params) = encode_shape(scaled);
    let offset = entry.collider.offset * entry.scale;
    let mut flags = 0u32;
    if entry.collider.sensor {
        flags |= BODY_SENSOR;
    }
    if entry.rigid.allow_sleeping {
        flags |= BODY_ALLOW_SLEEPING;
    }
    if entry.rigid.continuous {
        flags |= BODY_CONTINUOUS;
    }
    if entry.rigid.mass.is_some() {
        flags |= BODY_HAS_MASS;
    }
    let (entity_index, entity_generation) = entity_bits(entry.entity);
    AnchorPhysicsBody {
        struct_size: std::mem::size_of::<AnchorPhysicsBody>() as u32,
        flags,
        entity_index,
        entity_generation,
        motion: motion_raw(entry.rigid.motion),
        layer: layer_raw(entry.collider.layer),
        position: pose.translation.to_array(),
        rotation: pose.rotation.to_array(),
        shape: AnchorPhysicsShape {
            kind: shape_kind,
            params: shape_params,
        },
        shape_offset: offset.to_array(),
        shape_rotation: entry.collider.rotation.to_array(),
        mass: entry.rigid.mass.unwrap_or(0.0),
        friction: entry.rigid.friction,
        restitution: entry.rigid.restitution,
        linear_damping: entry.rigid.linear_damping,
        angular_damping: entry.rigid.angular_damping,
        gravity_factor: entry.rigid.gravity_factor,
        character_height: 0.0,
        character_radius: 0.0,
        reserved: [0; 2],
    }
}

fn describe_character(entity: Entity, tuning: CharacterTuning, feet: Vec3) -> AnchorPhysicsBody {
    let (entity_index, entity_generation) = entity_bits(entity);
    AnchorPhysicsBody {
        struct_size: std::mem::size_of::<AnchorPhysicsBody>() as u32,
        flags: BODY_CHARACTER,
        entity_index,
        entity_generation,
        motion: MOTION_DYNAMIC,
        layer: LAYER_CHARACTER,
        position: feet.to_array(),
        rotation: scene::Quat::IDENTITY.to_array(),
        shape: AnchorPhysicsShape::default(),
        shape_offset: [0.0; 3],
        shape_rotation: scene::Quat::IDENTITY.to_array(),
        mass: 0.0,
        friction: 0.0,
        restitution: 0.0,
        linear_damping: 0.0,
        angular_damping: 0.0,
        gravity_factor: 0.0,
        character_height: tuning.height,
        character_radius: tuning.radius,
        reserved: [0; 2],
    }
}

fn raw_command(command: &BodyCommand) -> AnchorPhysicsCommand {
    let (entity_index, entity_generation, kind, vector, point) = match *command {
        BodyCommand::Impulse { entity, impulse } => (
            entity_bits(entity).0,
            entity_bits(entity).1,
            COMMAND_IMPULSE,
            impulse,
            Vec3::ZERO,
        ),
        BodyCommand::ImpulseAt {
            entity,
            impulse,
            point,
        } => (
            entity_bits(entity).0,
            entity_bits(entity).1,
            COMMAND_IMPULSE_AT,
            impulse,
            point,
        ),
        BodyCommand::SetLinearVelocity { entity, velocity } => (
            entity_bits(entity).0,
            entity_bits(entity).1,
            COMMAND_SET_LINEAR_VELOCITY,
            velocity,
            Vec3::ZERO,
        ),
        BodyCommand::CharacterVelocity { entity, velocity } => (
            entity_bits(entity).0,
            entity_bits(entity).1,
            COMMAND_CHARACTER_VELOCITY,
            velocity,
            Vec3::ZERO,
        ),
    };
    AnchorPhysicsCommand {
        struct_size: std::mem::size_of::<AnchorPhysicsCommand>() as u32,
        kind,
        entity_index,
        entity_generation,
        vector: vector.to_array(),
        point: point.to_array(),
    }
}

impl Physics {
    pub fn new(settings: &PhysicsSettings) -> Result<Self, Error> {
        let root = service::allocate_root();
        let handle = BackendHandle {
            ops: service::vtable(),
            state: root.cast(),
            owned_root: Some(root),
        };
        let config = raw_config(settings, true);
        let capacity = default_capacity();
        // SAFETY: handle's state is the live Rust adapter root and structs are valid locals.
        let status = unsafe { (handle.ops.open_world)(handle.state, &config, &capacity) };
        if status != OK {
            return Err(status_error(status, "open world"));
        }
        Ok(Self::with_handle(handle, settings, true))
    }

    /// Opens a scoped `anchor.physics/v1` provider published by another module (the `physics`
    /// plugin). The provider root must stay live for the returned `Physics` lifetime.
    ///
    /// # Safety
    ///
    /// `ops` must point to a valid `AnchorPhysics` table and `state` to the matching provider
    /// state, both alive until this value is dropped.
    pub unsafe fn open_service(
        ops: *const c_void,
        state: *mut c_void,
        settings: &PhysicsSettings,
    ) -> Result<Self, Error> {
        if ops.is_null() || state.is_null() {
            return Err(Error::Invalid("physics service is null"));
        }
        // SAFETY: the caller guarantees ops points to the canonical table.
        let table = unsafe { &*ops.cast::<AnchorPhysics>() };
        if table.struct_size < std::mem::size_of::<AnchorPhysics>() as u32
            || table.version != VERSION
        {
            return Err(Error::Invalid("physics service ABI mismatch"));
        }
        let handle = BackendHandle {
            // SAFETY: checked header and non-null pointers; lifetime is the provider session.
            ops: unsafe { &*ops.cast::<AnchorPhysics>() },
            state,
            owned_root: None,
        };
        let config = raw_config(settings, true);
        let capacity = default_capacity();
        // SAFETY: the caller guarantees state is the provider root for this session.
        let status = unsafe { (handle.ops.open_world)(handle.state, &config, &capacity) };
        if status != OK {
            return Err(status_error(status, "open world"));
        }
        Ok(Self::with_handle(handle, settings, true))
    }

    fn with_handle(backend: BackendHandle, settings: &PhysicsSettings, event_contacts: bool) -> Self {
        let pose_len = DEFAULT_CAPACITY_BODIES as usize + DEFAULT_CAPACITY_CHARACTERS as usize;
        let contact_len = DEFAULT_CAPACITY_CONTACTS as usize;
        Self {
            backend,
            bodies: Vec::with_capacity(DEFAULT_CAPACITY_BODIES as usize),
            lookup: HashMap::with_capacity(DEFAULT_CAPACITY_BODIES as usize),
            characters: Vec::with_capacity(DEFAULT_CAPACITY_CHARACTERS as usize),
            character_lookup: HashMap::with_capacity(DEFAULT_CAPACITY_CHARACTERS as usize),
            scratch: Vec::with_capacity(DEFAULT_CAPACITY_BODIES as usize),
            character_scratch: Vec::with_capacity(DEFAULT_CAPACITY_CHARACTERS as usize),
            candidate_scratch: Vec::with_capacity(64),
            new_bodies: Vec::with_capacity(32),
            new_chars: Vec::with_capacity(16),
            removals: Vec::with_capacity(32),
            upserts: Vec::with_capacity(DEFAULT_CAPACITY_BODIES as usize),
            body_commands: Vec::with_capacity(64),
            hook_commands: Vec::with_capacity(64),
            command_scratch: Vec::with_capacity(64),
            structural: CommandBuffer::new(),
            step_poses: vec![AnchorPhysicsPose::default(); pose_len],
            step_contacts: vec![AnchorPhysicsContact::default(); contact_len],
            contacts: Vec::with_capacity(contact_len),
            driver: driver::Driver::new(settings.max_steps_per_frame.max(1)),
            tick: Tick::ZERO,
            settings: settings.clone(),
            event_contacts,
            last_epoch: None,
            query_hits: std::cell::RefCell::new(vec![AnchorPhysicsHit::default(); 64]),
        }
    }

    /// Destroys every body and drops the shape cache. Call when the scene is replaced wholesale.
    pub fn clear(&mut self) {
        // SAFETY: backend state is live for the Physics lifetime.
        let status = unsafe { (self.backend.ops.reset_world)(self.backend.state) };
        if status != OK {
            eprintln!("physics: reset_world returned {status}");
        }
        self.bodies.clear();
        self.lookup.clear();
        self.characters.clear();
        self.character_lookup.clear();
        self.scratch.clear();
        self.character_scratch.clear();
        self.candidate_scratch.clear();
        self.new_bodies.clear();
        self.new_chars.clear();
        self.removals.clear();
        self.upserts.clear();
        self.body_commands.clear();
        self.hook_commands.clear();
        self.command_scratch.clear();
        self.structural.clear();
        self.contacts.clear();
        self.driver.reset();
        self.tick = Tick::ZERO;
        self.last_epoch = None;
    }

    /// Mirrors the scene's colliders and characters into the backend as a delta.
    ///
    /// The scene must have current world matrices (call after [`Scene::update`]). Normally the
    /// caller advances the scene change epoch at phase boundaries; between epochs only the
    /// changed physics columns and edits to known transforms are visited, so a tick does not scan
    /// every ECS component. A caller that mutates the scene without beginning an epoch falls back
    /// to a full physics-column scan so direct API use stays correct.
    pub fn sync(&mut self, scene: &Scene) {
        let _span = profile::span!("physics sync", profile::COLOR_PHYSICS);
        let current_epoch = scene.change_tick();
        let incremental = self
            .last_epoch
            .is_some_and(|last| current_epoch > last);
        self.removals.clear();
        self.upserts.clear();
        self.new_bodies.clear();
        self.new_chars.clear();
        if incremental {
            let since = self.last_epoch.unwrap_or(0);
            self.candidate_scratch.clear();
            scene.for_each_changed::<Collider>(since, |entity, _| {
                self.candidate_scratch.push(entity);
            });
            scene.for_each_changed::<RigidBody>(since, |entity, _| {
                self.candidate_scratch.push(entity);
            });
            scene.for_each_changed::<scene::Character>(since, |entity, _| {
                self.candidate_scratch.push(entity);
            });
            for (entity, _) in scene.removed_since(scene::ComponentId::Collider, since) {
                self.candidate_scratch.push(entity);
            }
            for (entity, _) in scene.removed_since(scene::ComponentId::RigidBody, since) {
                self.candidate_scratch.push(entity);
            }
            for (entity, _) in scene.removed_since(scene::ComponentId::Character, since) {
                self.candidate_scratch.push(entity);
            }
            self.candidate_scratch
                .sort_unstable_by_key(|entity| (entity.index(), entity.packed()));
            self.candidate_scratch.dedup();
            for slot in 0..self.candidate_scratch.len() {
                let entity = self.candidate_scratch[slot];
                let has_character = is_character(scene, entity);
                if let Some(index) = self.lookup.get(&entity).copied() {
                    let index = index as usize;
                    let scale = scene
                        .dense_of(entity)
                        .map(|dense| scene::world_scale(scene.world_dense(dense)));
                    let keep = !has_character
                        && scene
                            .get::<Collider>(entity)
                            .ok()
                            .flatten()
                            .is_some_and(|collider| *collider == self.bodies[index].collider)
                        && scene
                            .get::<RigidBody>(entity)
                            .ok()
                            .flatten()
                            .copied()
                            .unwrap_or_default()
                            == self.bodies[index].rigid
                        && scale == Some(self.bodies[index].scale);
                    if !keep {
                        self.remove_body_at_index(index);
                    }
                }
                if let Some(index) = self.character_lookup.get(&entity).copied() {
                    let index = index as usize;
                    let keep = scene
                        .get::<scene::Character>(entity)
                        .ok()
                        .flatten()
                        .is_some_and(|character| {
                            CharacterTuning::from(*character) == self.characters[index].tuning
                        });
                    if !keep {
                        self.remove_character_at_index(index);
                    }
                }
                if has_character {
                    if !self.character_lookup.contains_key(&entity) {
                        self.new_chars.push(entity);
                    }
                } else if scene.get::<Collider>(entity).ok().flatten().is_some()
                    && !self.lookup.contains_key(&entity)
                {
                    self.new_bodies.push(entity);
                }
            }
            self.new_bodies.sort_unstable_by_key(|entity| {
                (scene.spawn_seq(*entity).unwrap_or(u64::MAX), entity.index())
            });
            self.new_chars.sort_unstable_by_key(|entity| {
                (scene.spawn_seq(*entity).unwrap_or(u64::MAX), entity.index())
            });
            for slot in 0..self.new_bodies.len() {
                let entity = self.new_bodies[slot];
                self.add_new_body(scene, entity);
            }
            for slot in 0..self.new_chars.len() {
                let entity = self.new_chars[slot];
                self.add_new_character(scene, entity);
            }
        } else {
            self.sync_full(scene);
        }
        self.sync_edits(scene);
        if !self.removals.is_empty() || !self.upserts.is_empty() {
            let removal_count = self.removals.len().min(u32::MAX as usize) as u32;
            let upsert_count = self.upserts.len().min(u32::MAX as usize) as u32;
            // SAFETY: backend state is live; arrays are borrowed for this synchronous call.
            let status = unsafe {
                (self.backend.ops.apply_body_delta)(
                    self.backend.state,
                    self.removals.as_ptr(),
                    removal_count,
                    self.upserts.as_ptr(),
                    upsert_count,
                )
            };
            debug_assert_eq!(status, OK, "physics body delta rejected");
        }
        self.removals.clear();
        self.upserts.clear();
        let needed = self.bodies.len() + self.characters.len();
        if self.step_poses.len() < needed {
            self.step_poses.resize(needed, AnchorPhysicsPose::default());
        }
        self.last_epoch = Some(scene.change_tick());
    }

    fn sync_full(&mut self, scene: &Scene) {
        self.scratch.clear();
        for (entity, _) in scene.iter::<Collider>() {
            if !is_character(scene, entity) {
                self.scratch.push(entity);
            }
        }
        self.scratch.sort_unstable_by_key(|entity| {
            (scene.spawn_seq(*entity).unwrap_or(u64::MAX), entity.index())
        });
        let mut index = 0;
        while index < self.bodies.len() {
            let entity = self.bodies[index].entity;
            let scale = scene
                .dense_of(entity)
                .map(|dense| scene::world_scale(scene.world_dense(dense)));
            let keep = !is_character(scene, entity)
                && scene
                    .get::<Collider>(entity)
                    .ok()
                    .flatten()
                    .is_some_and(|collider| *collider == self.bodies[index].collider)
                && scene
                    .get::<RigidBody>(entity)
                    .ok()
                    .flatten()
                    .copied()
                    .unwrap_or_default()
                    == self.bodies[index].rigid
                && scale == Some(self.bodies[index].scale);
            if keep {
                index += 1;
            } else {
                self.remove_body_at_index(index);
            }
        }
        for slot in 0..self.scratch.len() {
            let entity = self.scratch[slot];
            if !self.lookup.contains_key(&entity) {
                self.add_new_body(scene, entity);
            }
        }
        let mut index = 0;
        while index < self.characters.len() {
            let entity = self.characters[index].entity;
            let keep = scene
                .get::<scene::Character>(entity)
                .ok()
                .flatten()
                .is_some_and(|character| {
                    CharacterTuning::from(*character) == self.characters[index].tuning
                });
            if keep {
                index += 1;
            } else {
                self.remove_character_at_index(index);
            }
        }
        self.character_scratch.clear();
        self.character_scratch
            .extend(scene.iter::<scene::Character>().map(|(entity, _)| entity));
        self.character_scratch.sort_unstable_by_key(|entity| {
            (scene.spawn_seq(*entity).unwrap_or(u64::MAX), entity.index())
        });
        for slot in 0..self.character_scratch.len() {
            let entity = self.character_scratch[slot];
            if !self.character_lookup.contains_key(&entity) {
                self.add_new_character(scene, entity);
            }
        }
    }

    fn remove_body_at_index(&mut self, index: usize) {
        let entry = self.bodies.remove(index);
        self.lookup.remove(&entry.entity);
        self.removals.push(entry.entity.packed());
        for (slot, entry) in self.bodies.iter().enumerate().skip(index) {
            self.lookup.insert(entry.entity, slot as u32);
        }
    }

    fn remove_character_at_index(&mut self, index: usize) {
        let entry = self.characters.remove(index);
        self.character_lookup.remove(&entry.entity);
        self.removals.push(entry.entity.packed());
        for (slot, entry) in self.characters.iter().enumerate().skip(index) {
            self.character_lookup.insert(entry.entity, slot as u32);
        }
    }

    fn add_new_body(&mut self, scene: &Scene, entity: Entity) {
        let Some(collider) = scene.get::<Collider>(entity).ok().flatten().copied() else {
            return;
        };
        let rigid = scene
            .get::<RigidBody>(entity)
            .ok()
            .flatten()
            .copied()
            .unwrap_or_default();
        let Some(dense) = scene.dense_of(entity) else {
            return;
        };
        let world_matrix = scene.world_dense(dense);
        let scale = scene::world_scale(world_matrix);
        if !valid_scale(scale) {
            return;
        }
        let pose = Pose::from_matrix(world_matrix);
        if !pose.translation.is_finite() || !pose.rotation.is_finite() {
            return;
        }
        let shape = collider.shape.scaled_by(scale);
        let offset = collider.offset * scale;
        let key = ShapeKey::new(&shape, offset, collider.rotation);
        let entry = BodyEntry {
            entity,
            key,
            scale,
            collider,
            rigid,
            last_pose: pose,
            previous_pose: pose,
            written: pose,
            target: pose,
        };
        self.upserts.push(describe_body(&entry, pose));
        self.lookup.insert(entity, self.bodies.len() as u32);
        self.bodies.push(entry);
    }

    fn add_new_character(&mut self, scene: &Scene, entity: Entity) {
        let Some(character) = scene.get::<scene::Character>(entity).ok().flatten().copied() else {
            return;
        };
        let Some(dense) = scene.dense_of(entity) else {
            return;
        };
        let world_matrix = scene.world_dense(dense);
        let scale = scene::world_scale(world_matrix);
        if !valid_scale(scale) {
            return;
        }
        let feet = world_matrix.w_axis.truncate();
        if !feet.is_finite() {
            return;
        }
        let tuning = CharacterTuning::from(character);
        let written = Pose {
            translation: feet,
            rotation: scene::Quat::IDENTITY,
        };
        let entry = SceneCharacter {
            entity,
            tuning,
            state: CharacterState::new(feet),
            previous: feet,
            last_pose: written,
            written,
        };
        self.upserts.push(describe_character(entity, tuning, feet));
        self.character_lookup
            .insert(entity, self.characters.len() as u32);
        // The id field is not used by the facade; the backend owns the real controller id.
        self.characters.push(entry);
    }

    fn sync_edits(&mut self, scene: &Scene) {
        for index in 0..self.bodies.len() {
            let entity = self.bodies[index].entity;
            let Some(dense) = scene.dense_of(entity) else {
                continue;
            };
            let world_matrix = scene.world_dense(dense);
            if !valid_scale(scene::world_scale(world_matrix)) {
                continue;
            }
            let pose = Pose::from_matrix(world_matrix);
            if self.bodies[index].rigid.motion == MotionType::Kinematic {
                if self.bodies[index].target != pose {
                    self.bodies[index].target = pose;
                    let descriptor = describe_body(&self.bodies[index], pose);
                    self.upserts.push(descriptor);
                }
                continue;
            }
            if pose.close_enough(&self.bodies[index].written) {
                continue;
            }
            self.bodies[index].last_pose = pose;
            self.bodies[index].previous_pose = pose;
            self.bodies[index].written = pose;
            let descriptor = describe_body(&self.bodies[index], pose);
            self.upserts.push(descriptor);
        }
        for index in 0..self.characters.len() {
            let entity = self.characters[index].entity;
            let Some(dense) = scene.dense_of(entity) else {
                continue;
            };
            let world_matrix = scene.world_dense(dense);
            if !valid_scale(scene::world_scale(world_matrix)) {
                continue;
            }
            let pose = Pose::from_matrix(world_matrix);
            if pose.close_enough(&self.characters[index].written) {
                continue;
            }
            self.characters[index].state.position = pose.translation;
            self.characters[index].previous = pose.translation;
            self.characters[index].last_pose = pose;
            self.characters[index].written = pose;
            let tuning = self.characters[index].tuning;
            self.upserts
                .push(describe_character(entity, tuning, pose.translation));
        }
    }

    /// Queues body changes for the next [`Self::step`]. The queue is applied there and emptied, so
    /// a frame with several ticks applies each command in the first of them.
    pub fn queue_body_commands(&mut self, commands: &[BodyCommand]) {
        self.body_commands.extend_from_slice(commands);
    }

    /// Runs one tick with no scene. The only entry point that changes simulation state without a
    /// hook.
    pub fn step(&mut self) -> Result<(), Error> {
        self.run_step()
    }

    fn run_step(&mut self) -> Result<(), Error> {
        self.command_scratch.clear();
        for command in &self.body_commands {
            self.command_scratch.push(raw_command(command));
        }
        let needed = self.bodies.len() + self.characters.len();
        if self.step_poses.len() < needed {
            self.step_poses.resize(needed, AnchorPhysicsPose::default());
        }
        let pose_capacity = self.step_poses.len().min(u32::MAX as usize) as u32;
        let contact_capacity = self.step_contacts.len().min(u32::MAX as usize) as u32;
        let command_count = self.command_scratch.len().min(u32::MAX as usize) as u32;
        let mut pose_count = 0u32;
        let mut contact_count = 0u32;
        // SAFETY: backend state is live; all buffers are owned by self and sized to the capacities
        // passed alongside them.
        let status = unsafe {
            (self.backend.ops.step)(
                self.backend.state,
                self.tick.0,
                self.command_scratch.as_ptr(),
                command_count,
                self.step_poses.as_mut_ptr(),
                pose_capacity,
                &mut pose_count,
                self.step_contacts.as_mut_ptr(),
                contact_capacity,
                &mut contact_count,
            )
        };
        if status == OVERFLOW {
            return Err(Error::Overflow("physics step output"));
        }
        if status != OK {
            return Err(status_error(status, "step"));
        }
        let written_poses = pose_count.min(pose_capacity);
        for pose in &self.step_poses[..written_poses as usize] {
            let packed = (u64::from(pose.entity_generation) << 32) | u64::from(pose.entity_index);
            let Some(entity) = Entity::unpacked(packed) else {
                continue;
            };
            if pose.flags & POSE_CHARACTER != 0 {
                if let Some(slot) = self.character_lookup.get(&entity).copied() {
                    let entry = &mut self.characters[slot as usize];
                    entry.state.position = Vec3::from_array(pose.position);
                    entry.state.velocity = Vec3::from_array(pose.velocity);
                    entry.state.on_ground = pose.grounded != 0;
                    entry.previous = Vec3::from_array(pose.previous_position);
                    entry.last_pose = Pose {
                        translation: entry.state.position,
                        rotation: scene::Quat::IDENTITY,
                    };
                }
            } else if let Some(slot) = self.lookup.get(&entity).copied() {
                let entry = &mut self.bodies[slot as usize];
                entry.previous_pose = Pose {
                    translation: Vec3::from_array(pose.previous_position),
                    rotation: scene::Quat::from_xyzw(
                        pose.previous_rotation[0],
                        pose.previous_rotation[1],
                        pose.previous_rotation[2],
                        pose.previous_rotation[3],
                    ),
                };
                entry.last_pose = Pose {
                    translation: Vec3::from_array(pose.position),
                    rotation: scene::Quat::from_xyzw(
                        pose.rotation[0],
                        pose.rotation[1],
                        pose.rotation[2],
                        pose.rotation[3],
                    ),
                };
            }
        }
        self.contacts.clear();
        let written_contacts = contact_count.min(contact_capacity);
        for contact in &self.step_contacts[..written_contacts as usize] {
            let a = Entity::unpacked(
                (u64::from(contact.a_generation) << 32) | u64::from(contact.a_index),
            );
            let b = Entity::unpacked(
                (u64::from(contact.b_generation) << 32) | u64::from(contact.b_index),
            );
            let (Some(a), Some(b)) = (a, b) else {
                continue;
            };
            self.contacts.push(scene::Contact {
                a,
                b,
                began: contact.flags & CONTACT_BEGAN != 0,
                sensor: contact.flags & CONTACT_SENSOR != 0,
            });
        }
        if contact_count > contact_capacity {
            self.body_commands.clear();
            self.tick = self.tick.next();
            return Err(Error::Overflow("physics contacts"));
        }
        self.body_commands.clear();
        self.tick = self.tick.next();
        Ok(())
    }

    /// Applies settings that can change at runtime. `worker_threads` is read when the world is
    /// created, so changing it needs a restart.
    pub fn apply_settings(&mut self, settings: &PhysicsSettings) -> Result<(), Error> {
        let raw = raw_settings(settings, self.event_contacts);
        // SAFETY: backend state is live; settings is a valid local.
        let status = unsafe { (self.backend.ops.configure)(self.backend.state, &raw) };
        if status == INVALID {
            return Err(Error::Invalid("physics settings rejected"));
        }
        if status != OK {
            return Err(status_error(status, "configure"));
        }
        self.driver.set_max_steps(settings.max_steps_per_frame.max(1));
        self.settings = settings.clone();
        Ok(())
    }

    pub fn set_gravity(&mut self, gravity: scene::Vec3) -> Result<(), Error> {
        if !gravity.is_finite() {
            return Err(Error::Invalid("gravity is not finite"));
        }
        let mut settings = self.settings.clone();
        settings.gravity = gravity.to_array();
        let raw = raw_settings(&settings, self.event_contacts);
        // SAFETY: backend state is live; settings is a valid local.
        let status = unsafe { (self.backend.ops.configure)(self.backend.state, &raw) };
        if status == INVALID {
            return Err(Error::Invalid("gravity rejected"));
        }
        if status != OK {
            return Err(status_error(status, "configure"));
        }
        Ok(())
    }

    /// Chooses which events the world records; contacts only, by default. Exposed so a caller can
    /// turn contacts off when nothing reads them, which also removes the backend's per-step event
    /// batch allocations.
    pub fn set_event_settings(&mut self, settings: oxijolt::EventSettings) {
        self.event_contacts = settings.reports_contacts();
        let raw = raw_settings(&self.settings, self.event_contacts);
        // SAFETY: backend state is live; settings is a valid local.
        let status = unsafe { (self.backend.ops.configure)(self.backend.state, &raw) };
        if status != OK {
            eprintln!("physics: event configure returned {status}");
        }
    }

    /// Runs `dt` seconds of fixed steps. Returns how many ticks ran.
    pub fn advance(&mut self, dt: f32) -> Result<u32, Error> {
        self.advance_with(dt, None, None)
    }

    /// [`Self::advance`] with a project hook, run inside every fixed tick before the world moves.
    pub fn advance_with(
        &mut self,
        dt: f32,
        scene: Option<&mut Scene>,
        hook: Option<&mut dyn TickHook>,
    ) -> Result<u32, Error> {
        if !self.settings.enabled {
            return Ok(0);
        }
        self.driver.accumulate(dt);
        let mut steps = 0;
        let mut hook = hook;
        let mut scene = scene;
        while steps < self.driver.max_steps() && self.driver.consume() {
            let alpha = self.driver.fraction();
            let result = match (hook.as_mut(), scene.as_mut()) {
                (Some(hook), Some(scene)) => self.step_with_alpha(scene, *hook, alpha),
                _ => self.step(),
            };
            steps += 1;
            if result.is_err() {
                return result.map(|()| steps);
            }
        }
        if steps == self.driver.max_steps() {
            self.driver.drop_backlog();
        }
        Ok(steps)
    }

    /// [`Self::step`] with a project hook, run before kinematic bodies and characters move.
    pub fn step_with(
        &mut self,
        scene: &mut Scene,
        hook: &mut dyn TickHook,
    ) -> Result<(), Error> {
        self.step_with_alpha(scene, hook, 1.0)
    }

    /// [`Self::step_with`] with the frame weight the hook sees in [`SimView::alpha`].
    pub fn step_with_alpha(
        &mut self,
        scene: &mut Scene,
        hook: &mut dyn TickHook,
        alpha: f32,
    ) -> Result<(), Error> {
        let _span = profile::span!("physics step", profile::COLOR_PHYSICS);
        scene.begin_epoch();
        let mut structural = std::mem::take(&mut self.structural);
        structural.clear();
        let mut out = std::mem::take(&mut self.hook_commands);
        out.clear();
        {
            let sim = SimView {
                tick: self.tick,
                physics: &*self,
                alpha,
            };
            hook.tick(&sim, scene.tick_access(), &mut structural, &mut out);
        }
        let affects_physics = structural.changes_physics();
        let structure_changed = structural.apply(scene);
        if structure_changed {
            scene.update();
        }
        if affects_physics {
            self.sync(scene);
        }
        self.structural = structural;
        self.body_commands.append(&mut out);
        self.hook_commands = out;
        self.run_step()
    }

    /// The tick the next [`Self::step`] will simulate.
    pub fn tick(&self) -> Tick {
        self.tick
    }

    /// Whether the backend steps the world; a disabled world runs no ticks.
    pub fn is_enabled(&self) -> bool {
        self.settings.enabled
    }

    /// Pose of the character attached to `entity`: its feet and whether it stands on ground.
    pub fn character_pose(&self, entity: Entity) -> Option<CharacterPose> {
        let slot = *self.character_lookup.get(&entity)? as usize;
        self.characters.get(slot).map(SceneCharacter::pose)
    }

    /// [`Self::character_pose`] with the feet blended toward the previous tick by `alpha`.
    pub fn character_pose_interpolated(
        &self,
        entity: Entity,
        alpha: f32,
    ) -> Option<CharacterPose> {
        let slot = *self.character_lookup.get(&entity)? as usize;
        let entry = self.characters.get(slot)?;
        Some(CharacterPose {
            position: entry
                .previous
                .lerp(entry.state.position, alpha.clamp(0.0, 1.0)),
            on_ground: entry.state.on_ground,
        })
    }

    /// Linear velocity of the character attached to `entity`, as last commanded.
    pub fn character_velocity(&self, entity: Entity) -> Option<Vec3> {
        let slot = *self.character_lookup.get(&entity)? as usize;
        self.characters.get(slot).map(|entry| entry.state.velocity)
    }

    /// Writes dynamic body poses back into the scene. Requires valid world matrices.
    pub fn write_back(&mut self, scene: &mut Scene) {
        self.write_back_interpolated(scene, 1.0);
    }

    /// [`Self::write_back`] with the poses blended toward the previous tick by `alpha` in `0..1`.
    pub fn write_back_interpolated(&mut self, scene: &mut Scene, alpha: f32) {
        let _span = profile::span!("physics write", profile::COLOR_PHYSICS);
        let alpha = alpha.clamp(0.0, 1.0);
        for entry in &mut self.bodies {
            if entry.rigid.motion != MotionType::Dynamic {
                continue;
            }
            let pose = body::blended_pose(entry, alpha);
            if pose.close_enough(&entry.written) {
                continue;
            }
            let Some(dense) = scene.dense_of(entry.entity) else {
                continue;
            };
            if scene
                .set_world_pose_dense(dense, pose.translation, pose.rotation)
                .is_ok()
            {
                entry.written = pose;
            }
        }
        for entry in &mut self.characters {
            let translation = entry.previous.lerp(entry.state.position, alpha);
            let written = Pose {
                translation,
                rotation: scene::Quat::IDENTITY,
            };
            if written.close_enough(&entry.written) {
                continue;
            }
            let Some(dense) = scene.dense_of(entry.entity) else {
                continue;
            };
            if scene
                .set_world_pose_dense(dense, translation, scene::Quat::IDENTITY)
                .is_ok()
            {
                entry.written = written;
            }
        }
    }

    /// Weight of the coming tick for a frame drawn now, in `0..1`.
    pub fn interpolation_alpha(&self) -> f32 {
        self.driver.fraction()
    }

    /// [`Self::interpolation_alpha`] as it will be once `dt` is advanced this frame.
    pub fn interpolation_alpha_after(&self, dt: f32) -> f32 {
        self.driver.fraction_after(dt)
    }

    /// True while any dynamic body is awake, a kinematic body still has to reach its target, or a
    /// tick is pending, so the app keeps redrawing.
    pub fn is_active(&self) -> bool {
        if self.driver.pending() {
            return true;
        }
        let mut stats = AnchorPhysicsStats {
            struct_size: std::mem::size_of::<AnchorPhysicsStats>() as u32,
            ..AnchorPhysicsStats::default()
        };
        // SAFETY: backend state is live; stats is a valid local out parameter.
        let status = unsafe { (self.backend.ops.get_stats)(self.backend.state, &mut stats) };
        status == OK && stats.active != 0
    }

    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    pub fn character_count(&self) -> usize {
        self.characters.len()
    }

    /// Entity indices in the order bodies were created. Exposed for determinism tests.
    #[cfg(test)]
    pub(crate) fn created_order(&self) -> Vec<u32> {
        self.bodies.iter().map(|entry| entry.entity.index()).collect()
    }

    pub fn contacts(&self) -> &[scene::Contact] {
        &self.contacts
    }
}
