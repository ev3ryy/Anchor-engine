use super::{
    AA_PADDING_PX, Batch, ClipRect, IMAGE_FLAG_COVERAGE, ImageVertex, LayerInfo, PaintList,
    Pipeline, Primitive, RectVertex, UI_MAX_IMAGE_VERTICES, UI_MAX_INDICES, UI_MAX_RECT_VERTICES,
    UiDrawData,
};
use crate::{Color, CornerRadius, Point, Rect, Size};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawLimits {
    pub max_rect_vertices: usize,
    pub max_image_vertices: usize,
    pub max_indices: usize,
}

impl Default for DrawLimits {
    fn default() -> Self {
        Self::render()
    }
}

impl DrawLimits {
    pub const fn render() -> Self {
        Self {
            max_rect_vertices: UI_MAX_RECT_VERTICES,
            max_image_vertices: UI_MAX_IMAGE_VERTICES,
            max_indices: UI_MAX_INDICES,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawStats {
    pub rect_vertices: usize,
    pub image_vertices: usize,
    pub indices: usize,
    pub batches: usize,
    pub dropped_overflow: usize,
}

/// Builds vertices, indices and batches from a `PaintList` in layer order. All scratch buffers
/// live in this struct and are reused between frames.
#[derive(Clone, Debug, Default)]
pub struct Tessellator {
    layer_order: Vec<(i32, u32)>,
    counts: Vec<u32>,
    offsets: Vec<u32>,
    sorted_ops: Vec<u32>,
}

impl Tessellator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tessellate(
        &mut self,
        paint: &PaintList,
        size_px: [u32; 2],
        pixels_per_point: f32,
        out: &mut UiDrawData,
    ) -> DrawStats {
        self.tessellate_with_limits(paint, size_px, pixels_per_point, out, DrawLimits::render())
    }

    pub fn tessellate_with_limits(
        &mut self,
        paint: &PaintList,
        size_px: [u32; 2],
        pixels_per_point: f32,
        out: &mut UiDrawData,
        limits: DrawLimits,
    ) -> DrawStats {
        out.clear();
        out.size_px = size_px;
        let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };
        out.pixels_per_point = ppp;

        let mut stats = DrawStats::default();
        if size_px[0] == 0 || size_px[1] == 0 || paint.ops().is_empty() {
            return stats;
        }

        self.prepare_order(paint);

        let layer_order_len = self.layer_order.len();
        for layer_index in 0..layer_order_len {
            let Some(&(order, slot)) = self.layer_order.get(layer_index) else {
                continue;
            };
            let start = self.offsets.get(slot as usize).copied().unwrap_or(0) as usize;
            let end = self
                .offsets
                .get(slot as usize + 1)
                .copied()
                .unwrap_or(start as u32) as usize;
            let first_batch = out.batches.len() as u32;

            for position in start..end {
                let Some(&op_slot) = self.sorted_ops.get(position) else {
                    continue;
                };
                let Some(op) = paint.ops().get(op_slot as usize) else {
                    continue;
                };
                let Some(clip) = clip_scissor(op.clip, ppp, size_px) else {
                    continue;
                };
                let Some(primitive) = op.primitive() else {
                    continue;
                };
                match primitive {
                    Primitive::Rect {
                        rect,
                        radius,
                        fill,
                        border,
                        shadow,
                    } => {
                        self.tessellate_rect(
                            out,
                            limits,
                            ppp,
                            clip,
                            rect,
                            radius,
                            fill,
                            border,
                            shadow,
                            &mut stats,
                            first_batch,
                        );
                    }
                    Primitive::Line {
                        from,
                        to,
                        width,
                        color,
                    } => {
                        self.tessellate_line(
                            out,
                            limits,
                            ppp,
                            clip,
                            from,
                            to,
                            width,
                            color,
                            &mut stats,
                            first_batch,
                        );
                    }
                    Primitive::Image {
                        rect,
                        texture,
                        uv,
                        tint,
                        sampler,
                        coverage,
                    } => {
                        self.tessellate_image(
                            out,
                            limits,
                            ppp,
                            clip,
                            rect,
                            texture.index,
                            uv,
                            tint,
                            sampler.index(),
                            coverage,
                            &mut stats,
                            first_batch,
                        );
                    }
                }
            }

            let batch_count = out.batches.len() as u32 - first_batch;
            if batch_count > 0 {
                out.layers.push(LayerInfo {
                    order,
                    first_batch,
                    batch_count,
                });
            }
        }

        stats.rect_vertices = out.vertices_rect.len();
        stats.image_vertices = out.vertices_image.len();
        stats.indices = out.indices.len();
        stats.batches = out.batches.len();
        stats
    }

    fn prepare_order(&mut self, paint: &PaintList) {
        self.layer_order.clear();
        for (slot, layer) in paint.layers().iter().enumerate() {
            self.layer_order.push((layer.order, slot as u32));
        }
        // Stable insertion sort: layer count is small and equal orders never occur because
        // `PaintList` deduplicates them by order value.
        for i in 1..self.layer_order.len() {
            let mut j = i;
            while j > 0 && self.layer_order[j - 1].0 > self.layer_order[j].0 {
                self.layer_order.swap(j - 1, j);
                j -= 1;
            }
        }

        let layer_count = paint.layers().len();
        self.counts.clear();
        self.counts.resize(layer_count, 0);
        for op in paint.ops() {
            if let Some(count) = self.counts.get_mut(op.layer as usize) {
                *count = count.saturating_add(1);
            }
        }
        self.offsets.clear();
        let mut running = 0u32;
        for &count in &self.counts {
            self.offsets.push(running);
            running = running.saturating_add(count);
        }
        self.offsets.push(running);

        self.sorted_ops.clear();
        self.sorted_ops.resize(paint.ops().len(), 0);
        // Reuse `counts` as write cursors for stable counting sort.
        for slot in 0..layer_count {
            let start = self.offsets.get(slot).copied().unwrap_or(0);
            if let Some(cursor) = self.counts.get_mut(slot) {
                *cursor = start;
            }
        }
        for (op_index, op) in paint.ops().iter().enumerate() {
            let slot = op.layer as usize;
            let Some(cursor) = self.counts.get_mut(slot) else {
                continue;
            };
            let position = *cursor as usize;
            *cursor = cursor.saturating_add(1);
            if let Some(target) = self.sorted_ops.get_mut(position) {
                *target = op_index as u32;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn tessellate_rect(
        &self,
        out: &mut UiDrawData,
        limits: DrawLimits,
        ppp: f32,
        clip: ClipRect,
        rect: Rect,
        radius: CornerRadius,
        fill: Option<Color>,
        border: Option<super::Stroke>,
        shadow: Option<super::Shadow>,
        stats: &mut DrawStats,
        layer_first_batch: u32,
    ) {
        let Some(rect_px) = to_px_rect(rect, ppp) else {
            return;
        };
        let half = Size::new(rect_px.width() * 0.5, rect_px.height() * 0.5);
        let min_half = half.width.min(half.height);
        if min_half <= 0.0 {
            return;
        }
        let scaled_radius = CornerRadius::new(
            radius.top_left * ppp,
            radius.top_right * ppp,
            radius.bottom_right * ppp,
            radius.bottom_left * ppp,
        );
        let size_px_rect = Size::new(rect_px.width(), rect_px.height());
        let clamped = scaled_radius.clamped(size_px_rect);
        let (max_radius, packed) = pack_corner_radii(clamped, size_px_rect);
        let center = rect_px.center();
        let geometry = [center.x, center.y, half.width, half.height];

        if let Some(shadow) = shadow {
            if shadow.color.is_finite()
                && shadow.color.a > 0.0
                && shadow.blur.is_finite()
                && shadow.blur >= 0.0
                && shadow.offset.is_finite()
            {
                let blur_px = (shadow.blur * ppp).max(0.0);
                let offset_px = crate::Vec2::new(shadow.offset.x * ppp, shadow.offset.y * ppp);
                let shadow_rect = rect_px.translate(offset_px);
                if !shadow_rect.is_finite()
                    || shadow_rect.width() <= 0.0
                    || shadow_rect.height() <= 0.0
                {
                    return;
                }
                let shadow_center = shadow_rect.center();
                let shadow_geometry = [shadow_center.x, shadow_center.y, half.width, half.height];
                let params = [max_radius, 0.0, blur_px, f32::from_bits(packed)];
                let bounds = shadow_rect.expand(blur_px + AA_PADDING_PX);
                self.emit_rect_quad(
                    out,
                    limits,
                    clip,
                    bounds,
                    shadow_geometry,
                    params,
                    shadow.color.to_srgb_u32(),
                    0,
                    stats,
                    layer_first_batch,
                );
            }
        }

        let fill_color = fill.filter(|c| c.is_finite() && c.a > 0.0);
        let border_stroke = border.filter(|s| {
            s.width.is_finite() && s.width > 0.0 && s.color.is_finite() && s.color.a > 0.0
        });
        if fill_color.is_some() || border_stroke.is_some() {
            let border_px = border_stroke
                .map(|stroke| (stroke.width * ppp).clamp(0.0, min_half))
                .unwrap_or(0.0);
            let fill_u32 = fill_color.map(Color::to_srgb_u32).unwrap_or(0);
            let border_u32 = border_stroke
                .map(|stroke| stroke.color.to_srgb_u32())
                .unwrap_or(0);
            let params = [max_radius, border_px, 0.0, f32::from_bits(packed)];
            let bounds = rect_px.expand(AA_PADDING_PX);
            self.emit_rect_quad(
                out,
                limits,
                clip,
                bounds,
                geometry,
                params,
                fill_u32,
                border_u32,
                stats,
                layer_first_batch,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_rect_quad(
        &self,
        out: &mut UiDrawData,
        limits: DrawLimits,
        clip: ClipRect,
        bounds: Rect,
        geometry: [f32; 4],
        params: [f32; 4],
        fill: u32,
        border: u32,
        stats: &mut DrawStats,
        layer_first_batch: u32,
    ) {
        if !bounds.is_finite() || bounds.is_empty() || !intersects_clip(bounds, clip) {
            return;
        }
        if !can_append(out, limits, Pipeline::Rect, stats) {
            return;
        }
        let [x0, y0, x1, y1] = rect_corners(bounds);
        let make = |x: f32, y: f32| RectVertex {
            pos: [x, y],
            rect: geometry,
            params,
            fill,
            border_color: border,
        };
        let vertices = [make(x0, y0), make(x1, y0), make(x1, y1), make(x0, y1)];
        append_rect_quad(out, Pipeline::Rect, clip, vertices, layer_first_batch);
    }

    #[allow(clippy::too_many_arguments)]
    fn tessellate_line(
        &self,
        out: &mut UiDrawData,
        limits: DrawLimits,
        ppp: f32,
        clip: ClipRect,
        from: Point,
        to: Point,
        width: f32,
        color: Color,
        stats: &mut DrawStats,
        layer_first_batch: u32,
    ) {
        if !from.is_finite()
            || !to.is_finite()
            || !width.is_finite()
            || width <= 0.0
            || !color.is_finite()
            || color.a <= 0.0
        {
            return;
        }
        let from_px = Point::new(from.x * ppp, from.y * ppp);
        let to_px = Point::new(to.x * ppp, to.y * ppp);
        if !from_px.is_finite() || !to_px.is_finite() {
            return;
        }
        let half_width = width * 0.5 * ppp;
        if !half_width.is_finite() || half_width <= 0.0 {
            return;
        }
        let bounds = Rect::from_min_max(
            Point::new(
                from_px.x.min(to_px.x) - half_width - AA_PADDING_PX,
                from_px.y.min(to_px.y) - half_width - AA_PADDING_PX,
            ),
            Point::new(
                from_px.x.max(to_px.x) + half_width + AA_PADDING_PX,
                from_px.y.max(to_px.y) + half_width + AA_PADDING_PX,
            ),
        );
        if !bounds.is_finite() || bounds.is_empty() || !intersects_clip(bounds, clip) {
            return;
        }
        if !can_append(out, limits, Pipeline::Rect, stats) {
            return;
        }
        let geometry = [from_px.x, from_px.y, to_px.x, to_px.y];
        let params = [-half_width, 0.0, 0.0, 0.0];
        let fill = color.to_srgb_u32();
        let [x0, y0, x1, y1] = rect_corners(bounds);
        let make = |x: f32, y: f32| RectVertex {
            pos: [x, y],
            rect: geometry,
            params,
            fill,
            border_color: 0,
        };
        let vertices = [make(x0, y0), make(x1, y0), make(x1, y1), make(x0, y1)];
        append_rect_quad(out, Pipeline::Rect, clip, vertices, layer_first_batch);
    }

    #[allow(clippy::too_many_arguments)]
    fn tessellate_image(
        &self,
        out: &mut UiDrawData,
        limits: DrawLimits,
        ppp: f32,
        clip: ClipRect,
        rect: Rect,
        texture_index: u32,
        uv: Rect,
        tint: Color,
        sampler: u32,
        coverage: bool,
        stats: &mut DrawStats,
        layer_first_batch: u32,
    ) {
        let Some(rect_px) = to_px_rect(rect, ppp) else {
            return;
        };
        if rect_px.is_empty()
            || !uv.is_finite()
            || uv.is_empty()
            || !tint.is_finite()
            || tint.a <= 0.0
        {
            return;
        }
        if !intersects_clip(rect_px, clip) {
            return;
        }
        if !can_append(out, limits, Pipeline::Image, stats) {
            return;
        }
        let texture = if texture_index < super::UI_TEXTURE_CAPACITY as u32 {
            texture_index
        } else {
            super::TextureId::MISSING.index
        };
        let color = tint.to_srgb_u32();
        let flags = if coverage { IMAGE_FLAG_COVERAGE } else { 0 };
        let [x0, y0, x1, y1] = rect_corners(rect_px);
        let (u0, v0) = (uv.min.x, uv.min.y);
        let (u1, v1) = (uv.max.x, uv.max.y);
        let make = |x: f32, y: f32, u: f32, v: f32| ImageVertex {
            pos: [x, y],
            uv: [u, v],
            color,
            texture,
            sampler,
            flags,
        };
        let vertices = [
            make(x0, y0, u0, v0),
            make(x1, y0, u1, v0),
            make(x1, y1, u1, v1),
            make(x0, y1, u0, v1),
        ];
        append_image_quad(out, Pipeline::Image, clip, vertices, layer_first_batch);
    }
}

const QUAD_VERTICES: usize = 4;
const QUAD_INDICES: usize = 6;

fn stream_len(out: &UiDrawData, pipeline: Pipeline) -> usize {
    match pipeline {
        Pipeline::Rect => out.vertices_rect.len(),
        Pipeline::Image => out.vertices_image.len(),
    }
}

fn can_append(
    out: &UiDrawData,
    limits: DrawLimits,
    pipeline: Pipeline,
    stats: &mut DrawStats,
) -> bool {
    let vertex_limit = match pipeline {
        Pipeline::Rect => limits.max_rect_vertices,
        Pipeline::Image => limits.max_image_vertices,
    };
    let vertices = stream_len(out, pipeline).saturating_add(QUAD_VERTICES);
    let indices = out.indices.len().saturating_add(QUAD_INDICES);
    if vertices > vertex_limit || indices > limits.max_indices {
        stats.dropped_overflow = stats.dropped_overflow.saturating_add(1);
        return false;
    }
    true
}

fn reserve_batch(
    out: &mut UiDrawData,
    pipeline: Pipeline,
    clip: ClipRect,
    layer_first_batch: u32,
) -> u32 {
    let stream_len = stream_len(out, pipeline) as u32;
    let first_index = out.indices.len() as u32;
    let mut merged = false;
    let mut vertex_offset = 0u32;
    if out.batches.len() as u32 > layer_first_batch {
        if let Some(last) = out.batches.last_mut() {
            if last.pipeline == pipeline && last.clip == clip {
                vertex_offset = stream_len.saturating_sub(last.base_vertex);
                last.index_count = last.index_count.saturating_add(QUAD_INDICES as u32);
                merged = true;
            }
        }
    }
    if !merged {
        out.batches.push(Batch {
            pipeline,
            clip,
            first_index,
            index_count: QUAD_INDICES as u32,
            base_vertex: stream_len,
        });
    }
    vertex_offset
}

fn append_quad_indices(out: &mut UiDrawData, base: u32) {
    out.indices
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

fn append_rect_quad(
    out: &mut UiDrawData,
    pipeline: Pipeline,
    clip: ClipRect,
    vertices: [RectVertex; 4],
    layer_first_batch: u32,
) {
    debug_assert_eq!(pipeline, Pipeline::Rect);
    let base = reserve_batch(out, pipeline, clip, layer_first_batch);
    out.vertices_rect.extend_from_slice(&vertices);
    append_quad_indices(out, base);
}

fn append_image_quad(
    out: &mut UiDrawData,
    pipeline: Pipeline,
    clip: ClipRect,
    vertices: [ImageVertex; 4],
    layer_first_batch: u32,
) {
    debug_assert_eq!(pipeline, Pipeline::Image);
    let base = reserve_batch(out, pipeline, clip, layer_first_batch);
    out.vertices_image.extend_from_slice(&vertices);
    append_quad_indices(out, base);
}

fn rect_corners(rect: Rect) -> [f32; 4] {
    [rect.min.x, rect.min.y, rect.max.x, rect.max.y]
}

fn to_px_rect(rect: Rect, ppp: f32) -> Option<Rect> {
    let min = Point::new(rect.min.x * ppp, rect.min.y * ppp);
    let max = Point::new(rect.max.x * ppp, rect.max.y * ppp);
    let px = Rect::from_min_max(min, max);
    if px.is_finite() && !px.is_empty() {
        Some(px)
    } else {
        None
    }
}

fn intersects_clip(rect: Rect, clip: ClipRect) -> bool {
    let clip_min_x = clip.x as f32;
    let clip_min_y = clip.y as f32;
    let clip_max_x = (clip.x + clip.width) as f32;
    let clip_max_y = (clip.y + clip.height) as f32;
    rect.max.x > clip_min_x
        && rect.max.y > clip_min_y
        && rect.min.x < clip_max_x
        && rect.min.y < clip_max_y
}

fn clip_scissor(clip: Option<Rect>, ppp: f32, size_px: [u32; 2]) -> Option<ClipRect> {
    let Some(rect) = clip else {
        return Some(ClipRect::full(size_px));
    };
    if !rect.is_finite() || rect.is_empty() {
        return None;
    }
    let max_w = size_px[0] as f64;
    let max_h = size_px[1] as f64;
    let scale = ppp as f64;
    let x0 = (rect.min.x as f64 * scale).floor().clamp(0.0, max_w);
    let y0 = (rect.min.y as f64 * scale).floor().clamp(0.0, max_h);
    let x1 = (rect.max.x as f64 * scale).ceil().clamp(0.0, max_w);
    let y1 = (rect.max.y as f64 * scale).ceil().clamp(0.0, max_h);
    if !(x1 > x0 && y1 > y0) {
        return None;
    }
    Some(ClipRect {
        x: x0 as i32,
        y: y0 as i32,
        width: (x1 - x0) as i32,
        height: (y1 - y0) as i32,
    })
}

/// Clamps radii to the rect and packs the four corners as normalized bytes relative to the
/// maximum radius. Returns `(max_radius, packed)`: all-255 bytes for a uniform radius decode back
/// to exactly `max_radius`; a zero radius packs to `(0.0, 0)`.
pub fn pack_corner_radii(radii: CornerRadius, size: Size) -> (f32, u32) {
    let clamped = radii.clamped(size);
    let max_radius = clamped.max_radius();
    if max_radius <= 0.0 || !max_radius.is_finite() {
        return (0.0, 0);
    }
    let mut packed = 0u32;
    for (index, radius) in clamped.as_array().into_iter().enumerate() {
        let normalized = if radius.is_finite() {
            (radius / max_radius).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let byte = (normalized * 255.0 + 0.5) as u32;
        packed |= byte.min(255) << (index as u32 * 8);
    }
    (max_radius, packed)
}

/// Decodes packed corner radii bytes back to the normalized factors (0..1).
pub fn decode_corner_radii_factors(packed: u32) -> [f32; 4] {
    [
        (packed & 0xFF) as f32 / 255.0,
        ((packed >> 8) & 0xFF) as f32 / 255.0,
        ((packed >> 16) & 0xFF) as f32 / 255.0,
        ((packed >> 24) & 0xFF) as f32 / 255.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::{CornerRadius, PaintList, RectShape, Sampler, Shadow, Stroke, TextureId};
    use crate::{Color, Point, Vec2};

    fn build(paint: &PaintList, size: [u32; 2], ppp: f32) -> UiDrawData {
        let mut tess = Tessellator::new();
        let mut out = UiDrawData::default();
        tess.tessellate(paint, size, ppp, &mut out);
        out
    }

    #[test]
    fn deterministic_vertices_and_batches_across_runs() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.layer(2);
            p.rounded_rect(
                Rect::new(1.0, 2.0, 30.0, 20.0),
                Color::from_rgb8(255, 128, 0),
                CornerRadius::uniform(4.0),
            );
            p.image(
                Rect::new(5.0, 5.0, 10.0, 10.0),
                TextureId::new(5, 1),
                Rect::new(0.0, 0.0, 1.0, 1.0),
                Color::WHITE,
            );
            p.layer(-1);
            p.line(
                Point::new(0.0, 0.0),
                Point::new(20.0, 10.0),
                2.0,
                Color::WHITE,
            );
            p.circle(Point::new(15.0, 15.0), 8.0, Color::BLUE);
            p.layer(2);
            p.image_ext(
                Rect::new(2.0, 2.0, 8.0, 8.0),
                TextureId::new(6, 1),
                Rect::new(0.0, 0.0, 1.0, 1.0),
                Color::WHITE,
                Sampler::NearestClamp,
                true,
            );
        }
        let a = build(&paint, [64, 64], 1.0);
        let b = build(&paint, [64, 64], 1.0);
        assert_eq!(a, b);
        assert!(!a.is_empty());
    }

    #[test]
    fn layers_sort_stably_by_order_and_keep_call_order_inside_layer() {
        let mut paint = PaintList::new();
        let red = Color::RED;
        let green = Color::GREEN;
        let blue = Color::BLUE;
        {
            let mut p = paint.begin();
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), red);
            p.layer(10);
            p.fill_rect(Rect::new(1.0, 0.0, 10.0, 10.0), green);
            p.layer(-5);
            p.fill_rect(Rect::new(2.0, 0.0, 10.0, 10.0), blue);
            p.layer(10);
            p.fill_rect(Rect::new(3.0, 0.0, 10.0, 10.0), red);
        }
        let out = build(&paint, [100, 100], 1.0);
        assert_eq!(out.layers.len(), 3);
        assert_eq!(out.layers[0].order, -5);
        assert_eq!(out.layers[1].order, 0);
        assert_eq!(out.layers[2].order, 10);
        // Vertex stream follows sorted layer order: blue, red, green, red.
        let fills: Vec<u32> = out
            .vertices_rect
            .chunks_exact(4)
            .map(|quad| quad[0].fill)
            .collect();
        assert_eq!(
            fills,
            vec![
                blue.to_srgb_u32(),
                red.to_srgb_u32(),
                green.to_srgb_u32(),
                red.to_srgb_u32()
            ]
        );
        assert_eq!(out.layers[0].first_batch, 0);
        assert_eq!(out.layers[0].batch_count, 1);
    }

    #[test]
    fn clip_rounds_outward_clamps_and_splits_batches() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.push_clip(Rect::new(1.25, 2.25, 3.25, 3.25));
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            p.pop_clip();
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            p.push_clip(Rect::new(-10.0, -10.0, 500.0, 500.0));
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
        }
        let out = build(&paint, [32, 24], 2.0);
        // Clip in px: floor(2.5)=2, floor(4.5)=4, ceil(9.0)=9, ceil(11.0)=11.
        assert_eq!(out.batches.len(), 2);
        assert_eq!(
            out.batches[0].clip,
            ClipRect {
                x: 2,
                y: 4,
                width: 7,
                height: 7
            }
        );
        assert_eq!(out.batches[0].index_count, 6);
        assert_eq!(out.batches[1].clip, ClipRect::full([32, 24]));
        assert_eq!(out.batches[1].index_count, 12);
    }

    #[test]
    fn clip_completely_outside_target_produces_no_geometry() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.push_clip(Rect::new(500.0, 500.0, 10.0, 10.0));
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
        }
        let out = build(&paint, [32, 32], 1.0);
        assert!(out.is_empty());
    }

    #[test]
    fn batching_merges_adjacent_same_pipeline_clip_and_splits_on_change() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            p.fill_rect(Rect::new(2.0, 2.0, 10.0, 10.0), Color::WHITE);
            p.image(
                Rect::new(0.0, 0.0, 4.0, 4.0),
                TextureId::new(4, 1),
                Rect::new(0.0, 0.0, 1.0, 1.0),
                Color::WHITE,
            );
            p.image(
                Rect::new(4.0, 0.0, 4.0, 4.0),
                TextureId::new(5, 1),
                Rect::new(0.0, 0.0, 1.0, 1.0),
                Color::WHITE,
            );
            p.fill_rect(Rect::new(0.0, 20.0, 10.0, 10.0), Color::WHITE);
        }
        let out = build(&paint, [64, 64], 1.0);
        assert_eq!(out.batches.len(), 3);
        assert_eq!(out.batches[0].pipeline, Pipeline::Rect);
        assert_eq!(out.batches[0].index_count, 12);
        assert_eq!(out.batches[0].first_index, 0);
        assert_eq!(out.batches[1].pipeline, Pipeline::Image);
        assert_eq!(out.batches[1].index_count, 12);
        assert_eq!(out.batches[1].first_index, 12);
        assert_eq!(out.batches[1].base_vertex, 0);
        assert_eq!(out.batches[2].pipeline, Pipeline::Rect);
        assert_eq!(out.batches[2].base_vertex, 8);
        // Indices are batch-local.
        assert_eq!(&out.indices[12..18], &[0, 1, 2, 0, 2, 3]);
        assert_eq!(&out.indices[18..24], &[4, 5, 6, 4, 6, 7]);
        // Per-vertex texture/sampler do not split the image batch.
        assert_eq!(out.vertices_image[0].texture, 4);
        assert_eq!(out.vertices_image[4].texture, 5);
    }

    #[test]
    fn rect_parameters_snap_radii_border_and_aa_padding() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.rect(RectShape {
                rect: Rect::new(10.0, 20.0, 40.0, 20.0),
                corner_radius: CornerRadius::new(100.0, 5.0, 5.0, 0.0),
                fill: Some(Color::WHITE),
                border: Some(Stroke::new(2.0, Color::RED)),
                shadow: None,
            });
        }
        let out = build(&paint, [200, 200], 2.0);
        assert_eq!(out.vertices_rect.len(), 4);
        let v = out.vertices_rect[0];
        // Rect in px: (20,40)-(100,80), center (60,60), half (40,20).
        assert_eq!(v.rect, [60.0, 60.0, 40.0, 20.0]);
        let clamped = CornerRadius::new(20.0, 10.0, 10.0, 0.0);
        let size_px = Size::new(80.0, 40.0);
        let (max_radius, packed) = pack_corner_radii(clamped, size_px);
        assert_eq!(max_radius, 20.0);
        assert_eq!(v.params[0..3], [20.0, 4.0, 0.0]);
        assert_eq!(v.params[3].to_bits(), packed);
        assert_eq!(v.fill, Color::WHITE.to_srgb_u32());
        assert_eq!(v.border_color, Color::RED.to_srgb_u32());
        // AA-padded quad around (20,40)-(100,80).
        assert_eq!(v.pos, [19.0, 39.0]);
        assert_eq!(out.vertices_rect[2].pos, [101.0, 81.0]);
    }

    #[test]
    fn uniform_corner_radii_round_trip_exactly() {
        let (max_radius, packed) =
            pack_corner_radii(CornerRadius::uniform(7.5), Size::new(100.0, 50.0));
        assert_eq!(max_radius, 7.5);
        assert_eq!(packed, u32::from_le_bytes([255, 255, 255, 255]));
        assert_eq!(
            decode_corner_radii_factors(packed).map(|f| max_radius * f),
            [7.5, 7.5, 7.5, 7.5]
        );
        let (zero, packed) = pack_corner_radii(CornerRadius::ZERO, Size::new(100.0, 50.0));
        assert_eq!((zero, packed), (0.0, 0));
    }

    #[test]
    fn per_corner_packed_radii_approximate_clamped_values() {
        let size = Size::new(20.0, 20.0);
        let (max_radius, packed) = pack_corner_radii(CornerRadius::new(10.0, 5.0, 0.0, 2.5), size);
        let factors = decode_corner_radii_factors(packed);
        let decoded = factors.map(|f| f * max_radius);
        let expected = [10.0, 5.0, 0.0, 2.5];
        for (got, want) in decoded.into_iter().zip(expected) {
            assert!(
                (got - want).abs() <= max_radius / 254.0 + 1e-4,
                "{got} vs {want}"
            );
        }
    }

    #[test]
    fn shadow_emits_two_quads_with_softness_and_offset() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.rect(RectShape {
                rect: Rect::new(10.0, 10.0, 20.0, 20.0),
                corner_radius: CornerRadius::uniform(2.0),
                fill: Some(Color::WHITE),
                border: None,
                shadow: Some(Shadow::new(
                    Color::new(0.0, 0.0, 0.0, 0.5),
                    4.0,
                    Vec2::new(2.0, 3.0),
                )),
            });
        }
        let out = build(&paint, [100, 100], 1.0);
        assert_eq!(out.vertices_rect.len(), 8);
        assert_eq!(out.batches.len(), 1);
        assert_eq!(out.batches[0].index_count, 12);
        let shadow = out.vertices_rect[0];
        // Shadow first, offset and blurred.
        assert_eq!(shadow.rect, [22.0, 23.0, 10.0, 10.0]);
        assert_eq!(shadow.params[1], 0.0);
        assert_eq!(shadow.params[2], 4.0);
        assert_eq!(shadow.pos, [7.0, 8.0]);
        assert_eq!(shadow.fill, Color::new(0.0, 0.0, 0.0, 0.5).to_srgb_u32());
        let body = out.vertices_rect[4];
        assert_eq!(body.rect, [20.0, 20.0, 10.0, 10.0]);
        assert_eq!(body.fill, Color::WHITE.to_srgb_u32());
    }

    #[test]
    fn line_is_capsule_with_negative_radius_and_padded_bounds() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.line(
                Point::new(10.0, 20.0),
                Point::new(30.0, 40.0),
                4.0,
                Color::GREEN,
            );
        }
        let out = build(&paint, [100, 100], 1.0);
        let v = out.vertices_rect[0];
        assert_eq!(v.rect, [10.0, 20.0, 30.0, 40.0]);
        assert_eq!(v.params, [-2.0, 0.0, 0.0, 0.0]);
        assert_eq!(v.fill, Color::GREEN.to_srgb_u32());
        // Bounds: (7,17)-(33,43) including AA pad.
        assert_eq!(v.pos, [7.0, 17.0]);
        assert_eq!(out.vertices_rect[2].pos, [33.0, 43.0]);
    }

    #[test]
    fn polyline_emits_one_quad_per_segment_and_collinear_merges_batch() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.polyline(
                &[
                    Point::new(0.0, 0.0),
                    Point::new(10.0, 0.0),
                    Point::new(20.0, 5.0),
                ],
                2.0,
                Color::WHITE,
            );
        }
        let out = build(&paint, [100, 100], 1.0);
        assert_eq!(out.vertices_rect.len(), 8);
        assert_eq!(out.batches.len(), 1);
        assert_eq!(out.batches[0].index_count, 12);
    }

    #[test]
    fn image_vertex_fields_and_invalid_texture_fallback() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.image_ext(
                Rect::new(4.0, 8.0, 20.0, 10.0),
                TextureId::new(200, 3),
                Rect::new(0.25, 0.5, 0.5, 0.5),
                Color::new(1.0, 0.5, 0.0, 0.5),
                Sampler::NearestRepeat,
                true,
            );
        }
        let out = build(&paint, [100, 100], 2.0);
        let v = out.vertices_image[0];
        assert_eq!(v.pos, [8.0, 16.0]);
        assert_eq!(v.uv, [0.25, 0.5]);
        assert_eq!(out.vertices_image[2].pos, [48.0, 36.0]);
        assert_eq!(out.vertices_image[2].uv, [0.75, 1.0]);
        assert_eq!(v.texture, TextureId::MISSING.index);
        assert_eq!(v.sampler, Sampler::NearestRepeat.index());
        assert_eq!(v.flags, IMAGE_FLAG_COVERAGE);
        assert_eq!(v.color, Color::new(1.0, 0.5, 0.0, 0.5).to_srgb_u32());
    }

    #[test]
    fn overflow_drops_whole_quads_without_partial_geometry() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            for i in 0..10 {
                p.fill_rect(Rect::new(i as f32, 0.0, 10.0, 10.0), Color::WHITE);
            }
        }
        let mut tess = Tessellator::new();
        let mut out = UiDrawData::default();
        let limits = DrawLimits {
            max_rect_vertices: 16,
            max_image_vertices: 0,
            max_indices: 18,
        };
        let stats = tess.tessellate_with_limits(&paint, [100, 100], 1.0, &mut out, limits);
        assert_eq!(stats.rect_vertices, 12);
        assert_eq!(stats.indices, 18);
        assert_eq!(stats.batches, 1);
        assert_eq!(stats.dropped_overflow, 7);
        assert_eq!(out.vertices_rect.len(), 12);
        assert_eq!(out.indices.len(), 18);
    }

    #[test]
    fn repeated_frames_reuse_buffers_without_growth() {
        let mut paint = PaintList::new();
        let mut tess = Tessellator::new();
        let mut out = UiDrawData::default();
        let mut capacities = None;
        for frame in 0..4 {
            {
                let mut p = paint.begin();
                for i in 0..20 {
                    p.fill_rect(Rect::new(i as f32, frame as f32, 10.0, 10.0), Color::WHITE);
                }
                p.image(
                    Rect::new(0.0, 0.0, 10.0, 10.0),
                    TextureId::new(4, 1),
                    Rect::new(0.0, 0.0, 1.0, 1.0),
                    Color::WHITE,
                );
            }
            tess.tessellate(&paint, [100, 100], 1.0, &mut out);
            let current = (
                out.vertices_rect.capacity(),
                out.vertices_image.capacity(),
                out.indices.capacity(),
                out.batches.capacity(),
                out.layers.capacity(),
                paint.ops_len(),
            );
            if let Some(previous) = capacities {
                assert_eq!(current, previous);
            } else {
                capacities = Some(current);
            }
            assert_eq!(out.vertices_rect.len(), 80);
            assert_eq!(out.vertices_image.len(), 4);
            assert_eq!(out.indices.len(), 20 * 6 + 6);
        }
    }

    #[test]
    fn tiny_size_and_zero_ppp_do_not_panic() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
        }
        let out = build(&paint, [0, 0], 1.0);
        assert!(out.is_empty());
        let out = build(&paint, [10, 10], -1.0);
        assert_eq!(out.pixels_per_point, 1.0);
        assert_eq!(out.batches.len(), 1);
    }

    #[test]
    fn mixed_pipeline_uses_separate_vertex_streams_and_shared_indices() {
        let mut paint = PaintList::new();
        {
            let mut p = paint.begin();
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            p.image(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                TextureId::new(4, 1),
                Rect::new(0.0, 0.0, 1.0, 1.0),
                Color::WHITE,
            );
        }
        let out = build(&paint, [100, 100], 1.0);
        assert_eq!(out.vertices_rect.len(), 4);
        assert_eq!(out.vertices_image.len(), 4);
        assert_eq!(out.indices.len(), 12);
        assert_eq!(out.batches[0].base_vertex, 0);
        assert_eq!(out.batches[1].base_vertex, 0);
    }
}
