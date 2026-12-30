#![forbid(unsafe_code)]

//! CPU-side UI foundation: geometry, color conversion, paint list, tessellation into the GPU
//! vertex/index batches, texture handle registry and deltas, and the headless `TestUi` driver.

mod color;
mod error;
mod math;
mod paint;
mod test_ui;
mod text;
#[cfg(test)]
mod text_tests;

pub use color::{Color, linear_to_srgb, srgb_to_linear};
pub use error::{Error, Result};
pub use input::{Key, MouseButton};
pub use math::{Constraints, CornerRadius, Point, Rect, Size, Vec2};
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
