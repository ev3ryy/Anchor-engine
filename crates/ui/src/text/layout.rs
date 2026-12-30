use cosmic_text::{
    Align, Attrs, Buffer, CacheKeyFlags, Cursor, Ellipsize, EllipsizeHeightLimit, Family,
    FontSystem, Metrics, Shaping, Wrap,
};
use cosmic_text::{Style, Weight, fontdb};

use super::font::{FontId, FontWeight};
use crate::{Color, Error, Point, Rect, Result, Size, Vec2};

pub const MAX_TEXT_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl TextAlign {
    fn cosmic(self) -> Align {
        match self {
            Self::Left => Align::Left,
            Self::Center => Align::Center,
            Self::Right => Align::Right,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextShadow {
    pub color: Color,
    pub offset: Vec2,
}

impl TextShadow {
    pub const fn new(color: Color, offset: Vec2) -> Self {
        Self { color, offset }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextOutline {
    pub width: f32,
    pub color: Color,
}

impl TextOutline {
    pub const fn new(width: f32, color: Color) -> Self {
        Self { width, color }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub font: FontId,
    /// Logical points.
    pub size: f32,
    pub weight: FontWeight,
    pub color: Color,
    pub align: TextAlign,
    /// Line height multiplier relative to `size`.
    pub line_height: f32,
    /// Logical points. `None` disables wrapping.
    pub wrap_width: Option<f32>,
    pub ellipsis: bool,
    pub max_lines: Option<u32>,
    pub shadow: Option<TextShadow>,
    pub outline: Option<TextOutline>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font: FontId::SANS,
            size: 16.0,
            weight: FontWeight::Regular,
            color: Color::WHITE,
            align: TextAlign::Left,
            line_height: 1.25,
            wrap_width: None,
            ellipsis: false,
            max_lines: None,
            shadow: None,
            outline: None,
        }
    }
}

impl TextStyle {
    pub fn new(size: f32) -> Self {
        Self {
            size,
            ..Self::default()
        }
    }

    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    pub fn font(mut self, font: FontId) -> Self {
        self.font = font;
        self
    }

    pub fn weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

    pub fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    pub fn wrap_width(mut self, width: f32) -> Self {
        self.wrap_width = Some(width);
        self
    }

    pub fn ellipsis(mut self, ellipsis: bool) -> Self {
        self.ellipsis = ellipsis;
        self
    }

    pub fn max_lines(mut self, lines: u32) -> Self {
        self.max_lines = Some(lines);
        self
    }

    pub fn shadow(mut self, shadow: TextShadow) -> Self {
        self.shadow = Some(shadow);
        self
    }

    pub fn outline(mut self, outline: TextOutline) -> Self {
        self.outline = Some(outline);
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TextCursor {
    pub line: usize,
    pub index: usize,
}

impl TextCursor {
    pub const fn new(line: usize, index: usize) -> Self {
        Self { line, index }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LayoutKey {
    pub(crate) font: FontId,
    pub(crate) size_bits: u32,
    pub(crate) weight: FontWeight,
    pub(crate) align: TextAlign,
    pub(crate) line_height_bits: u32,
    pub(crate) wrap_width_bits: Option<u32>,
    pub(crate) ellipsis: bool,
    pub(crate) max_lines: Option<u32>,
    pub(crate) ppp_bits: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ShapedGlyph {
    pub(crate) font_id: fontdb::ID,
    pub(crate) glyph_id: u16,
    pub(crate) font_size: f32,
    pub(crate) weight: Weight,
    pub(crate) flags: CacheKeyFlags,
    /// Physical pixels relative to the layout top-left, with subpixel offsets applied.
    pub(crate) x: f32,
    pub(crate) y: f32,
}

pub struct TextLayout {
    buffer: Buffer,
    pub(crate) glyphs: Vec<ShapedGlyph>,
    pub(crate) text: String,
    pub(crate) key: LayoutKey,
    ppp: f32,
    size_px: Size,
    line_count: u32,
}

impl TextLayout {
    pub(crate) fn new() -> Self {
        let metrics = Metrics::new(16.0, 20.0);
        Self {
            buffer: Buffer::new_empty(metrics),
            glyphs: Vec::new(),
            text: String::new(),
            key: LayoutKey {
                font: FontId::SANS,
                size_bits: 16.0f32.to_bits(),
                weight: FontWeight::Regular,
                align: TextAlign::Left,
                line_height_bits: 1.25f32.to_bits(),
                wrap_width_bits: None,
                ellipsis: false,
                max_lines: None,
                ppp_bits: 1.0f32.to_bits(),
            },
            ppp: 1.0,
            size_px: Size::ZERO,
            line_count: 0,
        }
    }

    pub(crate) fn shape(
        &mut self,
        font_system: &mut FontSystem,
        family: &str,
        text: &str,
        style: &TextStyle,
        key: LayoutKey,
        ppp: f32,
    ) -> Result<()> {
        validate_style(style)?;
        let font_size_px = (style.size * ppp).round().max(1.0);
        let line_height_px = (font_size_px * style.line_height.max(0.1)).round().max(1.0);
        let metrics = Metrics::new(font_size_px, line_height_px);
        let wrap_width_px = style.wrap_width.map(|width| (width * ppp).round().max(1.0));
        let max_lines = style.max_lines.map(|lines| lines.max(1));
        let ellipsize = style.ellipsis && wrap_width_px.is_some();
        let height_px = if ellipsize || style.max_lines.is_some() {
            let lines = max_lines.unwrap_or(1);
            Some(line_height_px * lines as f32)
        } else {
            None
        };

        let wrap = if wrap_width_px.is_some() {
            Wrap::WordOrGlyph
        } else {
            Wrap::None
        };
        let ellipsize_mode = if ellipsize {
            Ellipsize::End(EllipsizeHeightLimit::Lines(max_lines.unwrap_or(1) as usize))
        } else {
            Ellipsize::None
        };

        self.buffer.set_metrics(metrics);
        self.buffer.set_wrap(wrap);
        self.buffer.set_ellipsize(ellipsize_mode);
        self.buffer.set_size(wrap_width_px, height_px);
        let attrs = Attrs::new()
            .family(Family::Name(family))
            .weight(style.weight.cosmic())
            .style(Style::Normal);
        self.buffer
            .set_text(text, &attrs, Shaping::Advanced, Some(style.align.cosmic()));
        self.buffer.shape_until_scroll(font_system, false);

        self.text.clear();
        self.text.push_str(text);
        self.key = key;
        self.ppp = ppp;
        self.glyphs.clear();

        let mut max_width = 0.0f32;
        let mut height = 0.0f32;
        let mut line_count = 0u32;
        for run in self.buffer.layout_runs() {
            line_count = line_count.saturating_add(1);
            max_width = max_width.max(run.line_w);
            height = height.max(run.line_top + run.line_height);
            for glyph in run.glyphs {
                let size = glyph.font_size;
                let x = glyph.x + size * glyph.x_offset;
                let y = run.line_y + glyph.y - size * glyph.y_offset;
                self.glyphs.push(ShapedGlyph {
                    font_id: glyph.font_id,
                    glyph_id: glyph.glyph_id,
                    font_size: size,
                    weight: glyph.font_weight,
                    flags: glyph.cache_key_flags,
                    x,
                    y,
                });
            }
        }
        if height <= 0.0 {
            height = line_height_px;
        }
        let width = wrap_width_px.unwrap_or(max_width);
        self.size_px = Size::new(width, height);
        self.line_count = line_count;
        Ok(())
    }

    pub(crate) fn estimated_bytes(&self) -> usize {
        let glyph_bytes = self.glyphs.capacity() * std::mem::size_of::<ShapedGlyph>();
        let line_bytes =
            self.buffer.lines.capacity() * std::mem::size_of::<cosmic_text::BufferLine>();
        self.text.capacity() + glyph_bytes + line_bytes + 256
    }

    pub(crate) fn pixels_per_point(&self) -> f32 {
        self.ppp
    }

    pub fn line_height(&self) -> f32 {
        if self.size_px.height > 0.0 && self.line_count > 0 {
            self.size_px.height / self.line_count as f32 / self.ppp
        } else {
            0.0
        }
    }

    /// Logical layout size.
    pub fn size(&self) -> Size {
        Size::new(
            self.size_px.width / self.ppp,
            self.size_px.height / self.ppp,
        )
    }

    pub fn width(&self) -> f32 {
        self.size().width
    }

    pub fn height(&self) -> f32 {
        self.size().height
    }

    pub fn line_count(&self) -> u32 {
        self.line_count
    }

    pub fn glyph_count(&self) -> usize {
        self.glyphs.len()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Hit-tests a point in logical points relative to the layout origin.
    pub fn hit_test(&self, local: Point) -> Option<TextCursor> {
        if !local.is_finite() {
            return None;
        }
        let cursor = self.buffer.hit(local.x * self.ppp, local.y * self.ppp)?;
        Some(TextCursor::new(cursor.line, cursor.index))
    }

    /// Cursor position in logical points relative to the layout origin; `y` is the line top.
    pub fn cursor_position(&self, cursor: TextCursor) -> Option<Point> {
        let (x, y) = self
            .buffer
            .cursor_position(&Cursor::new(cursor.line, cursor.index))?;
        let point = Point::new(x / self.ppp, y / self.ppp);
        point.is_finite().then_some(point)
    }

    /// Appends selection rectangles in logical points relative to the layout origin.
    pub fn selection_rects(&self, start: TextCursor, end: TextCursor, out: &mut Vec<Rect>) {
        out.clear();
        let (start, end) = if (start.line, start.index) <= (end.line, end.index) {
            (start, end)
        } else {
            (end, start)
        };
        if start == end {
            return;
        }
        let cursor_start = Cursor::new(start.line, start.index);
        let cursor_end = Cursor::new(end.line, end.index);
        for run in self.buffer.layout_runs() {
            if run.line_i < start.line || run.line_i > end.line {
                continue;
            }
            for (x, width) in run.highlight(cursor_start, cursor_end) {
                if width <= 0.0 {
                    continue;
                }
                out.push(Rect::new(
                    x / self.ppp,
                    run.line_top / self.ppp,
                    width / self.ppp,
                    run.line_height / self.ppp,
                ));
            }
        }
    }
}

pub(crate) fn validate_style(style: &TextStyle) -> Result<()> {
    if !style.size.is_finite() || style.size <= 0.0 {
        return Err(Error::InvalidArgument(format!(
            "text size must be positive and finite, got {}",
            style.size
        )));
    }
    if !style.line_height.is_finite() || style.line_height <= 0.0 {
        return Err(Error::InvalidArgument(format!(
            "text line height must be positive and finite, got {}",
            style.line_height
        )));
    }
    if let Some(width) = style.wrap_width
        && (!width.is_finite() || width <= 0.0)
    {
        return Err(Error::InvalidArgument(format!(
            "text wrap width must be positive and finite, got {width}"
        )));
    }
    if !style.color.is_finite() {
        return Err(Error::InvalidArgument("text color is not finite".into()));
    }
    if let Some(shadow) = style.shadow
        && (!shadow.color.is_finite() || !shadow.offset.is_finite())
    {
        return Err(Error::InvalidArgument(
            "text shadow color or offset is not finite".into(),
        ));
    }
    if let Some(outline) = style.outline
        && (!outline.color.is_finite() || !outline.width.is_finite() || outline.width < 0.0)
    {
        return Err(Error::InvalidArgument(
            "text outline width or color is invalid".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_text(text: &str) -> Result<()> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(Error::InvalidArgument(format!(
            "text length {} exceeds {MAX_TEXT_BYTES} bytes",
            text.len()
        )));
    }
    Ok(())
}

pub(crate) fn layout_key(style: &TextStyle, ppp: f32) -> LayoutKey {
    LayoutKey {
        font: style.font,
        size_bits: style.size.to_bits(),
        weight: style.weight,
        align: style.align,
        line_height_bits: style.line_height.to_bits(),
        wrap_width_bits: style.wrap_width.map(f32::to_bits),
        ellipsis: style.ellipsis,
        max_lines: style.max_lines,
        ppp_bits: ppp.to_bits(),
    }
}
