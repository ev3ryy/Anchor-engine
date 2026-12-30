use std::ops::Range;

use crate::layout::{visible_range, StackLayout, Axis};
use crate::memory::{Id, WidgetKind};
use crate::{
    CornerRadius, CursorIcon, Point, Rect, Response, Size, Stroke, Ui, UiLayout,
};

pub const MIN_SCROLLBAR_THUMB: f32 = 16.0;

impl Ui<'_> {
    pub fn scroll_area(
        &mut self,
        id: impl Into<Id>,
        size: Size,
        add: impl FnOnce(&mut Ui<'_>),
    ) -> Response {
        let rect = self.allocate(size);
        self.scroll_area_in(id, rect, add)
    }

    pub fn scroll(
        &mut self,
        id: impl Into<Id>,
        size: Size,
        add: impl FnOnce(&mut Ui<'_>),
    ) -> Response {
        self.scroll_area(id, size, add)
    }

    pub fn scroll_area_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        add: impl FnOnce(&mut Ui<'_>),
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let scrollbar_id = id.with("scrollbar");
        self.ctx.register_hit(id, rect, true, WidgetKind::Other);
        self.ctx.register_scroll(id, rect);
        let response = self.ctx.snapshot.response(id);

        let viewport = rect.size();
        let scroll_y = {
            let widget = self.ctx.memory.widget_mut(id);
            widget.scroll_viewport = viewport;
            widget.scroll_y
        };

        // The child layout is shifted by the current scroll offset; its unconstrained height lets
        // the closure report the real content height.
        let content_rect = Rect::new(
            rect.min.x,
            rect.min.y - scroll_y,
            (rect.width() - if scroll_y >= 0.0 { 0.0 } else { 0.0 }).max(1.0),
            viewport.height.max(1.0) + 1_000_000.0,
        );
        let parent = std::mem::replace(
            &mut self.layout,
            UiLayout {
                stack: StackLayout::new(content_rect, Axis::Vertical)
                    .with_spacing(theme.spacing),
                rect: content_rect,
            },
        );
        self.push_clip(rect);
        add(self);
        self.pop_clip();
        let content_height = self.layout.stack.used_size().height;
        self.layout = parent;

        let max_scroll = (content_height - viewport.height).max(0.0);
        let (scroll_y, widget_scroll_changed) = {
            let widget = self.ctx.memory.widget_mut(id);
            widget.scroll_content = Size::new(viewport.width, content_height);
            let next = widget.scroll_y.clamp(0.0, max_scroll);
            let changed = (next - widget.scroll_y).abs() > 1e-4;
            widget.scroll_y = next;
            (next, changed)
        };
        let _ = widget_scroll_changed;

        if max_scroll > 0.0 {
            let track_rect = Rect::new(
                rect.max.x - theme.scrollbar_width,
                rect.min.y,
                theme.scrollbar_width,
                rect.height(),
            );
            let track_height = track_rect.height();
            let thumb_height = (viewport.height / content_height * track_height)
                .clamp(MIN_SCROLLBAR_THUMB.min(track_height), track_height);
            let travel = (track_height - thumb_height).max(0.0);
            let thumb_y = if max_scroll > 0.0 {
                track_rect.min.y + (scroll_y / max_scroll) * travel
            } else {
                track_rect.min.y
            };
            let thumb_rect = Rect::new(
                track_rect.min.x + 1.0,
                thumb_y,
                (theme.scrollbar_width - 2.0).max(1.0),
                thumb_height,
            );
            {
                let mut painter = self.ctx.painter();
                painter.fill_rect(track_rect, theme.scrollbar_track);
                painter.rounded_rect(
                    thumb_rect,
                    theme.scrollbar_thumb,
                    CornerRadius::uniform(theme.scrollbar_width * 0.5),
                );
            }
            self.ctx.register_hit(
                scrollbar_id,
                track_rect,
                true,
                WidgetKind::Scrollbar {
                    area: id,
                    axis: Axis::Vertical,
                    track: travel,
                    max_scroll,
                },
            );
            if response.hovered {
                self.ctx.set_cursor_icon(CursorIcon::Default);
            }
        }

        let mut response = response;
        response.changed |= widget_scroll_changed;
        response
    }

    pub fn scroll_offset_y(&self, id: impl Into<Id>) -> f32 {
        let id = id.into();
        self.ctx
            .memory
            .widgets
            .get(&id)
            .map(|widget| widget.scroll_y)
            .unwrap_or(0.0)
    }

    pub fn set_scroll_offset_y(&mut self, id: impl Into<Id>, offset: f32) {
        let id = id.into();
        let widget = self.ctx.memory.widget_mut(id);
        widget.scroll_y = offset.max(0.0);
    }

    pub fn scroll_to_bottom(&mut self, id: impl Into<Id>) {
        let id = id.into();
        let widget = self.ctx.memory.widget_mut(id);
        let max = (widget.scroll_content.height - widget.scroll_viewport.height).max(0.0);
        widget.scroll_y = max;
    }

    /// Virtualized vertical list: only rows intersecting the visible range are laid out and
    /// offered to `add`. The closure receives the row index and the row rectangle.
    pub fn virtual_list(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        row_height: f32,
        total: usize,
        mut add: impl FnMut(&mut Ui<'_>, usize, Rect),
    ) -> Range<usize> {
        let id = id.into();
        let viewport = rect.size();
        let scroll_y = {
            let widget = self.ctx.memory.widget_mut(id);
            widget.scroll_viewport = viewport;
            widget.scroll_content = Size::new(viewport.width, row_height * total as f32);
            let max = (widget.scroll_content.height - viewport.height).max(0.0);
            widget.scroll_y = widget.scroll_y.clamp(0.0, max);
            widget.scroll_y
        };
        self.ctx.register_hit(id, rect, true, WidgetKind::Other);
        self.ctx.register_scroll(id, rect);
        let visible = visible_range(scroll_y, row_height, viewport.height, total);
        self.push_clip(rect);
        for index in visible.clone() {
            let row = Rect::new(
                rect.min.x,
                rect.min.y - scroll_y + index as f32 * row_height,
                rect.width(),
                row_height,
            );
            add(self, index, row);
        }
        self.pop_clip();
        let content_height = row_height * total as f32;
        if content_height > viewport.height {
            let theme = self.theme().clone();
            let scrollbar_id = id.with("scrollbar");
            let max_scroll = content_height - viewport.height;
            let track_rect = Rect::new(
                rect.max.x - theme.scrollbar_width,
                rect.min.y,
                theme.scrollbar_width,
                rect.height(),
            );
            let thumb_height = (viewport.height / content_height * track_rect.height())
                .clamp(MIN_SCROLLBAR_THUMB.min(track_rect.height()), track_rect.height());
            let travel = (track_rect.height() - thumb_height).max(0.0);
            let thumb_y = track_rect.min.y + (scroll_y / max_scroll) * travel;
            let thumb_rect = Rect::new(
                track_rect.min.x + 1.0,
                thumb_y,
                (theme.scrollbar_width - 2.0).max(1.0),
                thumb_height,
            );
            {
                let mut painter = self.ctx.painter();
                painter.fill_rect(track_rect, theme.scrollbar_track);
                painter.rounded_rect(
                    thumb_rect,
                    theme.scrollbar_thumb,
                    CornerRadius::uniform(theme.scrollbar_width * 0.5),
                );
            }
            self.ctx.register_hit(
                scrollbar_id,
                track_rect,
                true,
                WidgetKind::Scrollbar {
                    area: id,
                    axis: Axis::Vertical,
                    track: travel,
                    max_scroll,
                },
            );
        }
        visible
    }
}

#[allow(dead_code)]
fn _stroke(_: Stroke, _: Point) {}
