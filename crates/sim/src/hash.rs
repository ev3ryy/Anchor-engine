//! Deterministic state hashing for replay tests and diagnostics. Never used for game decisions.

use physics::Physics;
use scene::{Entity, FieldValue, Scene};

/// FNV-1a writer with explicit little-endian encodings.
#[derive(Clone, Copy, Debug)]
pub struct StateHasher {
    hash: u64,
}

impl Default for StateHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl StateHasher {
    pub fn new() -> Self {
        Self {
            hash: 0xcbf2_9ce4_8422_2325,
        }
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.hash ^= u64::from(*byte);
            self.hash = self.hash.wrapping_mul(0x100_0000_01b3);
        }
    }

    pub fn write_u64(&mut self, value: u64) {
        self.write_bytes(&value.to_le_bytes());
    }

    pub fn write_u32(&mut self, value: u32) {
        self.write_bytes(&value.to_le_bytes());
    }

    pub fn write_f32(&mut self, value: f32) {
        self.write_u32(value.to_bits());
    }

    pub fn write_entity(&mut self, entity: Entity) {
        self.write_u64(entity.packed());
    }

    pub fn finish(self) -> u64 {
        self.hash
    }
}

fn absorb_value(hasher: &mut StateHasher, value: &FieldValue) {
    match value {
        FieldValue::Bool(value) => hasher.write_bytes(&[u8::from(*value)]),
        FieldValue::I32(value) => hasher.write_bytes(&value.to_le_bytes()),
        FieldValue::U32(value) => hasher.write_u32(*value),
        FieldValue::F32(value) => hasher.write_f32(*value),
        FieldValue::Vec2(value) => {
            hasher.write_f32(value.x);
            hasher.write_f32(value.y);
        }
        FieldValue::Vec3(value) => {
            hasher.write_f32(value.x);
            hasher.write_f32(value.y);
            hasher.write_f32(value.z);
        }
        FieldValue::Vec4(value) => {
            hasher.write_f32(value.x);
            hasher.write_f32(value.y);
            hasher.write_f32(value.z);
            hasher.write_f32(value.w);
        }
        FieldValue::Quat(value) => {
            hasher.write_f32(value.x);
            hasher.write_f32(value.y);
            hasher.write_f32(value.z);
            hasher.write_f32(value.w);
        }
        FieldValue::String(value) => {
            hasher.write_u64(value.len() as u64);
            hasher.write_bytes(value.as_bytes());
        }
        FieldValue::AssetId(value) => hasher.write_bytes(&value.0),
        FieldValue::Entity(value) => hasher.write_entity(*value),
        FieldValue::Enum(value) => hasher.write_u32(*value),
        FieldValue::Option(value) => match value {
            Some(value) => {
                hasher.write_bytes(&[1]);
                absorb_value(hasher, value);
            }
            None => hasher.write_bytes(&[0]),
        },
    }
}

fn sorted_entities(scene: &Scene) -> Vec<Entity> {
    let mut entities: Vec<Entity> = scene.live_entities().collect();
    entities.sort_unstable_by_key(|entity| entity.index());
    entities
}

/// Hashes transforms and every registered component field in entity index order.
pub fn scene_hash(scene: &Scene) -> u64 {
    let mut hasher = StateHasher::new();
    let ids: Vec<scene::ComponentId> = Scene::registered_ids().collect();
    for entity in sorted_entities(scene) {
        hasher.write_entity(entity);
        hasher.write_u64(scene.spawn_seq(entity).unwrap_or(0));
        if let Ok(local) = scene.local(entity) {
            for value in [
                local.translation.x,
                local.translation.y,
                local.translation.z,
                local.rotation.x,
                local.rotation.y,
                local.rotation.z,
                local.rotation.w,
                local.scale.x,
                local.scale.y,
                local.scale.z,
            ] {
                hasher.write_f32(value);
            }
        }
        for id in &ids {
            let Ok(contains) = scene.contains(entity, *id) else {
                continue;
            };
            if !contains {
                continue;
            }
            let Some(schema) = Scene::schema(*id) else {
                continue;
            };
            hasher.write_bytes(schema.name.as_bytes());
            for field in schema.fields {
                if let Some(value) = scene.get_field(entity, *id, field) {
                    absorb_value(&mut hasher, &value);
                }
            }
        }
    }
    hasher.write_u64(scene.len() as u64);
    hasher.finish()
}

/// Hashes scene state plus authoritative physics poses/velocities.
pub fn state_hash(scene: &Scene, physics: Option<&Physics>) -> u64 {
    let mut hasher = StateHasher::new();
    hasher.write_u64(scene_hash(scene));
    if let Some(physics) = physics {
        hasher.write_u64(physics.body_count() as u64);
        hasher.write_u64(physics.character_count() as u64);
        for entity in sorted_entities(scene) {
            if let Some(velocity) = physics.linear_velocity(entity) {
                hasher.write_entity(entity);
                hasher.write_f32(velocity.x);
                hasher.write_f32(velocity.y);
                hasher.write_f32(velocity.z);
            }
            if let Some(velocity) = physics.character_velocity(entity) {
                hasher.write_entity(entity);
                hasher.write_f32(velocity.x);
                hasher.write_f32(velocity.y);
                hasher.write_f32(velocity.z);
                hasher.write_u32(u32::from(
                    physics.character_on_ground(entity).unwrap_or(false),
                ));
            }
        }
    }
    hasher.finish()
}
