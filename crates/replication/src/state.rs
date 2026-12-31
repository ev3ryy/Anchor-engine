//! Quantized authoritative state: entity transforms and schema-shaped components.

use std::collections::BTreeMap;

use scene::Entity;
use scene::{FieldValue, Quat, Scene, Vec3};

use crate::Error;
use crate::bits::{BitReader, BitWriter};
use crate::schema::{ArchetypeId, NetComponentId, NetId, NetValue, Quantizer, ResolvedSchema};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransformState {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for TransformState {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}

pub const POSITION_MIN: f32 = -8192.0;
pub const POSITION_MAX: f32 = 8192.0;
pub const POSITION_BITS: u8 = 24;
pub const SCALE_MIN: f32 = -64.0;
pub const SCALE_MAX: f32 = 64.0;
pub const SCALE_BITS: u8 = 16;

const POSITION_QUANTIZER: Quantizer = Quantizer::Vec3Quantized {
    min: Vec3::new(POSITION_MIN, POSITION_MIN, POSITION_MIN),
    max: Vec3::new(POSITION_MAX, POSITION_MAX, POSITION_MAX),
    bits: POSITION_BITS,
};
const SCALE_QUANTIZER: Quantizer = Quantizer::Vec3Quantized {
    min: Vec3::new(SCALE_MIN, SCALE_MIN, SCALE_MIN),
    max: Vec3::new(SCALE_MAX, SCALE_MAX, SCALE_MAX),
    bits: SCALE_BITS,
};

impl TransformState {
    pub fn from_scene(transform: scene::Transform) -> Self {
        Self {
            translation: transform.translation,
            rotation: transform.rotation,
            scale: transform.scale,
        }
    }

    /// Quantizes and snaps the transform the same way a receiver will see it.
    pub fn quantized(self) -> Result<Self, Error> {
        let translation = match POSITION_QUANTIZER.quantize(&NetValue::Vec3(self.translation))? {
            NetValue::Vec3(value) => value,
            _ => return Err(Error::Schema("transform quantizer mismatch")),
        };
        let rotation = match Quantizer::QuatSmall.quantize(&NetValue::Quat(self.rotation))? {
            NetValue::Quat(value) => value,
            _ => return Err(Error::Schema("transform quantizer mismatch")),
        };
        let scale = match SCALE_QUANTIZER.quantize(&NetValue::Vec3(self.scale))? {
            NetValue::Vec3(value) => value,
            _ => return Err(Error::Schema("transform quantizer mismatch")),
        };
        Ok(Self {
            translation,
            rotation,
            scale,
        })
    }

    pub fn encode(&self, w: &mut BitWriter) -> Result<(), Error> {
        let snapped = self.quantized()?;
        POSITION_QUANTIZER.encode(&NetValue::Vec3(snapped.translation), w)?;
        Quantizer::QuatSmall.encode(&NetValue::Quat(snapped.rotation), w)?;
        SCALE_QUANTIZER.encode(&NetValue::Vec3(snapped.scale), w)?;
        Ok(())
    }

    pub fn decode(r: &mut BitReader<'_>) -> Result<Self, Error> {
        let translation = match POSITION_QUANTIZER.decode(r)? {
            NetValue::Vec3(value) => value,
            _ => return Err(Error::Protocol("bad transform translation")),
        };
        let rotation = match Quantizer::QuatSmall.decode(r)? {
            NetValue::Quat(value) => value,
            _ => return Err(Error::Protocol("bad transform rotation")),
        };
        let scale = match SCALE_QUANTIZER.decode(r)? {
            NetValue::Vec3(value) => value,
            _ => return Err(Error::Protocol("bad transform scale")),
        };
        Ok(Self {
            translation,
            rotation,
            scale,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComponentState {
    pub fields: BTreeMap<u16, NetValue>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntityState {
    pub archetype: ArchetypeId,
    pub transform: TransformState,
    pub components: BTreeMap<NetComponentId, ComponentState>,
}

impl EntityState {
    pub fn new(archetype: ArchetypeId) -> Self {
        Self {
            archetype,
            transform: TransformState::default(),
            components: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldState {
    entities: BTreeMap<NetId, EntityState>,
}

impl WorldState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, id: NetId) -> Option<&EntityState> {
        self.entities.get(&id)
    }

    pub fn get_mut(&mut self, id: NetId) -> Option<&mut EntityState> {
        self.entities.get_mut(&id)
    }

    pub fn insert(&mut self, id: NetId, state: EntityState) -> Option<EntityState> {
        self.entities.insert(id, state)
    }

    pub fn remove(&mut self, id: NetId) -> Option<EntityState> {
        self.entities.remove(&id)
    }

    pub fn contains(&self, id: NetId) -> bool {
        self.entities.contains_key(&id)
    }

    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&NetId, &EntityState)> {
        self.entities.iter()
    }

    pub fn ids(&self) -> impl Iterator<Item = NetId> + '_ {
        self.entities.keys().copied()
    }

    pub fn retain(&mut self, mut keep: impl FnMut(NetId, &EntityState) -> bool) {
        self.entities.retain(|id, state| keep(*id, state));
    }

    /// Captures and quantizes authoritative scene entities. Values are snapped before any
    /// baseline comparison so client and server compare identical numbers.
    pub fn capture(
        scene: &Scene,
        schema: &ResolvedSchema,
        entities: impl IntoIterator<Item = (NetId, Entity, ArchetypeId)>,
    ) -> Result<Self, Error> {
        let mut out = Self::new();
        for (net_id, entity, archetype) in entities {
            let local = scene
                .local(entity)
                .map_err(|_| Error::Protocol("capture of stale scene entity"))?;
            let mut state = EntityState {
                archetype,
                transform: TransformState::from_scene(local).quantized()?,
                components: BTreeMap::new(),
            };
            for component in schema.components() {
                let present = scene
                    .contains(entity, component.scene_id)
                    .map_err(|_| Error::Protocol("capture of stale scene entity"))?;
                if !present {
                    continue;
                }
                let mut fields = BTreeMap::new();
                for field in component.fields.values() {
                    let value = scene
                        .get_field(entity, component.scene_id, field.schema)
                        .ok_or(Error::MissingField(field.schema.name))?;
                    let net = NetValue::from_field(&value)?;
                    let snapped = field.quantizer.quantize(&net)?;
                    fields.insert(field.id, snapped);
                }
                state
                    .components
                    .insert(component.id, ComponentState { fields });
            }
            if out.entities.insert(net_id, state).is_some() {
                return Err(Error::Protocol("duplicate net id during capture"));
            }
        }
        Ok(out)
    }
}

/// Writes one quantized entity state into a local scene entity. Components absent from `state`
/// are removed, and transform fields are written back as local transform.
pub fn write_entity(
    scene: &mut Scene,
    entity: Entity,
    schema: &ResolvedSchema,
    state: &EntityState,
) -> Result<(), Error> {
    scene
        .set_local_position(entity, state.transform.translation)
        .map_err(|_| Error::Protocol("write to stale scene entity"))?;
    scene
        .set_local_rotation(entity, state.transform.rotation)
        .map_err(|_| Error::Protocol("write to stale scene entity"))?;
    scene
        .set_local_scale(entity, state.transform.scale)
        .map_err(|_| Error::Protocol("write to stale scene entity"))?;

    for component in schema.components() {
        let maybe = state.components.get(&component.id);
        let present = scene
            .contains(entity, component.scene_id)
            .map_err(|_| Error::Protocol("write to stale scene entity"))?;
        match maybe {
            Some(component_state) => {
                let mut pairs: Vec<(&'static scene::FieldSchema, FieldValue)> =
                    Vec::with_capacity(component_state.fields.len());
                for field in component.fields.values() {
                    let value = component_state
                        .fields
                        .get(&field.id)
                        .ok_or(Error::MissingField(field.schema.name))?;
                    pairs.push((field.schema, value.to_field()));
                }
                if present {
                    for (field, value) in &pairs {
                        scene
                            .set_field(entity, component.scene_id, field, value)
                            .map_err(|_| {
                                Error::MissingComponent(component_name(schema, component.id))
                            })?;
                    }
                } else {
                    let inserted = scene
                        .insert_value(entity, component.scene_id, &pairs)
                        .map_err(|_| {
                            Error::MissingComponent(component_name(schema, component.id))
                        })?;
                    if !inserted {
                        return Err(Error::MissingComponent(component_name(
                            schema,
                            component.id,
                        )));
                    }
                }
            }
            None => {
                if present {
                    scene
                        .remove_id(entity, component.scene_id)
                        .map_err(|_| Error::Protocol("remove from stale scene entity"))?;
                }
            }
        }
    }
    Ok(())
}

fn component_name(schema: &ResolvedSchema, id: NetComponentId) -> &'static str {
    schema
        .component(id)
        .and_then(|component| scene::with_registry(|registry| registry.key_of(component.scene_id)))
        .map(|key| key.as_str())
        .unwrap_or("component")
}
