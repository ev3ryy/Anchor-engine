//! Type-keyed state a system owns, separate from the entities it runs on.
//!
//! Resources hold what the scene does not: a clip buffer, a running score, a seeded generator. A
//! deterministic resource is seeded from [`crate::GameSettings::seed`] and advances only inside
//! the fixed tick.

use std::any::{Any, TypeId};
use std::collections::HashMap;

/// One resource per type, addressed by `TypeId`.
///
/// A `HashMap` is allowed here because nothing reads resources by iteration order; a missing type
/// is inserted on demand, never reported.
pub struct Resources {
    values: HashMap<TypeId, Box<dyn Any>>,
}

impl Resources {
    pub fn new() -> Self {
        Self {
            values: HashMap::new(),
        }
    }

    pub fn insert<T: 'static>(&mut self, value: T) -> Option<T> {
        self.values
            .insert(TypeId::of::<T>(), Box::new(value))
            .and_then(|old| old.downcast::<T>().ok())
            .map(|old| *old)
    }

    pub fn get<T: 'static>(&self) -> Option<&T> {
        self.values.get(&TypeId::of::<T>())?.downcast_ref::<T>()
    }

    pub fn get_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.values.get_mut(&TypeId::of::<T>())?.downcast_mut::<T>()
    }

    /// The resource, inserting `default()` when it is absent.
    pub fn get_or_insert_with<T: 'static>(&mut self, default: impl FnOnce() -> T) -> &mut T {
        let value = self
            .values
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(default()));
        value
            .downcast_mut::<T>()
            .unwrap_or_else(|| unreachable!("resource type id maps to its own box"))
    }

    pub fn contains<T: 'static>(&self) -> bool {
        self.values.contains_key(&TypeId::of::<T>())
    }

    pub fn remove<T: 'static>(&mut self) -> Option<T> {
        self.values
            .remove(&TypeId::of::<T>())?
            .downcast::<T>()
            .ok()
            .map(|value| *value)
    }

    pub fn clear(&mut self) {
        self.values.clear();
    }
}

impl Default for Resources {
    fn default() -> Self {
        Self::new()
    }
}

/// SplitMix64: a small, seedable generator with no heap use, so a tick can draw from it.
///
/// The stream depends only on the seed and the calls made, never on the clock; the same seed and
/// call sequence reproduce it exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A float in `[0, 1)`. Same call sequence on both sides of a replay gives the same value.
    pub fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32
    }
}
