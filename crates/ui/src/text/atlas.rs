use std::collections::HashMap;

use cosmic_text::CacheKey;

use super::font::{ATLAS_PAGE_SIZE, MAX_ATLAS_PAGES};
use super::raster::RasterGlyph;
use crate::paint::{TextureDeltas, TextureId, TextureRegistry};
use crate::{Error, Rect, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GlyphKey {
    pub(crate) cache_key: CacheKey,
    pub(crate) stroke_q: u32,
}

impl GlyphKey {
    pub(crate) fn new(cache_key: CacheKey, stroke_px: f32) -> Self {
        let stroke_q = if stroke_px.is_finite() && stroke_px > 0.0 {
            (stroke_px * 4.0).round().clamp(0.0, 1024.0) as u32
        } else {
            0
        };
        Self {
            cache_key,
            stroke_q,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphSprite {
    pub texture: TextureId,
    pub uv: Rect,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtlasStats {
    pub pages: u32,
    pub glyphs: u32,
    pub evictions: u64,
    pub overflow: u64,
    pub uploads: u64,
    pub upload_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Shelf {
    y: u32,
    height: u32,
    x: u32,
}

struct AtlasPage {
    texture: TextureId,
    shelves: Vec<Shelf>,
    next_y: u32,
    free_rects: Vec<[u32; 4]>,
    live: u32,
}

#[derive(Clone, Copy, Debug)]
struct GlyphSlot {
    key: Option<GlyphKey>,
    page: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    last_used: u64,
}

pub struct GlyphAtlas {
    page_size: u32,
    max_pages: usize,
    pages: Vec<AtlasPage>,
    slots: Vec<GlyphSlot>,
    map: HashMap<GlyphKey, u32>,
    free_slots: Vec<u32>,
    frame: u64,
    stats: AtlasStats,
    diag_overflow: bool,
}

impl Default for GlyphAtlas {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphAtlas {
    pub fn new() -> Self {
        Self::with_limits(ATLAS_PAGE_SIZE, MAX_ATLAS_PAGES)
    }

    pub(crate) fn with_limits(page_size: u32, max_pages: usize) -> Self {
        Self {
            page_size: page_size.clamp(1, u16::MAX as u32),
            max_pages,
            pages: Vec::with_capacity(max_pages.min(MAX_ATLAS_PAGES)),
            slots: Vec::new(),
            map: HashMap::new(),
            free_slots: Vec::new(),
            frame: 0,
            stats: AtlasStats::default(),
            diag_overflow: false,
        }
    }

    pub fn stats(&self) -> AtlasStats {
        let mut stats = self.stats;
        stats.pages = self.pages.len() as u32;
        stats.glyphs = self.map.len() as u32;
        stats
    }

    pub(crate) fn begin_frame(&mut self, frame: u64) {
        self.frame = frame.max(1);
    }

    /// Drops cached glyph records without freeing pages; glyphs are re-rasterized lazily on the
    /// next use and their patches overwrite the existing page pixels.
    pub(crate) fn clear_glyphs(&mut self) {
        self.slots.clear();
        self.map.clear();
        self.free_slots.clear();
        for page in &mut self.pages {
            page.shelves.clear();
            page.free_rects.clear();
            page.next_y = 0;
            page.live = 0;
        }
    }

    pub(crate) fn ensure_glyph<R>(
        &mut self,
        key: GlyphKey,
        textures: &mut TextureRegistry,
        deltas: &mut TextureDeltas,
        rasterize: R,
    ) -> Result<Option<GlyphSprite>>
    where
        R: FnOnce(GlyphKey) -> RasterGlyph,
    {
        if let Some(&slot_index) = self.map.get(&key) {
            let Some(slot) = self.slots.get_mut(slot_index as usize) else {
                return Ok(None);
            };
            slot.last_used = self.frame;
            return Ok(self.sprite_for_slot(slot_index));
        }

        let raster = rasterize(key);
        if raster.width == 0 || raster.height == 0 {
            self.insert_blank(key);
            return Ok(Some(GlyphSprite {
                texture: TextureId::WHITE,
                uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                left: 0,
                top: 0,
                width: 0,
                height: 0,
            }));
        }

        let alloc_w = raster.width.saturating_add(1);
        let alloc_h = raster.height.saturating_add(1);
        if alloc_w > self.page_size || alloc_h > self.page_size {
            self.note_overflow("glyph larger than the atlas page");
            return Ok(None);
        }

        loop {
            if let Some((page_index, x, y)) = self.try_allocate(alloc_w, alloc_h) {
                let Some(page) = self.pages.get(page_index) else {
                    return Ok(None);
                };
                let texture = page.texture;
                let Some(expected) = (raster.width as usize).checked_mul(raster.height as usize)
                else {
                    return Ok(None);
                };
                if raster.data.len() != expected {
                    self.note_overflow("glyph raster size mismatch");
                    return Ok(None);
                }
                deltas.push_patch(
                    texture,
                    [x, y, raster.width, raster.height],
                    raster.width,
                    &raster.data,
                )?;
                self.stats.uploads = self.stats.uploads.saturating_add(1);
                self.stats.upload_bytes = self
                    .stats
                    .upload_bytes
                    .saturating_add(raster.data.len() as u64);
                let slot_index = self.insert_slot(GlyphSlot {
                    key: Some(key),
                    page: page_index as u32,
                    x,
                    y,
                    width: raster.width,
                    height: raster.height,
                    left: raster.left,
                    top: raster.top,
                    last_used: self.frame,
                });
                self.map.insert(key, slot_index);
                return Ok(self.sprite_for_slot(slot_index));
            }
            if self.pages.len() < self.max_pages {
                self.create_page(textures, deltas)?;
                continue;
            }
            if !self.evict_one() {
                self.note_overflow("atlas full of glyphs used this frame");
                return Ok(None);
            }
        }
    }

    fn insert_blank(&mut self, key: GlyphKey) -> u32 {
        let slot_index = self.insert_slot(GlyphSlot {
            key: Some(key),
            page: u32::MAX,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            left: 0,
            top: 0,
            last_used: self.frame,
        });
        self.map.insert(key, slot_index);
        slot_index
    }

    fn insert_slot(&mut self, slot: GlyphSlot) -> u32 {
        if slot.page != u32::MAX
            && slot.width > 0
            && let Some(page) = self.pages.get_mut(slot.page as usize)
        {
            page.live = page.live.saturating_add(1);
        }
        if let Some(index) = self.free_slots.pop() {
            if let Some(existing) = self.slots.get_mut(index as usize) {
                *existing = slot;
                return index;
            }
        }
        let index = self.slots.len() as u32;
        self.slots.push(slot);
        index
    }

    fn sprite_for_slot(&self, slot_index: u32) -> Option<GlyphSprite> {
        let slot = self.slots.get(slot_index as usize)?;
        if slot.width == 0 || slot.height == 0 {
            return Some(GlyphSprite {
                texture: TextureId::WHITE,
                uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                left: 0,
                top: 0,
                width: 0,
                height: 0,
            });
        }
        let page = self.pages.get(slot.page as usize)?;
        let size = self.page_size as f32;
        let u = slot.x as f32 / size;
        let v = slot.y as f32 / size;
        let w = slot.width as f32 / size;
        let h = slot.height as f32 / size;
        Some(GlyphSprite {
            texture: page.texture,
            uv: Rect::new(u, v, w, h),
            left: slot.left,
            top: slot.top,
            width: slot.width,
            height: slot.height,
        })
    }

    fn create_page(
        &mut self,
        textures: &mut TextureRegistry,
        deltas: &mut TextureDeltas,
    ) -> Result<()> {
        if self.pages.len() >= self.max_pages {
            return Err(Error::TextureLimit);
        }
        let texture = textures.create_r8(self.page_size, self.page_size)?;
        let len = (self.page_size as usize)
            .checked_mul(self.page_size as usize)
            .ok_or_else(|| Error::TextureData("atlas page size overflow".into()))?;
        let zeros = vec![0u8; len];
        deltas.push_set_r8(texture, self.page_size, self.page_size, &zeros)?;
        self.pages.push(AtlasPage {
            texture,
            shelves: Vec::new(),
            next_y: 0,
            free_rects: Vec::new(),
            live: 0,
        });
        self.stats.pages = self.pages.len() as u32;
        Ok(())
    }

    fn try_allocate(&mut self, width: u32, height: u32) -> Option<(usize, u32, u32)> {
        for index in 0..self.pages.len() {
            let page_size = self.page_size;
            let Some(page) = self.pages.get_mut(index) else {
                continue;
            };
            if let Some((x, y)) = allocate_in_page(page, width, height, page_size) {
                return Some((index, x, y));
            }
        }
        None
    }

    fn evict_one(&mut self) -> bool {
        let mut victim: Option<(u64, usize)> = None;
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.key.is_none() || slot.last_used >= self.frame {
                continue;
            }
            match victim {
                Some((used, _)) if slot.last_used >= used => {}
                _ => victim = Some((slot.last_used, index)),
            }
        }
        let Some((_, index)) = victim else {
            return false;
        };
        let Some(slot) = self.slots.get_mut(index) else {
            return false;
        };
        if let Some(key) = slot.key.take() {
            self.map.remove(&key);
        }
        if slot.page != u32::MAX && slot.width > 0 && slot.height > 0 {
            if let Some(page) = self.pages.get_mut(slot.page as usize) {
                page.live = page.live.saturating_sub(1);
                if page.live == 0 {
                    page.shelves.clear();
                    page.free_rects.clear();
                    page.next_y = 0;
                } else {
                    page.free_rects.push([
                        slot.x,
                        slot.y,
                        slot.width.saturating_add(1),
                        slot.height.saturating_add(1),
                    ]);
                }
            }
        }
        self.free_slots.push(index as u32);
        self.stats.evictions = self.stats.evictions.saturating_add(1);
        true
    }

    fn note_overflow(&mut self, message: &str) {
        self.stats.overflow = self.stats.overflow.saturating_add(1);
        if !self.diag_overflow {
            self.diag_overflow = true;
            eprintln!("ui: glyph atlas: {message}");
        }
    }
}

fn allocate_in_page(
    page: &mut AtlasPage,
    width: u32,
    height: u32,
    page_size: u32,
) -> Option<(u32, u32)> {
    let mut best: Option<(usize, u64)> = None;
    for (index, rect) in page.free_rects.iter().enumerate() {
        let [_, _, rw, rh] = *rect;
        if rw >= width && rh >= height {
            let score = u64::from(rw) * u64::from(rh) - u64::from(width) * u64::from(height);
            if best.is_none_or(|(_, best_score)| score < best_score) {
                best = Some((index, score));
            }
        }
    }
    if let Some((index, _)) = best {
        let [rx, ry, rw, rh] = page.free_rects.swap_remove(index);
        if rw > width {
            page.free_rects.push([rx + width, ry, rw - width, rh]);
        }
        if rh > height {
            page.free_rects.push([rx, ry + height, width, rh - height]);
        }
        return Some((rx, ry));
    }
    let mut shelf_choice: Option<(usize, u32)> = None;
    for (index, shelf) in page.shelves.iter().enumerate() {
        if shelf.height >= height && shelf.x.saturating_add(width) <= page_size {
            let leftover = shelf.height - height;
            if shelf_choice.is_none_or(|(_, best)| leftover < best) {
                shelf_choice = Some((index, leftover));
            }
        }
    }
    if let Some((index, _)) = shelf_choice {
        let shelf = page.shelves.get_mut(index)?;
        let x = shelf.x;
        shelf.x = shelf.x.saturating_add(width);
        return Some((x, shelf.y));
    }
    let end = page.next_y.checked_add(height)?;
    if end > page_size {
        return None;
    }
    let y = page.next_y;
    page.next_y = end;
    page.shelves.push(Shelf {
        y,
        height,
        x: width,
    });
    Some((0, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelves_pack_and_free_rects_are_reused() {
        let mut page = AtlasPage {
            texture: TextureId::new(4, 1),
            shelves: Vec::new(),
            next_y: 0,
            free_rects: Vec::new(),
            live: 0,
        };
        assert_eq!(allocate_in_page(&mut page, 8, 8, 32), Some((0, 0)));
        assert_eq!(allocate_in_page(&mut page, 8, 8, 32), Some((8, 0)));
        assert_eq!(allocate_in_page(&mut page, 8, 8, 32), Some((16, 0)));
        assert_eq!(allocate_in_page(&mut page, 8, 8, 32), Some((24, 0)));
        assert_eq!(allocate_in_page(&mut page, 8, 8, 32), Some((0, 8)));
        page.free_rects.push([0, 0, 8, 8]);
        assert_eq!(allocate_in_page(&mut page, 8, 8, 32), Some((0, 0)));
        page.free_rects.clear();
        assert_eq!(allocate_in_page(&mut page, 32, 24, 32), None);
    }
}
