mod tessellate;
mod texture;

pub use tessellate::{
    DrawLimits, DrawStats, Tessellator, decode_corner_radii_factors, pack_corner_radii,
};
pub use texture::{
    MAX_HUD_IMAGES, MAX_TEXTURE_DIM, TextureDelta, TextureDeltas, TextureId, TextureKind,
    TextureRegistry, UI_SAMPLER_COUNT, UI_TEXTURE_CAPACITY,
};

use crate::text::{TextEngine, TextStyle};
use crate::{Color, CornerRadius, Error, Point, Rect, Result, Size, Vec2};

pub const RECT_VERTEX_BYTES: usize = 48;
pub const IMAGE_VERTEX_BYTES: usize = 32;
pub const UI_MAX_RECT_VERTICES: usize = 256 * 1024;
pub const UI_MAX_IMAGE_VERTICES: usize = 256 * 1024;
pub const UI_MAX_INDICES: usize = 512 * 1024;
pub const AA_PADDING_PX: f32 = 1.0;
pub const IMAGE_FLAG_COVERAGE: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub color: Color,
}

impl Stroke {
    pub const fn new(width: f32, color: Color) -> Self {
        Self { width, color }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub color: Color,
    pub blur: f32,
    pub offset: Vec2,
}

impl Shadow {
    pub const fn new(color: Color, blur: f32, offset: Vec2) -> Self {
        Self {
            color,
            blur,
            offset,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RectShape {
    pub rect: Rect,
    pub corner_radius: CornerRadius,
    pub fill: Option<Color>,
    pub border: Option<Stroke>,
    pub shadow: Option<Shadow>,
}

impl RectShape {
    pub fn filled(rect: Rect, fill: Color) -> Self {
        Self {
            rect,
            fill: Some(fill),
            ..Self::default()
        }
    }

    pub fn rounded(rect: Rect, fill: Color, corner_radius: CornerRadius) -> Self {
        Self {
            rect,
            corner_radius,
            fill: Some(fill),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Primitive {
    Rect {
        rect: Rect,
        radius: CornerRadius,
        fill: Option<Color>,
        border: Option<Stroke>,
        shadow: Option<Shadow>,
    },
    Line {
        from: Point,
        to: Point,
        width: f32,
        color: Color,
    },
    Image {
        rect: Rect,
        texture: TextureId,
        uv: Rect,
        tint: Color,
        sampler: Sampler,
        coverage: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PaintOp {
    pub(crate) layer: u32,
    pub(crate) clip: Option<Rect>,
    pub(crate) primitive: Primitive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayerSlot {
    pub(crate) order: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum Sampler {
    #[default]
    LinearClamp = 0,
    NearestClamp = 1,
    LinearRepeat = 2,
    NearestRepeat = 3,
}

impl Sampler {
    pub const ALL: [Self; UI_SAMPLER_COUNT] = [
        Self::LinearClamp,
        Self::NearestClamp,
        Self::LinearRepeat,
        Self::NearestRepeat,
    ];

    pub const fn index(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Pipeline {
    Rect = 0,
    Image = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl ClipRect {
    pub const fn full(size_px: [u32; 2]) -> Self {
        Self {
            x: 0,
            y: 0,
            width: size_px[0] as i32,
            height: size_px[1] as i32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Batch {
    pub pipeline: Pipeline,
    pub clip: ClipRect,
    pub first_index: u32,
    pub index_count: u32,
    pub base_vertex: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerInfo {
    pub order: i32,
    pub first_batch: u32,
    pub batch_count: u32,
}

/// # Vertex contract
/// 48 bytes. `pos` is the quad corner in target pixels. `rect` is `[cx, cy, half_w, half_h]` for
/// boxes, `[x0, y0, x1, y1]` for capsules. `params` is `[radius, border, softness, packed]`:
/// - box: `radius` is the max corner radius (px), `packed` is four normalized corner-radius bytes
///   (TL, TR, BR, BL) relative to `radius`; `border` and `softness` are px;
/// - capsule: `radius` is negative half-width (px), `rect` holds segment endpoints.
///
/// `fill`/`border_color` are packed sRGB RGBA (r low byte, a high byte), decoded premultiplied in
/// the vertex stage. `packed` is stored bit-cast in an `f32` slot to keep the documented layout.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RectVertex {
    pub pos: [f32; 2],
    pub rect: [f32; 4],
    pub params: [f32; 4],
    pub fill: u32,
    pub border_color: u32,
}

impl PartialEq for RectVertex {
    fn eq(&self, other: &Self) -> bool {
        self.pos.map(f32::to_bits) == other.pos.map(f32::to_bits)
            && self.rect.map(f32::to_bits) == other.rect.map(f32::to_bits)
            && self.params.map(f32::to_bits) == other.params.map(f32::to_bits)
            && self.fill == other.fill
            && self.border_color == other.border_color
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageVertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: u32,
    pub texture: u32,
    pub sampler: u32,
    pub flags: u32,
}

const _: () = assert!(std::mem::size_of::<RectVertex>() == RECT_VERTEX_BYTES);
const _: () = assert!(std::mem::size_of::<ImageVertex>() == IMAGE_VERTEX_BYTES);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiDrawData {
    pub size_px: [u32; 2],
    pub pixels_per_point: f32,
    pub vertices_rect: Vec<RectVertex>,
    pub vertices_image: Vec<ImageVertex>,
    pub indices: Vec<u32>,
    pub batches: Vec<Batch>,
    pub layers: Vec<LayerInfo>,
}

impl UiDrawData {
    pub fn clear(&mut self) {
        self.size_px = [0, 0];
        self.pixels_per_point = 1.0;
        self.vertices_rect.clear();
        self.vertices_image.clear();
        self.indices.clear();
        self.batches.clear();
        self.layers.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct PaintList {
    ops: Vec<PaintOp>,
    layers: Vec<LayerSlot>,
    current_layer: u32,
    clip_stack: Vec<Option<Rect>>,
    current_clip: Option<Rect>,
    discarded: u32,
}

impl Default for PaintList {
    fn default() -> Self {
        Self::new()
    }
}

impl PaintList {
    pub fn new() -> Self {
        Self {
            ops: Vec::new(),
            layers: vec![LayerSlot { order: 0 }],
            current_layer: 0,
            clip_stack: Vec::new(),
            current_clip: None,
            discarded: 0,
        }
    }

    pub fn clear(&mut self) {
        self.ops.clear();
        self.layers.clear();
        self.layers.push(LayerSlot { order: 0 });
        self.current_layer = 0;
        self.clip_stack.clear();
        self.current_clip = None;
        self.discarded = 0;
    }

    /// Clears the previous frame and returns a painter for this frame.
    pub fn begin(&mut self) -> Painter<'_> {
        self.clear();
        Painter::new(self)
    }

    pub fn ops_len(&self) -> usize {
        self.ops.len()
    }

    pub fn discarded(&self) -> u32 {
        self.discarded
    }

    pub(crate) fn current_clip(&self) -> Option<Rect> {
        self.current_clip
    }

    pub(crate) fn current_layer_order(&self) -> i32 {
        self.layer_order(self.current_layer)
    }

    pub(crate) fn ops(&self) -> &[PaintOp] {
        &self.ops
    }

    pub(crate) fn layers(&self) -> &[LayerSlot] {
        &self.layers
    }

    pub(crate) fn layer_order(&self, slot: u32) -> i32 {
        self.layers
            .get(slot as usize)
            .map(|layer| layer.order)
            .unwrap_or(0)
    }

    fn layer_slot(&mut self, order: i32) -> u32 {
        if let Some(index) = self.layers.iter().position(|layer| layer.order == order) {
            return index as u32;
        }
        self.layers.push(LayerSlot { order });
        (self.layers.len() - 1) as u32
    }

    fn push_op(&mut self, layer: u32, clip: Option<Rect>, primitive: Primitive) {
        self.ops.push(PaintOp {
            layer,
            clip,
            primitive,
        });
    }
}

pub(crate) struct TextPaint<'a> {
    pub(crate) engine: &'a mut TextEngine,
    pub(crate) textures: &'a mut TextureRegistry,
    pub(crate) deltas: &'a mut TextureDeltas,
    pub(crate) ppp: f32,
}

pub struct Painter<'a> {
    list: &'a mut PaintList,
    text: Option<TextPaint<'a>>,
}

impl<'a> Painter<'a> {
    pub fn new(list: &'a mut PaintList) -> Self {
        Self { list, text: None }
    }

    pub(crate) fn with_text(list: &'a mut PaintList, text: TextPaint<'a>) -> Self {
        Self {
            list,
            text: Some(text),
        }
    }

    pub fn text(&mut self, text: &str, pos: Point, style: &TextStyle) -> Result<Size> {
        self.draw_text(text, pos, style, None)
    }

    pub fn text_retained(
        &mut self,
        id: u64,
        text: &str,
        pos: Point,
        style: &TextStyle,
    ) -> Result<Size> {
        self.draw_text(text, pos, style, Some(id))
    }

    pub fn measure_text(&mut self, text: &str, style: &TextStyle) -> Result<Size> {
        let Some(ctx) = self.text.as_mut() else {
            return Err(Error::InvalidArgument(
                "text layout requires a text context".into(),
            ));
        };
        ctx.engine.measure(text, style, ctx.ppp)
    }

    fn draw_text(
        &mut self,
        text: &str,
        pos: Point,
        style: &TextStyle,
        retained: Option<u64>,
    ) -> Result<Size> {
        let Self {
            list,
            text: text_ctx,
        } = self;
        let Some(ctx) = text_ctx.as_mut() else {
            return Err(Error::InvalidArgument(
                "text drawing requires a text context".into(),
            ));
        };
        if !pos.is_finite() {
            return Err(Error::InvalidArgument(
                "text position must be finite".into(),
            ));
        }
        let layout = match retained {
            Some(id) => ctx.engine.layout_retained(id, text, style, ctx.ppp)?,
            None => ctx.engine.layout(text, style, ctx.ppp)?,
        };
        let size = layout.size();
        let layer = list.current_layer;
        let clip = list.current_clip;
        ctx.engine
            .emit_layout(&layout, pos, style, ctx.textures, ctx.deltas)?;
        for quad in ctx.engine.quads() {
            push_image_op(
                list,
                layer,
                clip,
                quad.rect,
                quad.texture,
                quad.uv,
                quad.tint,
                Sampler::LinearClamp,
                true,
            );
        }
        Ok(size)
    }

    pub fn layer(&mut self, order: i32) {
        self.list.current_layer = self.list.layer_slot(order);
    }

    pub fn layer_order(&self) -> i32 {
        self.list.layer_order(self.list.current_layer)
    }

    pub fn push_clip(&mut self, rect: Rect) {
        let previous = self.list.current_clip;
        self.list.clip_stack.push(previous);
        self.list.current_clip = Some(match previous {
            Some(current) => current.intersection(rect).unwrap_or(Rect::ZERO),
            None => rect,
        });
    }

    pub fn pop_clip(&mut self) {
        if let Some(previous) = self.list.clip_stack.pop() {
            self.list.current_clip = previous;
        }
    }

    pub fn clip(&self) -> Option<Rect> {
        self.list.current_clip
    }

    pub fn discarded(&self) -> u32 {
        self.list.discarded
    }

    fn visible(&self, rect: Rect) -> bool {
        rect_visible(self.list.current_clip, rect)
    }

    fn discard(&mut self) {
        self.list.discarded = self.list.discarded.saturating_add(1);
    }

    fn record(&mut self, primitive: Primitive) {
        let layer = self.list.current_layer;
        let clip = self.list.current_clip;
        self.list.push_op(layer, clip, primitive);
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        self.rect(RectShape::filled(rect, color));
    }

    pub fn rounded_rect(&mut self, rect: Rect, color: Color, radius: CornerRadius) {
        self.rect(RectShape::rounded(rect, color, radius));
    }

    pub fn stroke_rect(&mut self, rect: Rect, radius: CornerRadius, stroke: Stroke) {
        self.rect(RectShape {
            rect,
            corner_radius: radius,
            border: Some(stroke),
            ..RectShape::default()
        });
    }

    pub fn rect(&mut self, shape: RectShape) {
        if !shape.rect.is_finite() || shape.rect.is_empty() {
            self.discard();
            return;
        }
        let fill = shape
            .fill
            .filter(|color| color.is_finite() && color.a > 0.0);
        let border = shape.border.filter(|stroke| {
            stroke.width.is_finite()
                && stroke.width > 0.0
                && stroke.color.is_finite()
                && stroke.color.a > 0.0
        });
        let shadow = shape.shadow.filter(|shadow| {
            shadow.color.is_finite()
                && shadow.color.a > 0.0
                && shadow.blur.is_finite()
                && shadow.blur >= 0.0
                && shadow.offset.is_finite()
        });
        if fill.is_none() && border.is_none() && shadow.is_none() {
            self.discard();
            return;
        }
        let body_bounds = shape.rect;
        let shadow_bounds = shadow.map(|shadow| {
            shape
                .rect
                .translate(shadow.offset)
                .expand(shadow.blur.max(0.0))
        });
        let visible =
            self.visible(body_bounds) || shadow_bounds.is_some_and(|rect| self.visible(rect));
        if !visible {
            self.discard();
            return;
        }
        self.record(Primitive::Rect {
            rect: shape.rect,
            radius: shape.corner_radius,
            fill,
            border,
            shadow,
        });
    }

    pub fn circle(&mut self, center: Point, radius: f32, color: Color) {
        if !center.is_finite() || !radius.is_finite() || radius <= 0.0 {
            self.discard();
            return;
        }
        let rect = Rect::from_center_size(center, Size::splat(radius * 2.0));
        self.rect(RectShape::rounded(
            rect,
            color,
            CornerRadius::uniform(radius),
        ));
    }

    pub fn line(&mut self, from: Point, to: Point, width: f32, color: Color) {
        if !from.is_finite()
            || !to.is_finite()
            || !width.is_finite()
            || width <= 0.0
            || !color.is_finite()
            || color.a <= 0.0
        {
            self.discard();
            return;
        }
        let half = width * 0.5;
        let bounds = Rect::from_min_max(
            Point::new(from.x.min(to.x) - half, from.y.min(to.y) - half),
            Point::new(from.x.max(to.x) + half, from.y.max(to.y) + half),
        );
        if !self.visible(bounds) {
            self.discard();
            return;
        }
        self.record(Primitive::Line {
            from,
            to,
            width,
            color,
        });
    }

    pub fn polyline(&mut self, points: &[Point], width: f32, color: Color) {
        if points.len() < 2 {
            self.discard();
            return;
        }
        for segment in points.windows(2) {
            self.line(segment[0], segment[1], width, color);
        }
    }

    pub fn image(&mut self, rect: Rect, texture: TextureId, uv: Rect, tint: Color) {
        self.image_ext(rect, texture, uv, tint, Sampler::LinearClamp, false);
    }

    pub fn image_ext(
        &mut self,
        rect: Rect,
        texture: TextureId,
        uv: Rect,
        tint: Color,
        sampler: Sampler,
        coverage: bool,
    ) {
        if !rect.is_finite()
            || rect.is_empty()
            || !uv.is_finite()
            || uv.is_empty()
            || !tint.is_finite()
            || tint.a <= 0.0
        {
            self.discard();
            return;
        }
        if !self.visible(rect) {
            self.discard();
            return;
        }
        let texture = if texture.is_valid_slot() {
            texture
        } else {
            TextureId::MISSING
        };
        self.record(Primitive::Image {
            rect,
            texture,
            uv,
            tint,
            sampler,
            coverage,
        });
    }
}

fn rect_visible(clip: Option<Rect>, rect: Rect) -> bool {
    if !rect.is_finite() || rect.is_empty() {
        return false;
    }
    match clip {
        Some(clip) => clip.is_finite() && clip.intersection(rect).is_some(),
        None => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn push_image_op(
    list: &mut PaintList,
    layer: u32,
    clip: Option<Rect>,
    rect: Rect,
    texture: TextureId,
    uv: Rect,
    tint: Color,
    sampler: Sampler,
    coverage: bool,
) {
    if !rect.is_finite()
        || rect.is_empty()
        || !uv.is_finite()
        || uv.is_empty()
        || !tint.is_finite()
        || tint.a <= 0.0
        || !rect_visible(clip, rect)
    {
        list.discarded = list.discarded.saturating_add(1);
        return;
    }
    let texture = if texture.is_valid_slot() {
        texture
    } else {
        TextureId::MISSING
    };
    list.push_op(
        layer,
        clip,
        Primitive::Image {
            rect,
            texture,
            uv,
            tint,
            sampler,
            coverage,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Color;

    #[test]
    fn vertex_sizes_match_shader_contract() {
        assert_eq!(std::mem::size_of::<RectVertex>(), 48);
        assert_eq!(std::mem::size_of::<ImageVertex>(), 32);
        assert_eq!(std::mem::align_of::<RectVertex>(), 4);
        assert_eq!(std::mem::align_of::<ImageVertex>(), 4);
    }

    #[test]
    fn painter_culls_empty_transparent_and_clipped_primitives() {
        let mut list = PaintList::new();
        {
            let mut painter = list.begin();
            painter.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::TRANSPARENT);
            painter.fill_rect(Rect::new(0.0, 0.0, 0.0, 10.0), Color::WHITE);
            painter.push_clip(Rect::new(100.0, 100.0, 50.0, 50.0));
            painter.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            assert_eq!(painter.discarded(), 3);
            painter.fill_rect(Rect::new(110.0, 110.0, 10.0, 10.0), Color::WHITE);
        }
        assert_eq!(list.ops_len(), 1);
        assert_eq!(list.discarded(), 3);
    }

    #[test]
    fn clip_intersects_and_restores() {
        let mut list = PaintList::new();
        let mut painter = list.begin();
        let outer = Rect::new(0.0, 0.0, 100.0, 100.0);
        let inner = Rect::new(50.0, 50.0, 100.0, 100.0);
        painter.push_clip(outer);
        painter.push_clip(inner);
        assert_eq!(
            painter.clip(),
            Some(Rect::from_min_max(
                Point::new(50.0, 50.0),
                Point::new(100.0, 100.0)
            ))
        );
        painter.pop_clip();
        assert_eq!(painter.clip(), Some(outer));
        painter.pop_clip();
        assert_eq!(painter.clip(), None);
        painter.pop_clip();
        assert_eq!(painter.clip(), None);
    }

    #[test]
    fn layer_order_changes_without_changing_ops() {
        let mut list = PaintList::new();
        {
            let mut painter = list.begin();
            painter.fill_rect(Rect::new(0.0, 0.0, 1.0, 1.0), Color::WHITE);
            painter.layer(10);
            painter.fill_rect(Rect::new(0.0, 0.0, 1.0, 1.0), Color::WHITE);
            painter.layer(-5);
            painter.fill_rect(Rect::new(0.0, 0.0, 1.0, 1.0), Color::WHITE);
            painter.layer(10);
            painter.fill_rect(Rect::new(0.0, 0.0, 1.0, 1.0), Color::WHITE);
            assert_eq!(painter.layer_order(), 10);
        }
        assert_eq!(list.ops_len(), 4);
        assert_eq!(list.layers().len(), 3);
    }

    #[test]
    fn non_finite_primitives_are_discarded() {
        let mut list = PaintList::new();
        {
            let mut painter = list.begin();
            painter.fill_rect(
                Rect::from_min_max(Point::new(f32::NAN, 0.0), Point::new(10.0, 10.0)),
                Color::WHITE,
            );
            painter.line(
                Point::new(f32::INFINITY, 0.0),
                Point::new(1.0, 1.0),
                2.0,
                Color::WHITE,
            );
            painter.circle(Point::ZERO, f32::NAN, Color::WHITE);
            painter.image(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                TextureId::WHITE,
                Rect::new(0.0, 0.0, 1.0, 1.0),
                Color::WHITE,
            );
        }
        assert_eq!(list.ops_len(), 1);
        assert_eq!(list.discarded(), 3);
    }
}
