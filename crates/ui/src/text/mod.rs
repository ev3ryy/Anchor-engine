mod atlas;
mod font;
mod layout;
mod raster;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use cosmic_text::{CacheKey, SwashCache};

use crate::paint::{TextureDeltas, TextureId, TextureRegistry};
use crate::{Color, Error, Point, Rect, Result, Size};

pub use atlas::{AtlasStats, GlyphAtlas, GlyphSprite};
pub use font::{ATLAS_PAGE_SIZE, FontId, FontWeight, MAX_ATLAS_PAGES};
pub use layout::{
    MAX_TEXT_BYTES, TextAlign, TextCursor, TextLayout, TextOutline, TextShadow, TextStyle,
};

use atlas::GlyphKey;
use layout::{LayoutKey, layout_key, validate_style, validate_text};

const MAX_CACHE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 2048;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextStats {
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub retained_slots: u32,
    pub layout_bytes: usize,
    pub fonts: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TextQuad {
    pub(crate) rect: Rect,
    pub(crate) uv: Rect,
    pub(crate) texture: TextureId,
    pub(crate) tint: Color,
}

#[derive(Clone, Copy, Debug)]
struct PreparedGlyph {
    x: i32,
    y: i32,
    main: GlyphSprite,
    outline: Option<GlyphSprite>,
}

struct CacheEntry {
    layout: Rc<TextLayout>,
    bytes: usize,
    last_used: u64,
}

struct LayoutCache {
    entries: Vec<Option<CacheEntry>>,
    buckets: HashMap<u64, Vec<u32>>,
    free: Vec<u32>,
    live: usize,
    total_bytes: usize,
}

impl LayoutCache {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            buckets: HashMap::new(),
            free: Vec::new(),
            live: 0,
            total_bytes: 0,
        }
    }

    fn get(&mut self, hash: u64, text: &str, key: LayoutKey, frame: u64) -> Option<Rc<TextLayout>> {
        let bucket = self.buckets.get(&hash)?;
        for &slot in bucket {
            let Some(Some(entry)) = self.entries.get_mut(slot as usize) else {
                continue;
            };
            if entry.layout.key == key && entry.layout.text == text {
                entry.last_used = frame;
                return Some(Rc::clone(&entry.layout));
            }
        }
        None
    }

    fn insert(&mut self, hash: u64, layout: Rc<TextLayout>, bytes: usize, frame: u64) {
        while self.live > 0
            && (self.live >= MAX_CACHE_ENTRIES
                || self.total_bytes.saturating_add(bytes) > MAX_CACHE_BYTES)
        {
            if !self.evict_lru() {
                break;
            }
        }
        let slot = if let Some(slot) = self.free.pop() {
            if let Some(entry) = self.entries.get_mut(slot as usize) {
                *entry = Some(CacheEntry {
                    layout,
                    bytes,
                    last_used: frame,
                });
            }
            slot
        } else {
            let slot = self.entries.len() as u32;
            self.entries.push(Some(CacheEntry {
                layout,
                bytes,
                last_used: frame,
            }));
            slot
        };
        self.buckets.entry(hash).or_default().push(slot);
        self.live = self.live.saturating_add(1);
        self.total_bytes = self.total_bytes.saturating_add(bytes);
    }

    fn evict_lru(&mut self) -> bool {
        let mut victim: Option<(u64, u32)> = None;
        for (index, entry) in self.entries.iter().enumerate() {
            let Some(entry) = entry else {
                continue;
            };
            match victim {
                Some((used, _)) if entry.last_used >= used => {}
                _ => victim = Some((entry.last_used, index as u32)),
            }
        }
        let Some((_, slot)) = victim else {
            return false;
        };
        let Some(entry) = self.entries.get_mut(slot as usize).and_then(Option::take) else {
            return false;
        };
        self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        self.live = self.live.saturating_sub(1);
        for bucket in self.buckets.values_mut() {
            bucket.retain(|&index| index != slot);
        }
        self.buckets.retain(|_, bucket| !bucket.is_empty());
        self.free.push(slot);
        true
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.buckets.clear();
        self.free.clear();
        self.live = 0;
        self.total_bytes = 0;
    }
}

pub struct TextEngine {
    fonts: font::FontLibrary,
    rasterizer: SwashCache,
    atlas: GlyphAtlas,
    cache: LayoutCache,
    retained: HashMap<u64, Rc<TextLayout>>,
    frame: u64,
    last_ppp: Option<f32>,
    stats: TextStats,
    prepared: Vec<PreparedGlyph>,
    quads: Vec<TextQuad>,
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    pub fn new() -> Self {
        Self {
            fonts: font::FontLibrary::new(),
            rasterizer: SwashCache::new(),
            atlas: GlyphAtlas::new(),
            cache: LayoutCache::new(),
            retained: HashMap::new(),
            frame: 0,
            last_ppp: None,
            stats: TextStats::default(),
            prepared: Vec::new(),
            quads: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_atlas_limits(page_size: u32, max_pages: usize) -> Self {
        let mut engine = Self::new();
        engine.atlas = GlyphAtlas::with_limits(page_size, max_pages);
        engine.prepared.reserve(64);
        engine.quads.reserve(64);
        engine
    }

    pub fn begin_frame(&mut self, pixels_per_point: f32) {
        self.frame = self.frame.saturating_add(1);
        let ppp = sanitize_ppp(pixels_per_point);
        if self.last_ppp.is_some_and(|previous| previous != ppp) {
            self.cache.clear();
            self.atlas.clear_glyphs();
        }
        self.last_ppp = Some(ppp);
        self.atlas.begin_frame(self.frame);
        let atlas = self.atlas.stats();
        profile::plot_ui_glyphs(f64::from(atlas.glyphs));
        profile::plot_ui_atlas_pages(f64::from(atlas.pages));
        profile::plot_ui_atlas_evictions(atlas.evictions as f64);
        profile::plot_ui_text_cache_hits(self.stats.cache_hits as f64);
        profile::plot_ui_text_cache_misses(self.stats.cache_misses as f64);
        profile::plot_ui_overflow(atlas.overflow as f64);
        profile::plot_ui_textures(f64::from(atlas.pages));
    }

    pub fn add_font_bytes(&mut self, bytes: Vec<u8>) -> Result<FontId> {
        self.fonts.add_font_bytes(bytes)
    }

    pub fn font_count(&self) -> usize {
        self.fonts.font_count()
    }

    pub fn atlas_stats(&self) -> AtlasStats {
        self.atlas.stats()
    }

    pub fn stats(&self) -> TextStats {
        TextStats {
            cache_hits: self.stats.cache_hits,
            cache_misses: self.stats.cache_misses,
            retained_slots: self.retained.len() as u32,
            layout_bytes: self.cache.total_bytes,
            fonts: self.fonts.font_count() as u32,
        }
    }

    pub fn clear_layout_cache(&mut self) {
        self.cache.clear();
    }

    pub fn clear_retained(&mut self) {
        self.retained.clear();
    }

    pub fn layout(&mut self, text: &str, style: &TextStyle, ppp: f32) -> Result<Rc<TextLayout>> {
        let _span = profile::span!("ui.text", profile::COLOR_UI);
        validate_text(text)?;
        validate_style(style)?;
        let ppp = sanitize_ppp(ppp);
        let key = layout_key(style, ppp);
        let hash = layout_hash(text, &key);
        if let Some(layout) = self.cache.get(hash, text, key, self.frame) {
            self.stats.cache_hits = self.stats.cache_hits.saturating_add(1);
            return Ok(layout);
        }
        self.stats.cache_misses = self.stats.cache_misses.saturating_add(1);
        let family = self.fonts.family(style.font).to_owned();
        let mut layout = TextLayout::new();
        layout.shape(self.fonts.system_mut(), &family, text, style, key, ppp)?;
        let bytes = layout.estimated_bytes();
        let layout = Rc::new(layout);
        self.cache
            .insert(hash, Rc::clone(&layout), bytes, self.frame);
        Ok(layout)
    }

    pub fn layout_retained(
        &mut self,
        id: u64,
        text: &str,
        style: &TextStyle,
        ppp: f32,
    ) -> Result<Rc<TextLayout>> {
        let _span = profile::span!("ui.text", profile::COLOR_UI);
        validate_text(text)?;
        validate_style(style)?;
        let ppp = sanitize_ppp(ppp);
        let key = layout_key(style, ppp);
        if let Some(existing) = self.retained.get(&id) {
            if existing.key == key && existing.text == text {
                self.stats.cache_hits = self.stats.cache_hits.saturating_add(1);
                return Ok(Rc::clone(existing));
            }
        }
        self.stats.cache_misses = self.stats.cache_misses.saturating_add(1);
        let family = self.fonts.family(style.font).to_owned();
        let previous = self.retained.remove(&id);
        let mut layout = match previous {
            Some(rc) => match Rc::try_unwrap(rc) {
                Ok(layout) => layout,
                Err(_) => TextLayout::new(),
            },
            None => TextLayout::new(),
        };
        layout.shape(self.fonts.system_mut(), &family, text, style, key, ppp)?;
        let layout = Rc::new(layout);
        self.retained.insert(id, Rc::clone(&layout));
        Ok(layout)
    }

    pub(crate) fn quads(&self) -> &[TextQuad] {
        &self.quads
    }

    pub(crate) fn emit_layout(
        &mut self,
        layout: &TextLayout,
        origin: Point,
        style: &TextStyle,
        textures: &mut TextureRegistry,
        deltas: &mut TextureDeltas,
    ) -> Result<()> {
        if !origin.is_finite() {
            return Err(Error::InvalidArgument("text origin must be finite".into()));
        }
        self.quads.clear();
        self.prepared.clear();
        let ppp = layout.pixels_per_point();
        let origin_px = Point::new(origin.x * ppp, origin.y * ppp);
        let Self {
            fonts,
            rasterizer,
            atlas,
            prepared,
            quads,
            ..
        } = self;
        let outline = style
            .outline
            .filter(|outline| outline.width > 0.0 && outline.color.a > 0.0);
        let stroke_px = outline.map(|outline| outline.width * ppp).unwrap_or(0.0);
        for glyph in &layout.glyphs {
            let px = origin_px.x + glyph.x;
            let py = (origin_px.y + glyph.y).trunc();
            let (cache_key, x_int, y_int) = CacheKey::new(
                glyph.font_id,
                glyph.glyph_id,
                glyph.font_size,
                (px, py),
                glyph.weight,
                glyph.flags,
            );
            let main_key = GlyphKey::new(cache_key, 0.0);
            let Some(main) = atlas.ensure_glyph(main_key, textures, deltas, |glyph_key| {
                raster::rasterize(
                    fonts.system_mut(),
                    rasterizer,
                    glyph_key.cache_key,
                    glyph_key.stroke_q,
                )
            })?
            else {
                continue;
            };
            if main.width == 0 || main.height == 0 {
                continue;
            }
            let outline_sprite = if outline.is_some() {
                let outline_key = GlyphKey::new(cache_key, stroke_px);
                atlas.ensure_glyph(outline_key, textures, deltas, |glyph_key| {
                    raster::rasterize(
                        fonts.system_mut(),
                        rasterizer,
                        glyph_key.cache_key,
                        glyph_key.stroke_q,
                    )
                })?
            } else {
                None
            };
            prepared.push(PreparedGlyph {
                x: x_int,
                y: y_int,
                main,
                outline: outline_sprite,
            });
        }

        if let Some(shadow) = style.shadow
            && shadow.color.a > 0.0
        {
            let offset_x = shadow.offset.x * ppp;
            let offset_y = shadow.offset.y * ppp;
            for glyph in prepared.iter() {
                let sprite = glyph.main;
                let rect = quad_rect_px(
                    glyph.x as f32 + sprite.left as f32 + offset_x,
                    glyph.y as f32 - sprite.top as f32 + offset_y,
                    sprite.width,
                    sprite.height,
                    ppp,
                );
                push_quad(quads, rect, sprite.uv, sprite.texture, shadow.color);
            }
        }
        if let Some(outline) = outline {
            for glyph in prepared.iter() {
                let Some(sprite) = glyph.outline else {
                    continue;
                };
                if sprite.width == 0 || sprite.height == 0 {
                    continue;
                }
                let rect = quad_rect_px(
                    glyph.x as f32 + sprite.left as f32,
                    glyph.y as f32 - sprite.top as f32,
                    sprite.width,
                    sprite.height,
                    ppp,
                );
                push_quad(quads, rect, sprite.uv, sprite.texture, outline.color);
            }
        }
        if style.color.a > 0.0 {
            for glyph in prepared.iter() {
                let sprite = glyph.main;
                let rect = quad_rect_px(
                    glyph.x as f32 + sprite.left as f32,
                    glyph.y as f32 - sprite.top as f32,
                    sprite.width,
                    sprite.height,
                    ppp,
                );
                push_quad(quads, rect, sprite.uv, sprite.texture, style.color);
            }
        }
        Ok(())
    }

    pub(crate) fn measure(&mut self, text: &str, style: &TextStyle, ppp: f32) -> Result<Size> {
        let layout = self.layout(text, style, ppp)?;
        Ok(layout.size())
    }
}

fn quad_rect_px(x: f32, y: f32, width: u32, height: u32, ppp: f32) -> Rect {
    let inverse = 1.0 / ppp;
    Rect::new(
        x * inverse,
        y * inverse,
        width as f32 * inverse,
        height as f32 * inverse,
    )
}

fn push_quad(quads: &mut Vec<TextQuad>, rect: Rect, uv: Rect, texture: TextureId, tint: Color) {
    if !rect.is_finite()
        || rect.is_empty()
        || !uv.is_finite()
        || uv.is_empty()
        || !tint.is_finite()
        || tint.a <= 0.0
    {
        return;
    }
    quads.push(TextQuad {
        rect,
        uv,
        texture,
        tint,
    });
}

fn sanitize_ppp(pixels_per_point: f32) -> f32 {
    if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    }
}

fn layout_hash(text: &str, key: &LayoutKey) -> u64 {
    let mut hasher = FnvHasher::new();
    text.hash(&mut hasher);
    key.hash(&mut hasher);
    hasher.finish()
}

struct FnvHasher(u64);

impl FnvHasher {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x100_0000_01b3);
        }
    }
}
