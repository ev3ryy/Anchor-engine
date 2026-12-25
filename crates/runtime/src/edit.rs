//! Editor-facing scene model: immutable snapshot, revision deltas and edit transactions.
//!
//! The editor never borrows the live ECS. It reads a [`SceneModel`] (built from the scene at a
//! revision) and writes [`EditCommand`] transactions that the runtime applies atomically.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;

use scene::{
    AssetId, Camera, Collider, ComponentId, Entity, FieldValue, MeshData, MeshRenderer, Model,
    Primitive, Quat, Scene, Vec3,
};

use crate::Runtime;
use crate::PlaybackState;

const HISTORY_LIMIT: usize = 64;
const PARALLEL: f32 = 1.0e-6;
const DEGENERATE: f32 = 1.0e-8;

#[derive(Clone, Debug, PartialEq)]
pub struct FieldModel {
    pub name: String,
    pub value: FieldValue,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComponentModel {
    pub key: String,
    pub version: u16,
    pub fields: Vec<FieldModel>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntityModel {
    pub entity: Entity,
    pub parent: Option<Entity>,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub components: Vec<ComponentModel>,
}

impl EntityModel {
    pub fn component(&self, key: &str) -> Option<&ComponentModel> {
        self.components.iter().find(|component| component.key == key)
    }

    pub fn field(&self, component: &str, field: &str) -> Option<&FieldValue> {
        self.component(component)?
            .fields
            .iter()
            .find(|field_model| field_model.name == field)
            .map(|field_model| &field_model.value)
    }

    pub fn name(&self) -> Option<&str> {
        match self.field("name", "value") {
            Some(FieldValue::String(name)) => Some(name.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SceneModel {
    pub revision: u64,
    pub world: u64,
    pub game_camera: Option<Entity>,
    pub entities: Vec<EntityModel>,
}

impl SceneModel {
    pub fn entity(&self, entity: Entity) -> Option<&EntityModel> {
        self.entities.iter().find(|model| model.entity == entity)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SceneChanges {
    pub revision: u64,
    pub world: u64,
    pub reset: bool,
    pub upserts: Vec<EntityModel>,
    pub removed: Vec<Entity>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EditCommand {
    Spawn {
        parent: Option<Entity>,
        name: Option<String>,
        translation: Vec3,
        rotation: Quat,
        scale: Vec3,
    },
    Despawn {
        entity: Entity,
    },
    Duplicate {
        entity: Entity,
    },
    SetParent {
        entity: Entity,
        parent: Option<Entity>,
    },
    SetTransform {
        entity: Entity,
        translation: Vec3,
        rotation: Quat,
        scale: Vec3,
    },
    SetName {
        entity: Entity,
        name: String,
    },
    SetField {
        entity: Entity,
        component: String,
        field: String,
        value: FieldValue,
    },
    AddComponent {
        entity: Entity,
        component: String,
    },
    RemoveComponent {
        entity: Entity,
        component: String,
    },
    SetGameCamera {
        entity: Option<Entity>,
    },
    /// Restores a snapshot returned as an undo token by an earlier [`EditResult`].
    RestoreSnapshot {
        token: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditResult {
    pub revision: u64,
    pub world: u64,
    pub changed: bool,
    pub created: Vec<Entity>,
    /// Snapshot token of the scene before this transaction; zero when nothing changed.
    pub undo_token: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EditError {
    Playing,
    RevisionMismatch { expected: u64, actual: u64 },
    StaleEntity,
    UnknownComponent(String),
    UnknownField(String),
    InvalidComponent(String),
    InvalidValue(String),
    Scene(scene::Error),
    Field(scene::FieldValueError),
    UnknownSnapshot,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Playing => write!(f, "edit: scene is not stopped"),
            Self::RevisionMismatch { expected, actual } => {
                write!(f, "edit: revision mismatch (expected {expected}, current {actual})")
            }
            Self::StaleEntity => write!(f, "edit: stale entity"),
            Self::UnknownComponent(name) => write!(f, "edit: unknown component {name}"),
            Self::UnknownField(name) => write!(f, "edit: unknown field {name}"),
            Self::InvalidComponent(name) => write!(f, "edit: component {name} cannot be created"),
            Self::InvalidValue(message) => write!(f, "edit: {message}"),
            Self::Scene(err) => write!(f, "edit: {err}"),
            Self::Field(err) => write!(f, "edit: {err}"),
            Self::UnknownSnapshot => write!(f, "edit: unknown snapshot token"),
        }
    }
}

impl std::error::Error for EditError {}

impl From<scene::Error> for EditError {
    fn from(value: scene::Error) -> Self {
        Self::Scene(value)
    }
}

impl From<scene::FieldValueError> for EditError {
    fn from(value: scene::FieldValueError) -> Self {
        Self::Field(value)
    }
}

struct UndoState {
    scene: Scene,
    game_camera: Option<Entity>,
}

pub struct EditState {
    pub revision: u64,
    pub world: u64,
    history: VecDeque<(u64, Vec<EntityModel>, Option<Entity>)>,
    undo_states: HashMap<u64, UndoState>,
    next_token: u64,
}

impl Default for EditState {
    fn default() -> Self {
        Self::new()
    }
}

impl EditState {
    pub fn new() -> Self {
        Self {
            revision: 1,
            world: 1,
            history: VecDeque::new(),
            undo_states: HashMap::new(),
            next_token: 1,
        }
    }

    pub fn reset_world(&mut self) {
        self.world = self.world.saturating_add(1).max(1);
        self.revision = self.revision.saturating_add(1).max(1);
        self.history.clear();
        self.undo_states.clear();
        self.next_token = 1;
    }

    fn remember_token(&mut self, scene: &Scene, game_camera: Option<Entity>) -> u64 {
        let token = self.next_token;
        self.next_token = self.next_token.saturating_add(1);
        self.undo_states.insert(
            token,
            UndoState {
                scene: scene.snapshot(),
                game_camera,
            },
        );
        token
    }
}

fn field_value(field: &'static scene::FieldSchema, value: FieldValue) -> FieldValue {
    if field.optional && !matches!(value, FieldValue::Option(_)) {
        FieldValue::Option(Some(Box::new(value)))
    } else {
        value
    }
}

pub fn build_entities(scene: &Scene) -> Vec<EntityModel> {
    let mut models = Vec::with_capacity(scene.len());
    for entity in scene.live_entities() {
        let Ok(local) = scene.local(entity) else {
            continue;
        };
        let parent = scene.parent(entity).ok().flatten();
        let mut components = Vec::new();
        let mask = scene.components(entity).unwrap_or(scene::ComponentMask::EMPTY);
        for id in mask.iter() {
            let Some(schema) = Scene::schema(id) else {
                continue;
            };
            let mut fields = Vec::new();
            for field in schema.fields {
                let Some(value) = scene.get_field(entity, id, field) else {
                    continue;
                };
                fields.push(FieldModel {
                    name: field.name.to_string(),
                    value: field_value(field, value),
                });
            }
            components.push(ComponentModel {
                key: schema.name.to_string(),
                version: schema.version,
                fields,
            });
        }
        models.push(EntityModel {
            entity,
            parent,
            translation: local.translation,
            rotation: local.rotation,
            scale: local.scale,
            components,
        });
    }
    models
}

pub fn build_model(scene: &Scene, revision: u64, world: u64, game_camera: Option<Entity>) -> SceneModel {
    SceneModel {
        revision,
        world,
        game_camera,
        entities: build_entities(scene),
    }
}

fn add_component_default(scene: &mut Scene, entity: Entity, id: ComponentId) -> Result<bool, EditError> {
    match id {
        ComponentId::Name => Ok(scene.insert(entity, scene::Name::new("Entity"))?.is_none()),
        ComponentId::Mesh => Ok(scene
            .insert(
                entity,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Cube),
                    material: scene::DEFAULT_MATERIAL,
                },
            )?
            .is_none()),
        ComponentId::Camera => Ok(scene
            .insert(
                entity,
                Camera {
                    fov_y: 60.0_f32.to_radians(),
                    near: 0.1,
                    far: 100.0,
                },
            )?
            .is_none()),
        ComponentId::Light => Ok(scene
            .insert(
                entity,
                scene::Light::Directional {
                    color: Vec3::ONE,
                    intensity: std::f32::consts::PI,
                },
            )?
            .is_none()),
        ComponentId::Environment => Ok(scene
            .insert(
                entity,
                scene::Environment {
                    sky: Vec3::new(0.12, 0.15, 0.22),
                    ground: Vec3::new(0.08, 0.06, 0.04),
                    ambient_intensity: 1.0,
                    skybox: None,
                    skybox_intensity: 1.0,
                    skybox_rotation: 0.0,
                },
            )?
            .is_none()),
        ComponentId::Collider => Ok(scene.insert(entity, Collider::default())?.is_none()),
        ComponentId::RigidBody => Ok(scene.insert(entity, scene::RigidBody::default())?.is_none()),
        ComponentId::Character => Ok(scene.insert(entity, scene::Character::default())?.is_none()),
        ComponentId::Script => Ok(scene
            .insert(
                entity,
                scene::Script {
                    module: String::new(),
                },
            )?
            .is_none()),
        _ => scene
            .insert_default(entity, id)
            .map_err(EditError::from),
    }
}

fn duplicate_tree(scene: &mut Scene, entity: Entity, parent: Option<Entity>) -> Result<Option<Entity>, EditError> {
    let Ok(local) = scene.local(entity) else {
        return Ok(None);
    };
    let copy = match parent {
        Some(parent) => match scene.spawn_child(parent) {
            Ok(copy) => copy,
            Err(_) => return Ok(None),
        },
        None => scene.spawn(),
    };
    let _ = scene.set_local_position(copy, local.translation);
    let _ = scene.set_local_rotation(copy, local.rotation);
    let _ = scene.set_local_scale(copy, local.scale);
    if let Ok(mask) = scene.components(entity) {
        let ids: Vec<_> = mask.iter().collect();
        for id in ids {
            scene.copy_component(entity, copy, id);
        }
    }
    let children: Vec<_> = scene
        .children(entity)
        .map(|children| children.collect())
        .unwrap_or_default();
    for child in children {
        duplicate_tree(scene, child, Some(copy))?;
    }
    Ok(Some(copy))
}

fn apply_command(
    scene: &mut Scene,
    game_camera: &mut Option<Entity>,
    command: &EditCommand,
    created: &mut Vec<Entity>,
) -> Result<bool, EditError> {
    match command {
        EditCommand::Spawn {
            parent,
            name,
            translation,
            rotation,
            scale,
        } => {
            if !translation.is_finite() || !rotation.is_finite() || !scale.is_finite() {
                return Err(EditError::InvalidValue("non-finite transform".to_string()));
            }
            let entity = match parent {
                Some(parent) => scene.spawn_child(*parent)?,
                None => scene.spawn(),
            };
            scene.set_local_position(entity, *translation)?;
            scene.set_local_rotation(entity, *rotation)?;
            scene.set_local_scale(entity, *scale)?;
            if let Some(name) = name {
                scene.insert(entity, scene::Name::new(name.clone()))?;
            }
            created.push(entity);
            Ok(true)
        }
        EditCommand::Despawn { entity } => {
            scene.despawn(*entity)?;
            if *game_camera == Some(*entity) {
                *game_camera = None;
            }
            Ok(true)
        }
        EditCommand::Duplicate { entity } => {
            let parent = scene.parent(*entity)?;
            let copy = duplicate_tree(scene, *entity, parent)?;
            if let Some(copy) = copy {
                created.push(copy);
                Ok(true)
            } else {
                Ok(false)
            }
        }
        EditCommand::SetParent { entity, parent } => {
            let previous = scene.parent(*entity)?;
            if previous == *parent {
                return Ok(false);
            }
            scene.set_parent(*entity, *parent)?;
            Ok(true)
        }
        EditCommand::SetTransform {
            entity,
            translation,
            rotation,
            scale,
        } => {
            if !translation.is_finite() || !rotation.is_finite() || !scale.is_finite() {
                return Err(EditError::InvalidValue("non-finite transform".to_string()));
            }
            let local = scene.local(*entity)?;
            let changed = local.translation != *translation
                || local.rotation != *rotation
                || local.scale != *scale;
            if !changed {
                return Ok(false);
            }
            scene.set_local_position(*entity, *translation)?;
            scene.set_local_rotation(*entity, *rotation)?;
            scene.set_local_scale(*entity, *scale)?;
            Ok(true)
        }
        EditCommand::SetName { entity, name } => {
            let current = scene.get::<scene::Name>(*entity)?.map(|name| name.as_str().to_string());
            if current.as_deref() == Some(name.as_str()) {
                return Ok(false);
            }
            scene.insert(*entity, scene::Name::new(name.clone()))?;
            Ok(true)
        }
        EditCommand::SetField {
            entity,
            component,
            field,
            value,
        } => {
            let id = scene::with_registry(|registry| registry.id_named(component))
                .ok_or_else(|| EditError::UnknownComponent(component.clone()))?;
            let schema = Scene::schema(id)
                .ok_or_else(|| EditError::UnknownComponent(component.clone()))?;
            let field_schema = schema
                .field(field)
                .ok_or_else(|| EditError::UnknownField(field.clone()))?;
            let previous = scene.get_field(*entity, id, field_schema);
            let next = field_value(field_schema, value.clone());
            if previous.as_ref() == Some(&next) {
                return Ok(false);
            }
            scene.set_field(*entity, id, field_schema, &next)?;
            Ok(true)
        }
        EditCommand::AddComponent { entity, component } => {
            let id = scene::with_registry(|registry| registry.id_named(component))
                .ok_or_else(|| EditError::UnknownComponent(component.clone()))?;
            let created_component = add_component_default(scene, *entity, id)?;
            if !created_component {
                return Ok(false);
            }
            Ok(true)
        }
        EditCommand::RemoveComponent { entity, component } => {
            let id = scene::with_registry(|registry| registry.id_named(component))
                .ok_or_else(|| EditError::UnknownComponent(component.clone()))?;
            if !scene.contains(*entity, id)? {
                return Ok(false);
            }
            scene.remove_id(*entity, id)?;
            Ok(true)
        }
        EditCommand::SetGameCamera { entity } => {
            if let Some(entity) = entity {
                scene.local(*entity)?;
            }
            if *game_camera == *entity {
                return Ok(false);
            }
            *game_camera = *entity;
            Ok(true)
        }
        EditCommand::RestoreSnapshot { token } => {
            // Restoring is handled by the caller; this branch is unreachable there.
            let _ = token;
            Err(EditError::UnknownSnapshot)
        }
    }
}

impl<P: game::Project> Runtime<P> {
    /// Service-style alias for [`Self::scene_model`].
    pub fn read_snapshot(&mut self) -> SceneModel {
        self.scene_model()
    }

    /// Service-style alias for [`Self::scene_changes`].
    pub fn read_changes(&mut self, since_revision: u64) -> SceneChanges {
        self.scene_changes(since_revision)
    }

    /// Service-style alias for [`Self::apply_edit_commands`].
    pub fn apply_edits(
        &mut self,
        expected_revision: u64,
        commands: &[EditCommand],
    ) -> Result<EditResult, EditError> {
        self.apply_edit_commands(expected_revision, commands)
    }

    pub fn scene_model(&mut self) -> SceneModel {
        self.scene.update();
        build_model(
            &self.scene,
            self.edit_state.revision,
            self.edit_state.world,
            self.game_camera,
        )
    }

    pub fn scene_changes(&mut self, since_revision: u64) -> SceneChanges {
        self.scene.update();
        let revision = self.edit_state.revision;
        let world = self.edit_state.world;
        if since_revision == revision {
            return SceneChanges {
                revision,
                world,
                reset: false,
                upserts: Vec::new(),
                removed: Vec::new(),
            };
        }
        let Some((_, previous, _)) = self
            .edit_state
            .history
            .iter()
            .find(|(stored, _, _)| *stored == since_revision)
        else {
            return SceneChanges {
                revision,
                world,
                reset: true,
                upserts: build_entities(&self.scene),
                removed: Vec::new(),
            };
        };
        let current = build_entities(&self.scene);
        let mut previous_by_key: BTreeMap<u64, &EntityModel> = BTreeMap::new();
        for model in previous {
            previous_by_key.insert(model.entity.packed(), model);
        }
        let mut current_keys = BTreeMap::new();
        let mut upserts = Vec::new();
        for model in &current {
            current_keys.insert(model.entity.packed(), model.entity);
            match previous_by_key.get(&model.entity.packed()) {
                Some(old) if *old == model => {}
                _ => upserts.push(model.clone()),
            }
        }
        let removed = previous
            .iter()
            .filter(|model| !current_keys.contains_key(&model.entity.packed()))
            .map(|model| model.entity)
            .collect();
        SceneChanges {
            revision,
            world,
            reset: false,
            upserts,
            removed,
        }
    }

    pub fn apply_edit_commands(
        &mut self,
        expected_revision: u64,
        commands: &[EditCommand],
    ) -> Result<EditResult, EditError> {
        if self.playback.state != PlaybackState::Stopped {
            return Err(EditError::Playing);
        }
        if expected_revision != self.edit_state.revision {
            return Err(EditError::RevisionMismatch {
                expected: expected_revision,
                actual: self.edit_state.revision,
            });
        }
        let before_scene = self.scene.snapshot();
        let before_camera = self.game_camera;
        let mut restored_from_token = false;
        let mut changed = false;
        let mut created = Vec::new();
        for command in commands {
            if let EditCommand::RestoreSnapshot { token } = command {
                let Some(state) = self.edit_state.undo_states.remove(token) else {
                    self.scene.restore(before_scene);
                    self.game_camera = before_camera;
                    return Err(EditError::UnknownSnapshot);
                };
                self.scene.restore(state.scene);
                self.game_camera = state.game_camera;
                restored_from_token = true;
                changed = true;
                continue;
            }
            match apply_command(&mut self.scene, &mut self.game_camera, command, &mut created) {
                Ok(did_change) => changed |= did_change,
                Err(err) => {
                    self.scene.restore(before_scene);
                    self.game_camera = before_camera;
                    return Err(err);
                }
            }
        }
        if !changed {
            return Ok(EditResult {
                revision: self.edit_state.revision,
                world: self.edit_state.world,
                changed: false,
                created,
                undo_token: 0,
            });
        }
        let undo_token = self
            .edit_state
            .remember_token(&before_scene, before_camera);
        let _ = restored_from_token;
        self.scene.update();
        if let Some(physics) = self.physics.as_mut() {
            physics.clear();
            physics.sync(&self.scene);
        }
        self.edit_state.revision = self.edit_state.revision.saturating_add(1).max(1);
        self.remember_scene_revision();
        Ok(EditResult {
            revision: self.edit_state.revision,
            world: self.edit_state.world,
            changed: true,
            created,
            undo_token,
        })
    }

    pub(crate) fn remember_scene_revision(&mut self) {
        let revision = self.edit_state.revision;
        let entities = build_entities(&self.scene);
        let camera = self.game_camera;
        self.edit_state
            .history
            .retain(|(stored, _, _)| *stored != revision);
        self.edit_state.history.push_back((revision, entities, camera));
        while self.edit_state.history.len() > HISTORY_LIMIT {
            self.edit_state.history.pop_front();
        }
    }

    pub(crate) fn reset_scene_revision_world(&mut self) {
        self.edit_state.reset_world();
        self.scene.update();
        self.remember_scene_revision();
    }

    pub(crate) fn remember_scene_change(&mut self) {
        self.edit_state.revision = self.edit_state.revision.saturating_add(1).max(1);
        // A playing frame mutates the scene every frame. Keeping a full model snapshot per
        // frame costs one model build and one history copy for every entity; a caller that wants
        // the playing state reads a fresh snapshot instead. Old stopped-edit revisions are no
        // longer reachable once the world moves, so drop them as well.
        self.edit_state.history.clear();
    }

    /// Closest mesh hit under a world-space ray, using primitive CPU geometry and the asset
    /// modules' CPU mesh data. Returns the entity and the hit distance.
    pub fn pick_ray(&mut self, origin: Vec3, direction: Vec3, max_distance: f32) -> Option<(Entity, f32)> {
        if !origin.is_finite() || !direction.is_finite() || !max_distance.is_finite() {
            return None;
        }
        let length_squared = direction.length_squared();
        if length_squared < DEGENERATE || max_distance <= 0.0 {
            return None;
        }
        let direction = direction / length_squared.sqrt();
        self.scene.update();
        let draws: Vec<(Entity, scene::Mat4, Model)> = self
            .scene
            .iter::<MeshRenderer>()
            .filter_map(|(entity, mesh)| {
                self.scene
                    .world(entity)
                    .ok()
                    .map(|world| (entity, world, mesh.model))
            })
            .collect();
        let mut best: Option<(f32, Entity)> = None;
        for (entity, world, model) in draws {
            let distance = match model {
                Model::Primitive(primitive) => {
                    #[cfg(feature = "render")]
                    {
                        if primitive_mesh(primitive).is_none() {
                            continue;
                        }
                        distance_to_primitive(origin, direction, world, primitive)
                    }
                    #[cfg(not(feature = "render"))]
                    {
                        let _ = primitive;
                        continue;
                    }
                }
                Model::Mesh(id) => {
                    let Some(data) = self.mesh_data(id) else {
                        continue;
                    };
                    distance_to_mesh(origin, direction, world, data)
                }
            };
            let Some(distance) = distance else {
                continue;
            };
            if distance <= max_distance && best.is_none_or(|(nearest, _)| distance < nearest) {
                best = Some((distance, entity));
            }
        }
        best.map(|(distance, entity)| (entity, distance))
    }

    fn mesh_data(&mut self, id: AssetId) -> Option<&MeshData> {
        if !self.mesh_cache.contains_key(&id) {
            let parsed = self.load_mesh_data(id)?;
            self.mesh_cache.insert(id, parsed);
        }
        self.mesh_cache.get(&id)
    }

    fn load_mesh_data(&self, id: AssetId) -> Option<MeshData> {
        if let Some(service) = self.asset.as_ref()
            && let Some(generation) = self.asset_generations.get(&id).copied()
            && let Ok((lease, data, len)) = service.acquire_raw(id, generation)
        {
            let result = if len == 0 || data.is_null() || len > isize::MAX as usize {
                None
            } else {
                // SAFETY: the lease keeps the generation bytes alive through parse_mesh.
                let bytes = unsafe { std::slice::from_raw_parts(data, len) };
                asset::parse_mesh(bytes).ok()
            };
            let _ = service.release_raw(lease);
            if result.is_some() {
                return result;
            }
        }
        let path = self.mesh_paths.get(&id)?;
        asset::read_mesh(path).ok()
    }
}

#[cfg(feature = "render")]
fn primitive_mesh(primitive: Primitive) -> Option<&'static render::primitive::CpuMesh> {
    static MESHES: std::sync::OnceLock<[render::primitive::CpuMesh; 7]> = std::sync::OnceLock::new();
    let all = MESHES.get_or_init(|| {
        std::array::from_fn(|kind| {
            render::primitive::build(Primitive::from_kind(kind as u32).expect("primitive kind"))
        })
    });
    all.get(primitive.kind() as usize)
}

#[cfg(feature = "render")]
fn distance_to_primitive(
    origin: Vec3,
    direction: Vec3,
    world: scene::Mat4,
    primitive: Primitive,
) -> Option<f32> {
    let mesh = primitive_mesh(primitive)?;
    if world.determinant().abs() < DEGENERATE {
        return None;
    }
    let inverse = world.inverse();
    let local_origin = inverse.transform_point3(origin);
    let local_direction = inverse.transform_vector3(direction);
    if !local_origin.is_finite()
        || !local_direction.is_finite()
        || local_direction.length_squared() < DEGENERATE
    {
        return None;
    }
    let mut nearest: Option<f32> = None;
    for triangle in mesh.indices.chunks_exact(3) {
        let Some(&a) = mesh.vertices.get(triangle[0] as usize) else {
            continue;
        };
        let Some(&b) = mesh.vertices.get(triangle[1] as usize) else {
            continue;
        };
        let Some(&c) = mesh.vertices.get(triangle[2] as usize) else {
            continue;
        };
        let v0 = Vec3::from(a.position);
        let v1 = Vec3::from(b.position);
        let v2 = Vec3::from(c.position);
        let Some(distance) = ray_triangle(local_origin, local_direction, v0, v1, v2) else {
            continue;
        };
        if nearest.is_none_or(|current| distance < current) {
            nearest = Some(distance);
        }
    }
    nearest
}

fn distance_to_mesh(
    origin: Vec3,
    direction: Vec3,
    world: scene::Mat4,
    mesh: &MeshData,
) -> Option<f32> {
    if world.determinant().abs() < DEGENERATE {
        return None;
    }
    let low = Vec3::from(mesh.aabb.min);
    let high = Vec3::from(mesh.aabb.max);
    let mut world_low = Vec3::splat(f32::INFINITY);
    let mut world_high = Vec3::splat(f32::NEG_INFINITY);
    for corner in [
        Vec3::new(low.x, low.y, low.z),
        Vec3::new(high.x, low.y, low.z),
        Vec3::new(low.x, high.y, low.z),
        Vec3::new(high.x, high.y, low.z),
        Vec3::new(low.x, low.y, high.z),
        Vec3::new(high.x, low.y, high.z),
        Vec3::new(low.x, high.y, high.z),
        Vec3::new(high.x, high.y, high.z),
    ] {
        let point = world.transform_point3(corner);
        if !point.is_finite() {
            return None;
        }
        world_low = world_low.min(point);
        world_high = world_high.max(point);
    }
    if !ray_aabb(origin, direction, world_low, world_high) {
        return None;
    }
    let inverse = world.inverse();
    let local_origin = inverse.transform_point3(origin);
    let local_direction = inverse.transform_vector3(direction);
    if !local_origin.is_finite()
        || !local_direction.is_finite()
        || local_direction.length_squared() < DEGENERATE
    {
        return None;
    }
    let mut nearest: Option<f32> = None;
    for triangle in mesh.indices.chunks_exact(3) {
        let Some(vertex0) = mesh.vertices.get(triangle[0] as usize) else {
            continue;
        };
        let Some(vertex1) = mesh.vertices.get(triangle[1] as usize) else {
            continue;
        };
        let Some(vertex2) = mesh.vertices.get(triangle[2] as usize) else {
            continue;
        };
        let v0 = Vec3::from(vertex0.position);
        let v1 = Vec3::from(vertex1.position);
        let v2 = Vec3::from(vertex2.position);
        let Some(distance) = ray_triangle(local_origin, local_direction, v0, v1, v2) else {
            continue;
        };
        if nearest.is_none_or(|current| distance < current) {
            nearest = Some(distance);
        }
    }
    nearest
}

fn ray_aabb(origin: Vec3, direction: Vec3, min: Vec3, max: Vec3) -> bool {
    let mut enter: f32 = 0.0;
    let mut exit: f32 = f32::INFINITY;
    for axis in 0..3 {
        let origin = origin[axis];
        let direction = direction[axis];
        if direction.abs() < PARALLEL {
            if origin < min[axis] || origin > max[axis] {
                return false;
            }
            continue;
        }
        let inv = 1.0 / direction;
        let mut near = (min[axis] - origin) * inv;
        let mut far = (max[axis] - origin) * inv;
        if near > far {
            std::mem::swap(&mut near, &mut far);
        }
        enter = enter.max(near);
        exit = exit.min(far);
        if enter > exit {
            return false;
        }
    }
    exit > 0.0
}

fn ray_triangle(origin: Vec3, direction: Vec3, v0: Vec3, v1: Vec3, v2: Vec3) -> Option<f32> {
    let edge1 = v1 - v0;
    let edge2 = v2 - v0;
    let p = direction.cross(edge2);
    let det = edge1.dot(p);
    if det.abs() < PARALLEL {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = origin - v0;
    let u = tvec.dot(p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = tvec.cross(edge1);
    let v = direction.dot(q) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let distance = edge2.dot(q) * inv_det;
    (distance > 0.0).then_some(distance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_matches_scene_entities_and_components() {
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .set_local_position(entity, Vec3::new(1.0, 2.0, 3.0))
            .unwrap();
        scene.insert(entity, scene::Name::new("Cube")).unwrap();
        scene
            .insert(
                entity,
                MeshRenderer {
                    model: Model::Primitive(Primitive::Cube),
                    material: scene::DEFAULT_MATERIAL,
                },
            )
            .unwrap();
        let model = build_model(&scene, 1, 1, Some(entity));
        assert_eq!(model.entities.len(), 1);
        assert_eq!(model.entities[0].name(), Some("Cube"));
        assert_eq!(model.entities[0].translation, Vec3::new(1.0, 2.0, 3.0));
        assert!(model.entities[0].component("mesh").is_some());
        assert_eq!(model.game_camera, Some(entity));
    }
}
