//! Full baseline and delta snapshot wire formats with checked decoding.

use std::collections::{BTreeMap, BTreeSet};

use crate::Error;
use crate::bits::{BitReader, BitWriter};
use crate::events::ReplicatedEvent;
use crate::schema::{
    ArchetypeId, Epoch, NetComponentId, NetId, NetValue, Quantizer, ResolvedSchema,
};
use crate::state::{ComponentState, EntityState, TransformState, WorldState};

const MOTION_QUANTIZER: Quantizer = Quantizer::Vec3Quantized {
    min: scene::Vec3::splat(-64.0),
    max: scene::Vec3::splat(64.0),
    bits: 16,
};

#[derive(Clone, Copy, Debug)]
pub struct ReplicationLimits {
    pub max_entities: usize,
    pub max_components_per_entity: usize,
    pub max_fields_per_component: usize,
    pub max_removed: usize,
    pub max_events: usize,
    pub max_event_payload: usize,
    pub max_snapshot_bytes: usize,
}

impl Default for ReplicationLimits {
    fn default() -> Self {
        Self {
            max_entities: 8192,
            max_components_per_entity: 64,
            max_fields_per_component: 128,
            max_removed: 4096,
            max_events: 512,
            max_event_payload: 512,
            max_snapshot_bytes: 256 * 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComponentFull {
    pub id: NetComponentId,
    pub fields: BTreeMap<u16, NetValue>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComponentDelta {
    pub id: NetComponentId,
    pub removed: bool,
    pub full: bool,
    pub fields: Vec<(u16, NetValue)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntitySpawn {
    pub id: NetId,
    pub archetype: ArchetypeId,
    pub transform: TransformState,
    pub components: Vec<ComponentFull>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntityDelta {
    pub id: NetId,
    pub transform: Option<TransformState>,
    pub components: Vec<ComponentDelta>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Spawn(EntitySpawn),
    Update(EntityDelta),
}

impl Change {
    pub fn net_id(&self) -> NetId {
        match self {
            Self::Spawn(spawn) => spawn.id,
            Self::Update(update) => update.id,
        }
    }
}

/// Predicted movement state of the owner at the snapshot tick: linear velocity and grounding.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OwnerMotion {
    pub linear_velocity: scene::Vec3,
    pub on_ground: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub epoch: Epoch,
    pub snapshot_id: u32,
    pub tick: u64,
    pub baseline_id: u32,
    pub last_cmd_seq: u32,
    pub last_cmd_tick: u32,
    pub owner_state: Option<(NetId, EntityState)>,
    pub owner_motion: Option<OwnerMotion>,
    pub removed: Vec<NetId>,
    pub changes: Vec<Change>,
    pub events: Vec<ReplicatedEvent>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Baseline {
    pub epoch: Epoch,
    pub baseline_id: u32,
    pub tick: u64,
    pub state: WorldState,
}

fn check_count(value: u64, max: usize, what: &'static str) -> Result<usize, Error> {
    if value > max as u64 {
        return Err(Error::Protocol(what));
    }
    Ok(value as usize)
}

fn encode_full_component(
    w: &mut BitWriter,
    schema: &ResolvedSchema,
    id: NetComponentId,
    fields: &BTreeMap<u16, NetValue>,
) -> Result<(), Error> {
    let component = schema
        .component(id)
        .ok_or(Error::Protocol("unknown component in snapshot"))?;
    if fields.len() != component.fields.len() {
        return Err(Error::Protocol("full component does not carry all fields"));
    }
    w.write_u16(id.0)?;
    for field in component.fields.values() {
        let value = fields
            .get(&field.id)
            .ok_or(Error::Protocol("missing field in full component"))?;
        field.quantizer.encode(value, w)?;
    }
    Ok(())
}

fn decode_full_component(
    r: &mut BitReader<'_>,
    schema: &ResolvedSchema,
    limits: &ReplicationLimits,
) -> Result<ComponentFull, Error> {
    let raw = r.read_u16()?;
    let id = NetComponentId(raw);
    let component = schema
        .component(id)
        .ok_or(Error::Protocol("unknown component in snapshot"))?;
    check_count(
        component.fields.len() as u64,
        limits.max_fields_per_component,
        "component exceeds field limit",
    )?;
    let mut fields = BTreeMap::new();
    for field in component.fields.values() {
        let value = field.quantizer.decode(r)?;
        fields.insert(field.id, value);
    }
    Ok(ComponentFull { id, fields })
}

fn encode_entity_state(
    w: &mut BitWriter,
    schema: &ResolvedSchema,
    limits: &ReplicationLimits,
    state: &EntityState,
) -> Result<(), Error> {
    if state.components.len() > limits.max_components_per_entity {
        return Err(Error::Protocol("too many components in entity"));
    }
    w.write_u16(state.archetype.0)?;
    state.transform.encode(w)?;
    w.write_u16(state.components.len() as u16)?;
    for (id, component) in &state.components {
        encode_full_component(w, schema, *id, &component.fields)?;
    }
    Ok(())
}

fn decode_entity_state(
    r: &mut BitReader<'_>,
    schema: &ResolvedSchema,
    limits: &ReplicationLimits,
) -> Result<EntityState, Error> {
    let archetype = ArchetypeId(r.read_u16()?);
    let transform = TransformState::decode(r)?;
    let count = check_count(
        u64::from(r.read_u16()?),
        limits.max_components_per_entity,
        "too many components in entity",
    )?;
    let mut components = BTreeMap::new();
    for _ in 0..count {
        let full = decode_full_component(r, schema, limits)?;
        if components
            .insert(
                full.id,
                ComponentState {
                    fields: full.fields,
                },
            )
            .is_some()
        {
            return Err(Error::Protocol("duplicate component in entity"));
        }
    }
    Ok(EntityState {
        archetype,
        transform,
        components,
    })
}

impl Baseline {
    pub fn encode(
        &self,
        schema: &ResolvedSchema,
        limits: &ReplicationLimits,
    ) -> Result<Vec<u8>, Error> {
        let mut w = BitWriter::with_capacity(256);
        w.write_u32(self.epoch.0)?;
        w.write_u32(self.baseline_id)?;
        w.write_u64(self.tick)?;
        let count = self.state.len();
        if count > limits.max_entities || count > u16::MAX as usize {
            return Err(Error::Protocol("baseline exceeds entity limit"));
        }
        w.write_u16(count as u16)?;
        for (id, entity) in self.state.iter() {
            w.write_u32(id.0)?;
            encode_entity_state(&mut w, schema, limits, entity)?;
        }
        let bytes = w.into_bytes();
        if bytes.len() > crate::protocol::MAX_BASELINE_BYTES {
            return Err(Error::Protocol("baseline exceeds byte limit"));
        }
        Ok(bytes)
    }

    pub fn decode(
        data: &[u8],
        schema: &ResolvedSchema,
        limits: &ReplicationLimits,
    ) -> Result<Self, Error> {
        if data.len() > crate::protocol::MAX_BASELINE_BYTES {
            return Err(Error::Protocol("baseline exceeds byte limit"));
        }
        let mut r = BitReader::new(data);
        let epoch = Epoch(r.read_u32()?);
        let baseline_id = r.read_u32()?;
        let tick = r.read_u64()?;
        let count = check_count(
            u64::from(r.read_u16()?),
            limits.max_entities,
            "baseline exceeds entity limit",
        )?;
        let mut state = WorldState::new();
        for _ in 0..count {
            let net_id = NetId(r.read_u32()?);
            let entity = decode_entity_state(&mut r, schema, limits)?;
            if state.insert(net_id, entity).is_some() {
                return Err(Error::Protocol("duplicate net id in baseline"));
            }
        }
        r.finish()?;
        Ok(Self {
            epoch,
            baseline_id,
            tick,
            state,
        })
    }
}

impl Snapshot {
    pub fn encode(
        &self,
        schema: &ResolvedSchema,
        limits: &ReplicationLimits,
    ) -> Result<Vec<u8>, Error> {
        let mut w = BitWriter::with_capacity(256);
        w.write_u32(self.epoch.0)?;
        w.write_u32(self.snapshot_id)?;
        w.write_u64(self.tick)?;
        w.write_u32(self.baseline_id)?;
        w.write_u32(self.last_cmd_seq)?;
        w.write_u32(self.last_cmd_tick)?;
        match &self.owner_state {
            Some((owner, state)) => {
                w.write_bit(true);
                w.write_u32(owner.0)?;
                encode_entity_state(&mut w, schema, limits, state)?;
                match &self.owner_motion {
                    Some(motion) => {
                        w.write_bit(true);
                        MOTION_QUANTIZER.encode(
                            &NetValue::Vec3(motion.linear_velocity),
                            &mut w,
                        )?;
                        w.write_bit(motion.on_ground);
                    }
                    None => w.write_bit(false),
                }
            }
            None => w.write_bit(false),
        }
        if self.removed.len() > limits.max_removed || self.removed.len() > u16::MAX as usize {
            return Err(Error::Protocol("too many removed entities"));
        }
        w.write_u16(self.removed.len() as u16)?;
        for id in &self.removed {
            w.write_u32(id.0)?;
        }
        if self.changes.len() > limits.max_entities || self.changes.len() > u16::MAX as usize {
            return Err(Error::Protocol("too many changes in snapshot"));
        }
        w.write_u16(self.changes.len() as u16)?;
        for change in &self.changes {
            match change {
                Change::Spawn(spawn) => {
                    w.write_bit(true);
                    w.write_u32(spawn.id.0)?;
                    w.write_u16(spawn.archetype.0)?;
                    spawn.transform.encode(&mut w)?;
                    if spawn.components.len() > limits.max_components_per_entity {
                        return Err(Error::Protocol("too many components in spawn"));
                    }
                    w.write_u16(spawn.components.len() as u16)?;
                    for component in &spawn.components {
                        encode_full_component(&mut w, schema, component.id, &component.fields)?;
                    }
                }
                Change::Update(update) => {
                    w.write_bit(false);
                    w.write_u32(update.id.0)?;
                    match &update.transform {
                        Some(transform) => {
                            w.write_bit(true);
                            transform.encode(&mut w)?;
                        }
                        None => w.write_bit(false),
                    }
                    if update.components.len() > limits.max_components_per_entity {
                        return Err(Error::Protocol("too many component deltas"));
                    }
                    w.write_u16(update.components.len() as u16)?;
                    for delta in &update.components {
                        let component = schema
                            .component(delta.id)
                            .ok_or(Error::Protocol("unknown component in delta"))?;
                        w.write_u16(delta.id.0)?;
                        w.write_bit(delta.removed);
                        w.write_bit(delta.full);
                        if delta.removed {
                            if !delta.fields.is_empty() {
                                return Err(Error::Protocol("removed component carries fields"));
                            }
                            continue;
                        }
                        if delta.full {
                            if delta.fields.len() != component.fields.len() {
                                return Err(Error::Protocol(
                                    "full delta does not carry all fields",
                                ));
                            }
                            let map: BTreeMap<u16, NetValue> =
                                delta.fields.iter().cloned().collect();
                            if map.len() != delta.fields.len() {
                                return Err(Error::Protocol("duplicate field in delta"));
                            }
                            for field in component.fields.values() {
                                let value = map
                                    .get(&field.id)
                                    .ok_or(Error::Protocol("missing field in full delta"))?;
                                field.quantizer.encode(value, &mut w)?;
                            }
                        } else {
                            if delta.fields.len() > limits.max_fields_per_component {
                                return Err(Error::Protocol("too many field deltas"));
                            }
                            w.write_u16(delta.fields.len() as u16)?;
                            let mut seen = BTreeSet::new();
                            for (field_id, value) in &delta.fields {
                                let field = component
                                    .fields
                                    .get(field_id)
                                    .ok_or(Error::Protocol("unknown field in delta"))?;
                                if !seen.insert(*field_id) {
                                    return Err(Error::Protocol("duplicate field in delta"));
                                }
                                w.write_u16(*field_id)?;
                                field.quantizer.encode(value, &mut w)?;
                            }
                        }
                    }
                }
            }
        }
        if self.events.len() > limits.max_events || self.events.len() > u16::MAX as usize {
            return Err(Error::Protocol("too many events in snapshot"));
        }
        w.write_u16(self.events.len() as u16)?;
        for event in &self.events {
            event.encode(&mut w, limits.max_event_payload)?;
        }
        let bytes = w.into_bytes();
        if bytes.len() > limits.max_snapshot_bytes {
            return Err(Error::Protocol("snapshot exceeds byte limit"));
        }
        Ok(bytes)
    }

    pub fn decode(
        data: &[u8],
        schema: &ResolvedSchema,
        limits: &ReplicationLimits,
    ) -> Result<Self, Error> {
        if data.len() > limits.max_snapshot_bytes {
            return Err(Error::Protocol("snapshot exceeds byte limit"));
        }
        let mut r = BitReader::new(data);
        let epoch = Epoch(r.read_u32()?);
        let snapshot_id = r.read_u32()?;
        let tick = r.read_u64()?;
        let baseline_id = r.read_u32()?;
        let last_cmd_seq = r.read_u32()?;
        let last_cmd_tick = r.read_u32()?;
        let (owner_state, owner_motion) = if r.read_bit()? {
            let owner = NetId(r.read_u32()?);
            let state = decode_entity_state(&mut r, schema, limits)?;
            let motion = if r.read_bit()? {
                let velocity = match MOTION_QUANTIZER.decode(&mut r)? {
                    NetValue::Vec3(value) => value,
                    _ => return Err(Error::Protocol("bad owner motion velocity")),
                };
                Some(OwnerMotion {
                    linear_velocity: velocity,
                    on_ground: r.read_bit()?,
                })
            } else {
                None
            };
            (Some((owner, state)), motion)
        } else {
            (None, None)
        };
        let removed_count = check_count(
            u64::from(r.read_u16()?),
            limits.max_removed,
            "too many removed entities",
        )?;
        let mut removed = Vec::with_capacity(removed_count);
        for _ in 0..removed_count {
            removed.push(NetId(r.read_u32()?));
        }
        let change_count = check_count(
            u64::from(r.read_u16()?),
            limits.max_entities,
            "too many changes in snapshot",
        )?;
        let mut changes = Vec::with_capacity(change_count);
        for _ in 0..change_count {
            if r.read_bit()? {
                let id = NetId(r.read_u32()?);
                let archetype = ArchetypeId(r.read_u16()?);
                let transform = TransformState::decode(&mut r)?;
                let component_count = check_count(
                    u64::from(r.read_u16()?),
                    limits.max_components_per_entity,
                    "too many components in spawn",
                )?;
                let mut components = Vec::with_capacity(component_count);
                let mut seen = BTreeSet::new();
                for _ in 0..component_count {
                    let full = decode_full_component(&mut r, schema, limits)?;
                    if !seen.insert(full.id) {
                        return Err(Error::Protocol("duplicate component in spawn"));
                    }
                    components.push(full);
                }
                changes.push(Change::Spawn(EntitySpawn {
                    id,
                    archetype,
                    transform,
                    components,
                }));
            } else {
                let id = NetId(r.read_u32()?);
                let transform = if r.read_bit()? {
                    Some(TransformState::decode(&mut r)?)
                } else {
                    None
                };
                let component_count = check_count(
                    u64::from(r.read_u16()?),
                    limits.max_components_per_entity,
                    "too many component deltas",
                )?;
                let mut components = Vec::with_capacity(component_count);
                let mut seen_components = BTreeSet::new();
                for _ in 0..component_count {
                    let id = NetComponentId(r.read_u16()?);
                    let component = schema
                        .component(id)
                        .ok_or(Error::Protocol("unknown component in delta"))?;
                    if !seen_components.insert(id) {
                        return Err(Error::Protocol("duplicate component delta"));
                    }
                    let removed = r.read_bit()?;
                    let full = r.read_bit()?;
                    if removed {
                        if full {
                            return Err(Error::Protocol("removed component marked full"));
                        }
                        components.push(ComponentDelta {
                            id,
                            removed,
                            full,
                            fields: Vec::new(),
                        });
                        continue;
                    }
                    let mut fields = Vec::new();
                    if full {
                        fields.reserve(component.fields.len());
                        for field in component.fields.values() {
                            let value = field.quantizer.decode(&mut r)?;
                            fields.push((field.id, value));
                        }
                    } else {
                        let field_count = check_count(
                            u64::from(r.read_u16()?),
                            limits.max_fields_per_component,
                            "too many field deltas",
                        )?;
                        let mut seen = BTreeSet::new();
                        fields.reserve(field_count);
                        for _ in 0..field_count {
                            let field_id = r.read_u16()?;
                            let field = component
                                .fields
                                .get(&field_id)
                                .ok_or(Error::Protocol("unknown field in delta"))?;
                            if !seen.insert(field_id) {
                                return Err(Error::Protocol("duplicate field in delta"));
                            }
                            let value = field.quantizer.decode(&mut r)?;
                            fields.push((field_id, value));
                        }
                    }
                    components.push(ComponentDelta {
                        id,
                        removed,
                        full,
                        fields,
                    });
                }
                changes.push(Change::Update(EntityDelta {
                    id,
                    transform,
                    components,
                }));
            }
        }
        let event_count = check_count(
            u64::from(r.read_u16()?),
            limits.max_events,
            "too many events in snapshot",
        )?;
        let mut events = Vec::with_capacity(event_count);
        for _ in 0..event_count {
            events.push(ReplicatedEvent::decode(&mut r, limits.max_event_payload)?);
        }
        r.finish()?;
        Ok(Self {
            epoch,
            snapshot_id,
            tick,
            baseline_id,
            last_cmd_seq,
            last_cmd_tick,
            owner_state,
            owner_motion,
            removed,
            changes,
            events,
        })
    }

    /// Applies this delta to a stored baseline and returns the resulting full world state.
    pub fn apply_to(
        &self,
        baseline: &WorldState,
        schema: &ResolvedSchema,
    ) -> Result<WorldState, Error> {
        let mut out = baseline.clone();
        let mut touched = BTreeSet::new();
        for id in &self.removed {
            touched.insert(*id);
            out.remove(*id);
        }
        for change in &self.changes {
            let id = change.net_id();
            if !touched.insert(id) {
                return Err(Error::Protocol("entity changed twice in snapshot"));
            }
            match change {
                Change::Spawn(spawn) => {
                    let mut components = BTreeMap::new();
                    for full in &spawn.components {
                        let component = schema
                            .component(full.id)
                            .ok_or(Error::Protocol("unknown component in spawn"))?;
                        if full.fields.len() != component.fields.len() {
                            return Err(Error::Protocol("spawn component is not full"));
                        }
                        for field_id in full.fields.keys() {
                            if !component.fields.contains_key(field_id) {
                                return Err(Error::Protocol("unknown field in spawn"));
                            }
                        }
                        components.insert(
                            full.id,
                            ComponentState {
                                fields: full.fields.clone(),
                            },
                        );
                    }
                    out.insert(
                        id,
                        EntityState {
                            archetype: spawn.archetype,
                            transform: spawn.transform,
                            components,
                        },
                    );
                }
                Change::Update(update) => {
                    let Some(entity) = out.get_mut(id) else {
                        return Err(Error::Protocol("update for missing entity"));
                    };
                    if let Some(transform) = update.transform {
                        entity.transform = transform;
                    }
                    for delta in &update.components {
                        let component = schema
                            .component(delta.id)
                            .ok_or(Error::Protocol("unknown component in delta"))?;
                        if delta.removed {
                            entity.components.remove(&delta.id);
                            continue;
                        }
                        if delta.full {
                            let mut fields = BTreeMap::new();
                            if delta.fields.len() != component.fields.len() {
                                return Err(Error::Protocol("full delta is not full"));
                            }
                            for (field_id, value) in &delta.fields {
                                if !component.fields.contains_key(field_id) {
                                    return Err(Error::Protocol("unknown field in delta"));
                                }
                                fields.insert(*field_id, value.clone());
                            }
                            entity
                                .components
                                .insert(delta.id, ComponentState { fields });
                        } else {
                            let present = entity.components.contains_key(&delta.id);
                            if !present {
                                return Err(Error::Protocol("partial delta for absent component"));
                            }
                            let component_state = entity
                                .components
                                .get_mut(&delta.id)
                                .ok_or(Error::Protocol("missing component state"))?;
                            for (field_id, value) in &delta.fields {
                                if !component.fields.contains_key(field_id) {
                                    return Err(Error::Protocol("unknown field in delta"));
                                }
                                component_state.fields.insert(*field_id, value.clone());
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}
