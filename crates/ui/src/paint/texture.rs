use serde::{Deserialize, Serialize};
use std::ops::Range;

use crate::{Error, Result};

pub const UI_TEXTURE_CAPACITY: usize = 128;
pub const UI_SAMPLER_COUNT: usize = 4;
pub const MAX_HUD_IMAGES: usize = 64;
pub const MAX_TEXTURE_DIM: u32 = 16_384;

const RESERVED_TEXTURE_SLOTS: u32 = 3;
const MAX_DYNAMIC_TEXTURES: usize = UI_TEXTURE_CAPACITY - RESERVED_TEXTURE_SLOTS as usize;

/// Generational texture handle. `index` is the GPU texture-table slot, so a valid handle always
/// has `index < UI_TEXTURE_CAPACITY`. Reserved external ids occupy the first three slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TextureId {
    pub index: u32,
    pub generation: u32,
}

impl Default for TextureId {
    fn default() -> Self {
        Self::WHITE
    }
}

impl TextureId {
    pub const WHITE: Self = Self::new(0, 1);
    pub const MISSING: Self = Self::new(1, 1);
    pub const VIEWPORT: Self = Self::new(2, 1);

    pub const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    pub const fn is_reserved(self) -> bool {
        self.index < RESERVED_TEXTURE_SLOTS
    }

    pub const fn is_valid_slot(self) -> bool {
        (self.index as usize) < UI_TEXTURE_CAPACITY && self.generation != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextureKind {
    R8 { width: u32, height: u32 },
    Rgba8 { width: u32, height: u32, srgb: bool },
    External { external: u64 },
}

impl TextureKind {
    pub fn size(&self) -> Option<[u32; 2]> {
        match self {
            Self::R8 { width, height } | Self::Rgba8 { width, height, .. } => {
                Some([*width, *height])
            }
            Self::External { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Slot {
    generation: u32,
    kind: Option<TextureKind>,
}

/// CPU-side generational texture registry. It validates handles and owns metadata only; the GPU
/// table is driven by `TextureDeltas`.
#[derive(Clone, Debug)]
pub struct TextureRegistry {
    slots: Vec<Slot>,
    free: Vec<u32>,
}

impl Default for TextureRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl TextureRegistry {
    pub fn new() -> Self {
        let mut slots = Vec::with_capacity(UI_TEXTURE_CAPACITY);
        for _ in 0..RESERVED_TEXTURE_SLOTS {
            slots.push(Slot {
                generation: 1,
                kind: None,
            });
        }
        Self {
            slots,
            free: Vec::new(),
        }
    }

    pub fn create_r8(&mut self, width: u32, height: u32) -> Result<TextureId> {
        validate_dimensions(width, height)?;
        self.allocate(TextureKind::R8 { width, height })
    }

    pub fn create_rgba8(&mut self, width: u32, height: u32, srgb: bool) -> Result<TextureId> {
        validate_dimensions(width, height)?;
        self.allocate(TextureKind::Rgba8 {
            width,
            height,
            srgb,
        })
    }

    pub fn create_external(&mut self, external: u64) -> Result<TextureId> {
        self.allocate(TextureKind::External { external })
    }

    fn allocate(&mut self, kind: TextureKind) -> Result<TextureId> {
        let index = if let Some(index) = self.free.pop() {
            index
        } else {
            if self.slots.len() >= UI_TEXTURE_CAPACITY {
                return Err(Error::TextureLimit);
            }
            let index = self.slots.len() as u32;
            self.slots.push(Slot {
                generation: 1,
                kind: None,
            });
            index
        };
        let slot = self
            .slots
            .get_mut(index as usize)
            .ok_or(Error::TextureLimit)?;
        let generation = slot.generation;
        slot.kind = Some(kind);
        Ok(TextureId::new(index, generation))
    }

    pub fn free(&mut self, id: TextureId) -> bool {
        if id.is_reserved() {
            return false;
        }
        let Some(slot) = self.slots.get_mut(id.index as usize) else {
            return false;
        };
        if slot.generation != id.generation || slot.kind.is_none() {
            return false;
        }
        slot.kind = None;
        slot.generation = slot.generation.wrapping_add(1);
        if slot.generation == 0 {
            slot.generation = 1;
        }
        self.free.push(id.index);
        true
    }

    pub fn is_valid(&self, id: TextureId) -> bool {
        match id.index {
            0 => id == Self::white(),
            1 => id == Self::missing(),
            2 => id == Self::viewport(),
            _ => self.kind(id).is_some(),
        }
    }

    pub fn kind(&self, id: TextureId) -> Option<&TextureKind> {
        if id.is_reserved() {
            return None;
        }
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation == id.generation {
            slot.kind.as_ref()
        } else {
            None
        }
    }

    pub fn dynamic_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.kind.is_some()).count()
    }

    pub fn capacity() -> usize {
        MAX_DYNAMIC_TEXTURES
    }

    fn white() -> TextureId {
        TextureId::WHITE
    }

    fn missing() -> TextureId {
        TextureId::MISSING
    }

    fn viewport() -> TextureId {
        TextureId::VIEWPORT
    }

    #[cfg(test)]
    pub(crate) fn slot_len(&self) -> usize {
        self.slots.len()
    }
}

fn validate_dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(Error::InvalidArgument(
            "texture width and height must be non-zero".into(),
        ));
    }
    if width > MAX_TEXTURE_DIM || height > MAX_TEXTURE_DIM {
        return Err(Error::InvalidArgument(format!(
            "texture dimensions {width}x{height} exceed {MAX_TEXTURE_DIM}"
        )));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextureDelta {
    SetR8 {
        id: TextureId,
        width: u32,
        height: u32,
        bytes: Range<u32>,
    },
    SetRgba {
        id: TextureId,
        width: u32,
        height: u32,
        srgb: bool,
        bytes: Range<u32>,
    },
    Patch {
        id: TextureId,
        rect: [u32; 4],
        row_pitch: u32,
        bytes: Range<u32>,
    },
    Free {
        id: TextureId,
    },
    BindExternal {
        id: TextureId,
        external: u64,
    },
    Unbind {
        id: TextureId,
    },
}

/// Per-frame texture upload list with a reusable byte arena. Grab `bytes()` after pushing ops.
#[derive(Clone, Debug, Default)]
pub struct TextureDeltas {
    ops: Vec<TextureDelta>,
    bytes: Vec<u8>,
}

impl TextureDeltas {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.ops.clear();
        self.bytes.clear();
    }

    pub fn ops(&self) -> &[TextureDelta] {
        &self.ops
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn push_set_r8(
        &mut self,
        id: TextureId,
        width: u32,
        height: u32,
        data: &[u8],
    ) -> Result<Range<u32>> {
        validate_dimensions(width, height)?;
        let expected = (width as u64)
            .checked_mul(height as u64)
            .ok_or_else(|| Error::TextureData("r8 size overflow".into()))?;
        if data.len() as u64 != expected {
            return Err(Error::TextureData(format!(
                "r8 upload expected {expected} bytes, got {}",
                data.len()
            )));
        }
        let bytes = self.push_bytes(data)?;
        self.ops.push(TextureDelta::SetR8 {
            id,
            width,
            height,
            bytes: bytes.clone(),
        });
        Ok(bytes)
    }

    pub fn push_set_rgba(
        &mut self,
        id: TextureId,
        width: u32,
        height: u32,
        srgb: bool,
        data: &[u8],
    ) -> Result<Range<u32>> {
        validate_dimensions(width, height)?;
        let expected = (width as u64)
            .checked_mul(height as u64)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| Error::TextureData("rgba upload size overflow".into()))?;
        if data.len() as u64 != expected {
            return Err(Error::TextureData(format!(
                "rgba upload expected {expected} bytes, got {}",
                data.len()
            )));
        }
        let bytes = self.push_bytes(data)?;
        self.ops.push(TextureDelta::SetRgba {
            id,
            width,
            height,
            srgb,
            bytes: bytes.clone(),
        });
        Ok(bytes)
    }

    pub fn push_patch(
        &mut self,
        id: TextureId,
        rect: [u32; 4],
        row_pitch: u32,
        data: &[u8],
    ) -> Result<Range<u32>> {
        let [_, _, width, height] = rect;
        if width == 0 || height == 0 {
            return Err(Error::InvalidArgument(
                "patch rect width and height must be non-zero".into(),
            ));
        }
        let expected = (row_pitch as u64)
            .checked_mul(height as u64)
            .ok_or_else(|| Error::TextureData("patch size overflow".into()))?;
        if row_pitch == 0 || data.len() as u64 != expected {
            return Err(Error::TextureData(format!(
                "patch upload expected {expected} bytes with row pitch {row_pitch}, got {}",
                data.len()
            )));
        }
        let bytes = self.push_bytes(data)?;
        self.ops.push(TextureDelta::Patch {
            id,
            rect,
            row_pitch,
            bytes: bytes.clone(),
        });
        Ok(bytes)
    }

    pub fn push_free(&mut self, id: TextureId) {
        self.ops.push(TextureDelta::Free { id });
    }

    pub fn push_bind_external(&mut self, id: TextureId, external: u64) {
        self.ops.push(TextureDelta::BindExternal { id, external });
    }

    pub fn push_unbind(&mut self, id: TextureId) {
        self.ops.push(TextureDelta::Unbind { id });
    }

    fn push_bytes(&mut self, data: &[u8]) -> Result<Range<u32>> {
        let start = u32::try_from(self.bytes.len())
            .map_err(|_| Error::TextureData("staging arena exceeds 4 GiB".into()))?;
        let end = self
            .bytes
            .len()
            .checked_add(data.len())
            .and_then(|len| u32::try_from(len).ok())
            .ok_or_else(|| Error::TextureData("staging arena exceeds 4 GiB".into()))?;
        self.bytes.extend_from_slice(data);
        Ok(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_allocates_generational_handles_and_detects_stale_ids() {
        let mut registry = TextureRegistry::new();
        let first = registry.create_r8(8, 8).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(first.index, TextureId::VIEWPORT.index + 1);
        assert_eq!(registry.dynamic_count(), 1);
        assert!(registry.is_valid(first));
        assert_eq!(
            registry.kind(first),
            Some(&TextureKind::R8 {
                width: 8,
                height: 8
            })
        );

        assert!(registry.free(first));
        assert!(!registry.is_valid(first));
        assert!(!registry.free(first));

        let second = registry
            .create_rgba8(4, 4, true)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(second.index, first.index);
        assert_ne!(second.generation, first.generation);
        assert!(registry.is_valid(second));
        assert!(!registry.is_valid(first));
    }

    #[test]
    fn reserved_ids_are_valid_and_cannot_be_freed() {
        let mut registry = TextureRegistry::new();
        assert!(registry.is_valid(TextureId::WHITE));
        assert!(registry.is_valid(TextureId::MISSING));
        assert!(registry.is_valid(TextureId::VIEWPORT));
        assert!(!registry.free(TextureId::WHITE));
        assert_eq!(TextureId::WHITE.index, 0);
        assert_eq!(TextureId::MISSING.index, 1);
        assert_eq!(TextureId::VIEWPORT.index, 2);
    }

    #[test]
    fn registry_enforces_capacity() {
        let mut registry = TextureRegistry::new();
        for _ in 0..MAX_DYNAMIC_TEXTURES {
            registry.create_r8(1, 1).unwrap_or_else(|e| panic!("{e}"));
        }
        assert_eq!(registry.slot_len(), UI_TEXTURE_CAPACITY);
        assert_eq!(registry.create_r8(1, 1), Err(Error::TextureLimit));
    }

    #[test]
    fn registry_rejects_empty_and_oversized_textures() {
        let mut registry = TextureRegistry::new();
        assert!(matches!(
            registry.create_r8(0, 4),
            Err(Error::InvalidArgument(_))
        ));
        assert!(matches!(
            registry.create_rgba8(MAX_TEXTURE_DIM + 1, 4, false),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn deltas_validate_lengths_and_ranges_share_arena() {
        let mut deltas = TextureDeltas::new();
        let id = TextureId::new(3, 1);
        let r8 = deltas
            .push_set_r8(id, 2, 2, &[1, 2, 3, 4])
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r8, 0..4);
        assert!(matches!(
            deltas.push_set_r8(id, 2, 2, &[1, 2, 3]),
            Err(Error::TextureData(_))
        ));
        let patch = deltas
            .push_patch(id, [0, 0, 2, 2], 4, &[0; 8])
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(patch, 4..12);
        deltas.push_free(id);
        deltas.push_bind_external(TextureId::VIEWPORT, 0);
        deltas.push_unbind(TextureId::VIEWPORT);
        assert_eq!(deltas.len(), 5);
        assert_eq!(deltas.bytes().len(), 12);

        deltas.clear();
        assert!(deltas.is_empty());
        assert!(deltas.bytes().is_empty());
        let reused = deltas
            .push_set_r8(id, 1, 1, &[9])
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(reused, 0..1);
    }

    #[test]
    fn delta_push_rejects_empty_patch_and_overflow() {
        let mut deltas = TextureDeltas::new();
        let id = TextureId::new(3, 1);
        assert!(matches!(
            deltas.push_patch(id, [0, 0, 0, 1], 4, &[]),
            Err(Error::InvalidArgument(_))
        ));
        assert!(matches!(
            deltas.push_set_rgba(id, MAX_TEXTURE_DIM, MAX_TEXTURE_DIM, false, &[]),
            Err(Error::TextureData(_))
        ));
    }
}
