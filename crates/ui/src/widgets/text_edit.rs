use crate::memory::{clamp_boundary, Id, WidgetKind};
use crate::{
    CornerRadius, CursorIcon, Point, Rect, Response, Size, Stroke, TextCursor, TextStyle, Ui, Vec2,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextEditOptions<'a> {
    pub placeholder: &'a str,
    pub max_chars: usize,
    pub enabled: bool,
}

impl Default for TextEditOptions<'_> {
    fn default() -> Self {
        Self {
            placeholder: "",
            max_chars: 4096,
            enabled: true,
        }
    }
}

impl<'a> TextEditOptions<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn placeholder(mut self, placeholder: &'a str) -> Self {
        self.placeholder = placeholder;
        self
    }

    pub fn max_chars(mut self, max_chars: usize) -> Self {
        self.max_chars = max_chars.max(1);
        self
    }

    pub fn max_length(self, max_length: usize) -> Self {
        self.max_chars(max_length)
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl Ui<'_> {
    pub fn text_edit(&mut self, id: impl Into<Id>, text: &mut String) -> Response {
        self.text_edit_with(id, text, &TextEditOptions::default())
    }

    pub fn text_edit_with(
        &mut self,
        id: impl Into<Id>,
        text: &mut String,
        options: &TextEditOptions<'_>,
    ) -> Response {
        let id = id.into();
        let height = self.theme().item_height.max(24.0);
        let width = self.theme().text_edit_width;
        let rect = self.allocate(Size::new(width, height));
        self.text_edit_in(id, rect, text, options)
    }

    pub fn text_edit_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        text: &mut String,
        options: &TextEditOptions<'_>,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let max_chars = options.max_chars.max(1);
        let response = self.ctx.snapshot.response(id);
        self.ctx.register_hit(
            id,
            rect,
            options.enabled,
            WidgetKind::TextEdit { max_chars },
        );

        if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
            if response.changed {
                text.clear();
                text.push_str(&widget.text.text);
            } else {
                widget.text.sync_external(text);
            }
        } else {
            let mut widget = crate::memory::WidgetMemory::default();
            widget.text.sync_external(text);
            self.ctx.memory.widgets.insert(id, widget);
        }

        let (display, cursor, focused) = {
            let Some(widget) = self.ctx.memory.widgets.get(&id) else {
                return response;
            };
            (
                widget.text.snapshot_text(),
                widget.text.cursor,
                self.ctx.memory.focus == Some(id),
            )
        };
        let focused = focused || response.focused;

        self.paint_text_edit_bg(rect, focused, options.enabled, &theme, &response);

        let inner = Rect::from_min_max(
            Point::new(rect.min.x + theme.padding_x, rect.min.y + 3.0),
            Point::new(rect.max.x - theme.padding_x, rect.max.y - 3.0),
        );
        let style = TextStyle::new(theme.font_size)
            .font(theme.font)
            .weight(theme.text_weight)
            .color(if options.enabled {
                theme.text
            } else {
                theme.text_disabled
            });
        let placeholder_style = TextStyle::new(theme.font_size)
            .font(theme.font)
            .weight(theme.text_weight)
            .color(theme.text_muted);

        if !options.enabled {
            self.draw_text_at(&display, Point::new(inner.min.x, inner.min.y), &style);
            return response;
        }

        let layout = self
            .ctx
            .text
            .layout(&display, &style, self.ctx.ppp)
            .ok();
        let cursor_px = layout
            .as_ref()
            .and_then(|layout| layout.cursor_position(TextCursor::new(0, cursor)));
        let text_y = match layout.as_ref() {
            Some(layout) => inner.min.y + ((inner.height() - layout.height()) * 0.5).max(0.0),
            None => inner.min.y,
        };

        // Mouse placement uses the current layout; drag selections keep their anchor.
        if options.enabled
            && (response.pressed || response.dragged)
            && let Some(layout) = layout.as_ref()
            && let Some(widget) = self.ctx.memory.widgets.get_mut(&id)
        {
            let origin = Point::new(inner.min.x - widget.text.scroll_x, text_y);
            let local = self.ctx.snapshot.pointer - Vec2::new(origin.x, origin.y);
            let hit = layout
                .hit_test(local)
                .map(|cursor| clamp_boundary(&widget.text.text, cursor.index))
                .unwrap_or(widget.text.cursor);
            if response.pressed && !response.dragged {
                let shift = self.ctx.frame_modifiers.shift;
                if shift {
                    if widget.text.selection_anchor.is_none() {
                        widget.text.selection_anchor = Some(widget.text.cursor);
                    }
                    widget.text.cursor = hit;
                } else {
                    widget.text.cursor = hit;
                    widget.text.selection_anchor = Some(hit);
                }
            } else {
                if widget.text.selection_anchor.is_none() {
                    widget.text.selection_anchor = Some(widget.text.cursor);
                }
                widget.text.cursor = hit;
            }
            widget.text.preedit.clear();
        }

        let (cursor, selection) = match self.ctx.memory.widgets.get(&id) {
            Some(widget) => (widget.text.cursor, widget.text.selection()),
            None => (cursor, None),
        };
        let cursor_x = layout
            .as_ref()
            .and_then(|layout| layout.cursor_position(TextCursor::new(0, cursor)))
            .or(cursor_px)
            .map(|p| p.x)
            .unwrap_or(0.0);

        let mut scroll_x = self
            .ctx
            .memory
            .widgets
            .get(&id)
            .map(|widget| widget.text.scroll_x)
            .unwrap_or(0.0);
        let visible_width = inner.width();
        if cursor_x - scroll_x > visible_width - 2.0 {
            scroll_x = cursor_x - visible_width + 2.0;
        }
        if cursor_x < scroll_x {
            scroll_x = cursor_x;
        }
        scroll_x = scroll_x.max(0.0);
        if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
            widget.text.scroll_x = scroll_x;
        }
        let origin = Point::new(inner.min.x - scroll_x, text_y);
        let preedit = self
            .ctx
            .memory
            .widgets
            .get(&id)
            .map(|widget| widget.text.preedit.clone())
            .unwrap_or_default();

        self.push_clip(inner);
        if display.is_empty() && preedit.is_empty() && !options.placeholder.is_empty() {
            self.draw_text_at(options.placeholder, Point::new(inner.min.x, inner.min.y), &placeholder_style);
        }
        if let (Some(layout), Some((start, end))) = (layout.as_ref(), selection) {
            self.ctx.rect_scratch.clear();
            let mut scratch = std::mem::take(&mut self.ctx.rect_scratch);
            layout.selection_rects(
                TextCursor::new(0, start),
                TextCursor::new(0, end),
                &mut scratch,
            );
            for rect in &scratch {
                let world = Rect::from_min_max(
                    Point::new(origin.x + rect.min.x, origin.y + rect.min.y),
                    Point::new(origin.x + rect.max.x, origin.y + rect.max.y),
                );
                self.ctx.painter().fill_rect(world, theme.selection);
            }
            self.ctx.rect_scratch = scratch;
        }
        if !display.is_empty() {
            self.draw_text_at(&display, origin, &style);
        }
        let cursor_visible = focused || response.focused;
        let preedit_width = if !preedit.is_empty() {
            let preedit_x = origin.x + cursor_x;
            let preedit_style = style.clone().color(theme.accent_hovered);
            let size = self.draw_text_at(&preedit, Point::new(preedit_x, origin.y), &preedit_style);
            let mut painter = self.ctx.painter();
            painter.line(
                Point::new(preedit_x, origin.y + size.height),
                Point::new(preedit_x + size.width, origin.y + size.height),
                1.0,
                theme.accent_hovered,
            );
            size.width
        } else {
            0.0
        };
        let _ = preedit_width;
        if cursor_visible {
            let x = origin.x + cursor_x;
            let height = layout
                .as_ref()
                .map(|layout| layout.height().max(theme.font_size))
                .unwrap_or(theme.font_size);
            let top = origin.y;
            self.ctx.painter().fill_rect(
                Rect::new(x, top, 1.0, height),
                theme.text,
            );
        }
        self.pop_clip();

        if response.hovered || focused {
            self.ctx.set_cursor_icon(CursorIcon::Text);
        }
        response
    }

    fn paint_text_edit_bg(
        &mut self,
        rect: Rect,
        focused: bool,
        enabled: bool,
        theme: &crate::Theme,
        response: &Response,
    ) {
        let fill = if !enabled {
            theme.widget_disabled
        } else if response.pressed {
            theme.widget_active
        } else if response.hovered {
            theme.widget_hovered
        } else {
            theme.widget_bg
        };
        let border = if focused {
            theme.border_focused
        } else {
            theme.border
        };
        let mut painter = self.ctx.painter();
        painter.rect(crate::RectShape {
            rect,
            corner_radius: CornerRadius::uniform(theme.corner_radius),
            fill: Some(fill),
            border: Some(Stroke::new(theme.border_width, border)),
            shadow: None,
        });
    }
}
