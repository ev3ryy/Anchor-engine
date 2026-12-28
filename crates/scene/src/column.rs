use std::any::Any;
use std::mem::size_of;

use crate::component::{ComponentSchema, FieldSchema, FieldValue, FieldValueError, Mut};
use crate::entity::{Entity, NONE};

/// What [`Column::insert`] returns when the slot already holds a value of a different generation.
#[derive(Debug, PartialEq, Eq)]
pub enum InsertError<T> {
    /// The slot is held by a dead generation. Nothing was written.
    StaleGeneration(T),
}

/// A sparse-set column for one component type: dense values in insertion order, a sparse slot →
/// dense index, and a change stamp per dense entry.
#[derive(Clone, Debug)]
pub struct Column<T> {
    sparse: Vec<u32>,
    slots: Vec<u32>,
    generations: Vec<u32>,
    values: Vec<T>,
    changed: Vec<u64>,
}

impl<T> Column<T> {
    pub fn new() -> Self {
        Self {
            sparse: Vec::new(),
            slots: Vec::new(),
            generations: Vec::new(),
            values: Vec::new(),
            changed: Vec::new(),
        }
    }

    /// Writes `value` for `entity`, stamping the write with `epoch`, and returns the value it
    /// replaced.
    ///
    /// When the slot belongs to a different generation the write is refused: the caller must
    /// remove the stale value first. `entity` is live on entry, so a stale slot is the caller's
    /// bug.
    pub fn insert(
        &mut self,
        entity: Entity,
        value: T,
        epoch: u64,
    ) -> Result<Option<T>, InsertError<T>> {
        let slot = entity.index() as usize;
        if self.sparse.len() <= slot {
            self.sparse.resize(slot + 1, NONE);
        }
        let dense = self.sparse[slot];
        if dense != NONE {
            let dense = dense as usize;
            if self.generations[dense] != entity.generation() {
                return Err(InsertError::StaleGeneration(value));
            }
            self.changed[dense] = epoch;
            return Ok(Some(std::mem::replace(&mut self.values[dense], value)));
        }
        let dense = self.values.len() as u32;
        self.sparse[slot] = dense;
        self.slots.push(entity.index());
        self.generations.push(entity.generation());
        self.values.push(value);
        self.changed.push(epoch);
        Ok(None)
    }

    pub fn get(&self, entity: Entity) -> Option<&T> {
        self.values.get(self.dense(entity)?)
    }

    pub fn get_mut(&mut self, entity: Entity, epoch: u64) -> Option<Mut<'_, T>> {
        let dense = self.dense(entity)?;
        let value = self.values.get_mut(dense)?;
        let stamp = self.changed.get_mut(dense)?;
        Some(Mut::new(value, stamp, epoch))
    }

    pub fn remove(&mut self, entity: Entity) -> Option<T> {
        let dense = self.dense(entity)?;
        self.sparse[entity.index() as usize] = NONE;
        let last = self.values.len() - 1;
        if dense != last {
            let moved = self.slots[last];
            self.sparse[moved as usize] = dense as u32;
        }
        self.slots.swap_remove(dense);
        self.generations.swap_remove(dense);
        self.changed.swap_remove(dense);
        Some(self.values.swap_remove(dense))
    }

    pub fn iter(&self) -> impl Iterator<Item = (Entity, &T)> + '_ {
        self.entries().map(|(entity, _, value)| (entity, value))
    }

    pub fn iter_mut(&mut self, epoch: u64) -> impl Iterator<Item = (Entity, Mut<'_, T>)> + '_ {
        self.slots
            .iter()
            .zip(self.generations.iter())
            .zip(self.values.iter_mut())
            .zip(self.changed.iter_mut())
            .map(move |(((slot, generation), value), stamp)| {
                (
                    Entity::new(*slot, *generation),
                    Mut::new(value, stamp, epoch),
                )
            })
    }

    /// Dense entries in insertion order with their change stamps.
    pub fn entries(&self) -> impl Iterator<Item = (Entity, u32, &T)> + '_ {
        self.slots
            .iter()
            .zip(self.generations.iter())
            .zip(self.values.iter())
            .enumerate()
            .map(|(dense, ((slot, generation), value))| {
                (Entity::new(*slot, *generation), dense as u32, value)
            })
    }

    pub fn entity_at(&self, dense: usize) -> Option<Entity> {
        Some(Entity::new(
            *self.slots.get(dense)?,
            *self.generations.get(dense)?,
        ))
    }

    pub fn changed_at(&self, entity: Entity) -> Option<u64> {
        self.changed.get(self.dense(entity)?).copied()
    }

    pub fn changed_at_index(&self, dense: usize) -> Option<u64> {
        self.changed.get(dense).copied()
    }

    pub fn contains(&self, entity: Entity) -> bool {
        self.dense(entity).is_some()
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Forces the change stamp of dense entry `dense` to `epoch`, for an erased write.
    pub fn stamp(&mut self, dense: usize, epoch: u64) {
        if let Some(stamp) = self.changed.get_mut(dense) {
            *stamp = epoch;
        }
    }

    fn dense(&self, entity: Entity) -> Option<usize> {
        let dense = *self.sparse.get(entity.index() as usize)?;
        if dense == NONE {
            return None;
        }
        let dense = dense as usize;
        (self.generations.get(dense).copied() == Some(entity.generation())).then_some(dense)
    }
}

impl<T> Default for Column<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// A column behind the scene's `Box<dyn ErasedColumn>`, callable without naming its type.
///
/// `get_field`/`set_field` are the dynamic path the inspector, `.ron` and Lua share; the typed
/// path is a single downcast at the call, not one per entity.
pub trait ErasedColumn: Any {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn clone_box(&self) -> Box<dyn ErasedColumn>;
    fn remove(&mut self, entity: Entity) -> bool;
    fn contains_entity(&self, entity: Entity) -> bool;
    fn entity_at(&self, dense: usize) -> Option<Entity>;
    fn len(&self) -> usize;
    fn schema(&self) -> &'static ComponentSchema;
    fn get_field(&self, entity: Entity, field: &'static FieldSchema) -> Option<FieldValue>;
    fn set_field(
        &mut self,
        entity: Entity,
        field: &'static FieldSchema,
        value: &FieldValue,
        epoch: u64,
    ) -> Result<(), FieldValueError>;
    /// Whether the type can be created by the dynamic path (`insert_default`).
    fn has_default(&self) -> bool;
    /// Inserts the type's default value when the entity lacks the component; returns whether a
    /// value was written.
    fn insert_default(&mut self, entity: Entity, epoch: u64) -> bool;
    /// Inserts a value the dynamic path built from field names (`Component::from_field`); returns
    /// whether the type could be created. Used by the dynamic consumers: inspector, `.ron`,
    /// cooked blobs.
    fn insert_value(
        &mut self,
        entity: Entity,
        value: &[(&'static FieldSchema, FieldValue)],
        epoch: u64,
    ) -> bool;
    /// An owned value of `id`'s type, for the dynamic copy path (duplicate, prefab).
    fn clone_value(&self, entity: Entity) -> Option<Box<dyn Any>>;
    /// Writes an owned value back, for the dynamic copy path.
    fn insert_any(&mut self, entity: Entity, value: Box<dyn Any>, epoch: u64) -> bool;

    /// Number of live values, for a size estimate of the column's typed storage.
    fn value_count(&self) -> usize;

    /// Heap bytes this column reserves, for the editor's history budget.
    fn heap_bytes(&self) -> usize;
}

impl<T: crate::Component> ErasedColumn for Column<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn ErasedColumn> {
        Box::new(self.clone())
    }

    fn remove(&mut self, entity: Entity) -> bool {
        Column::remove(self, entity).is_some()
    }

    fn contains_entity(&self, entity: Entity) -> bool {
        Column::contains(self, entity)
    }

    fn entity_at(&self, dense: usize) -> Option<Entity> {
        Column::entity_at(self, dense)
    }

    fn len(&self) -> usize {
        Column::len(self)
    }

    fn schema(&self) -> &'static ComponentSchema {
        T::schema()
    }

    fn get_field(&self, entity: Entity, field: &'static FieldSchema) -> Option<FieldValue> {
        Column::get(self, entity).and_then(|value| value.get_field(field))
    }

    fn set_field(
        &mut self,
        entity: Entity,
        field: &'static FieldSchema,
        value: &FieldValue,
        epoch: u64,
    ) -> Result<(), FieldValueError> {
        let Some(dense) = self.dense(entity) else {
            return Err(FieldValueError::Missing);
        };
        let Some(target) = self.values.get_mut(dense) else {
            return Err(FieldValueError::Missing);
        };
        target.set_field(field, value)?;
        self.stamp(dense, epoch);
        Ok(())
    }

    fn has_default(&self) -> bool {
        T::default_value().is_some()
    }

    fn insert_default(&mut self, entity: Entity, epoch: u64) -> bool {
        let Some(value) = T::default_value() else {
            return false;
        };
        // A stale slot is the caller's bug, the same rule `insert` documents; refusing it leaves
        // the value unwritten rather than writing under a dead generation.
        self.insert(entity, value, epoch).is_ok()
    }

    fn insert_value(
        &mut self,
        entity: Entity,
        value: &[(&'static FieldSchema, FieldValue)],
        epoch: u64,
    ) -> bool {
        let Some(value) = T::from_field(value) else {
            return false;
        };
        self.insert(entity, value, epoch).is_ok()
    }

    fn clone_value(&self, entity: Entity) -> Option<Box<dyn Any>> {
        let value = self.get(entity)?.clone();
        Some(Box::new(value))
    }

    fn insert_any(&mut self, entity: Entity, value: Box<dyn Any>, epoch: u64) -> bool {
        let Ok(value) = value.downcast::<T>() else {
            return false;
        };
        self.insert(entity, *value, epoch).is_ok()
    }

    fn value_count(&self) -> usize {
        self.values.len()
    }

    fn heap_bytes(&self) -> usize {
        self.sparse.capacity() * size_of::<u32>()
            + self.slots.capacity() * size_of::<u32>()
            + self.generations.capacity() * size_of::<u32>()
            + self.values.capacity() * size_of::<T>()
            + self.changed.capacity() * size_of::<u64>()
    }
}
