mod tessellate;
mod texture;

pub use tessellate::{
    DrawLimits, DrawStats, Tessellator, decode_corner_radii_factors, pack_corner_radii,
};
pub use texture::{
    MAX_HUD_IMAGES, MAX_TEXTURE_DIM, TextureDelta, TextureDeltas, TextureId, TextureKind,
    TextureRegistry, UI_SAMPLER_COUNT, UI_TEXTURE_CAPACITY,
};

use crate::context::UiDiagnostics;
use crate::text::{TextEngine, TextStyle};
use crate::world::{
    WorldMarker, WorldMarkerKind, WorldMarkerOptions, WorldProjection, WorldRectStyle,
};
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
pub(crate) enum PaintContent {
    Primitive(Primitive),
    WorldMarker(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PaintOp {
    pub(crate) layer: u32,
    pub(crate) clip: Option<Rect>,
    pub(crate) content: PaintContent,
}

impl PaintOp {
    pub(crate) fn primitive(&self) -> Option<Primitive> {
        match self.content {
            PaintContent::Primitive(primitive) => Some(primitive),
            PaintContent::WorldMarker(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct WorldMetric {
    projected: crate::world::ProjectedPoint,
    opacity: f32,
}

#[derive(Clone, Copy, Debug)]
struct WorldOrderEntry {
    layer: u32,
    distance: f32,
    op_index: u32,
    marker_index: u32,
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
    resolved_ops: Vec<PaintOp>,
    world_markers: Vec<WorldMarker>,
    world_strings: String,
    world_metrics: Vec<Option<WorldMetric>>,
    world_order: Vec<WorldOrderEntry>,
    world_slots: Vec<u32>,
    world_reassign: Vec<u32>,
    world_resolved: bool,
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
            resolved_ops: Vec::new(),
            world_markers: Vec::new(),
            world_strings: String::new(),
            world_metrics: Vec::new(),
            world_order: Vec::new(),
            world_slots: Vec::new(),
            world_reassign: Vec::new(),
            world_resolved: false,
            layers: vec![LayerSlot { order: 0 }],
            current_layer: 0,
            clip_stack: Vec::new(),
            current_clip: None,
            discarded: 0,
        }
    }

    pub fn clear(&mut self) {
        self.ops.clear();
        self.resolved_ops.clear();
        self.world_markers.clear();
        self.world_strings.clear();
        self.world_metrics.clear();
        self.world_order.clear();
        self.world_slots.clear();
        self.world_reassign.clear();
        self.world_resolved = false;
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
        self.ops().len()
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
        if self.world_resolved {
            &self.resolved_ops
        } else {
            &self.ops
        }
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
            content: PaintContent::Primitive(primitive),
        });
    }

    pub(crate) fn push_world_text(
        &mut self,
        position: [f32; 3],
        text: &str,
        style: &TextStyle,
        options: WorldMarkerOptions,
    ) {
        if !position.iter().all(|value| value.is_finite())
            || text.is_empty()
            || text.len() > crate::MAX_TEXT_BYTES
        {
            self.discarded = self.discarded.saturating_add(1);
            return;
        }
        let start = self.world_strings.len();
        let Some(end) = start.checked_add(text.len()) else {
            self.discarded = self.discarded.saturating_add(1);
            return;
        };
        let Ok(text_start) = u32::try_from(start) else {
            self.discarded = self.discarded.saturating_add(1);
            return;
        };
        let Ok(text_end) = u32::try_from(end) else {
            self.discarded = self.discarded.saturating_add(1);
            return;
        };
        self.world_strings.push_str(text);
        let marker = WorldMarker {
            layer: self.current_layer,
            clip: self.current_clip,
            position,
            options,
            kind: WorldMarkerKind::Text {
                text_start,
                text_end,
                style: style.clone(),
            },
        };
        self.push_world_marker(marker);
    }

    pub(crate) fn push_world_rect(
        &mut self,
        position: [f32; 3],
        style: WorldRectStyle,
        options: WorldMarkerOptions,
    ) {
        if !position.iter().all(|value| value.is_finite())
            || !style.size.is_finite()
            || style.size.is_empty()
        {
            self.discarded = self.discarded.saturating_add(1);
            return;
        }
        let marker = WorldMarker {
            layer: self.current_layer,
            clip: self.current_clip,
            position,
            options,
            kind: WorldMarkerKind::Rect {
                size: style.size,
                corner_radius: style.corner_radius,
                fill: style.fill,
                border: style.border,
                shadow: style.shadow,
            },
        };
        self.push_world_marker(marker);
    }

    fn push_world_marker(&mut self, marker: WorldMarker) {
        let Some(marker_index) = u32::try_from(self.world_markers.len()).ok() else {
            self.discarded = self.discarded.saturating_add(1);
            return;
        };
        let layer = marker.layer;
        let clip = marker.clip;
        self.world_markers.push(marker);
        self.ops.push(PaintOp {
            layer,
            clip,
            content: PaintContent::WorldMarker(marker_index),
        });
    }

    /// Resolves deferred world markers into ordinary paint ops before tessellation. Sorting only
    /// reorders `sort_by_depth` markers inside their own layer; other ops keep their slots.
    pub(crate) fn resolve_world(
        &mut self,
        projection: Option<&WorldProjection>,
        text: &mut TextEngine,
        textures: &mut crate::TextureRegistry,
        deltas: &mut TextureDeltas,
        ppp: f32,
        diagnostics: &mut UiDiagnostics,
    ) {
        self.world_resolved = false;
        self.resolved_ops.clear();
        let has_markers = self
            .ops
            .iter()
            .any(|op| matches!(op.content, PaintContent::WorldMarker(_)));
        if !has_markers {
            return;
        }
        let Self {
            ops,
            resolved_ops,
            world_markers,
            world_strings,
            world_metrics,
            world_order,
            world_slots,
            world_reassign,
            discarded,
            ..
        } = self;
        world_metrics.clear();
        for marker in world_markers.iter() {
            let metric = projection.and_then(|projection| {
                let projected = projection.project(marker.position)?;
                if !projected.in_front && !marker.options.clamp {
                    return None;
                }
                let mut opacity = marker.options.opacity;
                if !opacity.is_finite() {
                    opacity = 1.0;
                }
                opacity = opacity.clamp(0.0, 1.0);
                if let Some(fade_distance) = marker.options.fade_distance
                    && fade_distance.is_finite()
                    && fade_distance > 0.0
                {
                    opacity *= (1.0 - projected.distance / fade_distance).clamp(0.0, 1.0);
                }
                if opacity <= 0.0 {
                    return None;
                }
                Some(WorldMetric {
                    projected,
                    opacity,
                })
            });
            world_metrics.push(metric);
        }

        world_order.clear();
        for (op_index, op) in ops.iter().enumerate() {
            let PaintContent::WorldMarker(marker_index) = op.content else {
                continue;
            };
            let Some(marker) = world_markers.get(marker_index as usize) else {
                continue;
            };
            if !marker.sort_by_depth() {
                continue;
            }
            let distance = world_metrics
                .get(marker_index as usize)
                .and_then(|metric| metric.as_ref())
                .map(|metric| metric.projected.distance)
                .unwrap_or(0.0);
            let Ok(op_index) = u32::try_from(op_index) else {
                continue;
            };
            world_order.push(WorldOrderEntry {
                layer: op.layer,
                distance,
                op_index,
                marker_index,
            });
        }
        world_reassign.clear();
        world_reassign.resize(ops.len(), u32::MAX);
        world_order.sort_by(|a, b| {
            a.layer
                .cmp(&b.layer)
                .then_with(|| b.distance.total_cmp(&a.distance))
                .then_with(|| a.op_index.cmp(&b.op_index))
        });
        let mut group_start = 0;
        while group_start < world_order.len() {
            let layer = world_order[group_start].layer;
            let mut group_end = group_start;
            while group_end < world_order.len() && world_order[group_end].layer == layer {
                group_end += 1;
            }
            world_slots.clear();
            world_slots.extend(
                world_order[group_start..group_end]
                    .iter()
                    .map(|entry| entry.op_index),
            );
            world_slots.sort_unstable();
            for (slot, entry) in world_slots
                .iter()
                .zip(world_order[group_start..group_end].iter())
            {
                if let Some(target) = world_reassign.get_mut(*slot as usize) {
                    *target = entry.marker_index;
                }
            }
            group_start = group_end;
        }

        for (op_index, op) in ops.iter().enumerate() {
            match op.content {
                PaintContent::Primitive(_) => resolved_ops.push(*op),
                PaintContent::WorldMarker(marker_index) => {
                    let marker_index = if world_markers
                        .get(marker_index as usize)
                        .is_some_and(WorldMarker::sort_by_depth)
                    {
                        world_reassign.get(op_index).copied().unwrap_or(u32::MAX)
                    } else {
                        marker_index
                    };
                    if marker_index == u32::MAX {
                        continue;
                    }
                    let Some(marker) = world_markers.get(marker_index as usize) else {
                        continue;
                    };
                    let Some(metric) = world_metrics
                        .get(marker_index as usize)
                        .and_then(|metric| *metric)
                    else {
                        continue;
                    };
                    let Some(projection) = projection else {
                        continue;
                    };
                    emit_world_marker(
                        marker,
                        metric,
                        projection,
                        world_strings,
                        text,
                        textures,
                        deltas,
                        ppp,
                        diagnostics,
                        resolved_ops,
                        discarded,
                    );
                }
            }
        }
        self.world_resolved = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_world_marker(
    marker: &WorldMarker,
    metric: WorldMetric,
    projection: &WorldProjection,
    world_strings: &str,
    text: &mut TextEngine,
    textures: &mut crate::TextureRegistry,
    deltas: &mut TextureDeltas,
    ppp: f32,
    diagnostics: &mut UiDiagnostics,
    resolved_ops: &mut Vec<PaintOp>,
    discarded: &mut u32,
) {
    let logical = projection.logical_size();
    let mut anchor = metric.projected.point + marker.options.offset;
    let clamp = |anchor: Point, size: Size| -> Point {
        if !marker.options.clamp {
            return anchor;
        }
        let margin = if marker.options.margin.is_finite() {
            marker.options.margin.max(0.0)
        } else {
            0.0
        };
        let mut anchor = anchor;
        if !metric.projected.in_front {
            let center = Point::new(logical.width * 0.5, logical.height * 0.5);
            let mut dx = metric.projected.point.x - center.x;
            let mut dy = metric.projected.point.y - center.y;
            let length = (dx * dx + dy * dy).sqrt();
            if !length.is_finite() || length <= 1.0e-6 {
                dx = 0.0;
                dy = 1.0;
            } else {
                dx /= length;
                dy /= length;
            }
            anchor = Point::new(center.x + dx * 1.0e6, center.y + dy * 1.0e6);
            anchor = anchor + marker.options.offset;
        }
        let max_x = (logical.width - margin - size.width).max(margin);
        let max_y = (logical.height - margin - size.height).max(margin);
        if !max_x.is_finite() || !max_y.is_finite() {
            return anchor;
        }
        Point::new(
            anchor.x.clamp(margin, max_x),
            anchor.y.clamp(margin, max_y),
        )
    };
    match &marker.kind {
        WorldMarkerKind::Text {
            text_start,
            text_end,
            style,
        } => {
            let Some(raw) = world_strings
                .get(*text_start as usize..*text_end as usize)
            else {
                *discarded = discarded.saturating_add(1);
                return;
            };
            if raw.is_empty() {
                *discarded = discarded.saturating_add(1);
                return;
            }
            let mut styled = style.clone();
            styled.color = apply_opacity(styled.color, metric.opacity);
            if let Some(shadow) = styled.shadow {
                styled.shadow = Some(crate::TextShadow {
                    color: apply_opacity(shadow.color, metric.opacity),
                    offset: shadow.offset,
                });
            }
            if let Some(outline) = styled.outline {
                styled.outline = Some(crate::TextOutline {
                    width: outline.width,
                    color: apply_opacity(outline.color, metric.opacity),
                });
            }
            let layout = match text.layout(raw, &styled, ppp) {
                Ok(layout) => layout,
                Err(_) => {
                    diagnostics.text_errors = diagnostics.text_errors.saturating_add(1);
                    *discarded = discarded.saturating_add(1);
                    return;
                }
            };
            anchor = clamp(anchor, layout.size());
            if !anchor.is_finite() {
                *discarded = discarded.saturating_add(1);
                return;
            }
            if text
                .emit_layout(&layout, anchor, &styled, textures, deltas)
                .is_err()
            {
                diagnostics.text_errors = diagnostics.text_errors.saturating_add(1);
                *discarded = discarded.saturating_add(1);
                return;
            }
            for quad in text.quads() {
                resolved_ops.push(PaintOp {
                    layer: marker.layer,
                    clip: marker.clip,
                    content: PaintContent::Primitive(Primitive::Image {
                        rect: quad.rect,
                        texture: quad.texture,
                        uv: quad.uv,
                        tint: quad.tint,
                        sampler: Sampler::LinearClamp,
                        coverage: true,
                    }),
                });
            }
        }
        WorldMarkerKind::Rect {
            size,
            corner_radius,
            fill,
            border,
            shadow,
        } => {
            anchor = clamp(anchor, *size);
            if !anchor.is_finite() {
                *discarded = discarded.saturating_add(1);
                return;
            }
            let rect = Rect::new(anchor.x, anchor.y, size.width, size.height);
            let fill = fill
                .map(|color| apply_opacity(color, metric.opacity))
                .filter(|color| color.is_finite() && color.a > 0.0);
            let border = border
                .map(|stroke| Stroke {
                    width: stroke.width,
                    color: apply_opacity(stroke.color, metric.opacity),
                })
                .filter(|stroke| {
                    stroke.width.is_finite()
                        && stroke.width > 0.0
                        && stroke.color.is_finite()
                        && stroke.color.a > 0.0
                });
            let shadow = shadow
                .map(|shadow| Shadow {
                    color: apply_opacity(shadow.color, metric.opacity),
                    blur: shadow.blur,
                    offset: shadow.offset,
                })
                .filter(|shadow| {
                    shadow.color.is_finite()
                        && shadow.color.a > 0.0
                        && shadow.blur.is_finite()
                        && shadow.blur >= 0.0
                        && shadow.offset.is_finite()
                });
            if fill.is_none() && border.is_none() && shadow.is_none() {
                *discarded = discarded.saturating_add(1);
                return;
            }
            resolved_ops.push(PaintOp {
                layer: marker.layer,
                clip: marker.clip,
                content: PaintContent::Primitive(Primitive::Rect {
                    rect,
                    radius: *corner_radius,
                    fill,
                    border,
                    shadow,
                }),
            });
        }
    }
}

fn apply_opacity(color: Color, opacity: f32) -> Color {
    let alpha = if color.a.is_finite() { color.a } else { 0.0 };
    let opacity = if opacity.is_finite() { opacity } else { 0.0 };
    color.with_alpha((alpha * opacity).clamp(0.0, 1.0))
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
