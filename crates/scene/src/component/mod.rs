//! The component model: stable names, ids, schemas, dynamic field access and typed queries.
//!
//! A scene owns one sparse-set column per registered component type. Types are registered in the
//! process-wide [`registry`] before the first scene loads; [`ComponentId`] indexes the scene's
//! column array and a mask bit, and is never written to a file. Files carry a component's
//! [`ComponentKey`] and its schema version.

pub mod query;
pub mod registry;
pub mod schema;

use std::fmt;

pub use registry::{
    ComponentId, ComponentKey, Registry, id_of, register_engine_components, with_registry,
    with_registry_mut,
};
pub use schema::{ComponentSchema, Error as SchemaError, FieldKind, FieldSchema};

use crate::column::ErasedColumn;
use crate::{Entity, Error, Scene};

/// One field value in the dynamic path (inspector, `.ron` extensions, Lua).
#[derive(Clone, Debug, PartialEq)]
pub enum FieldValue {
    Bool(bool),
    I32(i32),
    U32(u32),
    F32(f32),
    Vec2(crate::Vec2),
    Vec3(crate::Vec3),
    Vec4(crate::Vec4),
    Quat(crate::Quat),
    String(String),
    AssetId(crate::AssetId),
    Entity(Entity),
    /// Discriminant of a field whose kind is [`FieldKind::Enum`].
    Enum(u32),
    Option(Option<Box<FieldValue>>),
}

impl FieldValue {
    pub fn kind(&self) -> FieldKind {
        match self {
            Self::Bool(_) => FieldKind::Bool,
            Self::I32(_) => FieldKind::I32,
            Self::U32(_) => FieldKind::U32,
            Self::F32(_) => FieldKind::F32,
            Self::Vec2(_) => FieldKind::Vec2,
            Self::Vec3(_) => FieldKind::Vec3,
            Self::Vec4(_) => FieldKind::Vec4,
            Self::Quat(_) => FieldKind::Quat,
            Self::String(_) => FieldKind::String,
            Self::AssetId(_) => FieldKind::AssetId,
            Self::Entity(_) => FieldKind::Entity,
            Self::Enum(_) => FieldKind::Enum,
            Self::Option(_) => FieldKind::Nested,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldValueError {
    /// The entity does not hold this component.
    Missing,
    /// The value's kind does not match the field's.
    Kind,
    UnknownField,
}

impl fmt::Display for FieldValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => write!(f, "field: entity has no such component"),
            Self::Kind => write!(f, "field: value kind does not match the field"),
            Self::UnknownField => write!(f, "field: unknown field"),
        }
    }
}

impl std::error::Error for FieldValueError {}

/// A struct field the dynamic path can read and write.
///
/// [`crate::Component`]'s derive implements it for every field type in this crate. A project
/// field type implements it once and is then visible to the inspector, schema-driven consumers
/// and Lua.
pub trait Field: Clone + Sized {
    const KIND: FieldKind;
    /// Names of the enum values, by discriminant, for fields of [`FieldKind::Enum`]. Empty when
    /// the field is not an enum or its values have no stable names.
    const VARIANTS: &'static [&'static str] = &[];

    fn to_value(&self) -> FieldValue;
    fn from_value(value: &FieldValue) -> Option<Self>;
}

macro_rules! simple_field {
    ($type:ty, $kind:ident, $variant:ident) => {
        impl Field for $type {
            const KIND: FieldKind = FieldKind::$kind;

            fn to_value(&self) -> FieldValue {
                FieldValue::$variant(self.clone())
            }

            fn from_value(value: &FieldValue) -> Option<Self> {
                match value {
                    FieldValue::$variant(inner) => Some(*inner),
                    _ => None,
                }
            }
        }
    };
}

simple_field!(bool, Bool, Bool);
simple_field!(i32, I32, I32);
simple_field!(u32, U32, U32);
simple_field!(f32, F32, F32);
simple_field!(crate::Vec2, Vec2, Vec2);
simple_field!(crate::Vec3, Vec3, Vec3);
simple_field!(crate::Vec4, Vec4, Vec4);
simple_field!(crate::Quat, Quat, Quat);
simple_field!(crate::AssetId, AssetId, AssetId);
simple_field!(Entity, Entity, Entity);

impl Field for String {
    const KIND: FieldKind = FieldKind::String;

    fn to_value(&self) -> FieldValue {
        FieldValue::String(self.clone())
    }

    fn from_value(value: &FieldValue) -> Option<Self> {
        match value {
            FieldValue::String(inner) => Some(inner.clone()),
            _ => None,
        }
    }
}

impl<T: Field> Field for Option<T> {
    const KIND: FieldKind = T::KIND;
    const VARIANTS: &'static [&'static str] = T::VARIANTS;

    fn to_value(&self) -> FieldValue {
        FieldValue::Option(self.as_ref().map(|value| Box::new(value.to_value())))
    }

    fn from_value(value: &FieldValue) -> Option<Self> {
        match value {
            FieldValue::Option(inner) => match inner {
                Some(inner) => T::from_value(inner).map(Some),
                None => Some(None),
            },
            _ => None,
        }
    }
}

/// A component type: a cloneable value stored per entity under a stable [`ComponentKey`].
///
/// Registration happens in [`registry`]; the derive in `scene_macros` implements this for a
/// struct whose fields implement [`Field`]. A component with enum variants or nested shapes
/// hand-writes the trait (the engine's `MeshRenderer`, `Collider` and `Light` do).
pub trait Component: Clone + 'static {
    /// Stable snake_case name written to `.ron` and cooked files.
    const KEY: ComponentKey;
    /// Bumped by hand when the field set changes incompatibly.
    const VERSION: u16 = 1;
    /// Field metadata. Not serialized; adding a field never breaks an existing file.
    const FIELDS: &'static [FieldSchema] = &[];

    fn schema() -> &'static ComponentSchema;

    fn get_field(&self, field: &'static FieldSchema) -> Option<FieldValue>;
    fn set_field(
        &mut self,
        field: &'static FieldSchema,
        value: &FieldValue,
    ) -> Result<(), FieldValueError>;

    /// Dynamic read by field name.
    fn field_value(&self, name: &str) -> Option<FieldValue> {
        let field = Self::schema().field(name)?;
        self.get_field(field)
    }

    /// Dynamic write by field name.
    fn set_field_named(&mut self, name: &str, value: &FieldValue) -> Result<(), FieldValueError> {
        let field = Self::schema()
            .field(name)
            .ok_or(FieldValueError::UnknownField)?;
        self.set_field(field, value)
    }

    /// The type's [`ComponentId`], registering the type on first use when a project forgot to.
    fn id() -> ComponentId {
        registry::id_of_or_register::<Self>()
    }

    /// A value the dynamic path creates when a script adds this component to an entity that
    /// lacks it, or `None` when the type has no meaningful default. The derive implements it for
    /// a struct that also derives `Default`; a hand-written component opts in by overriding it.
    fn default_value() -> Option<Self> {
        None
    }

    /// A value the dynamic path builds from named fields — a saved scene, a cooked blob, a
    /// prefab — with an absent field left at its `Default`.
    ///
    /// The default implementation asks the type for its dynamic default and overwrites the named
    /// fields, so a type that can be created already supports being loaded; a type with neither
    /// a default nor an override is not loadable by name. Refuses when a value of the wrong kind
    /// arrives, the same rule [`Component::set_field`] applies.
    fn from_field(fields: &[(&'static FieldSchema, FieldValue)]) -> Option<Self> {
        let mut value = Self::default_value()?;
        for (field, field_value) in fields {
            value.set_field(field, field_value).ok()?;
        }
        Some(value)
    }

    /// A fresh erased column for the dynamic path, which creates one before the first typed
    /// insert.
    fn make_column() -> Box<dyn ErasedColumn> {
        Box::new(crate::Column::<Self>::new())
    }
}

/// A mutable borrow of one component value. Writing through [`DerefMut`] stamps the scene's
/// current epoch, which change filters compare against.
pub struct Mut<'a, T> {
    value: &'a mut T,
    stamp: &'a mut u64,
    epoch: u64,
}

impl<'a, T> Mut<'a, T> {
    pub(crate) fn new(value: &'a mut T, stamp: &'a mut u64, epoch: u64) -> Self {
        Self {
            value,
            stamp,
            epoch,
        }
    }

    /// Marks the value changed without writing it, for a consumer that decides after inspection.
    pub fn mark_changed(&mut self) {
        *self.stamp = self.epoch;
    }

    pub fn into_inner(self) -> &'a mut T {
        self.value
    }
}

impl<T> std::ops::Deref for Mut<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value
    }
}

impl<T> std::ops::DerefMut for Mut<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        *self.stamp = self.epoch;
        self.value
    }
}

impl<T: fmt::Debug> fmt::Debug for Mut<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.value, f)
    }
}

/// Which components an entity holds: four 64-bit words, 256 component types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ComponentMask(pub(crate) [u64; 4]);

impl ComponentMask {
    pub const EMPTY: Self = Self([0; 4]);

    pub const fn contains(self, id: ComponentId) -> bool {
        self.0[id.word()] & id.bit() != 0
    }

    pub fn iter(self) -> ComponentMaskIter {
        ComponentMaskIter {
            words: self.0,
            cursor: 0,
        }
    }

    pub(crate) fn insert(&mut self, id: ComponentId) {
        self.0[id.word()] |= id.bit();
    }

    pub(crate) fn remove(&mut self, id: ComponentId) {
        self.0[id.word()] &= !id.bit();
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ComponentMaskIter {
    words: [u64; 4],
    cursor: u16,
}

impl Iterator for ComponentMaskIter {
    type Item = ComponentId;

    fn next(&mut self) -> Option<Self::Item> {
        while (self.cursor as usize) < registry::MAX_COMPONENTS as usize {
            let raw = self.cursor;
            self.cursor += 1;
            let id = ComponentId::from_raw(raw)?;
            if self.words[id.word()] & id.bit() != 0 {
                return Some(id);
            }
        }
        None
    }
}

impl Scene {
    pub fn insert<T: Component>(&mut self, entity: Entity, value: T) -> Result<Option<T>, Error> {
        let slot = self.slot(entity)?;
        let id = T::id();
        self.ensure_column::<T>(id);
        let epoch = self.change_tick;
        let column = self
            .column_mut::<T>(id)
            .ok_or(Error::ComponentUnregistered)?;
        match column.insert(entity, value, epoch) {
            Ok(previous) => {
                self.masks[slot].insert(id);
                Ok(previous)
            }
            Err(crate::column::InsertError::StaleGeneration(_)) => Err(Error::StaleEntity),
        }
    }

    pub fn get<T: Component>(&self, entity: Entity) -> Result<Option<&T>, Error> {
        self.slot(entity)?;
        let id = T::id();
        Ok(self.column::<T>(id).and_then(|column| column.get(entity)))
    }

    pub fn get_mut<T: Component>(&mut self, entity: Entity) -> Result<Option<Mut<'_, T>>, Error> {
        self.slot(entity)?;
        let id = T::id();
        let epoch = self.change_tick;
        Ok(self
            .column_mut::<T>(id)
            .and_then(|column| column.get_mut(entity, epoch)))
    }

    pub fn remove<T: Component>(&mut self, entity: Entity) -> Result<Option<T>, Error> {
        let slot = self.slot(entity)?;
        let id = T::id();
        let epoch = self.change_tick;
        let value = self
            .column_mut::<T>(id)
            .and_then(|column| column.remove(entity));
        if value.is_some() {
            self.masks[slot].remove(id);
            self.removed_log.push((id, entity, epoch));
        }
        Ok(value)
    }

    pub fn iter<'a, T: Component + 'a>(&'a self) -> impl Iterator<Item = (Entity, &'a T)> + 'a {
        self.column::<T>(T::id())
            .into_iter()
            .flat_map(|column| column.iter())
    }

    pub fn iter_mut<'a, T: Component + 'a>(
        &'a mut self,
    ) -> impl Iterator<Item = (Entity, Mut<'a, T>)> + 'a {
        let epoch = self.change_tick;
        self.column_mut::<T>(T::id())
            .into_iter()
            .flat_map(move |column| column.iter_mut(epoch))
    }

    pub fn has<T: Component>(&self, entity: Entity) -> Result<bool, Error> {
        let slot = self.slot(entity)?;
        Ok(self.masks[slot].contains(T::id()))
    }

    pub fn components(&self, entity: Entity) -> Result<ComponentMask, Error> {
        let slot = self.slot(entity)?;
        Ok(self.masks[slot])
    }

    /// Every registered component type in id order.
    pub fn component_kinds() -> impl Iterator<Item = (ComponentId, &'static ComponentSchema)> {
        with_registry(|registry| registry.iter().collect::<Vec<_>>()).into_iter()
    }

    /// Typed column by id, or `None` if no column has ever held a value of the type.
    pub(crate) fn column<T: Component>(&self, id: ComponentId) -> Option<&crate::Column<T>> {
        self.columns
            .get(id.index())?
            .as_ref()?
            .as_any()
            .downcast_ref::<crate::Column<T>>()
    }

    pub(crate) fn column_mut<T: Component>(
        &mut self,
        id: ComponentId,
    ) -> Option<&mut crate::Column<T>> {
        self.columns
            .get_mut(id.index())?
            .as_mut()?
            .as_any_mut()
            .downcast_mut::<crate::Column<T>>()
    }

    /// Creates the erased column for `T` on first insert; one allocation per scene per type.
    fn ensure_column<T: Component>(&mut self, id: ComponentId) {
        if self.columns.len() <= id.index() {
            self.columns.resize_with(id.index() + 1, || None);
        }
        let slot = &mut self.columns[id.index()];
        if slot.is_none() {
            *slot = Some(Box::new(crate::Column::<T>::new()));
        }
    }

    /// Erased column by id, for schema-driven consumers.
    pub fn erased_column(&self, id: ComponentId) -> Option<&dyn ErasedColumn> {
        self.columns.get(id.index())?.as_deref()
    }
}
