use std::time::Duration;

use crate::context::{MODAL_LAYER, POPUP_LAYER, REPAINT_REASON_TOOLTIP, TOOLTIP_LAYER};
use crate::layout::{Axis, StackLayout};
use crate::memory::{Id, WidgetKind};
use crate::{
    CornerRadius, Point, Rect, Response, Size, Stroke, TextStyle, Ui, UiLayout, Vec2,
};

impl Ui<'_> {
    pub fn tooltip(&mut self, text: &str) {
        if let Some(id) = self.ctx.memory.hovered {
            self.tooltip_for(id, text);
        }
    }

    pub fn tooltip_for(&mut self, id: impl Into<Id>, text: &str) {
        let id = id.into();
        if self.ctx.memory.hovered != Some(id) || text.is_empty() {
            return;
        }
        let elapsed = (self.ctx.frame_time - self.ctx.memory.hovered_started).max(0.0);
        let delay = f64::from(self.theme().tooltip_delay.max(0.0));
        if elapsed < delay {
            let remaining = Duration::from_secs_f64((delay - elapsed).max(0.001));
            self.ctx
                .request_repaint(remaining, REPAINT_REASON_TOOLTIP);
            return;
        }
        let theme = self.theme().clone();
        let style = theme.small_text_style();
        let padding = theme.tooltip_padding;
        let max_text_width = (theme.tooltip_max_width - padding * 2.0).max(20.0);
        let mut style = style;
        if self.measure_text(text, &style).width > max_text_width {
            style.wrap_width = Some(max_text_width);
        }
        let text_size = self.measure_text(text, &style);
        let size = Size::new(
            text_size.width + padding * 2.0,
            text_size.height + padding * 2.0,
        );
        let screen = self.size();
        let mut pos = self.ctx.snapshot.pointer + Vec2::new(16.0, 16.0);
        if pos.x + size.width > screen.width - 4.0 {
            pos.x = (screen.width - size.width - 4.0).max(4.0);
        }
        if pos.y + size.height > screen.height - 4.0 {
            pos.y = (self.ctx.snapshot.pointer.y - size.height - 12.0).max(4.0);
        }
        let rect = Rect::from_min_size(pos, size);
        let previous_layer = self.layer_order();
        self.layer(TOOLTIP_LAYER);
        {
            let mut painter = self.ctx.painter();
            painter.rect(crate::RectShape {
                rect,
                corner_radius: CornerRadius::uniform(theme.corner_radius),
                fill: Some(theme.tooltip_bg),
                border: Some(Stroke::new(theme.border_width, theme.border)),
                shadow: Some(crate::Shadow::new(
                    theme.shadow,
                    6.0,
                    Vec2::new(0.0, 2.0),
                )),
            });
        }
        self.push_clip(rect.inset(1.0));
        self.draw_text_retained(
            id.with("tooltip_text"),
            text,
            Point::new(rect.min.x + padding, rect.min.y + padding),
            &style,
        );
        self.pop_clip();
        self.layer(previous_layer);
    }

    pub fn context_menu(&mut self, target: impl Into<Id>, items: &[&str]) -> Option<usize> {
        let target = target.into();
        let (open, pos) = {
            let widget = self.ctx.memory.widgets.get(&target)?;
            (widget.context_menu_open, widget.context_menu_pos)
        };
        if !open || items.is_empty() {
            return None;
        }
        let theme = self.theme().clone();
        let style = theme.text_style(theme.font_size);
        let mut width = 120.0f32;
        for item in items {
            let size = self.measure_text(item, &style);
            width = width.max(size.width + theme.padding_x * 2.0 + 8.0);
        }
        let item_height = theme.item_height.max(22.0);
        let height = item_height * items.len() as f32;
        let screen = self.size();
        let x = pos.x.min((screen.width - width - 2.0).max(0.0)).max(0.0);
        let y = pos.y.min((screen.height - height - 2.0).max(0.0)).max(0.0);
        let rect = Rect::new(x, y, width, height);
        let previous_layer = self.layer_order();
        self.layer(POPUP_LAYER);
        {
            let mut painter = self.ctx.painter();
            painter.rect(crate::RectShape {
                rect,
                corner_radius: CornerRadius::uniform(theme.corner_radius),
                fill: Some(theme.popup),
                border: Some(Stroke::new(theme.border_width, theme.border)),
                shadow: Some(crate::Shadow::new(
                    theme.shadow,
                    8.0,
                    Vec2::new(0.0, 3.0),
                )),
            });
        }
        let mut chosen = None;
        for (index, item) in items.iter().enumerate() {
            let item_id = target.with("ctx").with_index(index);
            let item_rect = Rect::new(
                rect.min.x + 2.0,
                rect.min.y + index as f32 * item_height,
                rect.width() - 4.0,
                item_height,
            );
            let response = self.ctx.snapshot.response(item_id);
            if response.hovered {
                self.ctx.painter().rounded_rect(
                    item_rect,
                    theme.widget_hovered,
                    CornerRadius::uniform(theme.corner_radius),
                );
            }
            if response.clicked {
                chosen = Some(index);
            }
            self.ctx
                .register_hit(item_id, item_rect, true, WidgetKind::Other);
            let text_y = item_rect.min.y
                + ((item_height - self.measure_text(item, &style).height) * 0.5).max(0.0);
            self.draw_text_at(
                item,
                Point::new(item_rect.min.x + theme.padding_x, text_y),
                &style,
            );
            if response.hovered {
                self.ctx.set_cursor_icon(crate::CursorIcon::Pointer);
            }
        }
        self.layer(previous_layer);
        if chosen.is_some()
            && let Some(widget) = self.ctx.memory.widgets.get_mut(&target)
        {
            widget.context_menu_open = false;
        }
        chosen
    }

    pub fn close_context_menu(&mut self, target: impl Into<Id>) {
        let target = target.into();
        if let Some(widget) = self.ctx.memory.widgets.get_mut(&target) {
            widget.context_menu_open = false;
        }
    }

    pub fn modal(
        &mut self,
        id: impl Into<Id>,
        title: &str,
        panel_size: Size,
        add: impl FnOnce(&mut Ui<'_>),
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let screen = self.size();
        let blocker_id = id.with("blocker");
        let previous_layer = self.layer_order();
        self.layer(MODAL_LAYER);
        let full = Rect::new(0.0, 0.0, screen.width, screen.height);
        self.ctx
            .painter()
            .fill_rect(full, theme.modal_dim);
        self.ctx
            .register_hit(blocker_id, full, true, WidgetKind::ModalBlocker);
        let panel = Rect::from_center_size(
            Point::new(screen.width * 0.5, screen.height * 0.5),
            panel_size,
        );
        {
            let mut painter = self.ctx.painter();
            painter.rect(crate::RectShape {
                rect: panel,
                corner_radius: CornerRadius::uniform(theme.corner_radius),
                fill: Some(theme.window),
                border: Some(Stroke::new(theme.border_width, theme.border)),
                shadow: Some(crate::Shadow::new(
                    theme.shadow,
                    18.0,
                    Vec2::new(0.0, 6.0),
                )),
            });
        }
        let heading = theme.heading_style();
        self.draw_text_at(
            title,
            Point::new(
                panel.min.x + theme.modal_padding,
                panel.min.y + theme.modal_padding,
            ),
            &heading,
        );
        let content = Rect::from_min_max(
            Point::new(
                panel.min.x + theme.modal_padding,
                panel.min.y + theme.modal_padding + heading.size + theme.spacing,
            ),
            Point::new(
                panel.max.x - theme.modal_padding,
                panel.max.y - theme.modal_padding,
            ),
        );
        if !content.is_empty() {
            let parent = std::mem::replace(
                &mut self.layout,
                UiLayout {
                    stack: StackLayout::new(content, Axis::Vertical).with_spacing(theme.spacing),
                    rect: content,
                },
            );
            add(self);
            self.layout = parent;
        }
        self.layer(previous_layer);
        self.ctx.snapshot.response(id)
    }

    pub fn confirm(&mut self, id: impl Into<Id>, title: &str, message: &str) -> Option<bool> {
        let id = id.into();
        let theme = self.theme().clone();
        let panel_size = Size::new(theme.modal_width, 150.0);
        let screen = self.size();
        let blocker_id = id.with("blocker");
        let previous_layer = self.layer_order();
        self.layer(MODAL_LAYER);
        let full = Rect::new(0.0, 0.0, screen.width, screen.height);
        self.ctx.painter().fill_rect(full, theme.modal_dim);
        self.ctx
            .register_hit(blocker_id, full, true, WidgetKind::ModalBlocker);
        let panel = Rect::from_center_size(
            Point::new(screen.width * 0.5, screen.height * 0.5),
            panel_size,
        );
        {
            let mut painter = self.ctx.painter();
            painter.rect(crate::RectShape {
                rect: panel,
                corner_radius: CornerRadius::uniform(theme.corner_radius),
                fill: Some(theme.window),
                border: Some(Stroke::new(theme.border_width, theme.border)),
                shadow: Some(crate::Shadow::new(
                    theme.shadow,
                    18.0,
                    Vec2::new(0.0, 6.0),
                )),
            });
        }
        let heading = theme.heading_style();
        self.draw_text_at(
            title,
            Point::new(
                panel.min.x + theme.modal_padding,
                panel.min.y + theme.modal_padding,
            ),
            &heading,
        );
        let body_style: TextStyle = theme.text_style(theme.font_size);
        self.draw_text_at(
            message,
            Point::new(
                panel.min.x + theme.modal_padding,
                panel.min.y + theme.modal_padding + heading.size + 12.0,
            ),
            &body_style,
        );
        let button_size = Size::new(88.0, 28.0);
        let ok_rect = Rect::new(
            panel.max.x - theme.modal_padding - button_size.width * 2.0 - theme.spacing,
            panel.max.y - theme.modal_padding - button_size.height,
            button_size.width,
            button_size.height,
        );
        let cancel_rect = Rect::new(
            panel.max.x - theme.modal_padding - button_size.width,
            panel.max.y - theme.modal_padding - button_size.height,
            button_size.width,
            button_size.height,
        );
        let ok = self.button_in(id.with("ok"), ok_rect, "OK");
        let cancel = self.button_in(id.with("cancel"), cancel_rect, "Cancel");
        self.layer(previous_layer);
        if ok.clicked {
            Some(true)
        } else if cancel.clicked {
            Some(false)
        } else {
            None
        }
    }
}
