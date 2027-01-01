//! Reusable entity templates.
//!
//! Not scriptable as a value: a prefab holds typed [`Component`] values that Lua cannot build or
//! keep. Lua spawns authored `.prefab.ron` assets with `world:spawn_prefab`, which the app
//! compiles into this template.

use crate::commands::ComponentValue;
use crate::{Component, Entity, Quat, Scene, Transform, Vec3};

/// One node of a [`Prefab`]: a local pose, an optional parent node index and its components.
///
/// A parent index is a position in the prefab's node list, not a live entity, so the same prefab
/// instantiates any number of times. A missing or cyclic parent leaves the node as a prefab root.
#[derive(Clone)]
pub struct PrefabNode {
    pub parent: Option<usize>,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub components: Vec<ComponentValue>,
}

impl Default for PrefabNode {
    fn default() -> Self {
        Self::new()
    }
}

impl PrefabNode {
    pub fn new() -> Self {
        Self {
            parent: None,
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
            components: Vec::new(),
        }
    }

    fn local(&self) -> Transform {
        Transform {
            translation: self.translation,
            rotation: self.rotation,
            scale: self.scale,
        }
    }

    #[must_use]
    pub fn parent(mut self, index: usize) -> Self {
        self.parent = Some(index);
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

/// A built-once entity template, spawned as a subtree by [`Self::instantiate`] or queued through
/// [`crate::CommandBuffer::spawn_prefab`].
///
/// Nodes spawn in list order and the returned list follows that order.
#[derive(Clone)]
pub struct Prefab {
    nodes: Vec<PrefabNode>,
}

impl Default for Prefab {
    fn default() -> Self {
        Self::new()
    }
}

impl Prefab {
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    /// Appends a root node and returns its index, for [`PrefabNode::parent`] on later nodes.
    pub fn add(&mut self, node: PrefabNode) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    /// Appends `node` under the node at `parent` and returns the new node's index.
    pub fn add_child(&mut self, parent: usize, node: PrefabNode) -> usize {
        self.add(node.parent(parent))
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Spawns every node, links the ones whose parent is an earlier node, and writes poses and
    /// components. Returns the spawned entities in node order.
    ///
    /// `pose` places the prefab's roots relative to `anchor` (or the world when it is `None`) and
    /// is composed with each root's local transform. The composition is exact for a uniform
    /// `pose` scale; under a non-uniform one a rotated root is sheared, the approximation
    /// [`Scene::set_world_pose`] documents.
    pub fn instantiate(
        &self,
        scene: &mut Scene,
        anchor: Option<Entity>,
        pose: Transform,
    ) -> Vec<Entity> {
        let mut entities = Vec::with_capacity(self.nodes.len());
        for _ in &self.nodes {
            let entity = match anchor {
                Some(anchor) => scene.spawn_child(anchor).unwrap_or_else(|_| scene.spawn()),
                None => scene.spawn(),
            };
            entities.push(entity);
        }
        for (index, node) in self.nodes.iter().enumerate() {
            let Some(parent) = node.parent.and_then(|parent| entities.get(parent)) else {
                continue;
            };
            let _ = scene.set_parent(entities[index], Some(*parent));
        }
        for (index, node) in self.nodes.iter().enumerate() {
            let entity = entities[index];
            let declared = node.parent.and_then(|parent| entities.get(parent)).copied();
            let linked = declared.is_some_and(
                |parent| matches!(scene.parent(entity), Ok(Some(actual)) if actual == parent),
            );
            let local = if linked {
                node.local()
            } else {
                Transform {
                    translation: pose.translation + pose.rotation * (pose.scale * node.translation),
                    rotation: pose.rotation * node.rotation,
                    scale: pose.scale * node.scale,
                }
            };
            let _ = scene.set_local_position(entity, local.translation);
            let _ = scene.set_local_rotation(entity, local.rotation);
            let _ = scene.set_local_scale(entity, local.scale);
            for component in &node.components {
                component.write(scene, entity);
            }
        }
        entities
    }
}
