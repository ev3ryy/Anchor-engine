//! Counter-based randomness: the value for a particle depends only on its seed, emitter,
//! serial number and property domain, never on allocation order or a mutable stream.

pub const DOMAIN_LIFETIME: u32 = 0;
pub const DOMAIN_POSITION_X: u32 = 1;
pub const DOMAIN_POSITION_Y: u32 = 2;
pub const DOMAIN_POSITION_Z: u32 = 3;
pub const DOMAIN_DIRECTION_X: u32 = 4;
pub const DOMAIN_DIRECTION_Y: u32 = 5;
pub const DOMAIN_DIRECTION_Z: u32 = 6;
pub const DOMAIN_SPEED: u32 = 7;
pub const DOMAIN_ROTATION: u32 = 8;
pub const DOMAIN_FRAME: u32 = 9;
pub const DOMAIN_NORMAL_X: u32 = 10;
pub const DOMAIN_NORMAL_Y: u32 = 11;
pub const DOMAIN_NORMAL_Z: u32 = 12;

/// One `u32` from the shared CPU/GPU counter hash.
///
/// Slang implements the same integer operations; do not change the multipliers without updating
/// the reference vectors below.
pub fn hash_u32(seed: u32, emitter: u32, serial: u32, property: u32) -> u32 {
    let mut value = seed
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(emitter.wrapping_mul(0x85EB_CA6B))
        .wrapping_add(serial.wrapping_mul(0xC2B2_AE35))
        .wrapping_add(property.wrapping_mul(0x27D4_EB2F));
    value ^= value >> 16;
    value = value.wrapping_mul(0x7FEB_352D);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846C_A68B);
    value ^= value >> 16;
    value
}

/// Uniform float in `[0, 1)` using the top 24 bits.
pub fn unit_f32(seed: u32, emitter: u32, serial: u32, property: u32) -> f32 {
    let bits = hash_u32(seed, emitter, serial, property) >> 8;
    bits as f32 * (1.0 / 16_777_216.0)
}

pub fn range_f32(seed: u32, emitter: u32, serial: u32, property: u32, min: f32, max: f32) -> f32 {
    min + (max - min) * unit_f32(seed, emitter, serial, property)
}

/// Uniform integer in `0..bound`; `bound` must be non-zero.
pub fn range_u32(seed: u32, emitter: u32, serial: u32, property: u32, bound: u32) -> u32 {
    if bound <= 1 {
        return 0;
    }
    hash_u32(seed, emitter, serial, property) % bound
}

/// Effective seed of a deterministic instance: game seed, stable scene order, component seed and
/// effect GUID all contribute.
pub fn deterministic_seed(
    game_seed: u64,
    stable_order: u64,
    component_seed: u32,
    effect_guid: scene::AssetId,
) -> u32 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in game_seed
        .to_le_bytes()
        .into_iter()
        .chain(stable_order.to_le_bytes())
        .chain(component_seed.to_le_bytes())
        .chain(effect_guid.0)
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    (hash ^ (hash >> 32)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_vectors_are_stable() {
        assert_eq!(hash_u32(0, 0, 0, 0), 0);
        assert_eq!(hash_u32(1, 0, 0, 0), 0x6D52_3710);
        assert_eq!(hash_u32(1, 2, 3, 4), 0xBC6B_098B);
        assert_eq!(hash_u32(u32::MAX, 7, 17, 9), 0xE6A2_6B64);
        assert_eq!(hash_u32(42, 1, 1_000_000, 9), 0x9B70_D9CD);
    }

    #[test]
    fn unit_values_stay_in_range_and_differ_by_domain() {
        for serial in 0..64 {
            let value = unit_f32(7, 1, serial, DOMAIN_SPEED);
            assert!((0.0..1.0).contains(&value));
        }
        assert_ne!(
            hash_u32(7, 1, 3, DOMAIN_POSITION_X),
            hash_u32(7, 1, 3, DOMAIN_POSITION_Y)
        );
        assert_eq!(range_u32(1, 2, 3, 4, 1), 0);
        assert_eq!(range_u32(1, 2, 3, 4, 0), 0);
    }
}
