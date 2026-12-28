pub(crate) const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Entity {
    index: u32,
    generation: u32,
}

impl Entity {
    pub(crate) fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    /// A handle for a saved entity index: the slot, with a generation no live entity has.
    ///
    /// The loader replaces it with the spawned entity before the value reaches a component; a
    /// value that somehow survives is a stale handle, which every scene call already rejects.
    pub fn from_saved(index: u32) -> Self {
        Self {
            index,
            generation: 0,
        }
    }

    /// Slot index. Reused after despawn, so it is stable only while the entity is alive.
    pub fn index(self) -> u32 {
        self.index
    }

    pub(crate) fn generation(self) -> u32 {
        self.generation
    }

    /// Index and generation in one `u64`, for storing next to a foreign handle such as a physics
    /// body's user data. [`Self::unpacked`] is the inverse.
    pub fn packed(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.index)
    }

    /// The entity `packed` describes, or `None` when the bits name no live generation: a zero
    /// generation is never handed out, and a slot is never `u32::MAX`.
    pub fn unpacked(packed: u64) -> Option<Self> {
        let generation = (packed >> 32) as u32;
        let index = packed as u32;
        if generation == 0 || index == NONE {
            return None;
        }
        Some(Self { index, generation })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    StaleEntity,
    Cycle,
    Singular,
    NonFinite,
    /// World matrices are stale; call [`crate::Scene::update`] before reading them.
    Dirty,
    /// The component type was registered after the mask/column array could hold it, or not at all.
    ComponentUnregistered,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StaleEntity => write!(f, "stale entity"),
            Self::Cycle => write!(f, "parent cycle"),
            Self::Singular => write!(f, "singular parent transform"),
            Self::NonFinite => write!(f, "non-finite transform"),
            Self::Dirty => write!(f, "scene transforms are dirty"),
            Self::ComponentUnregistered => write!(f, "component type is not registered"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn next_generation(generation: u32) -> u32 {
    let next = generation.wrapping_add(1);
    if next == 0 { 1 } else { next }
}
