use crate::paint::TextPaint;
use crate::text::TextEngine;
use crate::{
    DrawStats, PaintList, Painter, Size, Tessellator, TextureDeltas, TextureRegistry, UiDrawData,
};

/// Headless UI frame driver for tests and later interaction work. It owns the paint list, the
/// tessellator, the text engine and the texture upload list for one UI context without a window or
/// GPU.
pub struct TestUi {
    textures: TextureRegistry,
    deltas: TextureDeltas,
    paint: PaintList,
    tessellator: Tessellator,
    text: TextEngine,
    draw: UiDrawData,
    stats: DrawStats,
    size_px: [u32; 2],
    pixels_per_point: f32,
    frame_count: u64,
}

impl TestUi {
    pub fn new(size_px: [u32; 2], pixels_per_point: f32) -> Self {
        Self {
            textures: TextureRegistry::new(),
            deltas: TextureDeltas::new(),
            paint: PaintList::new(),
            tessellator: Tessellator::new(),
            text: TextEngine::new(),
            draw: UiDrawData::default(),
            stats: DrawStats::default(),
            size_px,
            pixels_per_point: sanitize_scale(pixels_per_point),
            frame_count: 0,
        }
    }

    pub fn textures(&self) -> &TextureRegistry {
        &self.textures
    }

    pub fn textures_mut(&mut self) -> &mut TextureRegistry {
        &mut self.textures
    }

    pub fn deltas(&self) -> &TextureDeltas {
        &self.deltas
    }

    pub fn deltas_mut(&mut self) -> &mut TextureDeltas {
        &mut self.deltas
    }

    pub fn size_px(&self) -> [u32; 2] {
        self.size_px
    }

    pub fn set_size_px(&mut self, size_px: [u32; 2]) {
        self.size_px = size_px;
    }

    pub fn pixels_per_point(&self) -> f32 {
        self.pixels_per_point
    }

    pub fn set_pixels_per_point(&mut self, pixels_per_point: f32) {
        self.pixels_per_point = sanitize_scale(pixels_per_point);
    }

    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    pub fn logical_size(&self) -> Size {
        Size::new(
            self.size_px[0] as f32 / self.pixels_per_point,
            self.size_px[1] as f32 / self.pixels_per_point,
        )
    }

    pub fn text(&self) -> &TextEngine {
        &self.text
    }

    pub fn text_mut(&mut self) -> &mut TextEngine {
        &mut self.text
    }

    /// Starts a frame: clears the paint list and texture deltas, then returns the painter.
    pub fn begin(&mut self) -> Painter<'_> {
        let Self {
            textures,
            deltas,
            paint,
            text,
            pixels_per_point,
            frame_count,
            ..
        } = self;
        paint.clear();
        deltas.clear();
        *frame_count = frame_count.saturating_add(1);
        text.begin_frame(*pixels_per_point);
        Painter::with_text(
            paint,
            TextPaint {
                engine: text,
                textures,
                deltas,
                ppp: *pixels_per_point,
            },
        )
    }

    pub fn painter(&mut self) -> Painter<'_> {
        self.begin()
    }

    /// Runs `build` for one frame and tessellates the result.
    pub fn frame(&mut self, build: impl FnOnce(&mut Painter<'_>)) -> &UiDrawData {
        {
            let mut painter = self.begin();
            build(&mut painter);
        }
        self.finish()
    }

    /// Tessellates the current paint list into `draw_data`.
    pub fn finish(&mut self) -> &UiDrawData {
        self.stats = self.tessellator.tessellate(
            &self.paint,
            self.size_px,
            self.pixels_per_point,
            &mut self.draw,
        );
        &self.draw
    }

    pub fn draw_data(&self) -> &UiDrawData {
        &self.draw
    }

    pub fn stats(&self) -> DrawStats {
        self.stats
    }

    pub fn discarded(&self) -> u32 {
        self.paint.discarded()
    }
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Color, CornerRadius, Point, Rect, TextureId};

    #[test]
    fn headless_frame_builds_draw_data_and_updates_logical_size() {
        let mut ui = TestUi::new([200, 100], 2.0);
        assert_eq!(ui.logical_size(), Size::new(100.0, 50.0));

        let draw = ui.frame(|p| {
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            p.rounded_rect(
                Rect::new(10.0, 10.0, 20.0, 20.0),
                Color::RED,
                CornerRadius::uniform(4.0),
            );
        });
        assert_eq!(draw.size_px, [200, 100]);
        assert_eq!(draw.pixels_per_point, 2.0);
        assert_eq!(draw.vertices_rect.len(), 8);
        assert_eq!(draw.indices.len(), 12);
        assert_eq!(ui.frame_count(), 1);

        ui.set_size_px([100, 100]);
        ui.set_pixels_per_point(1.0);
        let draw = ui.frame(|p| {
            p.circle(Point::new(20.0, 20.0), 5.0, Color::BLUE);
            p.image(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                TextureId::WHITE,
                Rect::new(0.0, 0.0, 1.0, 1.0),
                Color::WHITE,
            );
        });
        assert_eq!(draw.size_px, [100, 100]);
        assert_eq!(draw.vertices_rect.len(), 4);
        assert_eq!(draw.vertices_image.len(), 4);
        assert_eq!(ui.frame_count(), 2);
    }

    #[test]
    fn headless_textures_and_deltas_share_frame_boundary() {
        let mut ui = TestUi::new([64, 64], 1.0);
        let id = ui
            .textures_mut()
            .create_r8(2, 2)
            .unwrap_or_else(|e| panic!("{e}"));
        {
            let mut painter = ui.begin();
            painter.fill_rect(Rect::new(0.0, 0.0, 1.0, 1.0), Color::WHITE);
        }
        ui.deltas_mut()
            .push_set_r8(id, 2, 2, &[0, 1, 2, 3])
            .unwrap_or_else(|e| panic!("{e}"));
        ui.finish();
        assert_eq!(ui.deltas().len(), 1);
        ui.begin();
        assert!(ui.deltas().is_empty());
    }

    #[test]
    fn invalid_scale_falls_back_to_one() {
        let mut ui = TestUi::new([10, 10], f32::NAN);
        assert_eq!(ui.pixels_per_point(), 1.0);
        ui.set_pixels_per_point(0.0);
        assert_eq!(ui.pixels_per_point(), 1.0);
        ui.set_pixels_per_point(-2.0);
        assert_eq!(ui.pixels_per_point(), 1.0);
    }
}
