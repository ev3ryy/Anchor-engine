//! Restricted scene access for fixed-tick systems.
//!
//! A tick system reads and writes data components and reads transforms, but it cannot change the
//! scene's structure or write an entity's transform: a body's pose is written back by
//! `Physics::write_back` after the last tick of a frame, and a spawn or despawn recorded here
//! would invalidate the iterators of later systems in the same tick. Structural changes go
//! through [`crate::CommandBuffer`] and transforms through the physics body.

use glam::Mat4;

use crate::component::query::{QueryIter, QueryMut, ReadQuery};
use crate::{Component, Entity, Error, Mut, Name, Scene, Transform};

/// Reads and component writes of one [`Scene`], handed to a tick system. See the module note for
/// what is deliberately absent.
pub struct TickAccess<'a> {
    scene: &'a mut Scene,
}

impl<'a> TickAccess<'a> {
    pub(crate) fn new(scene: &'a mut Scene) -> Self {
        Self { scene }
    }

    pub fn get<T: Component>(&self, entity: Entity) -> Result<Option<&T>, Error> {
        self.scene.get::<T>(entity)
    }

    pub fn get_mut<T: Component>(&mut self, entity: Entity) -> Result<Option<Mut<'_, T>>, Error> {
        self.scene.get_mut::<T>(entity)
    }

    pub fn has<T: Component>(&self, entity: Entity) -> Result<bool, Error> {
        self.scene.has::<T>(entity)
    }

    pub fn iter<T: Component>(&self) -> impl Iterator<Item = (Entity, &T)> {
        self.scene.iter::<T>()
    }

    pub fn iter_mut<T: Component>(&mut self) -> impl Iterator<Item = (Entity, Mut<'_, T>)> {
        self.scene.iter_mut::<T>()
    }

    pub fn query<Q: ReadQuery>(&self) -> QueryIter<'_, Q> {
        self.scene.query::<Q>()
    }

    pub fn for_each_mut<Q: QueryMut>(&mut self, f: impl FnMut(Entity, Q::Item<'_>)) {
        self.scene.for_each_mut::<Q>(f)
    }

    pub fn local(&self, entity: Entity) -> Result<Transform, Error> {
        self.scene.local(entity)
    }

    /// The cached world matrix. [`Error::Dirty`] when the entity's branch was written since the
    /// last [`Scene::update`]; a moving body shows the pose of the last `write_back`, not this tick.
    pub fn world(&self, entity: Entity) -> Result<Mat4, Error> {
        self.scene.world(entity)
    }

    pub fn name(&self, entity: Entity) -> Result<Option<&Name>, Error> {
        self.scene.get::<Name>(entity)
    }

    /// Creation order of `entity`; deterministic order for tick-side scene syncing.
    pub fn spawn_seq(&self, entity: Entity) -> Option<u64> {
        self.scene.spawn_seq(entity)
    }

    /// Entities that lost component `id` after the consumer's recorded epoch.
    pub fn removed_since(
        &self,
        id: crate::ComponentId,
        since: u64,
    ) -> impl Iterator<Item = (Entity, u64)> + '_ {
        self.scene.removed_since(id, since)
    }

    /// The scene's current change epoch, which [`Mut`] writes stamp.
    pub fn change_tick(&self) -> u64 {
        self.scene.change_tick()
    }
}

impl Scene {
    /// A restricted view for a tick system.
    pub fn tick_access(&mut self) -> TickAccess<'_> {
        TickAccess::new(self)
    }
}
