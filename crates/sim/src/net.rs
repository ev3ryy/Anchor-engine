//! Network identities and world epochs for the simulation boundary.
//!
//! `NetId` is a server-assigned identity, unique within an [`Epoch`] and never reused inside it.
//! It is intentionally not scriptable: Lua addresses entities through scene handles, and network
//! identity belongs to the transport/replication boundary, not to gameplay scripts.

use std::collections::{BTreeMap, HashMap};

use scene::Entity;

/// Monotonic world epoch. Incremented whenever a world is replaced; all `NetId`s from the old
/// epoch become invalid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Epoch(pub u32);

impl Epoch {
    pub const ZERO: Self = Self(0);

    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// Server-assigned network identity of a simulated entity, valid within one [`Epoch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetId(pub u32);

impl NetId {
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// `NetId <-> scene::Entity` map for one epoch. Iteration is ordered by `NetId`, never by hash
/// order. Not scriptable: scripts use scene handles and never see network entity ids.
#[derive(Default)]
pub struct NetIds {
    next: u32,
    by_net: BTreeMap<NetId, Entity>,
    by_entity: HashMap<Entity, NetId>,
}

impl NetIds {
    pub fn new() -> Self {
        Self {
            next: 1,
            by_net: BTreeMap::new(),
            by_entity: HashMap::new(),
        }
    }

    /// Assigns a fresh id to `entity`, or returns the one it already has. `None` only when the
    /// epoch's id space is exhausted.
    pub fn assign(&mut self, entity: Entity) -> Option<NetId> {
        if let Some(id) = self.by_entity.get(&entity) {
            return Some(*id);
        }
        loop {
            let raw = self.next;
            let next = raw.checked_add(1)?;
            let id = NetId(raw);
            self.next = next;
            if self.by_net.contains_key(&id) {
                continue;
            }
            self.by_net.insert(id, entity);
            self.by_entity.insert(entity, id);
            return Some(id);
        }
    }

    /// Restores a specific id, e.g. when a pre-authored entity enters the world. Refuses an id
    /// already used in this epoch or an entity that already has one.
    pub fn insert(&mut self, id: NetId, entity: Entity) -> bool {
        if id.0 == 0 || self.by_net.contains_key(&id) || self.by_entity.contains_key(&entity) {
            return false;
        }
        self.by_net.insert(id, entity);
        self.by_entity.insert(entity, id);
        if id.0 >= self.next {
            self.next = id.0.saturating_add(1);
        }
        true
    }

    /// Inserts a pre-authored id without moving the dynamic allocator cursor. Dynamic entities
    /// keep the low ids and players created later cannot shift; `assign` skips occupied ids.
    pub fn insert_reserved(&mut self, id: NetId, entity: Entity) -> bool {
        if id.0 == 0 || self.by_net.contains_key(&id) || self.by_entity.contains_key(&entity) {
            return false;
        }
        self.by_net.insert(id, entity);
        self.by_entity.insert(entity, id);
        true
    }

    /// Next dynamic id the allocator will try, diagnostic for tests.
    pub fn dynamic_next(&self) -> u32 {
        self.next
    }

    pub fn entity(&self, id: NetId) -> Option<Entity> {
        self.by_net.get(&id).copied()
    }

    pub fn net_id(&self, entity: Entity) -> Option<NetId> {
        self.by_entity.get(&entity).copied()
    }

    /// Removes the mapping of a despawned entity. Its id is never reused in this epoch.
    pub fn remove_entity(&mut self, entity: Entity) -> Option<NetId> {
        let id = self.by_entity.remove(&entity)?;
        self.by_net.remove(&id);
        Some(id)
    }

    pub fn len(&self) -> usize {
        self.by_net.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_net.is_empty()
    }

    /// `(NetId, Entity)` pairs sorted by `NetId`; deterministic simulation order.
    pub fn iter(&self) -> impl Iterator<Item = (NetId, Entity)> + '_ {
        self.by_net.iter().map(|(id, entity)| (*id, *entity))
    }

    pub fn clear(&mut self) {
        self.by_net.clear();
        self.by_entity.clear();
        self.next = 1;
    }
}

/// Epoch and identity table carried as a resource in [`crate::Resources`].
pub struct NetState {
    epoch: Epoch,
    ids: NetIds,
}

impl Default for NetState {
    fn default() -> Self {
        Self::new()
    }
}

impl NetState {
    pub fn new() -> Self {
        Self {
            epoch: Epoch::ZERO,
            ids: NetIds::new(),
        }
    }

    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    pub fn ids(&self) -> &NetIds {
        &self.ids
    }

    pub fn assign(&mut self, entity: Entity) -> Option<NetId> {
        self.ids.assign(entity)
    }

    pub fn insert(&mut self, id: NetId, entity: Entity) -> bool {
        self.ids.insert(id, entity)
    }

    pub fn insert_reserved(&mut self, id: NetId, entity: Entity) -> bool {
        self.ids.insert_reserved(id, entity)
    }

    pub fn entity(&self, id: NetId) -> Option<Entity> {
        self.ids.entity(id)
    }

    pub fn net_id(&self, entity: Entity) -> Option<NetId> {
        self.ids.net_id(entity)
    }

    pub fn remove_entity(&mut self, entity: Entity) -> Option<NetId> {
        self.ids.remove_entity(entity)
    }

    /// Starts a new epoch. Every old `NetId` stops resolving and new ids start from one.
    pub fn next_epoch(&mut self) -> Epoch {
        self.epoch = self.epoch.next();
        self.ids.clear();
        self.epoch
    }
}
