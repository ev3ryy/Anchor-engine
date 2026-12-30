#![forbid(unsafe_code)]

//! CPU-side UI foundation: geometry, color conversion, paint list, tessellation into the GPU
//! vertex/index batches, texture handle registry and deltas, text shaping/atlas, interaction
//! model, layout and level-A widgets, plus the headless `TestUi` driver.

mod color;
mod context;
mod error;
mod input;
mod layout;
mod math;
mod memory;
mod paint;
mod test_ui;
mod text;
mod theme;
mod widgets;
mod world;

#[cfg(test)]
mod stage4_tests;
#[cfg(test)]
mod text_tests;
#[cfg(test)]
mod world_tests;

pub use color::{Color, linear_to_srgb, srgb_to_linear};
pub(crate) use context::UiLayout;
pub use context::{
    ClipboardRequest, Context, Capture, CursorIcon, PointerMode, REPAINT_REASON_OTHER,
    REPAINT_REASON_TEXT, REPAINT_REASON_TOOLTIP, Ui, UiDiagnostics, UiOutput, MODAL_LAYER,
    POPUP_LAYER, TOOLTIP_LAYER,
};
pub use error::{Error, Result};
pub use input::{Event, ImeEvent, InputState, Key, Modifiers, MouseButton};
pub use layout::{
    clamp_scroll, visible_range, Align, Axis, BoxStyle, GridLayout, Insets, StackLayout,
};
pub use math::{Constraints, CornerRadius, Point, Rect, Size, Vec2};
pub use memory::{
    clamp_boundary, combine_hash, hash_bytes, hash_str, truncate_chars, DragNumber, HitRegion, Id,
    InteractionRecord, InteractionSnapshot, Memory, Response, ScrollRegion, TextEditState,
    WidgetKind, FNV_OFFSET, FNV_PRIME,
};
pub use paint::{
    AA_PADDING_PX, Batch, ClipRect, DrawLimits, DrawStats, IMAGE_FLAG_COVERAGE, IMAGE_VERTEX_BYTES,
    ImageVertex, LayerInfo, MAX_HUD_IMAGES, MAX_TEXTURE_DIM, PaintList, Painter, Pipeline,
    Primitive, RECT_VERTEX_BYTES, RectShape, RectVertex, Sampler, Shadow, Stroke, Tessellator,
    TextureDelta, TextureDeltas, TextureId, TextureKind, TextureRegistry, UI_MAX_IMAGE_VERTICES,
    UI_MAX_INDICES, UI_MAX_RECT_VERTICES, UI_SAMPLER_COUNT, UI_TEXTURE_CAPACITY, UiDrawData,
    decode_corner_radii_factors, pack_corner_radii,
};
pub use test_ui::TestUi;
pub use text::{
    ATLAS_PAGE_SIZE, AtlasStats, FontId, FontWeight, MAX_ATLAS_PAGES, MAX_TEXT_BYTES, TextAlign,
    TextCursor, TextEngine, TextLayout, TextOutline, TextShadow, TextStats, TextStyle,
};
pub use theme::Theme;
pub use widgets::{ComboOptions, DragValueOptions, TextEditOptions, MIN_SCROLLBAR_THUMB};
pub use world::{
    ProjectedPoint, WorldMarkerOptions, WorldProjection, WorldRectStyle,
};
