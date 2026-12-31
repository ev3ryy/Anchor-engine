pub mod component;
pub mod cooked;
pub mod prefab;
pub mod values;

mod column;
mod commands;
mod components;
mod entity;
mod hierarchy;
mod mesh;
mod query;
mod tick;
mod transform;

pub use column::{Column, ErasedColumn, InsertError};
pub use commands::{CommandBuffer, ComponentValue, Spawn};
pub use component::query::{Element, QueryMut, ReadElement, ReadQuery};
pub use component::{
    Component, ComponentId, ComponentKey, ComponentMask, ComponentMaskIter, ComponentSchema, Field,
    FieldKind, FieldSchema, FieldValue, FieldValueError, Mut, Registry, SchemaError, id_of,
    register_engine_components, with_registry, with_registry_mut,
};
pub use components::{
    Animator, AnimatorLoop, AnimatorRootMotion, AnimatorStatus, AssetId, AudioBus, AudioListener,
    AudioSource, Camera, Character, Collider, ColliderShape, CollisionLayer, DEFAULT_MATERIAL,
    Draw, Environment, Extract, ExtractedCamera, ExtractedEnvironment, ExtractedLight,
    JointAttachment, Light, MaterialRef, MeshRenderer, Model, MotionType, Name, ParticleEmitter,
    Primitive, RigidBody, Script,
};
pub use entity::{Entity, Error};
pub use glam::{Mat2, Mat4, Quat, Vec2, Vec3, Vec4};
pub use mesh::{Aabb, MeshData, MeshSkin, MeshVertex, SkinVertex};
pub use prefab::{Prefab, PrefabNode};
pub use query::{Contact, RayHit};
pub use scene_macros::Component;
pub use tick::TickAccess;
pub use transform::{Transform, world_scale};

use components::basis;
use entity::{NONE, next_generation};
use hierarchy::Hierarchy;
use transform::local_matrix;

#[cfg(test)]
mod tests;

/// How many removal epochs [`Scene::removed_since`] retains.
const REMOVED_HISTORY: u64 = 4096;

pub struct Scene {
    generations: Vec<u32>,
    live: Vec<bool>,
    free: Vec<u32>,
    sparse: Vec<u32>,
    dense_to_slot: Vec<u32>,
    local: Vec<Transform>,
    world: Vec<Mat4>,
    parent_dense: Vec<u32>,
    hierarchy: Hierarchy,
    masks: Vec<ComponentMask>,
    columns: Vec<Option<Box<dyn ErasedColumn>>>,
    /// Epoch a [`Mut`] write stamps; advanced by [`Scene::begin_epoch`].
    change_tick: u64,
    /// `(component, entity, epoch)` for each removal, bounded by [`REMOVED_HISTORY`].
    removed_log: Vec<(ComponentId, Entity, u64)>,
    /// Monotonic creation order, deterministic regardless of slot reuse.
    spawn_seq: Vec<u64>,
    next_spawn_seq: u64,
    /// Per-slot flag: the entity's local transform changed since its world matrix was computed.
    dirty_local: Vec<bool>,
    /// Lowest dense slot whose world matrix may be stale, for the incremental propagate.
    dirty_tail: u32,
    dense_scratch: Vec<u32>,
    local_scratch: Vec<Transform>,
    parent_scratch: Vec<u32>,
    order_scratch: Vec<u32>,
    structure_dirty: bool,
    transforms_dirty: bool,
}

impl Scene {
    pub fn new() -> Self {
        Self {
            generations: Vec::new(),
            live: Vec::new(),
            free: Vec::new(),
            sparse: Vec::new(),
            dense_to_slot: Vec::new(),
            local: Vec::new(),
            world: Vec::new(),
            parent_dense: Vec::new(),
            hierarchy: Hierarchy::new(),
            masks: Vec::new(),
            columns: Vec::new(),
            change_tick: 1,
            removed_log: Vec::new(),
            spawn_seq: Vec::new(),
            next_spawn_seq: 0,
            dirty_local: Vec::new(),
            dirty_tail: NONE,
            dense_scratch: Vec::new(),
            local_scratch: Vec::new(),
            parent_scratch: Vec::new(),
            order_scratch: Vec::new(),
            structure_dirty: false,
            transforms_dirty: false,
        }
    }

    /// Pre-sizes the scene for `entities` entities and `columns` component types.
    pub fn with_capacity(entities: usize, columns: usize) -> Self {
        let mut scene = Self::new();
        scene.generations.reserve(entities);
        scene.live.reserve(entities);
        scene.sparse.reserve(entities);
        scene.dense_to_slot.reserve(entities);
        scene.local.reserve(entities);
        scene.world.reserve(entities);
        scene.parent_dense.reserve(entities);
        scene.masks.reserve(entities);
        scene.spawn_seq.reserve(entities);
        scene.columns.reserve(columns);
        scene
    }

    pub fn spawn(&mut self) -> Entity {
        let slot = self.alloc_slot();
        let entity = self.activate(slot);
        self.hierarchy.link_root(slot);
        entity
    }

    pub fn spawn_child(&mut self, parent: Entity) -> Result<Entity, Error> {
        let parent_slot = self.slot(parent)? as u32;
        let slot = self.alloc_slot();
        let entity = self.activate(slot);
        self.hierarchy.link_child(parent_slot, slot);
        Ok(entity)
    }

    pub fn despawn(&mut self, entity: Entity) -> Result<Vec<Entity>, Error> {
        let root = self.slot(entity)? as u32;
        let slots = self.hierarchy.subtree(root);
        self.hierarchy.unlink(root);
        let mut destroyed = Vec::with_capacity(slots.len());
        for slot in slots {
            let generation = self.generations[slot as usize];
            let entity = Entity::new(slot, generation);
            self.clear_components(entity);
            destroyed.push(entity);
            self.generations[slot as usize] = next_generation(generation);
            self.live[slot as usize] = false;
            self.hierarchy.clear_slot(slot);
            self.swap_remove_dense(slot);
            self.free.push(slot);
        }
        self.structure_dirty = true;
        self.transforms_dirty = true;
        Ok(destroyed)
    }

    pub fn set_parent(&mut self, entity: Entity, parent: Option<Entity>) -> Result<(), Error> {
        let slot = self.slot(entity)? as u32;
        let parent_slot = match parent {
            Some(parent) => Some(self.slot(parent)? as u32),
            None => None,
        };
        if parent_slot == Some(slot)
            || parent_slot.is_some_and(|parent| self.hierarchy.reaches(parent, slot))
        {
            return Err(Error::Cycle);
        }
        let next = parent_slot.unwrap_or(NONE);
        if self.hierarchy.parent_of(slot) == next {
            return Ok(());
        }
        self.hierarchy.unlink(slot);
        match parent_slot {
            Some(parent_slot) => self.hierarchy.link_child(parent_slot, slot),
            None => self.hierarchy.link_root(slot),
        }
        self.structure_dirty = true;
        self.transforms_dirty = true;
        Ok(())
    }

    /// Places `entity` just before `before` under `before`'s parent.
    // Not scriptable: sibling order is editor presentation; scripts append through `set_parent`.
    pub fn set_parent_before(&mut self, entity: Entity, before: Entity) -> Result<(), Error> {
        self.set_sibling_position(entity, before, false)
    }

    /// Places `entity` just after `after` under `after`'s parent.
    // Not scriptable: sibling order is editor presentation; scripts append through `set_parent`.
    pub fn set_parent_after(&mut self, entity: Entity, after: Entity) -> Result<(), Error> {
        self.set_sibling_position(entity, after, true)
    }

    fn set_sibling_position(
        &mut self,
        entity: Entity,
        anchor: Entity,
        after: bool,
    ) -> Result<(), Error> {
        let slot = self.slot(entity)? as u32;
        let anchor_slot = self.slot(anchor)? as u32;
        if slot == anchor_slot {
            return Ok(());
        }
        let parent_slot = self.hierarchy.parent_of(anchor_slot);
        if parent_slot == slot || (parent_slot != NONE && self.hierarchy.reaches(parent_slot, slot))
        {
            return Err(Error::Cycle);
        }
        self.hierarchy.unlink(slot);
        let before_slot = if after {
            self.hierarchy.next_sibling_of(anchor_slot)
        } else {
            anchor_slot
        };
        if parent_slot == NONE {
            self.hierarchy.link_root_before(slot, before_slot);
        } else {
            self.hierarchy
                .link_child_before(parent_slot, slot, before_slot);
        }
        self.structure_dirty = true;
        self.transforms_dirty = true;
        Ok(())
    }

    pub fn parent(&self, entity: Entity) -> Result<Option<Entity>, Error> {
        let slot = self.slot(entity)? as u32;
        let parent = self.hierarchy.parent_of(slot);
        if parent == NONE {
            Ok(None)
        } else {
            Ok(Some(self.entity_at(parent)))
        }
    }

    pub fn children(&self, entity: Entity) -> Result<impl Iterator<Item = Entity> + '_, Error> {
        let slot = self.slot(entity)? as u32;
        Ok(self.entities(self.hierarchy.first_child_of(slot)))
    }

    pub fn roots(&self) -> impl Iterator<Item = Entity> + '_ {
        self.entities(self.hierarchy.first_root())
    }

    pub fn set_local_position(&mut self, entity: Entity, translation: Vec3) -> Result<(), Error> {
        self.local_mut(entity, |local| local.translation = translation)
    }

    pub fn set_local_rotation(&mut self, entity: Entity, rotation: Quat) -> Result<(), Error> {
        self.local_mut(entity, |local| local.rotation = rotation)
    }

    pub fn set_local_scale(&mut self, entity: Entity, scale: Vec3) -> Result<(), Error> {
        self.local_mut(entity, |local| local.scale = scale)
    }

    pub fn local(&self, entity: Entity) -> Result<Transform, Error> {
        let dense = self.dense(entity)?;
        Ok(self.local[dense])
    }

    /// The entity's cached world matrix. Requires [`Self::update`] after a structural or local
    /// change; a stale branch is an [`Error::Dirty`] rather than a debug assertion, because tick
    /// systems may read mid-frame.
    pub fn world(&self, entity: Entity) -> Result<Mat4, Error> {
        if self.transforms_dirty || self.dirty_tail != NONE {
            return Err(Error::Dirty);
        }
        let dense = self.dense(entity)?;
        Ok(self.world[dense])
    }

    /// Cached world matrix by dense slot, without a dirtiness check. For callers that already ran
    /// [`Self::update`] this frame.
    pub fn world_dense(&self, dense: u32) -> Mat4 {
        self.world[dense as usize]
    }

    /// Dense slot of a live entity, or `None` when stale. Dense order is topological.
    pub fn dense_of(&self, entity: Entity) -> Option<u32> {
        self.dense(entity).ok().map(|dense| dense as u32)
    }

    /// [`Self::set_world_pose`] addressed by dense slot, for a single topological pass.
    pub fn set_world_pose(
        &mut self,
        entity: Entity,
        translation: Vec3,
        rotation: Quat,
    ) -> Result<(), Error> {
        let dense = self.dense(entity)? as u32;
        self.set_world_pose_dense(dense, translation, rotation)
    }

    /// Writes a world-space pose, keeping the entity's local scale.
    ///
    /// World matrices must be valid on entry (call after [`Self::update`]). The entity's cached
    /// world matrix is refreshed immediately, so writing a parent before its children in dense
    /// order gives children the new parent pose.
    ///
    /// The local transform is translation-rotation-scale, so it cannot carry the shear that an
    /// inverse of a non-uniformly scaled parent produces. Under such a parent the written pose is
    /// approximated: the parent scale is divided out and the nearest rotation is kept. Keep
    /// simulated children under uniformly scaled or unscaled parents.
    pub fn set_world_pose_dense(
        &mut self,
        dense: u32,
        translation: Vec3,
        rotation: Quat,
    ) -> Result<(), Error> {
        let dense = dense as usize;
        if dense >= self.local.len() {
            return Err(Error::StaleEntity);
        }
        if !translation.is_finite() || !rotation.is_finite() {
            return Err(Error::NonFinite);
        }
        let length_squared = rotation.length_squared();
        if !(length_squared > 1.0e-8) || !length_squared.is_finite() {
            return Err(Error::NonFinite);
        }
        let rotation = rotation.normalize();
        let parent = self.parent_dense[dense];
        let local = if parent == NONE {
            Mat4::from_rotation_translation(rotation, translation)
        } else {
            let parent = parent as usize;
            if self.world[parent].determinant().abs() < 1.0e-8 {
                return Err(Error::Singular);
            }
            let inverse = self.world[parent].inverse();
            if !inverse.is_finite() {
                return Err(Error::Singular);
            }
            inverse * Mat4::from_rotation_translation(rotation, translation)
        };
        let (_, rotation, translation) = local.to_scale_rotation_translation();
        if !rotation.is_finite() || !translation.is_finite() {
            return Err(Error::NonFinite);
        }
        let transform = Transform {
            translation,
            rotation,
            scale: self.local[dense].scale,
        };
        let was_dirty = self.transforms_dirty;
        self.local[dense] = transform;
        self.world[dense] = if parent == NONE {
            local_matrix(&transform)
        } else {
            self.world[parent as usize] * local_matrix(&transform)
        };
        // Dense order is topological, so once every earlier matrix is valid, recomputing the tail
        // makes every later write in the same pass see a consistent world instead of tripping the
        // `world` precondition. If the scene was already dirty, earlier subtrees may be stale and
        // the flag stays set for `update` to fix.
        self.recompute_world_tail(dense);
        if !was_dirty {
            self.transforms_dirty = false;
        }
        if let Some(dirty) = self.dirty_local.get_mut(dense) {
            *dirty = false;
        }
        Ok(())
    }

    /// Recomputes world matrices from `dense` to the end of the topological order.
    fn recompute_world_tail(&mut self, dense: usize) {
        for index in dense + 1..self.local.len() {
            let local = local_matrix(&self.local[index]);
            let parent = self.parent_dense[index];
            self.world[index] = if parent == NONE {
                local
            } else {
                self.world[parent as usize] * local
            };
        }
    }

    pub fn extract_into(
        &self,
        out: &mut Extract,
        mut resolve: impl FnMut(AssetId) -> Option<MaterialRef>,
    ) {
        let _span = profile::span!("extract", profile::COLOR_SCENE);
        debug_assert!(!self.transforms_dirty && self.dirty_tail == NONE);
        out.draws.clear();
        out.cameras.clear();
        out.lights.clear();
        out.environment = None;
        for (entity, mesh) in self.iter::<MeshRenderer>() {
            let Some(world) = self.world_matrix(entity) else {
                continue;
            };
            let Some(material) = resolve(mesh.material) else {
                continue;
            };
            out.draws.push(Draw {
                entity,
                world,
                model: mesh.model,
                material,
            });
        }
        for (entity, camera) in self.iter::<Camera>() {
            let Some(world) = self.world_matrix(entity) else {
                continue;
            };
            let Some((x_axis, y_axis, z_axis)) = basis(world) else {
                continue;
            };
            out.cameras.push(components::ExtractedCamera {
                entity,
                position: world.w_axis.truncate(),
                x_axis,
                y_axis,
                z_axis,
                fov_y: camera.fov_y,
                near: camera.near,
                far: camera.far,
            });
        }
        for (entity, light) in self.iter::<Light>() {
            let Some(world) = self.world_matrix(entity) else {
                continue;
            };
            let Some((_, _, z_axis)) = basis(world) else {
                continue;
            };
            let (light_type, color, intensity, range, inner_cone_cos, outer_cone_cos) = match *light
            {
                Light::Directional { color, intensity } => (0, color, intensity, 0.0, 0.0, 0.0),
                Light::Point {
                    color,
                    intensity,
                    range,
                } => (1, color, intensity, range, 0.0, 0.0),
                Light::Spot {
                    color,
                    intensity,
                    range,
                    inner_cone_cos,
                    outer_cone_cos,
                } => (2, color, intensity, range, inner_cone_cos, outer_cone_cos),
            };
            out.lights.push(components::ExtractedLight {
                entity,
                position: world.w_axis.truncate(),
                direction: -z_axis,
                color,
                intensity,
                light_type,
                range,
                inner_cone_cos,
                outer_cone_cos,
            });
        }
        if let Some((entity, environment)) = self.iter::<Environment>().next() {
            out.environment = Some(components::ExtractedEnvironment {
                entity,
                sky: environment.sky,
                ground: environment.ground,
                ambient_intensity: environment.ambient_intensity,
                skybox: environment.skybox,
                skybox_intensity: environment.skybox_intensity,
                skybox_rotation: environment.skybox_rotation,
            });
        }
    }

    pub fn update(&mut self) {
        let _span = profile::span!("scene update", profile::COLOR_SCENE);
        if self.structure_dirty {
            {
                let _span = profile::span!("repack", profile::COLOR_SCENE);
                self.repack();
            }
            // A repack reorders dense slots; every world matrix must be rebuilt once.
            self.transforms_dirty = true;
            self.dirty_tail = NONE;
        }
        if self.transforms_dirty || self.dirty_tail != NONE {
            let _span = profile::span!("propagate", profile::COLOR_SCENE);
            self.propagate();
        }
    }

    pub fn len(&self) -> usize {
        self.dense_to_slot.len()
    }

    pub fn is_empty(&self) -> bool {
        self.dense_to_slot.is_empty()
    }

    /// Every live entity in ascending slot order, which is also ascending [`Entity::index`].
    ///
    /// Deterministic regardless of dense packing, so script iteration is stable across frames.
    pub fn live_entities(&self) -> impl Iterator<Item = Entity> + '_ {
        self.live
            .iter()
            .enumerate()
            .filter(|(_, live)| **live)
            .map(|(slot, _)| Entity::new(slot as u32, self.generations[slot]))
    }

    /// Monotonic creation order of `entity`, or `None` when stale. Never reused; physics sorts by
    /// it instead of by slot index, which a despawn can hand to a later entity.
    pub fn spawn_seq(&self, entity: Entity) -> Option<u64> {
        let slot = entity.index() as usize;
        (self.generations.get(slot).copied() == Some(entity.generation())
            && self.live.get(slot).copied().unwrap_or(false))
        .then(|| self.spawn_seq[slot])
    }

    /// Heap bytes this scene holds, for the editor's undo budget.
    ///
    /// An estimate: fixed-size arrays by capacity, columns through their erased `heap_bytes`. A
    /// string-valued component reports its capacity, not its allocation, which over-reports a
    /// short string and never under-reports.
    pub fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        let per_slot = size_of::<u32>() * 4 + size_of::<bool>() + size_of::<ComponentMask>();
        let per_dense = size_of::<Transform>() + size_of::<Mat4>() + size_of::<u32>() * 2;
        self.generations.capacity() * size_of::<u32>()
            + self.live.capacity()
            + self.free.capacity() * size_of::<u32>()
            + self.sparse.capacity() * per_slot
            + self.dense_to_slot.capacity() * per_dense
            + self.masks.capacity() * size_of::<ComponentMask>()
            + self.spawn_seq.capacity() * size_of::<u64>()
            + self.local.capacity() * size_of::<Transform>()
            + self.world.capacity() * size_of::<Mat4>()
            + self.removed_log.capacity() * size_of::<(ComponentId, Entity, u64)>()
            + self
                .columns
                .iter()
                .flatten()
                .map(|column| column.heap_bytes())
                .sum::<usize>()
    }

    /// Authoritative copy. `world` and `parent_dense` are omitted; [`Self::restore`] rebuilds them.
    pub fn snapshot(&self) -> Self {
        Self {
            generations: self.generations.clone(),
            live: self.live.clone(),
            free: self.free.clone(),
            sparse: self.sparse.clone(),
            dense_to_slot: self.dense_to_slot.clone(),
            local: self.local.clone(),
            world: Vec::new(),
            parent_dense: Vec::new(),
            hierarchy: self.hierarchy.clone(),
            masks: self.masks.clone(),
            columns: self
                .columns
                .iter()
                .map(|column| column.as_ref().map(|c| c.clone_box()))
                .collect(),
            change_tick: self.change_tick,
            removed_log: self.removed_log.clone(),
            spawn_seq: self.spawn_seq.clone(),
            next_spawn_seq: self.next_spawn_seq,
            dirty_local: self.dirty_local.clone(),
            dirty_tail: NONE,
            dense_scratch: Vec::new(),
            local_scratch: Vec::new(),
            parent_scratch: Vec::new(),
            order_scratch: Vec::new(),
            structure_dirty: true,
            transforms_dirty: true,
        }
    }

    /// Replace this scene with `snapshot` and rebuild derived transforms before returning.
    pub fn restore(&mut self, snapshot: Self) {
        *self = snapshot;
        self.structure_dirty = true;
        self.transforms_dirty = true;
        self.update();
    }

    fn alloc_slot(&mut self) -> u32 {
        if let Some(slot) = self.free.pop() {
            return slot;
        }
        let slot = self.generations.len() as u32;
        self.generations.push(0);
        self.live.push(false);
        self.sparse.push(NONE);
        self.masks.push(ComponentMask::EMPTY);
        self.spawn_seq.push(0);
        self.hierarchy.push_slot();
        slot
    }

    fn activate(&mut self, slot: u32) -> Entity {
        let index = slot as usize;
        let generation = next_generation(self.generations[index]);
        self.generations[index] = generation;
        self.live[index] = true;
        self.masks[index] = ComponentMask::EMPTY;
        self.spawn_seq[index] = self.next_spawn_seq;
        self.next_spawn_seq = self.next_spawn_seq.saturating_add(1);
        let dense = self.dense_to_slot.len() as u32;
        self.sparse[index] = dense;
        self.dense_to_slot.push(slot);
        self.local.push(Transform::default());
        self.world.push(Mat4::IDENTITY);
        self.parent_dense.push(NONE);
        self.dirty_local.push(true);
        self.structure_dirty = true;
        self.transforms_dirty = true;
        Entity::new(slot, generation)
    }

    fn swap_remove_dense(&mut self, slot: u32) {
        let dense = self.sparse[slot as usize];
        if dense == NONE {
            return;
        }
        let dense = dense as usize;
        let last = self.dense_to_slot.len() - 1;
        if dense != last {
            let moved = self.dense_to_slot[last];
            self.dense_to_slot[dense] = moved;
            self.local[dense] = self.local[last];
            self.world[dense] = self.world[last];
            self.parent_dense[dense] = self.parent_dense[last];
            self.dirty_local[dense] = self.dirty_local[last];
            self.sparse[moved as usize] = dense as u32;
        }
        self.dense_to_slot.pop();
        self.local.pop();
        self.world.pop();
        self.parent_dense.pop();
        self.dirty_local.pop();
        self.sparse[slot as usize] = NONE;
    }

    fn repack(&mut self) {
        let count = self.dense_to_slot.len();
        // Three scratch buffers: traversal stack, new local/parent arrays. The new dense order
        // replaces `dense_to_slot` by swap, so its old allocation becomes next call's scratch.
        let mut stack = std::mem::take(&mut self.dense_scratch);
        let mut local = std::mem::take(&mut self.local_scratch);
        let mut parents = std::mem::take(&mut self.parent_scratch);
        let mut order = std::mem::take(&mut self.order_scratch);
        stack.clear();
        local.clear();
        parents.clear();
        order.clear();
        stack.reserve(count);
        local.reserve(count);
        parents.reserve(count);
        order.reserve(count);
        {
            let Self {
                hierarchy,
                sparse,
                local: current,
                ..
            } = self;
            hierarchy.push_reverse(hierarchy.last_root(), &mut stack);
            while let Some(slot) = stack.pop() {
                let index = slot as usize;
                let old_dense = sparse[index];
                debug_assert!(old_dense != NONE);
                let parent_slot = hierarchy.parent_of(slot);
                let parent = if parent_slot == NONE {
                    NONE
                } else {
                    sparse[parent_slot as usize]
                };
                sparse[index] = order.len() as u32;
                order.push(slot);
                local.push(current[old_dense as usize]);
                parents.push(parent);
                hierarchy.push_reverse(hierarchy.last_child_of(slot), &mut stack);
            }
        }
        debug_assert_eq!(order.len(), count);
        self.dense_scratch = stack;
        self.local_scratch = local;
        self.parent_scratch = parents;
        std::mem::swap(&mut self.dense_to_slot, &mut order);
        self.order_scratch = order;
        std::mem::swap(&mut self.local, &mut self.local_scratch);
        std::mem::swap(&mut self.parent_dense, &mut self.parent_scratch);
        self.world.resize(count, Mat4::IDENTITY);
        self.dirty_local.clear();
        self.dirty_local.resize(count, true);
        self.structure_dirty = false;
    }

    /// Recomputes world matrices from the lowest dirty local transform to the end of the
    /// topological order.
    ///
    /// Dense order puts parents before children, so a pass that starts at the earliest touched
    /// entity rebuilds every descendant that could have moved. Writing a local transform only
    /// records it; this is where the cost is paid, once per frame rather than per edit.
    fn propagate(&mut self) {
        let start = if self.transforms_dirty {
            0
        } else if self.dirty_tail == NONE {
            return;
        } else {
            self.dirty_tail as usize
        };
        for index in start..self.local.len() {
            let local = local_matrix(&self.local[index]);
            let parent = self.parent_dense[index];
            self.world[index] = if parent == NONE {
                local
            } else {
                debug_assert!(parent < index as u32);
                self.world[parent as usize] * local
            };
        }
        self.dirty_local.iter_mut().for_each(|dirty| *dirty = false);
        self.transforms_dirty = false;
        self.dirty_tail = NONE;
    }

    fn slot(&self, entity: Entity) -> Result<usize, Error> {
        let index = entity.index() as usize;
        if self.generations.get(index).copied() != Some(entity.generation())
            || !self.live.get(index).copied().unwrap_or(false)
        {
            return Err(Error::StaleEntity);
        }
        Ok(index)
    }

    fn dense(&self, entity: Entity) -> Result<usize, Error> {
        let slot = self.slot(entity)?;
        let dense = self.sparse[slot];
        if dense == NONE {
            return Err(Error::StaleEntity);
        }
        Ok(dense as usize)
    }

    fn local_mut(
        &mut self,
        entity: Entity,
        write: impl FnOnce(&mut Transform),
    ) -> Result<(), Error> {
        let dense = self.dense(entity)?;
        write(&mut self.local[dense]);
        if !self.transforms_dirty {
            self.touch_dense(dense as u32);
        }
        Ok(())
    }

    /// Marks the subtree rooted at `dense` as needing a world recompute, unless a full rebuild is
    /// already scheduled.
    fn touch_dense(&mut self, dense: u32) {
        if let Some(dirty) = self.dirty_local.get_mut(dense as usize) {
            *dirty = true;
        }
        self.dirty_tail = self.dirty_tail.min(dense);
    }

    fn clear_components(&mut self, entity: Entity) {
        let slot = entity.index() as usize;
        let mask = self.masks[slot];
        let epoch = self.change_tick;
        for id in mask.iter() {
            if let Some(column) = self.columns.get_mut(id.index()).and_then(|c| c.as_mut()) {
                column.remove(entity);
            }
            self.removed_log.push((id, entity, epoch));
        }
        self.masks[slot] = ComponentMask::EMPTY;
    }

    fn world_matrix(&self, entity: Entity) -> Option<Mat4> {
        let slot = entity.index() as usize;
        if self.generations.get(slot).copied() != Some(entity.generation()) {
            return None;
        }
        let dense = *self.sparse.get(slot)?;
        if dense == NONE {
            return None;
        }
        self.world.get(dense as usize).copied()
    }

    fn entity_at(&self, slot: u32) -> Entity {
        Entity::new(slot, self.generations[slot as usize])
    }

    fn entities(&self, next: u32) -> Entities<'_> {
        Entities {
            generations: &self.generations,
            next_sibling: self.hierarchy.next_siblings(),
            next,
        }
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

struct Entities<'a> {
    generations: &'a [u32],
    next_sibling: &'a [u32],
    next: u32,
}

impl Iterator for Entities<'_> {
    type Item = Entity;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next == NONE {
            return None;
        }
        let slot = self.next;
        let entity = Entity::new(slot, self.generations[slot as usize]);
        self.next = self.next_sibling[slot as usize];
        Some(entity)
    }
}

impl Scene {
    /// The scene's change epoch. [`Mut`] writes stamp it; `begin_epoch` advances it.
    pub fn change_tick(&self) -> u64 {
        self.change_tick
    }

    /// Advances the change epoch and returns the new one. Called at every boundary after which
    /// changes must be distinguishable: the start of the frame phase, of scripts, and, from the
    /// next phase, of each fixed tick.
    ///
    /// Writes within one epoch are indistinguishable to change filters; a consumer that needs
    /// per-write ordering must advance the epoch between writes.
    pub fn begin_epoch(&mut self) -> u64 {
        self.change_tick = self.change_tick.saturating_add(1);
        let cutoff = self.change_tick.saturating_sub(REMOVED_HISTORY);
        self.removed_log.retain(|(_, _, epoch)| *epoch > cutoff);
        self.change_tick
    }

    /// Whether `entity`'s `T` was written after `since` was recorded.
    pub fn changed_since<T: Component>(&self, entity: Entity, since: u64) -> Result<bool, Error> {
        self.slot(entity)?;
        Ok(self
            .column::<T>(T::id())
            .and_then(|column| column.changed_at(entity))
            .is_some_and(|stamp| stamp > since))
    }

    /// Iterates the entities whose `T` changed after `since`, in dense order.
    pub fn for_each_changed_mut<T: Component>(
        &mut self,
        since: u64,
        mut f: impl FnMut(Entity, Mut<'_, T>),
    ) {
        let epoch = self.change_tick;
        let Some(column) = self
            .columns
            .get_mut(T::id().index())
            .and_then(|c| c.as_mut())
        else {
            return;
        };
        let Some(column) = column.as_any_mut().downcast_mut::<Column<T>>() else {
            return;
        };
        let count = column.len();
        for index in 0..count {
            if column
                .changed_at_index(index)
                .is_none_or(|stamp| stamp <= since)
            {
                continue;
            }
            let Some(entity) = column.entity_at(index) else {
                continue;
            };
            if let Some(value) = column.get_mut(entity, epoch) {
                f(entity, value);
            }
        }
    }

    /// Entities that lost component `id` after `since`, in removal order.
    pub fn removed_since(
        &self,
        id: ComponentId,
        since: u64,
    ) -> impl Iterator<Item = (Entity, u64)> + '_ {
        self.removed_log
            .iter()
            .copied()
            .filter(move |(logged, _, epoch)| *logged == id && *epoch > since)
            .map(|(_, entity, epoch)| (entity, epoch))
    }

    /// The schema of the component column holding `entity`, for dynamic consumers.
    pub fn schema_of(&self, entity: Entity, id: ComponentId) -> Option<&'static ComponentSchema> {
        let _ = self.slot(entity).ok()?;
        let column = self.columns.get(id.index())?.as_deref()?;
        column.contains_entity(entity).then(|| column.schema())
    }

    /// Dynamic read: `entity`'s field `field` of component `id`.
    pub fn get_field(
        &self,
        entity: Entity,
        id: ComponentId,
        field: &'static FieldSchema,
    ) -> Option<FieldValue> {
        self.slot(entity).ok()?;
        self.columns
            .get(id.index())?
            .as_deref()?
            .get_field(entity, field)
    }

    /// Dynamic write. Stamps the change epoch.
    pub fn set_field(
        &mut self,
        entity: Entity,
        id: ComponentId,
        field: &'static FieldSchema,
        value: &FieldValue,
    ) -> Result<(), FieldValueError> {
        let slot = self.slot(entity).map_err(|_| FieldValueError::Missing)?;
        let epoch = self.change_tick;
        let column = self
            .columns
            .get_mut(id.index())
            .and_then(|c| c.as_mut())
            .ok_or(FieldValueError::Missing)?;
        column.set_field(entity, field, value, epoch)?;
        self.masks[slot].insert(id);
        Ok(())
    }

    /// Adds the registered type's default value when `entity` lacks it, for the dynamic path.
    /// Returns whether a value was created; a type without a default, or a live value, is a no-op.
    pub fn insert_default(&mut self, entity: Entity, id: ComponentId) -> Result<bool, Error> {
        let slot = self.slot(entity)?;
        if self.masks[slot].contains(id) {
            return Ok(false);
        }
        let Some(make_column) = with_registry(|registry| registry.make_column(id)) else {
            return Err(Error::ComponentUnregistered);
        };
        let epoch = self.change_tick;
        if self.columns.len() <= id.index() {
            self.columns.resize_with(id.index() + 1, || None);
        }
        let column = &mut self.columns[id.index()];
        let column = column.get_or_insert_with(make_column);
        // A type without a default refuses here; the column stays allocated for the next insert.
        let created = column.insert_default(entity, epoch);
        if created {
            self.masks[slot].insert(id);
        }
        Ok(created)
    }

    /// Inserts a value the dynamic path built from named fields. Returns whether the type could be
    /// created; an unregistered id, a live value and a type without a dynamic constructor are
    /// `false`.
    pub fn insert_value(
        &mut self,
        entity: Entity,
        id: ComponentId,
        fields: &[(&'static FieldSchema, FieldValue)],
    ) -> Result<bool, Error> {
        let Some(make_column) = with_registry(|registry| registry.make_column(id)) else {
            return Err(Error::ComponentUnregistered);
        };
        self.insert_value_with(entity, id, make_column, fields)
    }

    /// [`Self::insert_value`] with the type's column factory already looked up.
    ///
    /// The dynamic consumers that hold a registry borrow — a cooked blob, a saved scene — use
    /// this so they never take the process registry lock a second time.
    pub fn insert_value_with(
        &mut self,
        entity: Entity,
        id: ComponentId,
        make_column: fn() -> Box<dyn ErasedColumn>,
        fields: &[(&'static FieldSchema, FieldValue)],
    ) -> Result<bool, Error> {
        let slot = self.slot(entity)?;
        if self.masks[slot].contains(id) {
            return Ok(false);
        }
        let epoch = self.change_tick;
        if self.columns.len() <= id.index() {
            self.columns.resize_with(id.index() + 1, || None);
        }
        let column = &mut self.columns[id.index()];
        let column = column.get_or_insert_with(make_column);
        let created = column.insert_value(entity, fields, epoch);
        if created {
            self.masks[slot].insert(id);
        }
        Ok(created)
    }

    /// Copies component `id` from `from` to `to` without naming its type, for duplicate and
    /// prefab expansion. A component `to` already holds stays as it is.
    pub fn copy_component(&mut self, from: Entity, to: Entity, id: ComponentId) -> bool {
        if self.slot(to).is_err() || self.has_id(to, id) {
            return false;
        }
        let Some(value) = self
            .columns
            .get(id.index())
            .and_then(|column| column.as_ref())
            .and_then(|column| column.clone_value(from))
        else {
            return false;
        };
        let epoch = self.change_tick;
        let Some(column) = self
            .columns
            .get_mut(id.index())
            .and_then(|column| column.as_mut())
        else {
            return false;
        };
        if !column.insert_any(to, value, epoch) {
            return false;
        }
        self.masks[to.index() as usize].insert(id);
        true
    }

    /// The entity's name as text, for a saved scene or an inspector label.
    pub fn entity_name(&self, entity: Entity) -> Result<Option<String>, Error> {
        Ok(self
            .get::<Name>(entity)?
            .map(|name| name.as_str().to_string()))
    }

    /// The entity holding `Name` equal to `name`, in live order.
    pub fn find_named(&self, name: &str) -> Option<Entity> {
        self.iter::<Name>()
            .find(|(_, value)| value.as_str() == name)
            .map(|(entity, _)| entity)
    }

    fn has_id(&self, entity: Entity, id: ComponentId) -> bool {
        self.masks
            .get(entity.index() as usize)
            .is_some_and(|mask| mask.contains(id))
    }

    /// Every component id whose value the format keeps, engine ids then the registry's project
    /// ids in issue order: what a saved or cooked scene may carry.
    pub fn registered_ids() -> impl Iterator<Item = ComponentId> {
        with_registry(|registry| registry.iter().map(|(id, _)| id).collect::<Vec<_>>()).into_iter()
    }

    /// The schema registered under `id`, even when no scene column holds it yet.
    pub fn schema(id: ComponentId) -> Option<&'static ComponentSchema> {
        with_registry(|registry| registry.schema(id))
    }

    /// Removes component `id` from `entity` without naming its type.
    pub fn remove_id(&mut self, entity: Entity, id: ComponentId) -> Result<bool, Error> {
        let slot = self.slot(entity)?;
        let epoch = self.change_tick;
        let removed = self
            .columns
            .get_mut(id.index())
            .and_then(|c| c.as_mut())
            .is_some_and(|column| column.remove(entity));
        if removed {
            self.masks[slot].remove(id);
            self.removed_log.push((id, entity, epoch));
        }
        Ok(removed)
    }

    /// Whether `entity` holds component `id`.
    pub fn contains(&self, entity: Entity, id: ComponentId) -> Result<bool, Error> {
        let slot = self.slot(entity)?;
        Ok(self.masks[slot].contains(id))
    }
}
