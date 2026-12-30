use crate::context::POPUP_LAYER;
use crate::layout::{visible_range, Axis};
use crate::memory::{Id, WidgetKind};
use crate::{
    CornerRadius, CursorIcon, Point, Rect, Response, Size, Stroke, Ui, Vec2,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComboOptions {
    pub width: f32,
    pub max_height: f32,
}

impl Default for ComboOptions {
    fn default() -> Self {
        Self {
            width: 180.0,
            max_height: 200.0,
        }
    }
}

impl ComboOptions {
    pub fn width(mut self, width: f32) -> Self {
        if width.is_finite() && width > 0.0 {
            self.width = width;
        }
        self
    }

    pub fn max_height(mut self, height: f32) -> Self {
        if height.is_finite() && height > 0.0 {
            self.max_height = height;
        }
        self
    }
}

impl Ui<'_> {
    pub fn combo_box(
        &mut self,
        id: impl Into<Id>,
        selected: &mut usize,
        options: &[&str],
    ) -> Response {
        let theme = self.theme().clone();
        let rect = self.allocate(Size::new(theme.item_height * 6.0, theme.item_height));
        self.combo_box_with(id, rect, selected, options, &ComboOptions::default())
    }

    pub fn combo_box_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        selected: &mut usize,
        options: &[&str],
    ) -> Response {
        self.combo_box_with(id, rect, selected, options, &ComboOptions::default())
    }

    pub fn combo_box_with(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        selected: &mut usize,
        options: &[&str],
        combo_options: &ComboOptions,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let mut response = self.ctx.snapshot.response(id);
        self.ctx
            .register_hit(id, rect, true, WidgetKind::ComboHeader);
        let open = self
            .ctx
            .memory
            .widgets
            .get(&id)
            .map(|widget| widget.open)
            .unwrap_or(false);
        let fill = if response.pressed {
            theme.widget_active
        } else if response.hovered || open {
            theme.widget_hovered
        } else {
            theme.widget_bg
        };
        {
            let mut painter = self.ctx.painter();
            painter.rect(crate::RectShape {
                rect,
                corner_radius: CornerRadius::uniform(theme.corner_radius),
                fill: Some(fill),
                border: Some(Stroke::new(
                    theme.border_width,
                    if open { theme.accent } else { theme.border },
                )),
                shadow: None,
            });
        }
        let label = options.get(*selected).copied().unwrap_or("");
        let style = theme.text_style(theme.font_size);
        let text_size = self.measure_text(label, &style);
        let text_pos = Point::new(
            rect.min.x + theme.padding_x,
            rect.min.y + (rect.height() - text_size.height).max(0.0) * 0.5,
        );
        self.push_clip(rect.inset(1.0));
        self.draw_text_at(label, text_pos, &style);
        self.pop_clip();
        let arrow_x = rect.max.x - theme.padding_x - 4.0;
        let arrow_y = rect.center().y;
        {
            let mut painter = self.ctx.painter();
            if open {
                painter.line(
                    Point::new(arrow_x - 4.0, arrow_y + 2.0),
                    Point::new(arrow_x, arrow_y - 2.0),
                    1.5,
                    theme.text,
                );
                painter.line(
                    Point::new(arrow_x, arrow_y - 2.0),
                    Point::new(arrow_x + 4.0, arrow_y + 2.0),
                    1.5,
                    theme.text,
                );
            } else {
                painter.line(
                    Point::new(arrow_x - 4.0, arrow_y - 2.0),
                    Point::new(arrow_x, arrow_y + 2.0),
                    1.5,
                    theme.text,
                );
                painter.line(
                    Point::new(arrow_x, arrow_y + 2.0),
                    Point::new(arrow_x + 4.0, arrow_y - 2.0),
                    1.5,
                    theme.text,
                );
            }
        }
        if !open || options.is_empty() {
            if response.hovered {
                self.ctx.set_cursor_icon(CursorIcon::Pointer);
            }
            return response;
        }

        let item_height = theme.item_height.max(22.0);
        let content_height = item_height * options.len() as f32;
        let popup_height = content_height.min(combo_options.max_height.max(item_height));
        let screen = self.size();
        let mut popup_y = rect.max.y + 2.0;
        if popup_y + popup_height > screen.height {
            popup_y = (rect.min.y - popup_height - 2.0).max(0.0);
        }
        let popup_rect = Rect::new(
            rect.min.x,
            popup_y,
            rect.width().max(combo_options.width),
            popup_height,
        );
        let inner = popup_rect.inset(2.0);
        let scroll_id = id.with("popup_scroll");
        let scroll_y = {
            let widget = self.ctx.memory.widget_mut(scroll_id);
            widget.scroll_viewport = inner.size();
            widget.scroll_content = Size::new(inner.width(), content_height);
            let max = (content_height - inner.height()).max(0.0);
            widget.scroll_y = widget.scroll_y.clamp(0.0, max);
            widget.scroll_y
        };
        let previous_layer = self.layer_order();
        self.layer(POPUP_LAYER);
        {
            let mut painter = self.ctx.painter();
            painter.rect(crate::RectShape {
                rect: popup_rect,
                corner_radius: CornerRadius::uniform(theme.corner_radius),
                fill: Some(theme.popup),
                border: Some(Stroke::new(theme.border_width, theme.border)),
                shadow: Some(crate::Shadow::new(
                    theme.shadow,
                    8.0,
                    Vec2::new(0.0, 3.0),
                )),
            });
            painter.fill_rect(inner, theme.window);
        }
        self.ctx.register_scroll(scroll_id, inner);
        self.ctx
            .register_hit(scroll_id, inner, true, WidgetKind::Other);

        let visible = visible_range(scroll_y, item_height, inner.height(), options.len());
        let mut chosen = None;
        let style = theme.text_style(theme.font_size);
        {
            let mut painter = self.ctx.painter();
            painter.push_clip(inner);
        }
        for index in visible {
            let item = options[index];
            let row = Rect::new(
                inner.min.x,
                inner.min.y - scroll_y + index as f32 * item_height,
                inner.width().max(0.0),
                item_height,
            );
            let item_id = id.with("item").with_index(index);
            let item_response = self.ctx.snapshot.response(item_id);
            if item_response.hovered || index == *selected {
                let fill = if item_response.hovered {
                    theme.widget_hovered
                } else {
                    theme.selection
                };
                self.ctx
                    .painter()
                    .rounded_rect(row, fill, CornerRadius::uniform(theme.corner_radius));
            }
            self.ctx.register_hit(
                item_id,
                row,
                true,
                WidgetKind::ComboItem {
                    owner: id,
                    index,
                },
            );
            let text_size = self.measure_text(item, &style);
            self.draw_text_at(
                item,
                Point::new(
                    row.min.x + theme.padding_x,
                    row.min.y + (row.height() - text_size.height).max(0.0) * 0.5,
                ),
                &style,
            );
            if item_response.clicked {
                chosen = Some(index);
            }
            if item_response.hovered {
                self.ctx.set_cursor_icon(CursorIcon::Pointer);
            }
        }
        {
            let mut painter = self.ctx.painter();
            painter.pop_clip();
        }

        if content_height > inner.height() {
            let max_scroll = content_height - inner.height();
            let track_rect = Rect::new(
                popup_rect.max.x - theme.scrollbar_width,
                inner.min.y,
                theme.scrollbar_width,
                inner.height(),
            );
            let thumb_height = (inner.height() / content_height * track_rect.height())
                .clamp(12.0f32.min(track_rect.height()), track_rect.height());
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
                scroll_id.with("scrollbar"),
                track_rect,
                true,
                WidgetKind::Scrollbar {
                    area: scroll_id,
                    axis: Axis::Vertical,
                    track: travel,
                    max_scroll,
                },
            );
        }
        self.layer(previous_layer);

        if let Some(index) = chosen {
            *selected = index;
            response.changed = true;
            if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
                widget.open = false;
            }
        }
        response.id = id;
        response
    }
}
