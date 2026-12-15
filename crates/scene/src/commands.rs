//! Deferred structural changes to a [`Scene`].
//!
//! A system that iterates a query cannot spawn, despawn or reparent mid-iteration; it records
//! the change here instead. The owner applies the buffer on a phase boundary, between two query
//! passes, so every iterator sees the same structure.

use std::any::Any;

use crate::prefab::Prefab;
use crate::{Component, ComponentId, Entity, Quat, Scene, Transform, Vec3};

/// A component value behind a type-erased handle that can still be cloned and moved back out.
///
/// [`ComponentValue`] owns only values built through [`ComponentValue::new`], so the type match
/// in its write and apply functions always succeeds — no fallible downcast path exists.
trait StoredValue: Any {
    fn as_any(&self) -> &dyn Any;
    fn into_any(self: Box<Self>) -> Box<dyn Any>;
    fn clone_stored(&self) -> Box<dyn StoredValue>;
}

impl<T: Component> StoredValue for T {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }

    fn clone_stored(&self) -> Box<dyn StoredValue> {
        Box::new(self.clone())
    }
}

/// One component value of an untyped insert, with the call that writes it into the scene.
pub struct ComponentValue {
    value: Box<dyn StoredValue>,
    write: fn(&mut Scene, Entity, &dyn Any),
    apply: fn(&mut Scene, Entity, Box<dyn Any>),
}

impl Clone for ComponentValue {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone_stored(),
            write: self.write,
            apply: self.apply,
        }
    }
}

impl ComponentValue {
    pub fn new<T: Component>(value: T) -> Self {
        fn write<T: Component>(scene: &mut Scene, entity: Entity, value: &dyn Any) {
            if let Some(value) = value.downcast_ref::<T>() {
                let _ = scene.insert(entity, value.clone());
            }
        }
        fn apply<T: Component>(scene: &mut Scene, entity: Entity, value: Box<dyn Any>) {
            if let Ok(value) = value.downcast::<T>() {
                let _ = scene.insert(entity, *value);
            }
        }
        Self {
            value: Box::new(value),
            write: write::<T>,
            apply: apply::<T>,
        }
    }

    /// Writes a copy, leaving the template value intact — a prefab node instantiated more than
    /// once.
    pub fn write(&self, scene: &mut Scene, entity: Entity) {
        (self.write)(scene, entity, self.value.as_any());
    }
}

/// A spawn the buffer applies when it is drained. Defaults to a root at the origin, unit scale.
pub struct Spawn {
    pub parent: Option<Entity>,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub components: Vec<ComponentValue>,
}

impl Default for Spawn {
    fn default() -> Self {
        Self::new()
    }
}

impl Spawn {
    pub fn new() -> Self {
        Self {
            parent: None,
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
            components: Vec::new(),
        }
    }

    #[must_use]
    pub fn parent(mut self, parent: Option<Entity>) -> Self {
        self.parent = parent;
        self
    }

    #[must_use]
    pub fn pose(mut self, translation: Vec3, rotation: Quat) -> Self {
        self.translation = translation;
        self.rotation = rotation;
        self
    }

    #[must_use]
    pub fn scale(mut self, scale: Vec3) -> Self {
        self.scale = scale;
        self
    }

    #[must_use]
    pub fn with<T: Component>(mut self, value: T) -> Self {
        self.components.push(ComponentValue::new(value));
        self
    }
}

enum Op {
    Spawn(Spawn),
    SpawnPrefab {
        prefab: Prefab,
        anchor: Option<Entity>,
        pose: Transform,
    },
    Despawn(Entity),
    Insert {
        entity: Entity,
        component: ComponentValue,
    },
    Remove {
        entity: Entity,
        id: ComponentId,
    },
    Parent {
        entity: Entity,
        parent: Option<Entity>,
    },
    LocalPosition(Entity, Vec3),
    LocalRotation(Entity, Quat),
    LocalScale(Entity, Vec3),
}

/// Structural and transform writes queued for the next phase boundary.
///
/// Recorded ops keep their order; the buffer keeps its allocation across [`Self::clear`], so a
/// tick that records nothing does not allocate.
pub struct CommandBuffer {
    ops: Vec<Op>,
    structure: bool,
    physics: bool,
}

impl CommandBuffer {
    pub fn new() -> Self {
        Self {
            ops: Vec::new(),
            structure: false,
            physics: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Whether anything queued changes the scene's structure (spawn, despawn, reparent), so the
    /// caller must run [`Scene::update`] once after applying.
    pub fn changes_structure(&self) -> bool {
        self.structure
    }

    /// Whether anything queued affects physics (a structural change or a `collider`, `rigid_body`
    /// or `character` write), so the caller must re-sync the physics world after applying.
    pub fn changes_physics(&self) -> bool {
        self.physics
    }

    pub fn clear(&mut self) {
        self.ops.clear();
        self.structure = false;
        self.physics = false;
    }

    pub fn spawn(&mut self, spawn: Spawn) {
        self.ops.push(Op::Spawn(spawn));
        self.structure = true;
        self.physics = true;
    }

    /// Queues a whole prefab subtree. Returns nothing: the spawned entities are only known after
    /// [`Self::apply`], where a caller that needs them reads them back by walking the anchor's
    /// children.
    pub fn spawn_prefab(&mut self, prefab: Prefab, anchor: Option<Entity>, pose: Transform) {
        self.ops.push(Op::SpawnPrefab {
            prefab,
            anchor,
            pose,
        });
        self.structure = true;
        self.physics = true;
    }

    pub fn despawn(&mut self, entity: Entity) {
        self.ops.push(Op::Despawn(entity));
        self.structure = true;
        self.physics = true;
    }

    pub fn insert<T: Component>(&mut self, entity: Entity, value: T) {
        self.physics |= is_physics_component(T::KEY.as_str());
        self.ops.push(Op::Insert {
            entity,
            component: ComponentValue::new(value),
        });
    }

    pub fn remove(&mut self, entity: Entity, id: ComponentId) {
        self.physics |= is_physics_id(id);
        self.ops.push(Op::Remove { entity, id });
    }

    pub fn set_parent(&mut self, entity: Entity, parent: Option<Entity>) {
        self.ops.push(Op::Parent { entity, parent });
        self.structure = true;
        self.physics = true;
    }

    pub fn set_local_position(&mut self, entity: Entity, translation: Vec3) {
        self.ops.push(Op::LocalPosition(entity, translation));
    }

    pub fn set_local_rotation(&mut self, entity: Entity, rotation: Quat) {
        self.ops.push(Op::LocalRotation(entity, rotation));
    }

    pub fn set_local_scale(&mut self, entity: Entity, scale: Vec3) {
        self.ops.push(Op::LocalScale(entity, scale));
    }

    /// Applies every queued op in order and empties the buffer, returning whether the scene's
    /// structure changed. The caller runs [`Scene::update`] when it did and re-syncs physics when
    /// [`Self::changes_physics`] was true before the call.
    pub fn apply(&mut self, scene: &mut Scene) -> bool {
        let structure = self.structure;
        for op in self.ops.drain(..) {
            match op {
                Op::Spawn(spawn) => apply_spawn(spawn, scene),
                Op::SpawnPrefab {
                    prefab,
                    anchor,
                    pose,
                } => {
                    prefab.instantiate(scene, anchor, pose);
                }
                Op::Despawn(entity) => {
                    let _ = scene.despawn(entity);
                }
                Op::Insert { entity, component } => component.apply(scene, entity),
                Op::Remove { entity, id } => {
                    let _ = scene.remove_id(entity, id);
                }
                Op::Parent { entity, parent } => {
                    let _ = scene.set_parent(entity, parent);
                }
                Op::LocalPosition(entity, translation) => {
                    let _ = scene.set_local_position(entity, translation);
                }
                Op::LocalRotation(entity, rotation) => {
                    let _ = scene.set_local_rotation(entity, rotation);
                }
                Op::LocalScale(entity, scale) => {
                    let _ = scene.set_local_scale(entity, scale);
                }
            }
        }
        self.structure = false;
        self.physics = false;
        structure
    }
}

impl Default for CommandBuffer {
    fn default() -> Self {
        Self::new()
    }
}

fn is_physics_component(key: &str) -> bool {
    matches!(key, "collider" | "rigid_body" | "character")
}

fn is_physics_id(id: ComponentId) -> bool {
    id == ComponentId::Collider || id == ComponentId::RigidBody || id == ComponentId::Character
}

fn apply_spawn(spawn: Spawn, scene: &mut Scene) {
    let entity = match spawn.parent {
        // A parent despawned earlier in the same buffer leaves the child as a root, the same
        // rule a script spawn with an unresolved parent follows.
        Some(parent) => scene.spawn_child(parent).unwrap_or_else(|_| scene.spawn()),
        None => scene.spawn(),
    };
    let _ = scene.set_local_position(entity, spawn.translation);
    let _ = scene.set_local_rotation(entity, spawn.rotation);
    let _ = scene.set_local_scale(entity, spawn.scale);
    for component in spawn.components {
        component.apply(scene, entity);
    }
}

impl ComponentValue {
    fn apply(self, scene: &mut Scene, entity: Entity) {
        (self.apply)(scene, entity, self.value.into_any());
    }
}
