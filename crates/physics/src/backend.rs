use std::collections::HashMap;
use std::mem::size_of;

use scene::{
    ColliderShape, CollisionLayer, Entity, MotionType, Quat, Vec3,
};

use crate::abi::*;
use crate::body::Pose;
use crate::character::{self, CharacterEntry, CharacterState, CharacterTuning};
use crate::shape;
use crate::{Error, ShapeKey, Tick, TICK_INTERVAL, STATIC_PROP_LAYER};

const RETIRED_AGES: u8 = 2;

const WORLD_LAYERS: [oxijolt::ObjectLayer; 1] = [oxijolt::ObjectLayer::new(0)];
const PROP_LAYERS: [oxijolt::ObjectLayer; 2] = [oxijolt::ObjectLayer::new(1), STATIC_PROP_LAYER];
const CHARACTER_LAYERS: [oxijolt::ObjectLayer; 1] = [oxijolt::ObjectLayer::new(2)];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RigidConfig {
    pub motion: MotionType,
    pub layer: CollisionLayer,
    pub sensor: bool,
    pub has_mass: bool,
    pub mass: f32,
    pub friction: f32,
    pub restitution: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_factor: f32,
    pub allow_sleeping: bool,
    pub continuous: bool,
}

pub(crate) struct BackendBody {
    pub entity: Entity,
    pub body: oxijolt::BodyId,
    pub key: ShapeKey,
    pub config: RigidConfig,
    pub last_pose: Pose,
    pub previous_pose: Pose,
    pub target: Pose,
}

#[derive(Clone, Copy, Debug)]
struct BackendSettings {
    enabled: bool,
    event_contacts: bool,
    gravity: Vec3,
}

pub(crate) struct StepOutput {
    pub pose_count: u32,
    pub contact_count: u32,
    pub overflow: bool,
}

pub(crate) struct QueryOutput {
    pub hit_count: u32,
    pub overflow: bool,
}

pub(crate) struct Backend {
    world: oxijolt::PhysicsWorld,
    shapes: HashMap<ShapeKey, oxijolt::Shape>,
    pub(crate) bodies: Vec<BackendBody>,
    pub(crate) lookup: HashMap<u64, u32>,
    cast_shapes: std::cell::RefCell<HashMap<ShapeKey, oxijolt::Shape>>,
    pub(crate) characters: Vec<CharacterEntry>,
    pub(crate) character_lookup: HashMap<u64, u32>,
    /// Contacts of the last step, already sorted and deduplicated.
    contacts: Vec<scene::Contact>,
    retired: Vec<(oxijolt::BodyId, Entity, u8)>,
    tick: Tick,
    settings: BackendSettings,
    queries: u64,
    steps: u64,
    overlap_entities: Vec<Entity>,
}

fn packed(index: u32, generation: u32) -> Option<(u64, Entity)> {
    if generation == 0 || index == u32::MAX {
        return None;
    }
    let key = (u64::from(generation) << 32) | u64::from(index);
    Some((key, Entity::unpacked(key)?))
}

fn raw_entity(command: &AnchorPhysicsCommand) -> Option<u64> {
    packed(command.entity_index, command.entity_generation).map(|(key, _)| key)
}

fn bits_entity(entity: Entity) -> (u32, u32) {
    let key = entity.packed();
    (key as u32, (key >> 32) as u32)
}

fn finite3(value: [f32; 3]) -> bool {
    value.iter().all(|v| v.is_finite())
}

fn finite4(value: [f32; 4]) -> bool {
    value.iter().all(|v| v.is_finite())
}

fn vec3(value: [f32; 3]) -> Vec3 {
    Vec3::new(value[0], value[1], value[2])
}

fn quat(value: [f32; 4]) -> Quat {
    Quat::from_xyzw(value[0], value[1], value[2], value[3])
}

fn pose_of(position: [f32; 3], rotation: [f32; 4]) -> Result<Pose, Error> {
    if !finite3(position) || !finite4(rotation) {
        return Err(Error::Invalid("body pose is not finite"));
    }
    Ok(Pose {
        translation: vec3(position),
        rotation: quat(rotation),
    })
}

fn shape_of_kind(kind: u32, params: [f32; 4]) -> Result<ColliderShape, Error> {
    if !finite4(params) {
        return Err(Error::Invalid("shape parameters are not finite"));
    }
    Ok(match kind {
        SHAPE_BOX => ColliderShape::Box {
            half_extent: Vec3::new(params[0], params[1], params[2]),
        },
        SHAPE_SPHERE => ColliderShape::Sphere { radius: params[0] },
        SHAPE_CAPSULE => ColliderShape::Capsule {
            half_height: params[0],
            radius: params[1],
        },
        SHAPE_CYLINDER => ColliderShape::Cylinder {
            half_height: params[0],
            radius: params[1],
        },
        SHAPE_PLANE => ColliderShape::Plane {
            normal: Vec3::new(params[0], params[1], params[2]),
            constant: params[3],
        },
        _ => return Err(Error::Invalid("unknown shape kind")),
    })
}

fn shape_key(
    kind: u32,
    params: [f32; 4],
    offset: [f32; 3],
    rotation: [f32; 4],
) -> Result<ShapeKey, Error> {
    if !finite3(offset) || !finite4(rotation) {
        return Err(Error::Invalid("shape transform is not finite"));
    }
    let shape = shape_of_kind(kind, params)?;
    Ok(ShapeKey::new(&shape, vec3(offset), quat(rotation)))
}

fn layer_from_raw(layer: u32) -> Result<CollisionLayer, Error> {
    match layer {
        LAYER_WORLD => Ok(CollisionLayer::World),
        LAYER_PROP => Ok(CollisionLayer::Prop),
        LAYER_CHARACTER => Ok(CollisionLayer::Character),
        _ => Err(Error::Invalid("unknown collision layer")),
    }
}

fn layer_filter(layer: u32) -> Result<Option<CollisionLayer>, Error> {
    if layer == LAYER_ANY {
        Ok(None)
    } else {
        layer_from_raw(layer).map(Some)
    }
}

fn layers(layer: Option<CollisionLayer>) -> Option<&'static [oxijolt::ObjectLayer]> {
    match layer {
        None => None,
        Some(CollisionLayer::World) => Some(&WORLD_LAYERS),
        Some(CollisionLayer::Prop) => Some(&PROP_LAYERS),
        Some(CollisionLayer::Character) => Some(&CHARACTER_LAYERS),
    }
}

fn motion_from_raw(motion: u32) -> Result<MotionType, Error> {
    match motion {
        MOTION_STATIC => Ok(MotionType::Static),
        MOTION_KINEMATIC => Ok(MotionType::Kinematic),
        MOTION_DYNAMIC => Ok(MotionType::Dynamic),
        _ => Err(Error::Invalid("unknown motion type")),
    }
}

fn motion_raw(motion: MotionType) -> u32 {
    match motion {
        MotionType::Static => MOTION_STATIC,
        MotionType::Kinematic => MOTION_KINEMATIC,
        MotionType::Dynamic => MOTION_DYNAMIC,
    }
}

fn object_layer(layer: CollisionLayer) -> oxijolt::ObjectLayer {
    match layer {
        CollisionLayer::World => oxijolt::ObjectLayer::new(0),
        CollisionLayer::Prop => oxijolt::ObjectLayer::new(1),
        CollisionLayer::Character => oxijolt::ObjectLayer::new(2),
    }
}

fn body_layer(config: &RigidConfig) -> oxijolt::ObjectLayer {
    match (config.motion, config.layer) {
        (MotionType::Static, CollisionLayer::Prop) => STATIC_PROP_LAYER,
        (_, layer) => object_layer(layer),
    }
}

fn parse_body_desc(desc: &AnchorPhysicsBody) -> Result<(u64, Entity, RigidConfig, ShapeKey, Pose), Error> {
    if desc.struct_size < size_of::<AnchorPhysicsBody>() as u32 {
        return Err(Error::Invalid("physics body descriptor is truncated"));
    }
    let packed_entity =
        packed(desc.entity_index, desc.entity_generation).ok_or(Error::Invalid("invalid entity"))?;
    let motion = motion_from_raw(desc.motion)?;
    let layer = layer_from_raw(desc.layer)?;
    let key = shape_key(desc.shape.kind, desc.shape.params, desc.shape_offset, desc.shape_rotation)?;
    let pose = pose_of(desc.position, desc.rotation)?;
    let config = RigidConfig {
        motion,
        layer,
        sensor: desc.flags & BODY_SENSOR != 0,
        has_mass: desc.flags & BODY_HAS_MASS != 0,
        mass: desc.mass,
        friction: desc.friction,
        restitution: desc.restitution,
        linear_damping: desc.linear_damping,
        angular_damping: desc.angular_damping,
        gravity_factor: desc.gravity_factor,
        allow_sleeping: desc.flags & BODY_ALLOW_SLEEPING != 0,
        continuous: desc.flags & BODY_CONTINUOUS != 0,
    };
    if config.has_mass && !desc.mass.is_finite() {
        return Err(Error::Invalid("body mass is not finite"));
    }
    Ok((packed_entity.0, packed_entity.1, config, key, pose))
}

fn parse_character_desc(desc: &AnchorPhysicsBody) -> Result<(u64, Entity, CharacterTuning, Vec3), Error> {
    if desc.struct_size < size_of::<AnchorPhysicsBody>() as u32 {
        return Err(Error::Invalid("physics body descriptor is truncated"));
    }
    let (packed_entity, entity) =
        packed(desc.entity_index, desc.entity_generation).ok_or(Error::Invalid("invalid entity"))?;
    if !finite3(desc.position) {
        return Err(Error::Invalid("character pose is not finite"));
    }
    if !desc.character_height.is_finite()
        || !desc.character_radius.is_finite()
        || desc.character_height <= 0.0
        || desc.character_radius <= 0.0
    {
        return Err(Error::Invalid("character tuning is not finite and positive"));
    }
    Ok((
        packed_entity,
        entity,
        CharacterTuning {
            height: desc.character_height,
            radius: desc.character_radius,
        },
        vec3(desc.position),
    ))
}

fn pose_of_body(world: &oxijolt::PhysicsWorld, body: oxijolt::BodyId) -> Result<Pose, Error> {
    let reference = world.body(body)?;
    Ok(Pose {
        translation: shape::scene_rvec3(reference.position()),
        rotation: shape::scene_quat(reference.rotation()),
    })
}

fn finite_vec3(value: Vec3) -> bool {
    value.is_finite()
}

impl Backend {
    pub(crate) fn new(
        config: &AnchorPhysicsWorldConfig,
        capacity: &AnchorPhysicsCapacity,
    ) -> Result<Self, Error> {
        let gravity = vec3(config.gravity);
        if !finite_vec3(gravity) {
            return Err(Error::Invalid("gravity is not finite"));
        }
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
            .enable_collision(prop_layer, static_prop_layer)
            .enable_collision(character_layer, static_prop_layer);

        let world_settings = oxijolt::WorldSettings::default()
            .gravity(shape::vec3(gravity))
            .layers(layers)
            .worker_threads(config.worker_threads.max(1));
        let mut world = oxijolt::PhysicsWorld::new(world_settings)?;
        world.set_event_settings(
            oxijolt::EventSettings::default().contacts(config.event_contacts != 0),
        );

        let hint = |value: u64| -> usize { value.min(1 << 20) as usize };
        let bodies = hint(capacity.bodies);
        let characters = hint(capacity.characters);
        let contacts = hint(capacity.contacts);
        Ok(Self {
            world,
            shapes: HashMap::new(),
            bodies: Vec::with_capacity(bodies),
            lookup: HashMap::with_capacity(bodies),
            cast_shapes: std::cell::RefCell::new(HashMap::new()),
            characters: Vec::with_capacity(characters),
            character_lookup: HashMap::with_capacity(characters),
            contacts: Vec::with_capacity(contacts),
            retired: Vec::new(),
            tick: Tick::ZERO,
            settings: BackendSettings {
                enabled: config.enabled != 0,
                event_contacts: config.event_contacts != 0,
                gravity,
            },
            queries: 0,
            steps: 0,
            overlap_entities: Vec::new(),
        })
    }

    fn remove_body_at(&mut self, index: usize) {
        let entry = self.bodies.remove(index);
        self.lookup.remove(&entry.entity.packed());
        self.retired.push((entry.body, entry.entity, 0));
        let _ = self.world.remove_body(entry.body);
        for (slot, entry) in self.bodies.iter().enumerate().skip(index) {
            self.lookup.insert(entry.entity.packed(), slot as u32);
        }
    }

    fn remove_character_at(&mut self, index: usize) {
        let entry = self.characters.remove(index);
        self.character_lookup.remove(&entry.entity.packed());
        let _ = self.world.remove_character(entry.id);
        for (slot, entry) in self.characters.iter().enumerate().skip(index) {
            self.character_lookup.insert(entry.entity.packed(), slot as u32);
        }
    }

    fn create_body(&mut self, packed_entity: u64, entity: Entity, config: RigidConfig, key: ShapeKey, pose: Pose) -> Result<(), Error> {
        if !pose.translation.is_finite() || !pose.rotation.is_finite() {
            return Err(Error::Invalid("body pose is not finite"));
        }
        let shape = match self.shapes.get(&key) {
            Some(shape) => shape,
            None => {
                let built = shape::build(&key)?;
                self.shapes.entry(key).or_insert(built)
            }
        };
        let mut settings = match config.motion {
            MotionType::Static => oxijolt::BodySettings::new_static(),
            MotionType::Kinematic => oxijolt::BodySettings::new_kinematic(),
            MotionType::Dynamic => oxijolt::BodySettings::new_dynamic(),
        }
        .position(shape::rvec3(pose.translation))
        .rotation(shape::quat(pose.rotation))
        .friction(config.friction)
        .restitution(config.restitution)
        .linear_damping(config.linear_damping)
        .angular_damping(config.angular_damping)
        .gravity_factor(config.gravity_factor)
        .allow_sleeping(config.allow_sleeping)
        .sensor(config.sensor)
        .object_layer(body_layer(&config))
        .user_data(packed_entity)
        .motion_quality(if config.continuous {
            oxijolt::MotionQuality::LinearCast
        } else {
            oxijolt::MotionQuality::Discrete
        });
        if config.has_mass {
            settings = settings.mass(config.mass);
        }
        let body = self.world.create_body(shape, &settings)?;
        let pose = pose_of_body(&self.world, body).unwrap_or(pose);
        self.lookup.insert(packed_entity, self.bodies.len() as u32);
        self.bodies.push(BackendBody {
            entity,
            body,
            key,
            config,
            last_pose: pose,
            previous_pose: pose,
            target: pose,
        });
        Ok(())
    }

    fn create_character(&mut self, packed_entity: u64, entity: Entity, tuning: CharacterTuning, feet: Vec3) -> Result<(), Error> {
        let id = character::create(&mut self.world, entity, &tuning, feet)?;
        let written = Pose {
            translation: feet,
            rotation: Quat::IDENTITY,
        };
        self.character_lookup
            .insert(packed_entity, self.characters.len() as u32);
        self.characters.push(CharacterEntry {
            entity,
            id,
            tuning,
            state: CharacterState::new(feet),
            previous: feet,
            last_pose: written,
            written,
        });
        Ok(())
    }

    pub(crate) fn reset_world(&mut self) {
        let bodies: Vec<oxijolt::BodyId> = self.bodies.drain(..).map(|entry| entry.body).collect();
        if self.world.remove_bodies(&bodies).is_err() {
            for body in bodies {
                let _ = self.world.remove_body(body);
            }
        }
        for entry in self.characters.drain(..) {
            let _ = self.world.remove_character(entry.id);
        }
        self.lookup.clear();
        self.character_lookup.clear();
        self.shapes.clear();
        self.cast_shapes.borrow_mut().clear();
        self.contacts.clear();
        self.retired.clear();
        self.tick = Tick::ZERO;
        self.queries = 0;
        self.steps = 0;
    }

    pub(crate) fn configure(&mut self, settings: &AnchorPhysicsSettings) -> Result<(), Error> {
        let gravity = vec3(settings.gravity);
        if !finite_vec3(gravity) {
            return Err(Error::Invalid("gravity is not finite"));
        }
        self.world.set_gravity(shape::vec3(gravity))?;
        self.settings.enabled = settings.enabled != 0;
        self.settings.gravity = gravity;
        let contacts = settings.event_contacts != 0;
        if contacts != self.settings.event_contacts {
            self.world
                .set_event_settings(oxijolt::EventSettings::default().contacts(contacts));
            self.settings.event_contacts = contacts;
        }
        Ok(())
    }

    pub(crate) fn apply_body_delta(
        &mut self,
        removals: &[u64],
        upserts: &[AnchorPhysicsBody],
    ) -> Result<(), Error> {
        for key in removals.iter().copied() {
            if let Some(slot) = self.lookup.get(&key).copied() {
                self.remove_body_at(slot as usize);
            }
            if let Some(slot) = self.character_lookup.get(&key).copied() {
                self.remove_character_at(slot as usize);
            }
        }
        for desc in upserts {
            let is_character = desc.flags & BODY_CHARACTER != 0;
            if is_character {
                let (key, entity, tuning, feet) = parse_character_desc(desc)?;
                if let Some(slot) = self.lookup.get(&key).copied() {
                    self.remove_body_at(slot as usize);
                }
                if let Some(slot) = self.character_lookup.get(&key).copied() {
                    if self.characters[slot as usize].tuning == tuning {
                        if let Ok(mut character) = self.world.character_mut(self.characters[slot as usize].id) {
                            let _ = character.set_position(shape::rvec3(feet));
                        }
                        let entry = &mut self.characters[slot as usize];
                        entry.state.position = feet;
                        entry.previous = feet;
                        entry.last_pose = Pose {
                            translation: feet,
                            rotation: Quat::IDENTITY,
                        };
                        entry.written = entry.last_pose;
                        continue;
                    }
                    self.remove_character_at(slot as usize);
                }
                self.create_character(key, entity, tuning, feet)?;
            } else {
                let (key, entity, config, shape_key, pose) = parse_body_desc(desc)?;
                if let Some(slot) = self.character_lookup.get(&key).copied() {
                    self.remove_character_at(slot as usize);
                }
                if let Some(slot) = self.lookup.get(&key).copied() {
                    let slot = slot as usize;
                    let same = self.bodies[slot].key == shape_key && self.bodies[slot].config == config;
                    if same {
                        if config.motion == MotionType::Kinematic {
                            self.bodies[slot].target = pose;
                        } else {
                            let body = self.bodies[slot].body;
                            if let Ok(mut handle) = self.world.body_mut(body) {
                                let _ = handle.set_position_and_rotation(
                                    shape::rvec3(pose.translation),
                                    shape::quat(pose.rotation),
                                    oxijolt::Activation::Activate,
                                );
                            }
                            self.bodies[slot].last_pose = pose;
                            self.bodies[slot].previous_pose = pose;
                        }
                        continue;
                    }
                    self.remove_body_at(slot);
                }
                self.create_body(key, entity, config, shape_key, pose)?;
            }
        }
        Ok(())
    }

    fn drive_kinematic(&mut self) {
        for entry in &mut self.bodies {
            if entry.config.motion != MotionType::Kinematic {
                continue;
            }
            let target = entry.target;
            let _ = self.world.body_mut(entry.body).and_then(|mut body| {
                body.move_kinematic(
                    shape::rvec3(target.translation),
                    shape::quat(target.rotation),
                    TICK_INTERVAL,
                )
            });
            entry.last_pose = target;
        }
    }

    fn update_characters(&mut self, commands: &[AnchorPhysicsCommand]) -> Result<(), Error> {
        for entry in self.characters.iter_mut() {
            let key = entry.entity.packed();
            let velocity = commands
                .iter()
                .rev()
                .find_map(|command| {
                    if command.kind == COMMAND_CHARACTER_VELOCITY
                        && raw_entity(command) == Some(key)
                    {
                        Some(vec3(command.vector))
                    } else {
                        None
                    }
                })
                .unwrap_or(Vec3::ZERO);
            character::update(&mut self.world, entry, velocity)?;
        }
        Ok(())
    }

    fn apply_body_commands(&mut self, commands: &[AnchorPhysicsCommand]) {
        for command in commands {
            let Some(key) = raw_entity(command) else {
                continue;
            };
            let Some(slot) = self.lookup.get(&key).copied() else {
                continue;
            };
            let Some(entry) = self.bodies.get(slot as usize) else {
                continue;
            };
            if entry.config.motion != MotionType::Dynamic {
                continue;
            }
            let body_id = entry.body;
            let Ok(mut body) = self.world.body_mut(body_id) else {
                continue;
            };
            match command.kind {
                COMMAND_IMPULSE => {
                    let impulse = vec3(command.vector);
                    if finite_vec3(impulse) {
                        let _ = body.add_impulse(shape::vec3(impulse));
                    }
                }
                COMMAND_IMPULSE_AT => {
                    let impulse = vec3(command.vector);
                    let point = vec3(command.point);
                    if finite_vec3(impulse) && finite_vec3(point) {
                        let _ = body.add_impulse_at_point(shape::vec3(impulse), shape::rvec3(point));
                    }
                }
                COMMAND_SET_LINEAR_VELOCITY => {
                    let velocity = vec3(command.vector);
                    if finite_vec3(velocity) {
                        let _ = body.set_linear_velocity(shape::vec3(velocity));
                    }
                }
                COMMAND_CHARACTER_VELOCITY => {}
                _ => {}
            }
        }
    }

    fn snapshot_previous(&mut self) {
        for entry in &mut self.bodies {
            if entry.config.motion != MotionType::Dynamic {
                continue;
            }
            if let Ok(pose) = pose_of_body(&self.world, entry.body) {
                entry.previous_pose = pose;
            }
        }
    }

    pub(crate) fn step(
        &mut self,
        tick: u64,
        commands: &[AnchorPhysicsCommand],
        out_poses: &mut [AnchorPhysicsPose],
        out_contacts: &mut [AnchorPhysicsContact],
    ) -> Result<StepOutput, Error> {
        let _span = profile::span!("physics step", profile::COLOR_PHYSICS);
        self.drive_kinematic();
        self.update_characters(commands)?;
        self.apply_body_commands(commands);
        self.snapshot_previous();
        let report = self.world.step(TICK_INTERVAL)?;
        debug_assert!(report.is_complete(), "physics step dropped work");
        self.drain_contacts();
        self.tick = Tick(tick).next();
        self.steps = self.steps.saturating_add(1);

        let mut pose_count = 0u32;
        let pose_capacity = out_poses.len() as u32;
        let mut write_pose = |pose: AnchorPhysicsPose| {
            if pose_count < pose_capacity {
                out_poses[pose_count as usize] = pose;
            }
            pose_count = pose_count.saturating_add(1);
        };
        for entry in &self.bodies {
            let current = pose_of_body(&self.world, entry.body).unwrap_or(entry.last_pose);
            let previous = entry.previous_pose;
            let velocity = self
                .world
                .body(entry.body)
                .map(|body| shape::scene_vec3(body.linear_velocity()))
                .unwrap_or(Vec3::ZERO);
            let (index, generation) = bits_entity(entry.entity);
            write_pose(AnchorPhysicsPose {
                struct_size: size_of::<AnchorPhysicsPose>() as u32,
                flags: 0,
                entity_index: index,
                entity_generation: generation,
                grounded: 0,
                motion: motion_raw(entry.config.motion),
                position: current.translation.to_array(),
                rotation: current.rotation.to_array(),
                previous_position: previous.translation.to_array(),
                previous_rotation: previous.rotation.to_array(),
                velocity: velocity.to_array(),
            });
        }
        for entry in &self.characters {
            let (index, generation) = bits_entity(entry.entity);
            write_pose(AnchorPhysicsPose {
                struct_size: size_of::<AnchorPhysicsPose>() as u32,
                flags: POSE_CHARACTER,
                entity_index: index,
                entity_generation: generation,
                grounded: u32::from(entry.state.on_ground),
                motion: MOTION_DYNAMIC,
                position: entry.state.position.to_array(),
                rotation: Quat::IDENTITY.to_array(),
                previous_position: entry.previous.to_array(),
                previous_rotation: Quat::IDENTITY.to_array(),
                velocity: entry.state.velocity.to_array(),
            });
        }

        let contact_count = self.contacts.len() as u32;
        let contact_capacity = out_contacts.len() as u32;
        for (slot, contact) in self.contacts.iter().enumerate() {
            if slot >= out_contacts.len() {
                break;
            }
            let (a_index, a_generation) = bits_entity(contact.a);
            let (b_index, b_generation) = bits_entity(contact.b);
            let mut flags = 0u32;
            if contact.began {
                flags |= CONTACT_BEGAN;
            }
            if contact.sensor {
                flags |= CONTACT_SENSOR;
            }
            out_contacts[slot] = AnchorPhysicsContact {
                struct_size: size_of::<AnchorPhysicsContact>() as u32,
                a_index,
                a_generation,
                b_index,
                b_generation,
                flags,
                tick,
            };
        }

        Ok(StepOutput {
            pose_count,
            contact_count,
            overflow: pose_count > pose_capacity || contact_count > contact_capacity,
        })
    }

    pub(crate) fn stats(&self, out: &mut AnchorPhysicsStats) {
        let active = self.bodies.iter().any(|entry| match entry.config.motion {
            MotionType::Dynamic => self
                .world
                .body(entry.body)
                .is_ok_and(|body| body.is_active()),
            MotionType::Kinematic => !entry.target.close_enough(&entry.last_pose),
            MotionType::Static => false,
        });
        *out = AnchorPhysicsStats {
            struct_size: size_of::<AnchorPhysicsStats>() as u32,
            bodies: self.bodies.len() as u32,
            characters: self.characters.len() as u32,
            contacts: self.contacts.len() as u32,
            shapes: self.shapes.len() as u32,
            active: u32::from(active),
            tick: self.tick.0,
            queries: self.queries,
            steps: self.steps,
        };
    }

    fn entity_of_body(&self, body: oxijolt::BodyId) -> Option<Entity> {
        let entity = match self.world.body(body) {
            Ok(reference) => Entity::unpacked(reference.user_data())?,
            Err(_) => self
                .retired
                .iter()
                .find(|(candidate, _, _)| *candidate == body)
                .map(|(_, entity, _)| *entity)?,
        };
        match self.lookup.get(&entity.packed()) {
            Some(slot) => (self.bodies.get(*slot as usize)?.body == body).then_some(entity),
            None => Some(entity),
        }
    }

    fn drain_contacts(&mut self) {
        self.contacts.clear();
        let events = self.world.take_events();
        for event in events.contacts {
            let (pair, began, sensor) = match event {
                oxijolt::ContactEvent::Added {
                    manifold, settings, ..
                } => (manifold.pair, true, settings.is_sensor()),
                oxijolt::ContactEvent::Removed(pair) => {
                    let sensor = self
                        .world
                        .body(pair.body1)
                        .is_ok_and(|body| body.is_sensor())
                        || self
                            .world
                            .body(pair.body2)
                            .is_ok_and(|body| body.is_sensor());
                    (pair, false, sensor)
                }
                oxijolt::ContactEvent::Persisted { .. } => continue,
            };
            let (Some(a), Some(b)) = (
                self.entity_of_body(pair.body1),
                self.entity_of_body(pair.body2),
            ) else {
                continue;
            };
            self.contacts.push(scene::Contact { a, b, began, sensor });
        }
        self.retired.retain_mut(|(_, _, age)| {
            *age += 1;
            *age < RETIRED_AGES
        });
        self.contacts.sort_unstable_by_key(|contact| {
            (
                contact.a.index(),
                contact.b.index(),
                !contact.began,
                contact.sensor,
            )
        });
        self.contacts.dedup();
    }

    fn body_pose(&self, entity: Entity) -> Option<(Pose, Vec3)> {
        let slot = *self.lookup.get(&entity.packed())? as usize;
        let entry = self.bodies.get(slot)?;
        let pose = pose_of_body(&self.world, entry.body).ok()?;
        let velocity = self
            .world
            .body(entry.body)
            .map(|body| shape::scene_vec3(body.linear_velocity()))
            .unwrap_or(Vec3::ZERO);
        Some((pose, velocity))
    }

    fn character_pose(&self, entity: Entity) -> Option<(CharacterState, Vec3)> {
        let slot = *self.character_lookup.get(&entity.packed())? as usize;
        let entry = self.characters.get(slot)?;
        let velocity = self
            .world
            .character(entry.id)
            .map(|character| shape::scene_vec3(character.linear_velocity()))
            .unwrap_or(entry.state.velocity);
        Some((entry.state, velocity))
    }

    pub(crate) fn query_batch(
        &mut self,
        requests: &[AnchorPhysicsQuery],
        out_hits: &mut [AnchorPhysicsHit],
    ) -> Result<QueryOutput, Error> {
        let mut total = 0u32;
        let capacity = out_hits.len() as u32;
        let push = |total: &mut u32, out_hits: &mut [AnchorPhysicsHit], hit: AnchorPhysicsHit| {
            if *total < capacity {
                out_hits[*total as usize] = hit;
            }
            *total = total.saturating_add(1);
        };
        for (request_index, request) in requests.iter().enumerate() {
            if request.struct_size < size_of::<AnchorPhysicsQuery>() as u32 {
                return Err(Error::Invalid("physics query is truncated"));
            }
            self.queries = self.queries.saturating_add(1);
            match request.kind {
                QUERY_RAYCAST => {
                    let hit = self.raycast_hit(request)?;
                    if let Some(hit) = hit {
                        let (index, generation) = bits_entity(hit.entity);
                        push(
                            &mut total,
                            out_hits,
                            AnchorPhysicsHit {
                                struct_size: size_of::<AnchorPhysicsHit>() as u32,
                                request_index: request_index as u32,
                                flags: HIT_FOUND,
                                entity_index: index,
                                entity_generation: generation,
                                point: hit.point.to_array(),
                                normal: hit.normal.to_array(),
                                distance: hit.distance,
                                ..AnchorPhysicsHit::default()
                            },
                        );
                    }
                }
                QUERY_SHAPE_CAST => {
                    let hit = self.shape_cast_hit(request)?;
                    if let Some(hit) = hit {
                        let (index, generation) = bits_entity(hit.entity);
                        push(
                            &mut total,
                            out_hits,
                            AnchorPhysicsHit {
                                struct_size: size_of::<AnchorPhysicsHit>() as u32,
                                request_index: request_index as u32,
                                flags: HIT_FOUND,
                                entity_index: index,
                                entity_generation: generation,
                                point: hit.point.to_array(),
                                normal: hit.normal.to_array(),
                                distance: hit.distance,
                                ..AnchorPhysicsHit::default()
                            },
                        );
                    }
                }
                QUERY_OVERLAP_SPHERE => {
                    let layer = layer_filter(request.layer)?;
                    if !finite3(request.origin) {
                        return Err(Error::Invalid("sphere center is not finite"));
                    }
                    if !(request.radius.is_finite() && request.radius > 0.0) {
                        return Err(Error::Invalid("sphere radius must be finite and positive"));
                    }
                    self.overlap_entities.clear();
                    let mut entities = std::mem::take(&mut self.overlap_entities);
                    entities.clear();
                    self.overlap_sphere_into(
                        vec3(request.origin),
                        request.radius,
                        layer,
                        request.include_characters != 0,
                        &mut entities,
                    )?;
                    for entity in entities.iter().copied() {
                        let (index, generation) = bits_entity(entity);
                        push(
                            &mut total,
                            out_hits,
                            AnchorPhysicsHit {
                                struct_size: size_of::<AnchorPhysicsHit>() as u32,
                                request_index: request_index as u32,
                                flags: HIT_FOUND,
                                entity_index: index,
                                entity_generation: generation,
                                ..AnchorPhysicsHit::default()
                            },
                        );
                    }
                    self.overlap_entities = entities;
                }
                QUERY_LINEAR_VELOCITY => {
                    let (entity_key, entity) =
                        packed(request.entity_index, request.entity_generation)
                            .ok_or(Error::Invalid("invalid entity"))?;
                    let _ = entity_key;
                    let velocity = if let Some(slot) = self.lookup.get(&entity.packed()).copied() {
                        let entry = self.bodies.get(slot as usize).ok_or(Error::Invalid("body missing"))?;
                        if entry.config.motion != MotionType::Dynamic {
                            None
                        } else {
                            Some(
                                self.world
                                    .body(entry.body)
                                    .map(|body| shape::scene_vec3(body.linear_velocity()))
                                    .unwrap_or(Vec3::ZERO),
                            )
                        }
                    } else if let Some(slot) = self.character_lookup.get(&entity.packed()).copied() {
                        let entry = self.characters.get(slot as usize).ok_or(Error::Invalid("character missing"))?;
                        Some(
                            self.world
                                .character(entry.id)
                                .map(|character| shape::scene_vec3(character.linear_velocity()))
                                .unwrap_or(entry.state.velocity),
                        )
                    } else {
                        None
                    };
                    if let Some(velocity) = velocity {
                        let (index, generation) = bits_entity(entity);
                        push(
                            &mut total,
                            out_hits,
                            AnchorPhysicsHit {
                                struct_size: size_of::<AnchorPhysicsHit>() as u32,
                                request_index: request_index as u32,
                                flags: HIT_FOUND,
                                entity_index: index,
                                entity_generation: generation,
                                velocity: velocity.to_array(),
                                ..AnchorPhysicsHit::default()
                            },
                        );
                    }
                }
                QUERY_POSE => {
                    let (_, entity) = packed(request.entity_index, request.entity_generation)
                        .ok_or(Error::Invalid("invalid entity"))?;
                    if let Some((pose, velocity)) = self.body_pose(entity) {
                        let (index, generation) = bits_entity(entity);
                        push(
                            &mut total,
                            out_hits,
                            AnchorPhysicsHit {
                                struct_size: size_of::<AnchorPhysicsHit>() as u32,
                                request_index: request_index as u32,
                                flags: HIT_FOUND,
                                entity_index: index,
                                entity_generation: generation,
                                position: pose.translation.to_array(),
                                rotation: pose.rotation.to_array(),
                                velocity: velocity.to_array(),
                                ..AnchorPhysicsHit::default()
                            },
                        );
                    } else if let Some((state, velocity)) = self.character_pose(entity) {
                        let (index, generation) = bits_entity(entity);
                        let flags = HIT_FOUND
                            | if state.on_ground { HIT_GROUNDED } else { 0 };
                        push(
                            &mut total,
                            out_hits,
                            AnchorPhysicsHit {
                                struct_size: size_of::<AnchorPhysicsHit>() as u32,
                                request_index: request_index as u32,
                                flags,
                                entity_index: index,
                                entity_generation: generation,
                                position: state.position.to_array(),
                                rotation: Quat::IDENTITY.to_array(),
                                velocity: velocity.to_array(),
                                ..AnchorPhysicsHit::default()
                            },
                        );
                    }
                }
                _ => return Err(Error::Invalid("unknown query kind")),
            }
        }
        Ok(QueryOutput {
            hit_count: total,
            overflow: total > capacity,
        })
    }

    fn raycast_hit(&self, request: &AnchorPhysicsQuery) -> Result<Option<scene::RayHit>, Error> {
        let origin = vec3(request.origin);
        let direction = vec3(request.direction);
        if !(finite_vec3(origin) && finite_vec3(direction)) {
            return Err(Error::Invalid("ray is not finite"));
        }
        if !(request.max_distance.is_finite() && request.max_distance > 0.0) {
            return Err(Error::Invalid("ray length must be finite and positive"));
        }
        let length = direction.length();
        if length <= f32::EPSILON {
            return Err(Error::Invalid("ray direction is zero"));
        }
        let layer = layer_filter(request.layer)?;
        let body = self.raycast_body(origin, direction, request.max_distance, layer)?;
        let mut nearest = body;
        if request.include_characters != 0 && (layer.is_none() || layer == Some(CollisionLayer::Character)) {
            let unit = direction / length;
            for entry in &self.characters {
                let Some(hit) = capsule_ray(entry, origin, unit, request.max_distance) else {
                    continue;
                };
                if nearest.is_none_or(|current| hit.distance < current.distance) {
                    nearest = Some(hit);
                }
            }
        }
        Ok(nearest)
    }

    fn raycast_body(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        layer: Option<CollisionLayer>,
    ) -> Result<Option<scene::RayHit>, Error> {
        let unit = direction / direction.length();
        let ray = oxijolt::RayCast::new(shape::rvec3(origin), shape::vec3(unit * max_distance));
        let mut filter = oxijolt::QueryFilter::new();
        if let Some(layers) = layers(layer) {
            filter = filter.object_layers(layers);
        }
        let Ok(hits) = self.world.cast_ray_all(&ray, &filter) else {
            return Ok(None);
        };
        Ok(hits.first().and_then(|hit| {
            Some(scene::RayHit {
                entity: self.entity_of_body(hit.body)?,
                point: shape::scene_rvec3(ray.point_at(hit.fraction)),
                normal: shape::scene_vec3(hit.normal),
                distance: hit.distance,
            })
        }))
    }

    fn shape_cast_hit(&self, request: &AnchorPhysicsQuery) -> Result<Option<scene::RayHit>, Error> {
        let origin = vec3(request.origin);
        let direction = vec3(request.direction);
        let rotation = quat(request.rotation);
        if !(origin.is_finite() && direction.is_finite()) || !rotation.is_finite() {
            return Err(Error::Invalid("shape cast is not finite"));
        }
        if !(request.max_distance.is_finite() && request.max_distance > 0.0) {
            return Err(Error::Invalid("shape cast distance must be finite and positive"));
        }
        let length = direction.length();
        if length <= f32::EPSILON {
            return Err(Error::Invalid("shape cast direction is zero"));
        }
        let unit = direction / length;
        let shape = shape_of_kind(request.shape_kind, request.shape_params)?;
        let key = ShapeKey::new(&shape, Vec3::ZERO, Quat::IDENTITY);
        let mut cache = self.cast_shapes.borrow_mut();
        if !cache.contains_key(&key) {
            let built = shape::build(&key)?;
            cache.insert(key, built);
        }
        let jolt_shape = cache
            .get(&key)
            .ok_or(Error::Invalid("shape cast shape is not resident"))?;
        let cast = oxijolt::ShapeCast::new(
            jolt_shape,
            shape::rvec3(origin),
            shape::quat(rotation),
            shape::vec3(unit * request.max_distance),
        );
        let layer = layer_filter(request.layer)?;
        let mut filter = oxijolt::QueryFilter::new();
        if let Some(layers) = layers(layer) {
            filter = filter.object_layers(layers);
        }
        let Ok(hit) = self.world.cast_shape(&cast, &filter) else {
            return Ok(None);
        };
        Ok(hit.and_then(|hit| {
            Some(scene::RayHit {
                entity: self.entity_of_body(hit.body)?,
                point: shape::scene_rvec3(hit.point),
                normal: shape::scene_vec3(hit.normal),
                distance: hit.distance,
            })
        }))
    }

    fn overlap_sphere_into(
        &self,
        center: Vec3,
        radius: f32,
        layer: Option<CollisionLayer>,
        include_characters: bool,
        out: &mut Vec<Entity>,
    ) -> Result<(), Error> {
        if !center.is_finite() {
            return Err(Error::Invalid("sphere center is not finite"));
        }
        if !(radius.is_finite() && radius > 0.0) {
            return Err(Error::Invalid("sphere radius must be finite and positive"));
        }
        let sphere = oxijolt::Shape::new_sphere(radius)?;
        let query =
            oxijolt::CollideShape::new(&sphere, shape::rvec3(center), shape::quat(Quat::IDENTITY));
        let mut filter = oxijolt::QueryFilter::new();
        if let Some(layers) = layers(layer) {
            filter = filter.object_layers(layers);
        }
        if let Ok(hits) = self.world.collide_shape(&query, &filter) {
            out.extend(hits.into_iter().filter_map(|hit| self.entity_of_body(hit.body)));
        }
        if include_characters && (layer.is_none() || layer == Some(CollisionLayer::Character)) {
            for entry in &self.characters {
                let (a, b, capsule_radius) = capsule_segment(entry);
                if point_segment_distance(center, a, b) <= radius + capsule_radius {
                    out.push(entry.entity);
                }
            }
        }
        out.sort_unstable_by_key(|entity| (entity.index(), entity.packed()));
        out.dedup();
        Ok(())
    }

}

fn capsule_segment(entry: &CharacterEntry) -> (Vec3, Vec3, f32) {
    let radius = entry.tuning.radius;
    let feet = entry.state.position;
    let a = feet + Vec3::Y * radius;
    let b = feet + Vec3::Y * (entry.tuning.height - radius);
    (a, b, radius)
}

fn point_segment_distance_squared(point: Vec3, a: Vec3, b: Vec3) -> f32 {
    let ab = b - a;
    let length_squared = ab.length_squared();
    if length_squared <= f32::EPSILON {
        return (point - a).length_squared();
    }
    let t = ((point - a).dot(ab) / length_squared).clamp(0.0, 1.0);
    (point - (a + ab * t)).length_squared()
}

fn point_segment_distance(point: Vec3, a: Vec3, b: Vec3) -> f32 {
    point_segment_distance_squared(point, a, b).sqrt()
}

fn ray_segment_closest(origin: Vec3, unit: Vec3, a: Vec3, b: Vec3) -> (f32, f32) {
    let segment = b - a;
    let e = segment.length_squared();
    if e <= f32::EPSILON {
        let t = (a - origin).dot(unit).max(0.0);
        return (t, (origin + unit * t - a).length_squared());
    }
    let r = origin - a;
    let c = unit.dot(r);
    let f = segment.dot(r);
    let b_dot = unit.dot(segment);
    let denominator = e - b_dot * b_dot;
    let mut u = if denominator.abs() > 1.0e-6 {
        ((f - b_dot * c) / denominator).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let t = (b_dot * u - c).max(0.0);
    if t > 0.0 {
        u = ((f + b_dot * t) / e).clamp(0.0, 1.0);
    }
    let closest = a + segment * u;
    let distance = (origin + unit * t - closest).length_squared();
    (t, distance)
}

fn capsule_ray(
    entry: &CharacterEntry,
    origin: Vec3,
    unit: Vec3,
    max_distance: f32,
) -> Option<scene::RayHit> {
    let (a, b, radius) = capsule_segment(entry);
    let (t, distance_squared) = ray_segment_closest(origin, unit, a, b);
    if distance_squared > radius * radius || t > max_distance {
        return None;
    }
    let half_chord = (radius * radius - distance_squared).sqrt();
    let entry_distance = (t - half_chord).clamp(0.0, max_distance);
    let segment = b - a;
    let length_squared = segment.length_squared();
    let u = if length_squared <= f32::EPSILON {
        0.0
    } else {
        ((origin + unit * entry_distance - a).dot(segment) / length_squared).clamp(0.0, 1.0)
    };
    let axis_point = a + segment * u;
    let mut normal = origin + unit * entry_distance - axis_point;
    let normal_length = normal.length();
    normal = if normal_length <= f32::EPSILON {
        -unit
    } else {
        normal / normal_length
    };
    Some(scene::RayHit {
        entity: entry.entity,
        point: origin + unit * entry_distance,
        normal,
        distance: entry_distance,
    })
}
