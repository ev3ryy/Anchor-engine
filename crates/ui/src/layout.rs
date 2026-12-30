use std::ops::Range;

use crate::{Point, Rect, Size, Vec2};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Axis {
    #[default]
    Horizontal,
    Vertical,
}

impl Axis {
    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::Horizontal)
    }

    pub fn main(self, size: Size) -> f32 {
        match self {
            Self::Horizontal => size.width,
            Self::Vertical => size.height,
        }
    }

    pub fn cross(self, size: Size) -> f32 {
        match self {
            Self::Horizontal => size.height,
            Self::Vertical => size.width,
        }
    }

    pub fn size(self, main: f32, cross: f32) -> Size {
        match self {
            Self::Horizontal => Size::new(main, cross),
            Self::Vertical => Size::new(cross, main),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

impl Align {
    pub fn offset(self, free: f32) -> f32 {
        match self {
            Self::Start => 0.0,
            Self::Center => free * 0.5,
            Self::End => free,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

impl Insets {
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0, 0.0);

    pub const fn new(left: f32, right: f32, top: f32, bottom: f32) -> Self {
        Self {
            left,
            right,
            top,
            bottom,
        }
    }

    pub const fn uniform(value: f32) -> Self {
        Self::new(value, value, value, value)
    }

    pub const fn symmetric(horizontal: f32, vertical: f32) -> Self {
        Self::new(horizontal, horizontal, vertical, vertical)
    }

    pub fn horizontal(self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(self) -> f32 {
        self.top + self.bottom
    }

    pub fn total(self) -> Vec2 {
        Vec2::new(self.horizontal(), self.vertical())
    }

    pub fn inset_rect(self, rect: Rect) -> Rect {
        Rect::from_min_max(
            Point::new(rect.min.x + self.left, rect.min.y + self.top),
            Point::new(rect.max.x - self.right, rect.max.y - self.bottom),
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoxStyle {
    pub margin: Insets,
    pub padding: Insets,
}

impl BoxStyle {
    pub const fn new(margin: Insets, padding: Insets) -> Self {
        Self { margin, padding }
    }

    pub const fn padded(padding: Insets) -> Self {
        Self {
            margin: Insets::ZERO,
            padding,
        }
    }

    pub fn margin_box(self, rect: Rect) -> Rect {
        self.margin.inset_rect(rect)
    }

    pub fn content_rect(self, rect: Rect) -> Rect {
        self.padding.inset_rect(self.margin.inset_rect(rect))
    }
}

/// Sequential layout in a rectangle. Places children along `axis` with `spacing`, supports
/// wrapping across lines, and aligns each line along the cross axis.
#[derive(Clone, Debug)]
pub struct StackLayout {
    rect: Rect,
    axis: Axis,
    spacing: f32,
    cross_align: Align,
    cursor_main: f32,
    line_cross: f32,
    line_extent: f32,
    line_has_items: bool,
    wrap: bool,
    used_main: f32,
    used_cross: f32,
}

impl StackLayout {
    pub fn new(rect: Rect, axis: Axis) -> Self {
        Self {
            rect,
            axis,
            spacing: 0.0,
            cross_align: Align::Start,
            cursor_main: 0.0,
            line_cross: 0.0,
            line_extent: 0.0,
            line_has_items: false,
            wrap: false,
            used_main: 0.0,
            used_cross: 0.0,
        }
    }

    pub fn horizontal(rect: Rect) -> Self {
        Self::new(rect, Axis::Horizontal)
    }

    pub fn vertical(rect: Rect) -> Self {
        Self::new(rect, Axis::Vertical)
    }

    pub fn with_spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing.max(0.0);
        self
    }

    pub fn with_cross_align(mut self, align: Align) -> Self {
        self.cross_align = align;
        self
    }

    pub fn with_wrap(mut self, wrap: bool) -> Self {
        self.wrap = wrap;
        self
    }

    pub fn rect(&self) -> Rect {
        self.rect
    }

    pub fn axis(&self) -> Axis {
        self.axis
    }

    pub fn cursor_main(&self) -> f32 {
        self.cursor_main
    }

    pub fn line_cross(&self) -> f32 {
        self.line_cross
    }

    pub fn available(&self) -> Size {
        let main = (self.axis.main(self.rect.size()) - self.cursor_main).max(0.0);
        let cross = (self.axis.cross(self.rect.size()) - self.line_cross).max(0.0);
        self.axis.size(main, cross)
    }

    pub fn place(&mut self, size: Size) -> Rect {
        let main = self.axis.main(size);
        let cross = self.axis.cross(size);
        let main_limit = self.axis.main(self.rect.size());
        let cross_limit = self.axis.cross(self.rect.size());
        let mut main_offset = if self.line_has_items {
            self.cursor_main + self.spacing
        } else {
            self.cursor_main
        };
        if self.wrap && self.line_has_items && main_offset + main > main_limit + 0.0001 {
            self.line_cross += self.line_extent + self.spacing;
            self.cursor_main = 0.0;
            self.line_extent = 0.0;
            self.line_has_items = false;
            main_offset = 0.0;
        }
        let cross_offset = self.line_cross
            + self.cross_align.offset((cross_limit - cross).max(0.0));
        let position = match self.axis {
            Axis::Horizontal => Point::new(self.rect.min.x + main_offset, self.rect.min.y + cross_offset),
            Axis::Vertical => Point::new(self.rect.min.x + cross_offset, self.rect.min.y + main_offset),
        };
        let placed = Rect::from_min_max(position, position + Vec2::new(size.width, size.height));
        self.cursor_main = main_offset + main;
        self.line_has_items = true;
        self.line_extent = self.line_extent.max(cross);
        self.used_main = self.used_main.max(self.cursor_main);
        self.used_cross = self.used_cross.max(self.line_cross + self.line_extent);
        placed
    }

    pub fn used_size(&self) -> Size {
        self.axis.size(self.used_main, self.used_cross)
    }
}
#[derive(Clone, Debug)]
pub struct GridLayout {
    rect: Rect,
    columns: usize,
    spacing: Vec2,
    cell_size: Size,
    index: usize,
}

impl GridLayout {
    pub fn new(rect: Rect, columns: usize, cell: Size) -> Self {
        Self {
            rect,
            columns: columns.max(1),
            spacing: Vec2::ZERO,
            cell_size: cell,
            index: 0,
        }
    }

    pub fn with_spacing(mut self, spacing: Vec2) -> Self {
        self.spacing = Vec2::new(spacing.x.max(0.0), spacing.y.max(0.0));
        self
    }

    pub fn rows_for(&self, count: usize) -> usize {
        count.div_ceil(self.columns)
    }

    pub fn content_size(&self, count: usize) -> Size {
        let rows = self.rows_for(count);
        if rows == 0 {
            return Size::ZERO;
        }
        let cols = count.min(self.columns);
        Size::new(
            cols as f32 * self.cell_size.width + (cols.saturating_sub(1)) as f32 * self.spacing.x,
            rows as f32 * self.cell_size.height + (rows.saturating_sub(1)) as f32 * self.spacing.y,
        )
    }

    pub fn reset(&mut self) {
        self.index = 0;
    }

    pub fn place(&mut self, size: Size) -> Rect {
        let column = self.index % self.columns;
        let row = self.index / self.columns;
        self.index += 1;
        let x = self.rect.min.x + column as f32 * (self.cell_size.width + self.spacing.x);
        let y = self.rect.min.y + row as f32 * (self.cell_size.height + self.spacing.y);
        Rect::from_min_max(
            Point::new(x, y),
            Point::new(x + size.width, y + size.height),
        )
    }

    pub fn place_cell(&mut self) -> Rect {
        self.place(self.cell_size)
    }

    pub fn cell_rect(&self, index: usize) -> Rect {
        let column = index % self.columns;
        let row = index / self.columns;
        let x = self.rect.min.x + column as f32 * (self.cell_size.width + self.spacing.x);
        let y = self.rect.min.y + row as f32 * (self.cell_size.height + self.spacing.y);
        Rect::new(x, y, self.cell_size.width, self.cell_size.height)
    }
}

/// Visible item range for a virtualized vertical list.
pub fn visible_range(
    scroll: f32,
    row_height: f32,
    viewport_height: f32,
    total: usize,
) -> Range<usize> {
    if total == 0 || row_height <= 0.0 || viewport_height <= 0.0 {
        return 0..0;
    }
    let scroll = scroll.max(0.0);
    let first = (scroll / row_height).floor() as usize;
    let last_exclusive =
        ((scroll + viewport_height) / row_height).ceil() as usize;
    let first = first.min(total);
    let last = last_exclusive.min(total);
    first..last.max(first)
}

/// Clamps a scroll offset against content and viewport extents.
pub fn clamp_scroll(offset: f32, content: f32, viewport: f32) -> f32 {
    let max = (content - viewport).max(0.0);
    if offset.is_finite() {
        offset.clamp(0.0, max)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_stack_places_children_and_reports_size() {
        let mut stack = StackLayout::vertical(Rect::new(10.0, 20.0, 200.0, 300.0)).with_spacing(4.0);
        let a = stack.place(Size::new(50.0, 20.0));
        let b = stack.place(Size::new(80.0, 30.0));
        assert_eq!(a, Rect::new(10.0, 20.0, 50.0, 20.0));
        assert_eq!(b, Rect::new(10.0, 44.0, 80.0, 30.0));
        assert_eq!(stack.used_size(), Size::new(80.0, 54.0));
    }

    #[test]
    fn stack_wraps_and_aligns_on_cross_axis() {
        let mut stack = StackLayout::horizontal(Rect::new(0.0, 0.0, 100.0, 40.0))
            .with_spacing(5.0)
            .with_wrap(true)
            .with_cross_align(Align::Center);
        let a = stack.place(Size::new(60.0, 10.0));
        let b = stack.place(Size::new(60.0, 20.0));
        assert_eq!(a.min, Point::new(0.0, 15.0));
        assert_eq!(b.min, Point::new(0.0, 25.0));
    }

    #[test]
    fn grid_computes_rows_and_cells() {
        let mut grid = GridLayout::new(Rect::new(5.0, 7.0, 300.0, 300.0), 3, Size::new(50.0, 20.0))
            .with_spacing(Vec2::new(4.0, 6.0));
        assert_eq!(grid.content_size(5), Size::new(158.0, 46.0));
        let cell4 = grid.cell_rect(4);
        assert_eq!(cell4, Rect::new(5.0 + 54.0 * 1.0, 7.0 + 26.0, 50.0, 20.0));
        let placed = grid.place_cell();
        assert_eq!(placed.min, Point::new(5.0, 7.0));
    }

    #[test]
    fn box_style_insets_and_scroll_clamping() {
        let rect = Rect::new(0.0, 0.0, 100.0, 100.0);
        let style = BoxStyle::new(Insets::uniform(10.0), Insets::symmetric(5.0, 2.0));
        assert_eq!(style.content_rect(rect), Rect::new(15.0, 12.0, 70.0, 76.0));
        assert_eq!(clamp_scroll(500.0, 200.0, 100.0), 100.0);
        assert_eq!(clamp_scroll(-5.0, 50.0, 100.0), 0.0);
        assert_eq!(clamp_scroll(f32::NAN, 50.0, 100.0), 0.0);
    }

    #[test]
    fn virtual_range_covers_visible_rows() {
        assert_eq!(visible_range(0.0, 20.0, 100.0, 100), 0..5);
        assert_eq!(visible_range(45.0, 20.0, 50.0, 100), 2..5);
        assert_eq!(visible_range(1000.0, 20.0, 100.0, 10), 10..10);
        assert_eq!(visible_range(0.0, 0.0, 100.0, 10), 0..0);
    }
}
