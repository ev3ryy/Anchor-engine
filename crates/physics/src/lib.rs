mod body;
mod character;
mod cmd;
mod driver;
mod hook;
mod query;
mod shape;
mod tick;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;

pub use body::{BodyEntry, Pose};
pub use character::{CharacterPose, CharacterState, CharacterTuning};
pub use cmd::BodyCommand;
pub use hook::{SimView, TickHook};
pub use shape::ShapeKey;
pub use tick::Tick;

use character::CharacterEntry;
use scene::{Collider, CommandBuffer, Entity, RigidBody, Scene, Vec3};

/// The body-targeted commands, split from the character one so [`Physics::apply_body_commands`]
/// borrows `self.body_commands` immutably while writing bodies.
enum Kind {
    Impulse(scene::Vec3),
    ImpulseAt(scene::Vec3, scene::Vec3),
    LinearVelocity(scene::Vec3),
}

/// Smallest world scale a collider may have. A zero or inverted-degenerate scale cannot be
/// represented as a Jolt shape, and `to_scale_rotation_translation` would divide by it.
const MIN_WORLD_SCALE: f32 = 1.0e-6;

fn valid_scale(scale: scene::Vec3) -> bool {
    scale.is_finite() && scale.min_element() > MIN_WORLD_SCALE
}

/// Scales compared across write-back and sync differ by float round-off when the world matrix is
/// decomposed through a rotation; that must not rebuild the body and reset its velocity.
fn scales_match(a: scene::Vec3, b: scene::Vec3) -> bool {
    let tolerance = a.max_element().abs().max(b.max_element().abs()).max(1.0) * 1.0e-5;
    (a - b).max_element().abs() <= tolerance
}

/// A `Character` is moved by the controller, which builds its own shape from the tuning and never
/// reads the `Collider`. A body for the same entity would put a second capsule at the same spot,
/// and the two would push each other apart every step.
fn is_character(scene: &Scene, entity: Entity) -> bool {
    scene
        .get::<scene::Character>(entity)
        .ok()
        .flatten()
        .is_some()
}

/// Simulation rate. Every step advances the world by exactly [`TICK_INTERVAL`].
pub const TICK_HZ: u32 = 64;
pub const TICK_INTERVAL: f32 = 1.0 / TICK_HZ as f32;

/// Object layer for static props, kept in Jolt's `NON_MOVING` broad phase. Its index is the
/// one [`Physics::new`] creates after the three scene layers.
const STATIC_PROP_LAYER: oxijolt::ObjectLayer = oxijolt::ObjectLayer::new(3);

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

/// Owns one Jolt world and mirrors the colliders of a [`Scene`] into it.
///
/// Bodies are created in ascending [`Entity::index`] order so the call history — which Jolt
/// treats as state — does not depend on the scene's internal storage order. Nothing here reads
/// the clock; [`Physics::step`] advances exactly one tick.
pub struct Physics {
    world: oxijolt::PhysicsWorld,
    shapes: HashMap<ShapeKey, oxijolt::Shape>,
    bodies: Vec<BodyEntry>,
    lookup: HashMap<Entity, u32>,
    /// Shapes built for [`Physics::shape_cast`], which takes `&self`; see its note.
    cast_shapes: std::cell::RefCell<HashMap<ShapeKey, oxijolt::Shape>>,
    /// Characters in ascending [`Entity::index`] order; `commands[i]` drives `characters[i]`.
    characters: Vec<CharacterEntry>,
    character_lookup: HashMap<Entity, u32>,
    /// Entities seen last sync, ascending by index, reused to avoid per-frame allocation.
    scratch: Vec<Entity>,
    /// Characters seen last sync_characters, reused like `scratch`.
    character_scratch: Vec<Entity>,
    /// Contacts of the last step, cleared and refilled by [`Physics::step`].
    contacts: Vec<scene::Contact>,
    /// Bodies destroyed since the last contact drain, with the entity they belonged to and how
    /// many drains ago that happened. A `Removed` contact names a body that no longer exists, so
    /// its user data is gone; this is the only way to report which entity stopped touching
    /// something.
    retired: Vec<(oxijolt::BodyId, Entity, u8)>,
    /// Body commands waiting for the next [`Physics::step`]; drained there, so a frame with
    /// several ticks applies each one once. Character velocities are read from this queue too.
    body_commands: Vec<BodyCommand>,
    /// Body writes the project's tick hook produced last tick, reused to keep the hook
    /// allocation-free.
    hook_commands: Vec<BodyCommand>,
    /// Structural changes the tick hook recorded last tick, reused like `hook_commands`.
    structural: CommandBuffer,
    driver: driver::Driver,
    tick: Tick,
    settings: PhysicsSettings,
}

impl Physics {
    pub fn new(settings: &PhysicsSettings) -> Result<Self, Error> {
        let mut layers = oxijolt::CollisionLayers::new(2);
        let world_layer = layers.add_object_layer(oxijolt::BroadPhaseLayer::NON_MOVING);
        let prop_layer = layers.add_object_layer(oxijolt::BroadPhaseLayer::MOVING);
        let character_layer = layers.add_object_layer(oxijolt::BroadPhaseLayer::MOVING);
        let static_prop_layer = layers.add_object_layer(oxijolt::BroadPhaseLayer::NON_MOVING);
        debug_assert_eq!(STATIC_PROP_LAYER, static_prop_layer);
        layers
            .enable_collision(prop_layer, world_layer)
            .enable_collision(prop_layer, prop_layer)
            .enable_collision(prop_layer, character_layer)
            .enable_collision(character_layer, world_layer)
            .enable_collision(character_layer, character_layer)
            // Both sides of a NON_MOVING pair never generate contacts, so `world` is left out.
            .enable_collision(prop_layer, static_prop_layer)
            .enable_collision(character_layer, static_prop_layer);

        let world_settings = oxijolt::WorldSettings::default()
            .gravity(shape::vec3(scene::Vec3::from_array(settings.gravity)))
            .layers(layers)
            .worker_threads(settings.worker_threads.max(1));
        let mut world = oxijolt::PhysicsWorld::new(world_settings)?;
        // Only contacts are needed for scripts; body activation would grow the event queue for
        // nothing and is never read.
        world.set_event_settings(oxijolt::EventSettings::default().contacts(true));

        Ok(Self {
            world,
            shapes: HashMap::new(),
            cast_shapes: std::cell::RefCell::new(HashMap::new()),
            bodies: Vec::new(),
            lookup: HashMap::new(),
            characters: Vec::new(),
            character_lookup: HashMap::new(),
            scratch: Vec::new(),
            character_scratch: Vec::new(),
            contacts: Vec::new(),
            retired: Vec::new(),
            body_commands: Vec::new(),
            hook_commands: Vec::new(),
            structural: CommandBuffer::new(),
            driver: driver::Driver::new(settings.max_steps_per_frame.max(1)),
            tick: Tick::ZERO,
            settings: settings.clone(),
        })
    }

    /// Destroys every body and drops the shape cache. Call when the scene is replaced wholesale:
    /// a fresh scene restarts entity generations, so old `Entity` keys could collide.
    pub fn clear(&mut self) {
        // `remove_body` refuses an id it cannot find and would stop a one-by-one loop, so the
        // batch variant, which checks every id before touching any, removes what survives.
        let bodies: Vec<oxijolt::BodyId> = self.bodies.drain(..).map(|entry| entry.body).collect();
        if self.world.remove_bodies(&bodies).is_err() {
            for body in bodies {
                let _ = self.world.remove_body(body);
            }
        }
        self.retired.clear();
        self.body_commands.clear();
        self.structural.clear();
        for entry in self.characters.drain(..) {
            let _ = self.world.remove_character(entry.id);
        }
        self.lookup.clear();
        self.character_lookup.clear();
        self.shapes.clear();
        self.cast_shapes.borrow_mut().clear();
        self.scratch.clear();
        self.character_scratch.clear();
        self.contacts.clear();
        self.driver.reset();
        self.tick = Tick::ZERO;
    }

    /// Mirrors the scene's colliders into the world: creates, destroys and teleports bodies.
    ///
    /// Scene world matrices must be valid (call after [`Scene::update`]). A body whose scene pose
    /// differs from the pose physics last wrote is teleported, which is how editor edits and
    /// undo/redo reach the simulation. A body whose `Collider` or `RigidBody` changed is destroyed
    /// and recreated from the new components, which resets its velocity.
    pub fn sync(&mut self, scene: &Scene) {
        let _span = profile::span!("physics sync", profile::COLOR_PHYSICS);
        self.collect(scene);
        self.destroy_stale(scene);
        self.create_missing(scene);
        self.teleport_edited(scene);
        self.sync_characters(scene);
    }

    fn collect(&mut self, scene: &Scene) {
        self.scratch.clear();
        for (entity, _) in scene.iter::<Collider>() {
            if is_character(scene, entity) {
                continue;
            }
            self.scratch.push(entity);
        }
        // Creation order, not slot order: a despawned slot is handed to a later entity, and the
        // solver's body order must not depend on that history.
        self.scratch.sort_unstable_by_key(|entity| {
            (scene.spawn_seq(*entity).unwrap_or(u64::MAX), entity.index())
        });
    }

    fn destroy_stale(&mut self, scene: &Scene) {
        let mut index = 0;
        while index < self.bodies.len() {
            let entry = &self.bodies[index];
            let scale = scene
                .dense_of(entry.entity)
                .map(|dense| scene::world_scale(scene.world_dense(dense)));
            let keep = !is_character(scene, entry.entity)
                && scene
                    .get::<Collider>(entry.entity)
                    .ok()
                    .flatten()
                    .is_some_and(|collider| {
                        *collider == entry.collider
                            && scene
                                .get::<RigidBody>(entry.entity)
                                .ok()
                                .flatten()
                                .copied()
                                .unwrap_or_default()
                                == entry.rigid
                            && scale.is_some_and(|scale| scales_match(scale, entry.scale))
                    });
            if keep {
                index += 1;
                continue;
            }
            let entry = self.bodies.remove(index);
            self.lookup.remove(&entry.entity);
            self.retired.push((entry.body, entry.entity, 0));
            // `remove_body` also wakes the bodies sleeping around it, so an edited or deleted
            // floor does not leave a stack hanging in mid-air.
            let _ = self.world.remove_body(entry.body);
        }
        // `remove` shifts later entries down, so the lookup indices must be rebuilt.
        for (slot, entry) in self.bodies.iter().enumerate() {
            self.lookup.insert(entry.entity, slot as u32);
        }
    }

    fn create_missing(&mut self, scene: &Scene) {
        for slot in 0..self.scratch.len() {
            let entity = self.scratch[slot];
            if self.lookup.contains_key(&entity) {
                continue;
            }
            let Some(collider) = scene.get::<Collider>(entity).ok().flatten().copied() else {
                continue;
            };
            let rigid = scene
                .get::<RigidBody>(entity)
                .ok()
                .flatten()
                .copied()
                .unwrap_or_default();
            let Some(dense) = scene.dense_of(entity) else {
                continue;
            };
            let world_matrix = scene.world_dense(dense);
            let scale = scene::world_scale(world_matrix);
            if !valid_scale(scale) {
                continue;
            }
            let shape = collider.shape.scaled_by(scale);
            let offset = collider.offset * scale;
            let key = ShapeKey::new(&shape, offset, collider.rotation);
            let shape = match self.shapes.get(&key) {
                Some(shape) => shape,
                None => {
                    let Ok(shape) = shape::build(&key) else {
                        continue;
                    };
                    self.shapes.entry(key).or_insert(shape)
                }
            };
            let layer = body::layer_of(&collider, &rigid);
            let Ok(body) = body::create(
                &mut self.world,
                shape,
                entity,
                &collider,
                &rigid,
                world_matrix,
                layer,
            ) else {
                continue;
            };
            let pose = body::pose_of(&self.world, body).unwrap_or(body::Pose::IDENTITY);
            self.lookup.insert(entity, self.bodies.len() as u32);
            self.bodies.push(BodyEntry {
                entity,
                body,
                key,
                scale,
                collider,
                rigid,
                last_pose: pose,
                previous_pose: pose,
                written: pose,
                target: pose,
            });
        }
    }

    fn teleport_edited(&mut self, scene: &Scene) {
        for entry in &mut self.bodies {
            let Some(dense) = scene.dense_of(entry.entity) else {
                continue;
            };
            let world_matrix = scene.world_dense(dense);
            if !valid_scale(scene::world_scale(world_matrix)) {
                continue;
            }
            let pose = body::Pose::from_matrix(world_matrix);
            if entry.rigid.motion == scene::MotionType::Kinematic {
                entry.target = pose;
                continue;
            }
            // Compare against the pose physics left behind, which may be an interpolated frame and
            // not a whole tick: blending would otherwise read back as a third-party edit and
            // teleport the body every frame.
            if pose.close_enough(&entry.written) {
                continue;
            }
            let _ = self.world.body_mut(entry.body).and_then(|mut body| {
                body.set_position_and_rotation(
                    shape::rvec3(pose.translation),
                    shape::quat(pose.rotation),
                    oxijolt::Activation::Activate,
                )
            });
            entry.last_pose = pose;
            entry.previous_pose = pose;
            entry.written = pose;
        }
    }

    /// Drives kinematic bodies toward their scene pose. Runs once per tick, before the step.
    fn drive_kinematic(&mut self) {
        for entry in &mut self.bodies {
            if entry.rigid.motion != scene::MotionType::Kinematic {
                continue;
            }
            let _ = self.world.body_mut(entry.body).and_then(|mut body| {
                body.move_kinematic(
                    shape::rvec3(entry.target.translation),
                    shape::quat(entry.target.rotation),
                    TICK_INTERVAL,
                )
            });
            entry.last_pose = entry.target;
        }
    }

    /// Creates, destroys and teleports characters to match the scene's `Character` components.
    ///
    /// A character whose tuning changed is recreated, so an edited `scene::Character` reaches Jolt.
    fn sync_characters(&mut self, scene: &Scene) {
        let mut index = 0;
        while index < self.characters.len() {
            let entry = &self.characters[index];
            let keep = scene
                .get::<scene::Character>(entry.entity)
                .ok()
                .flatten()
                .is_some_and(|character| CharacterTuning::from(*character) == entry.tuning);
            if keep {
                index += 1;
                continue;
            }
            let entry = self.characters.remove(index);
            self.character_lookup.remove(&entry.entity);
            let _ = self.world.remove_character(entry.id);
        }
        for (slot, entry) in self.characters.iter().enumerate() {
            self.character_lookup.insert(entry.entity, slot as u32);
        }

        let mut entities = std::mem::take(&mut self.character_scratch);
        entities.clear();
        entities.extend(scene.iter::<scene::Character>().map(|(entity, _)| entity));
        entities.sort_unstable_by_key(|entity| {
            (scene.spawn_seq(*entity).unwrap_or(u64::MAX), entity.index())
        });
        for entity in entities.iter().copied() {
            if self.character_lookup.contains_key(&entity) {
                continue;
            }
            let Some(tuning) = scene
                .get::<scene::Character>(entity)
                .ok()
                .flatten()
                .copied()
            else {
                continue;
            };
            let Some(dense) = scene.dense_of(entity) else {
                continue;
            };
            let feet = scene.world_dense(dense).w_axis.truncate();
            let Ok(id) = character::create(&mut self.world, entity, &tuning.into(), feet) else {
                continue;
            };
            self.character_lookup
                .insert(entity, self.characters.len() as u32);
            self.characters.push(CharacterEntry {
                entity,
                id,
                tuning: tuning.into(),
                state: CharacterState::new(feet),
                previous: feet,
                last_pose: body::Pose {
                    translation: feet,
                    rotation: scene::Quat::IDENTITY,
                },
                written: body::Pose {
                    translation: feet,
                    rotation: scene::Quat::IDENTITY,
                },
            });
        }
        self.character_scratch = entities;

        // Teleport characters whose scene pose was edited elsewhere (gizmo, undo).
        for entry in &mut self.characters {
            let Some(dense) = scene.dense_of(entry.entity) else {
                continue;
            };
            let world_matrix = scene.world_dense(dense);
            if !valid_scale(scene::world_scale(world_matrix)) {
                continue;
            }
            let pose = body::Pose::from_matrix(world_matrix);
            if pose.close_enough(&entry.written) {
                continue;
            }
            let _ = self
                .world
                .character_mut(entry.id)
                .and_then(|mut character| character.set_position(shape::rvec3(pose.translation)));
            entry.state.position = pose.translation;
            entry.previous = pose.translation;
            entry.last_pose = pose;
            entry.written = pose;
        }
    }

    /// Runs one tick of every character controller in ascending entity order. Each character is
    /// moved by the `CharacterVelocity` queued for it this tick, or stands still when none was
    /// queued. The commands are not consumed here; [`Self::step`] drains the queue afterwards.
    fn update_characters(&mut self) -> Result<(), Error> {
        for entry in self.characters.iter_mut() {
            let height = self
                .body_commands
                .iter()
                .rev()
                .find_map(|command| match command {
                    BodyCommand::CharacterHeight { entity, height }
                        if *entity == entry.entity =>
                    {
                        Some(*height)
                    }
                    _ => None,
                });
            if let Some(height) = height {
                let _ = character::resize(&mut self.world, entry, height)?;
            }
            let velocity = self
                .body_commands
                .iter()
                .rev()
                .find_map(|command| match command {
                    BodyCommand::CharacterVelocity { entity, velocity }
                        if *entity == entry.entity =>
                    {
                        Some(*velocity)
                    }
                    _ => None,
                })
                .unwrap_or(Vec3::ZERO);
            character::update(&mut self.world, entry, velocity)?;
        }
        Ok(())
    }

    /// Queues body changes for the next [`Self::step`]. The queue is applied there and emptied, so
    /// a frame with several ticks applies each command in the first of them.
    ///
    /// Commands stay in queue order. Non-finite values are dropped when applied, not here: the
    /// caller is a script or the app, and a bad value must not stop the queue.
    pub fn queue_body_commands(&mut self, commands: &[BodyCommand]) {
        self.body_commands.extend_from_slice(commands);
    }

    /// Applies queued body changes. Runs before the solver, so a velocity set here is integrated
    /// in the same tick. Character velocities are read by [`Self::update_characters`] and skipped
    /// here; the queue is emptied at the end.
    fn apply_body_commands(&mut self) {
        for command in self.body_commands.iter() {
            let (entity, kind) = match *command {
                BodyCommand::Impulse { entity, impulse } => (entity, Kind::Impulse(impulse)),
                BodyCommand::ImpulseAt {
                    entity,
                    impulse,
                    point,
                } => (entity, Kind::ImpulseAt(impulse, point)),
                BodyCommand::SetLinearVelocity { entity, velocity } => {
                    (entity, Kind::LinearVelocity(velocity))
                }
                BodyCommand::CharacterVelocity { .. }
                | BodyCommand::CharacterHeight { .. } => continue,
            };
            let Some(slot) = self.lookup.get(&entity).copied() else {
                continue;
            };
            let Some(entry) = self.bodies.get(slot as usize) else {
                continue;
            };
            if entry.rigid.motion != scene::MotionType::Dynamic {
                continue;
            }
            let body = entry.body;
            let Ok(mut body) = self.world.body_mut(body) else {
                continue;
            };
            match kind {
                Kind::Impulse(impulse) => {
                    if impulse.is_finite() {
                        let _ = body.add_impulse(shape::vec3(impulse));
                    }
                }
                Kind::ImpulseAt(impulse, point) => {
                    if impulse.is_finite() && point.is_finite() {
                        let _ =
                            body.add_impulse_at_point(shape::vec3(impulse), shape::rvec3(point));
                    }
                }
                Kind::LinearVelocity(velocity) => {
                    if velocity.is_finite() {
                        let _ = body.set_linear_velocity(shape::vec3(velocity));
                    }
                }
            }
        }
    }

    /// Runs `dt` seconds of fixed steps. Returns how many ticks ran.
    pub fn advance(&mut self, dt: f32) -> Result<u32, Error> {
        self.advance_with(dt, None, None)
    }

    /// [`Self::advance`] with a project hook, run inside every fixed tick before the world moves.
    ///
    /// `scene` is handed to the hook as a [`scene::TickAccess`]; physics writes body poses back
    /// only after the last tick, so a hook that needs mid-tick state reads `physics` in
    /// [`SimView`], not the scene's transforms. Structural changes a hook records in its command
    /// buffer are applied at the end of its tick, and the world is synced before the step, so a
    /// body spawned or despawned that tick collides accordingly.
    ///
    /// The queue [`Self::queue_body_commands`] fills applies in the first tick and then empties.
    /// A character moves by the `CharacterVelocity` queued for it; with none, it stands still.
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

    /// Advances the world by exactly one tick. The only entry point that changes simulation state.
    pub fn step(&mut self) -> Result<(), Error> {
        let _span = profile::span!("physics step", profile::COLOR_PHYSICS);
        self.drive_kinematic();
        self.update_characters()?;
        self.apply_body_commands();
        self.snapshot_previous();
        let report = self.world.step(TICK_INTERVAL)?;
        debug_assert!(report.is_complete(), "physics step dropped work");
        self.drain_contacts();
        self.body_commands.clear();
        self.tick = self.tick.next();
        Ok(())
    }

    /// Records the pose each body has before the step, which the next frame blends from. Reads
    /// only dynamic bodies, so a static scene costs nothing here. Characters record their own
    /// previous feet in [`character::update`], before they move.
    fn snapshot_previous(&mut self) {
        for entry in &mut self.bodies {
            if entry.rigid.motion != scene::MotionType::Dynamic {
                continue;
            }
            if let Ok(pose) = body::pose_of(&self.world, entry.body) {
                entry.previous_pose = pose;
            }
        }
    }

    /// [`Self::step`] with a project hook, run before kinematic bodies and characters move.
    ///
    /// The hook records structural changes in its command buffer, which is applied right after it
    /// and before the world steps: the scene is updated, and synced when the structure changed, so
    /// a body a hook spawned collides in this tick and one it despawned stops colliding. The
    /// buffer is owned by `self` and reused across ticks, so a tick that records nothing allocates
    /// nothing.
    pub fn step_with(&mut self, scene: &mut Scene, hook: &mut dyn TickHook) -> Result<(), Error> {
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
        // Opens the epoch for this tick, so a frame-phase consumer that recorded the previous
        // epoch sees everything a tick system writes from here on.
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
        let had_commands = !structural.is_empty();
        let structure_changed = structural.apply(scene);
        if structure_changed || had_commands {
            scene.update();
        }
        if affects_physics {
            self.sync(scene);
        }
        self.structural = structural;
        self.body_commands.append(&mut out);
        self.hook_commands = out;
        self.drive_kinematic();
        self.update_characters()?;
        self.apply_body_commands();
        self.snapshot_previous();
        let report = self.world.step(TICK_INTERVAL)?;
        debug_assert!(report.is_complete(), "physics step dropped work");
        self.drain_contacts();
        self.body_commands.clear();
        self.tick = self.tick.next();
        Ok(())
    }

    /// The tick the next [`Self::step`] will simulate.
    pub fn tick(&self) -> Tick {
        self.tick
    }

    /// Pose of the character attached to `entity`: its feet and whether it stands on ground.
    pub fn character_pose(&self, entity: Entity) -> Option<CharacterPose> {
        let slot = *self.character_lookup.get(&entity)? as usize;
        self.characters.get(slot).map(CharacterEntry::pose)
    }

    /// Moves a character to an authoritative state without advancing the world, restoring its
    /// velocity and grounding for the next predicted step. Used by client prediction replay.
    /// Not scriptable: client prediction internal, never called from gameplay Lua.
    pub fn set_character_state(
        &mut self,
        entity: Entity,
        position: scene::Vec3,
        velocity: scene::Vec3,
        on_ground: bool,
    ) -> bool {
        if !position.is_finite() || !velocity.is_finite() {
            return false;
        }
        let Some(slot) = self.character_lookup.get(&entity).copied() else {
            return false;
        };
        let Some(entry) = self.characters.get_mut(slot as usize) else {
            return false;
        };
        let id = entry.id;
        let Ok(mut character) = self.world.character_mut(id) else {
            return false;
        };
        if character.set_position(shape::rvec3(position)).is_err() {
            return false;
        }
        drop(character);
        let _ = self
            .world
            .refresh_character_contacts(id, &oxijolt::QueryFilter::new());
        entry.state.position = position;
        entry.state.velocity = velocity;
        entry.state.on_ground = on_ground;
        entry.previous = position;
        let pose = body::Pose {
            translation: position,
            rotation: scene::Quat::IDENTITY,
        };
        entry.last_pose = pose;
        entry.written = pose;
        true
    }

    /// [`Self::character_pose`] with the feet blended toward the previous tick by `alpha`.
    ///
    /// A camera placed on the capsule uses this so it moves with the frame and not in 64 Hz steps;
    /// the ground state is the tick's, since it has no continuous form.
    pub fn character_pose_interpolated(&self, entity: Entity, alpha: f32) -> Option<CharacterPose> {
        let slot = *self.character_lookup.get(&entity)? as usize;
        let entry = self.characters.get(slot)?;
        Some(CharacterPose {
            position: character::blended_position(entry, alpha.clamp(0.0, 1.0)),
            on_ground: entry.state.on_ground,
        })
    }

    /// Linear velocity of the character attached to `entity`, with the components blocked by
    /// walls and ceilings removed during the last update.
    pub fn character_velocity(&self, entity: Entity) -> Option<Vec3> {
        let slot = *self.character_lookup.get(&entity)? as usize;
        self.characters.get(slot).map(|entry| entry.state.velocity)
    }

    /// Current capsule height of a character, in metres.
    pub fn character_height(&self, entity: Entity) -> Option<f32> {
        let slot = *self.character_lookup.get(&entity)? as usize;
        self.characters.get(slot).map(|entry| entry.tuning.height)
    }

    /// Surface normal of the ground under a supported character, in world space.
    pub fn character_ground_normal(&self, entity: Entity) -> Option<Vec3> {
        let slot = *self.character_lookup.get(&entity)? as usize;
        let entry = self.characters.get(slot)?;
        if !entry.state.on_ground {
            return None;
        }
        self.world
            .character(entry.id)
            .ok()
            .map(|character| shape::scene_vec3(character.ground_normal()))
    }

    /// Deterministic world matrix of `entity` from physics' own state at the start of a tick.
    ///
    /// Bodies and characters report their simulated pose instead of the scene's last write-back,
    /// which may lag by several ticks in a frame that runs more than one step.
    pub fn entity_world(&self, entity: Entity) -> Option<scene::Mat4> {
        if let Some(slot) = self.character_lookup.get(&entity) {
            let entry = self.characters.get(*slot as usize)?;
            return Some(scene::Mat4::from_rotation_translation(
                scene::Quat::IDENTITY,
                entry.pose().position,
            ));
        }
        let slot = *self.lookup.get(&entity)? as usize;
        let entry = self.bodies.get(slot)?;
        let pose = body::pose_of(&self.world, entry.body).ok()?;
        Some(scene::Mat4::from_rotation_translation(
            pose.rotation,
            pose.translation,
        ))
    }

    pub fn enabled(&self) -> bool {
        self.settings.enabled
    }

    /// Applies settings that can change at runtime. `worker_threads` is read when the world is
    /// created, so changing it needs a restart.
    pub fn apply_settings(&mut self, settings: &PhysicsSettings) -> Result<(), Error> {
        self.set_gravity(scene::Vec3::from_array(settings.gravity))?;
        self.driver
            .set_max_steps(settings.max_steps_per_frame.max(1));
        self.settings = settings.clone();
        Ok(())
    }

    /// Writes dynamic body poses back into the scene. Requires valid world matrices.
    ///
    /// Every dynamic body is read, including sleeping ones: a body that fell asleep during the
    /// last step is still owed its final pose, and `is_active` is false for it.
    pub fn write_back(&mut self, scene: &mut Scene) {
        self.write_back_interpolated(scene, 1.0);
    }

    /// [`Self::write_back`] with the poses blended toward the previous tick by `alpha` in `0..1`.
    ///
    /// A frame that runs no tick would otherwise show the same pose twice; a frame drawn between
    /// ticks uses [`Self::interpolation_alpha`] so movement is continuous rather than stepping at
    /// 64 Hz. `1.0` writes the tick's exact poses. The scene keeps the blended pose, and `sync`
    /// recognises it as physics' own write rather than an editor edit.
    pub fn write_back_interpolated(&mut self, scene: &mut Scene, alpha: f32) {
        let _span = profile::span!("physics write", profile::COLOR_PHYSICS);
        let alpha = alpha.clamp(0.0, 1.0);
        let world = &self.world;
        for entry in &mut self.bodies {
            if entry.rigid.motion != scene::MotionType::Dynamic {
                continue;
            }
            let pose = body::blended_pose(world, entry, alpha);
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
            let translation = character::blended_position(entry, alpha);
            let rotation = scene::Quat::IDENTITY;
            let written = body::Pose {
                translation,
                rotation,
            };
            if written.close_enough(&entry.written) {
                continue;
            }
            let Some(dense) = scene.dense_of(entry.entity) else {
                continue;
            };
            if scene
                .set_world_pose_dense(dense, translation, rotation)
                .is_ok()
            {
                entry.written = written;
            }
        }
    }

    /// Weight of the coming tick for a frame drawn now, in `0..1`.
    ///
    /// Pass it to [`Self::write_back_interpolated`]; a loop that only writes whole ticks passes
    /// `1.0` and does not need this.
    pub fn interpolation_alpha(&self) -> f32 {
        self.driver.fraction()
    }

    /// [`Self::interpolation_alpha`] as it will be once `dt` is advanced this frame.
    ///
    /// A frame places its camera before it steps physics, but the bodies are written after; both
    /// need the same weight or the view and the world it moves through disagree by up to one
    /// tick. This is a pure read: nothing is consumed or accumulated.
    pub fn interpolation_alpha_after(&self, dt: f32) -> f32 {
        self.driver.fraction_after(dt)
    }

    /// True while any dynamic body is awake, a kinematic body still has to reach its target, or a
    /// tick is pending, so the app keeps redrawing.
    pub fn is_active(&self) -> bool {
        if self.driver.pending() {
            return true;
        }
        self.bodies.iter().any(|entry| match entry.rigid.motion {
            scene::MotionType::Dynamic => self
                .world
                .body(entry.body)
                .is_ok_and(|body| body.is_active()),
            scene::MotionType::Kinematic => !entry.target.close_enough(&entry.last_pose),
            scene::MotionType::Static => false,
        })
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
        self.bodies
            .iter()
            .map(|entry| entry.entity.index())
            .collect()
    }

    /// Chooses which events the world records; contacts only, by default. Exposed so a caller can
    /// turn contacts off when nothing reads them, which also removes the backend's per-step event
    /// batch allocations.
    pub fn set_event_settings(&mut self, settings: oxijolt::EventSettings) {
        self.world.set_event_settings(settings);
    }

    pub fn set_gravity(&mut self, gravity: scene::Vec3) -> Result<(), Error> {
        self.world.set_gravity(shape::vec3(gravity))?;
        Ok(())
    }
}
