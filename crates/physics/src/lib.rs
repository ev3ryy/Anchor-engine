mod body;
mod driver;
mod shape;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;

pub use body::BodyEntry;
pub use shape::ShapeKey;

use scene::{Collider, Entity, RigidBody, Scene};

/// Simulation rate. Every step advances the world by exactly [`TICK_INTERVAL`].
pub const TICK_HZ: u32 = 64;
pub const TICK_INTERVAL: f32 = 1.0 / TICK_HZ as f32;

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
    /// Entities seen last sync, ascending by index, reused to avoid per-frame allocation.
    scratch: Vec<Entity>,
    driver: driver::Driver,
}

impl Physics {
    pub fn new(settings: &PhysicsSettings) -> Result<Self, Error> {
        let mut layers = oxijolt::CollisionLayers::new(2);
        let world_layer = layers.add_object_layer(oxijolt::BroadPhaseLayer::NON_MOVING);
        let prop_layer = layers.add_object_layer(oxijolt::BroadPhaseLayer::MOVING);
        let character_layer = layers.add_object_layer(oxijolt::BroadPhaseLayer::MOVING);
        layers
            .enable_collision(prop_layer, world_layer)
            .enable_collision(prop_layer, prop_layer)
            .enable_collision(prop_layer, character_layer)
            .enable_collision(character_layer, world_layer)
            .enable_collision(character_layer, character_layer);

        let world_settings = oxijolt::WorldSettings::default()
            .gravity(shape::vec3(scene::Vec3::from_array(settings.gravity)))
            .layers(layers)
            .worker_threads(settings.worker_threads.max(1));
        let world = oxijolt::PhysicsWorld::new(world_settings)?;

        Ok(Self {
            world,
            shapes: HashMap::new(),
            bodies: Vec::new(),
            lookup: HashMap::new(),
            scratch: Vec::new(),
            driver: driver::Driver::new(settings.max_steps_per_frame.max(1)),
        })
    }

    /// Destroys every body and drops the shape cache. Call when the scene is replaced wholesale:
    /// a fresh scene restarts entity generations, so old `Entity` keys could collide.
    pub fn clear(&mut self) {
        for entry in self.bodies.drain(..) {
            let _ = self.world.destroy_body(entry.body);
        }
        self.lookup.clear();
        self.shapes.clear();
        self.scratch.clear();
        self.driver.reset();
    }

    /// Mirrors the scene's colliders into the world: creates, destroys and teleports bodies.
    ///
    /// Scene world matrices must be valid (call after [`Scene::update`]). A body whose scene pose
    /// differs from the pose physics last wrote is teleported, which is how editor edits and
    /// undo/redo reach the simulation.
    pub fn sync(&mut self, scene: &Scene) {
        let _span = profile::span!("physics sync", profile::COLOR_PHYSICS);
        self.collect(scene);
        self.destroy_removed(scene);
        self.create_missing(scene);
        self.teleport_edited(scene);
    }

    fn collect(&mut self, scene: &Scene) {
        self.scratch.clear();
        for (entity, _) in scene.iter::<Collider>() {
            self.scratch.push(entity);
        }
        self.scratch.sort_unstable_by_key(|entity| entity.index());
    }

    fn destroy_removed(&mut self, scene: &Scene) {
        let mut index = 0;
        while index < self.bodies.len() {
            let entity = self.bodies[index].entity;
            let keep = scene.get::<Collider>(entity).ok().flatten().is_some();
            if keep {
                index += 1;
                continue;
            }
            let entry = self.bodies.remove(index);
            self.lookup.remove(&entry.entity);
            // A failed destroy leaves an id behind; the world is rebuilt on the next scene load.
            let _ = self.world.destroy_body(entry.body);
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
            let key = ShapeKey::new(&collider.shape, collider.offset, collider.rotation);
            let shape = match self.shapes.get(&key) {
                Some(shape) => shape,
                None => {
                    let Ok(shape) = shape::build(&key) else {
                        continue;
                    };
                    self.shapes.entry(key).or_insert(shape)
                }
            };
            let Ok(body) = body::create(&mut self.world, shape, &collider, &rigid, world_matrix)
            else {
                continue;
            };
            let pose = body::pose_of(&self.world, body).unwrap_or(body::Pose::IDENTITY);
            self.lookup.insert(entity, self.bodies.len() as u32);
            self.bodies.push(BodyEntry {
                entity,
                body,
                key,
                collider,
                rigid,
                last_pose: pose,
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
            let pose = body::Pose::from_matrix(world_matrix);
            if entry.rigid.motion == scene::MotionType::Kinematic {
                entry.target = pose;
                continue;
            }
            if pose.close_enough(&entry.last_pose) {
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

    /// Runs `dt` seconds of fixed steps. Returns how many ticks ran.
    pub fn advance(&mut self, dt: f32) -> u32 {
        self.driver.accumulate(dt);
        let mut steps = 0;
        while steps < self.driver.max_steps() && self.driver.consume() {
            let _ = self.step();
            steps += 1;
        }
        if steps == self.driver.max_steps() {
            self.driver.drop_backlog();
        }
        steps
    }

    /// Advances the world by exactly one tick. The only entry point that changes simulation state.
    pub fn step(&mut self) -> Result<(), Error> {
        let _span = profile::span!("physics step", profile::COLOR_PHYSICS);
        self.drive_kinematic();
        let report = self.world.step(TICK_INTERVAL)?;
        debug_assert!(report.is_complete(), "physics step dropped work");
        Ok(())
    }

    /// Writes dynamic body poses back into the scene. Requires valid world matrices.
    ///
    /// Every dynamic body is read, including sleeping ones: a body that fell asleep during the
    /// last step is still owed its final pose, and `is_active` is false for it.
    pub fn write_back(&mut self, scene: &mut Scene) {
        let _span = profile::span!("physics write", profile::COLOR_PHYSICS);
        let world = &self.world;
        for entry in &mut self.bodies {
            if entry.rigid.motion != scene::MotionType::Dynamic {
                continue;
            }
            let Ok(reference) = world.body(entry.body) else {
                continue;
            };
            let pose = body::Pose {
                translation: shape::scene_rvec3(reference.position()),
                rotation: shape::scene_quat(reference.rotation()),
            };
            if pose.close_enough(&entry.last_pose) {
                continue;
            }
            if let Some(dense) = scene.dense_of(entry.entity)
                && scene
                    .set_world_pose_dense(dense, pose.translation, pose.rotation)
                    .is_ok()
            {
                entry.last_pose = pose;
            }
        }
    }

    /// True while any dynamic body is awake or a tick is pending, so the app keeps redrawing.
    pub fn is_active(&self) -> bool {
        if self.driver.pending() {
            return true;
        }
        self.bodies.iter().any(|entry| {
            entry.rigid.motion == scene::MotionType::Dynamic
                && self
                    .world
                    .body(entry.body)
                    .is_ok_and(|body| body.is_active())
        })
    }

    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    /// Entity indices in the order bodies were created. Exposed for determinism tests.
    #[cfg(test)]
    pub(crate) fn created_order(&self) -> Vec<u32> {
        self.bodies.iter().map(|entry| entry.entity.index()).collect()
    }

    pub fn set_gravity(&mut self, gravity: scene::Vec3) -> Result<(), Error> {
        self.world.set_gravity(shape::vec3(gravity))?;
        Ok(())
    }
}
