mod combo;
mod overlay;
mod scroll;
mod text_edit;

pub use combo::ComboOptions;
pub use scroll::MIN_SCROLLBAR_THUMB;
pub use text_edit::TextEditOptions;

use crate::layout::{Axis, StackLayout};
use crate::memory::{DragNumber, Id, WidgetKind};
use crate::{
    Color, CornerRadius, CursorIcon, Point, Rect, Response, Size, Stroke, TextStyle, Theme, Ui,
    UiLayout, Vec2,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragValueOptions {
    pub speed: f32,
    pub decimals: u32,
    pub min: Option<f32>,
    pub max: Option<f32>,
}

impl Default for DragValueOptions {
    fn default() -> Self {
        Self {
            speed: 0.1,
            decimals: 2,
            min: None,
            max: None,
        }
    }
}

impl DragValueOptions {
    pub fn speed(mut self, speed: f32) -> Self {
        if speed.is_finite() && speed > 0.0 {
            self.speed = speed;
        }
        self
    }

    pub fn decimals(mut self, decimals: u32) -> Self {
        self.decimals = decimals.min(8);
        self
    }

    pub fn clamp(mut self, min: f32, max: f32) -> Self {
        if min.is_finite() && max.is_finite() && min <= max {
            self.min = Some(min);
            self.max = Some(max);
        }
        self
    }

    fn bounds(&self, fallback_min: f32, fallback_max: f32) -> (f32, f32) {
        let min = self.min.unwrap_or(fallback_min);
        let max = self.max.unwrap_or(fallback_max);
        if min <= max { (min, max) } else { (max, min) }
    }
}

impl Ui<'_> {
    pub fn add_space(&mut self, height: f32) {
        if height.is_finite() && height > 0.0 {
            let width = self.layout.rect.width();
            self.allocate(Size::new(width, height));
        }
    }

    pub fn indent<R>(&mut self, amount: f32, add: impl FnOnce(&mut Ui<'_>) -> R) -> R {
        let remaining = self.remaining_rect();
        let rect = Rect::from_min_max(
            Point::new(remaining.min.x + amount.max(0.0), remaining.min.y),
            remaining.max,
        );
        let parent = std::mem::replace(
            &mut self.layout,
            UiLayout {
                stack: StackLayout::new(rect, Axis::Vertical),
                rect,
            },
        );
        let result = add(self);
        let used = self.layout.stack.used_size();
        self.layout = parent;
        let _ = self.allocate(Size::new(used.width, used.height));
        result
    }

    pub fn separator(&mut self) {
        let width = self.layout.rect.width();
        let rect = self.allocate(Size::new(width, 9.0));
        self.separator_in(rect);
    }

    pub fn separator_in(&mut self, rect: Rect) {
        let theme = self.theme().clone();
        let y = rect.center().y;
        self.ctx.painter().line(
            Point::new(rect.min.x, y),
            Point::new(rect.max.x, y),
            1.0,
            theme.border,
        );
    }

    pub fn button(&mut self, id: impl Into<Id>, label: &str) -> Response {
        let theme = self.theme().clone();
        let style = theme.text_style(theme.font_size);
        let text = self.measure_text(label, &style);
        let width = (text.width + theme.padding_x * 2.0).max(theme.widget_min_width);
        let height = theme.item_height;
        let rect = self.allocate(Size::new(width, height));
        self.button_in(id, rect, label)
    }

    pub fn button_enabled(&mut self, id: impl Into<Id>, label: &str, enabled: bool) -> Response {
        let theme = self.theme().clone();
        let style = theme.text_style(theme.font_size);
        let text = self.measure_text(label, &style);
        let width = (text.width + theme.padding_x * 2.0).max(theme.widget_min_width);
        let rect = self.allocate(Size::new(width, theme.item_height));
        self.button_with(id, rect, label, enabled)
    }

    pub fn button_in(&mut self, id: impl Into<Id>, rect: Rect, label: &str) -> Response {
        self.button_with(id, rect, label, true)
    }

    pub fn button_with(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        label: &str,
        enabled: bool,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let response = self.ctx.snapshot.response(id);
        self.ctx.register_hit(id, rect, enabled, WidgetKind::Button);
        let (fill, border, text_color) = if !enabled {
            (
                theme.widget_disabled,
                theme.border,
                theme.text_disabled,
            )
        } else if response.pressed {
            (theme.widget_active, theme.accent, theme.text)
        } else if response.hovered {
            (
                theme.widget_hovered,
                theme.accent_hovered,
                theme.text,
            )
        } else {
            (theme.widget_bg, theme.border, theme.text)
        };
        {
            let mut painter = self.ctx.painter();
            painter.rect(crate::RectShape {
                rect,
                corner_radius: CornerRadius::uniform(theme.corner_radius),
                fill: Some(fill),
                border: Some(Stroke::new(theme.border_width, border)),
                shadow: None,
            });
        }
        let style = theme.text_style(theme.font_size).color(text_color);
        let text_size = self.measure_text(label, &style);
        let text_pos = Point::new(
            rect.min.x + (rect.width() - text_size.width).max(0.0) * 0.5,
            rect.min.y + (rect.height() - text_size.height).max(0.0) * 0.5,
        );
        self.push_clip(rect.inset(1.0));
        self.draw_text_at(label, text_pos, &style);
        self.pop_clip();
        if enabled && response.hovered {
            self.ctx.set_cursor_icon(CursorIcon::Pointer);
        }
        response
    }

    pub fn button_icon(
        &mut self,
        id: impl Into<Id>,
        icon: &str,
        label: &str,
    ) -> Response {
        let theme = self.theme().clone();
        let icon_style = TextStyle::new(theme.font_size)
            .font(crate::FontId::ICON)
            .weight(theme.text_weight)
            .color(theme.text);
        let text_style = theme.text_style(theme.font_size);
        let icon_size = self.measure_text(icon, &icon_style);
        let text_size = self.measure_text(label, &text_style);
        let width = (icon_size.width + theme.spacing + text_size.width + theme.padding_x * 2.0)
            .max(theme.widget_min_width);
        let rect = self.allocate(Size::new(width, theme.item_height));
        self.button_icon_in(id, rect, icon, label, true)
    }

    pub fn button_icon_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        icon: &str,
        label: &str,
        enabled: bool,
    ) -> Response {
        let theme = self.theme().clone();
        let id = id.into();
        let response = self.ctx.snapshot.response(id);
        self.ctx.register_hit(id, rect, enabled, WidgetKind::Button);
        let (fill, border, text_color) = if !enabled {
            (theme.widget_disabled, theme.border, theme.text_disabled)
        } else if response.pressed {
            (theme.widget_active, theme.accent, theme.text)
        } else if response.hovered {
            (theme.widget_hovered, theme.accent_hovered, theme.text)
        } else {
            (theme.widget_bg, theme.border, theme.text)
        };
        {
            let mut painter = self.ctx.painter();
            painter.rect(crate::RectShape {
                rect,
                corner_radius: CornerRadius::uniform(theme.corner_radius),
                fill: Some(fill),
                border: Some(Stroke::new(theme.border_width, border)),
                shadow: None,
            });
        }
        let icon_style = TextStyle::new(theme.font_size)
            .font(crate::FontId::ICON)
            .weight(theme.text_weight)
            .color(text_color);
        let text_style = theme.text_style(theme.font_size).color(text_color);
        let icon_size = self.measure_text(icon, &icon_style);
        let text_size = self.measure_text(label, &text_style);
        let total = icon_size.width + theme.spacing + text_size.width;
        let x = rect.min.x + (rect.width() - total).max(0.0) * 0.5;
        self.push_clip(rect.inset(1.0));
        self.draw_text_at(
            icon,
            Point::new(x, rect.min.y + (rect.height() - icon_size.height).max(0.0) * 0.5),
            &icon_style,
        );
        self.draw_text_at(
            label,
            Point::new(
                x + icon_size.width + theme.spacing,
                rect.min.y + (rect.height() - text_size.height).max(0.0) * 0.5,
            ),
            &text_style,
        );
        self.pop_clip();
        if enabled && response.hovered {
            self.ctx.set_cursor_icon(CursorIcon::Pointer);
        }
        response
    }

    pub fn toggle(
        &mut self,
        id: impl Into<Id>,
        label: &str,
        on: &mut bool,
    ) -> Response {
        let theme = self.theme().clone();
        let style = theme.text_style(theme.font_size);
        let text = self.measure_text(label, &style);
        let switch_width = 36.0;
        let rect = self.allocate(Size::new(
            switch_width + theme.spacing + text.width,
            theme.item_height,
        ));
        self.toggle_in(id, rect, label, on)
    }

    pub fn toggle_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        label: &str,
        on: &mut bool,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let mut response = self.ctx.snapshot.response(id);
        self.ctx.register_hit(id, rect, true, WidgetKind::Checkbox);
        if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
            if response.changed {
                *on = widget.checked;
            } else {
                widget.checked = *on;
            }
        } else {
            let mut widget = crate::memory::WidgetMemory::default();
            widget.checked = *on;
            self.ctx.memory.widgets.insert(id, widget);
        }
        let track_height = 18.0;
        let track_rect = Rect::new(
            rect.min.x,
            rect.min.y + (rect.height() - track_height).max(0.0) * 0.5,
            36.0,
            track_height,
        );
        let track_color = if *on {
            if response.hovered {
                theme.accent_hovered
            } else {
                theme.accent
            }
        } else {
            theme.widget_bg
        };
        let knob_x = if *on {
            track_rect.max.x - 9.0
        } else {
            track_rect.min.x + 9.0
        };
        {
            let mut painter = self.ctx.painter();
            painter.rounded_rect(
                track_rect,
                track_color,
                CornerRadius::uniform(track_height * 0.5),
            );
            painter.circle(Point::new(knob_x, track_rect.center().y), 7.0, theme.text);
        }
        let style = theme.text_style(theme.font_size);
        let text_size = self.measure_text(label, &style);
        self.draw_text_at(
            label,
            Point::new(
                track_rect.max.x + theme.spacing,
                rect.min.y + (rect.height() - text_size.height).max(0.0) * 0.5,
            ),
            &style,
        );
        if response.hovered {
            self.ctx.set_cursor_icon(CursorIcon::Pointer);
        }
        response.id = id;
        response
    }

    pub fn tree_row(
        &mut self,
        id: impl Into<Id>,
        label: &str,
        depth: usize,
        selected: bool,
    ) -> Response {
        let theme = self.theme().clone();
        let style = theme.text_style(theme.font_size);
        let text = self.measure_text(label, &style);
        let indent = depth as f32 * 16.0;
        let width = (self.layout.rect.width()).max(text.width + theme.padding_x * 2.0 + indent);
        let row = self.allocate(Size::new(width, theme.item_height));
        let rect = Rect::from_min_max(
            Point::new(row.min.x + indent, row.min.y),
            Point::new(row.max.x, row.max.y),
        );
        self.selectable_label_in(id, rect, label, selected)
    }

    pub fn checkbox(
        &mut self,
        id: impl Into<Id>,
        label: &str,
        checked: &mut bool,
    ) -> Response {
        let theme = self.theme().clone();
        let style = theme.text_style(theme.font_size);
        let text = self.measure_text(label, &style);
        let width = theme.checkbox_size + theme.spacing + text.width;
        let rect = self.allocate(Size::new(width, theme.item_height));
        self.checkbox_in(id, rect, label, checked)
    }

    pub fn checkbox_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        label: &str,
        checked: &mut bool,
    ) -> Response {
        self.checkbox_with(id, rect, label, checked, true)
    }

    pub fn checkbox_with(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        label: &str,
        checked: &mut bool,
        enabled: bool,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let mut response = self.ctx.snapshot.response(id);
        self.ctx
            .register_hit(id, rect, enabled, WidgetKind::Checkbox);
        if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
            if response.changed {
                *checked = widget.checked;
            } else {
                widget.checked = *checked;
            }
        } else {
            let mut widget = crate::memory::WidgetMemory::default();
            widget.checked = *checked;
            self.ctx.memory.widgets.insert(id, widget);
        }
        let box_rect = Rect::new(
            rect.min.x,
            rect.min.y + (rect.height() - theme.checkbox_size).max(0.0) * 0.5,
            theme.checkbox_size,
            theme.checkbox_size,
        );
        let fill = if !enabled {
            theme.widget_disabled
        } else if *checked {
            if response.hovered {
                theme.accent_hovered
            } else {
                theme.accent
            }
        } else if response.hovered {
            theme.widget_hovered
        } else {
            theme.widget_bg
        };
        {
            let mut painter = self.ctx.painter();
            painter.rect(crate::RectShape {
                rect: box_rect,
                corner_radius: CornerRadius::uniform(theme.corner_radius * 0.75),
                fill: Some(fill),
                border: Some(Stroke::new(theme.border_width, theme.border)),
                shadow: None,
            });
            if *checked {
                let check = if enabled {
                    theme.text
                } else {
                    theme.text_disabled
                };
                let p0 = Point::new(
                    box_rect.min.x + box_rect.width() * 0.22,
                    box_rect.min.y + box_rect.height() * 0.52,
                );
                let p1 = Point::new(
                    box_rect.min.x + box_rect.width() * 0.43,
                    box_rect.min.y + box_rect.height() * 0.72,
                );
                let p2 = Point::new(
                    box_rect.min.x + box_rect.width() * 0.80,
                    box_rect.min.y + box_rect.height() * 0.28,
                );
                painter.line(p0, p1, 2.0, check);
                painter.line(p1, p2, 2.0, check);
            }
        }
        let style = theme
            .text_style(theme.font_size)
            .color(if enabled { theme.text } else { theme.text_disabled });
        let text_size = self.measure_text(label, &style);
        let text_x = box_rect.max.x + theme.spacing;
        let text_y = rect.min.y + (rect.height() - text_size.height).max(0.0) * 0.5;
        self.draw_text_at(label, Point::new(text_x, text_y), &style);
        if enabled && response.hovered {
            self.ctx.set_cursor_icon(CursorIcon::Pointer);
        }
        response.id = id;
        response
    }

    pub fn checkbox_value(
        &mut self,
        id: impl Into<Id>,
        label: &str,
        checked: bool,
    ) -> (Response, bool) {
        let id = id.into();
        let mut value = checked;
        let response = self.checkbox(id, label, &mut value);
        (response, value)
    }

    pub fn slider(
        &mut self,
        id: impl Into<Id>,
        value: &mut f32,
        min: f32,
        max: f32,
    ) -> Response {
        let theme = self.theme().clone();
        let rect = self.allocate(Size::new(theme.slider_width, theme.item_height));
        self.slider_in(id, rect, value, min, max)
    }

    pub fn slider_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        value: &mut f32,
        min: f32,
        max: f32,
    ) -> Response {
        self.slider_with(id, rect, value, min, max, true)
    }

    pub fn slider_with(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        value: &mut f32,
        min: f32,
        max: f32,
        enabled: bool,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let (min, max) = if min.is_finite() && max.is_finite() {
            if min <= max { (min, max) } else { (max, min) }
        } else {
            (0.0, 1.0)
        };
        let mut response = self.ctx.snapshot.response(id);
        let active = enabled
            && (self.ctx.memory.active == Some(id) || response.dragged || response.changed);
        if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
            if active {
                *value = widget.value_f32.clamp(min, max);
                widget.value_f32 = *value;
            } else {
                widget.value_f32 = value.clamp(min, max);
            }
        } else {
            let mut widget = crate::memory::WidgetMemory::default();
            widget.value_f32 = value.clamp(min, max);
            self.ctx.memory.widgets.insert(id, widget);
        }
        self.ctx.register_hit(
            id,
            rect,
            enabled,
            WidgetKind::Slider {
                axis: Axis::Horizontal,
                min,
                max,
            },
        );
        let t = if max > min {
            ((*value - min) / (max - min)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let center_y = rect.center().y;
        let track = Rect::new(rect.min.x + 7.0, center_y - 2.0, (rect.width() - 14.0).max(1.0), 4.0);
        let fill_width = track.width() * t;
        let thumb_x = track.min.x + fill_width;
        {
            let mut painter = self.ctx.painter();
            painter.rounded_rect(
                track,
                if enabled {
                    theme.progress_track
                } else {
                    theme.widget_disabled
                },
                CornerRadius::uniform(2.0),
            );
            if fill_width > 0.0 {
                painter.rounded_rect(
                    Rect::new(track.min.x, track.min.y, fill_width.max(2.0), track.height()),
                    if !enabled {
                        theme.text_disabled
                    } else if response.hovered || response.dragged {
                        theme.accent_hovered
                    } else {
                        theme.accent
                    },
                    CornerRadius::uniform(2.0),
                );
            }
            painter.circle(
                Point::new(thumb_x, center_y),
                6.0,
                if !enabled {
                    theme.text_disabled
                } else if response.hovered || response.dragged {
                    theme.text
                } else {
                    Color::WHITE
                },
            );
        }
        if enabled && (response.hovered || response.dragged) {
            self.ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        response.id = id;
        response
    }

    pub fn drag_value_f32(
        &mut self,
        id: impl Into<Id>,
        value: &mut f32,
        options: DragValueOptions,
    ) -> Response {
        let theme = self.theme().clone();
        let rect = self.allocate(Size::new(theme.drag_value_width, theme.item_height));
        self.drag_value_f32_in(id, rect, value, options)
    }

    pub fn drag_value_f32_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        value: &mut f32,
        options: DragValueOptions,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let (min, max) = options.bounds(f32::MIN * 0.5, f32::MAX * 0.5);
        let mut response = self.ctx.snapshot.response(id);
        let active = self.ctx.memory.active == Some(id)
            || response.dragged
            || response.changed;
        if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
            if active {
                *value = widget.value_f32.clamp(min, max);
                widget.value_f32 = *value;
            } else {
                widget.value_f32 = value.clamp(min, max);
            }
        } else {
            let mut widget = crate::memory::WidgetMemory::default();
            widget.value_f32 = value.clamp(min, max);
            self.ctx.memory.widgets.insert(id, widget);
        }
        self.ctx.register_hit(
            id,
            rect,
            true,
            WidgetKind::DragValue {
                speed: options.speed,
                min,
                max,
                number: DragNumber::F32,
            },
        );
        let text = format!("{:.*}", options.decimals as usize, *value);
        self.draw_drag_value(rect, &text, &response, &theme);
        response.id = id;
        response
    }

    pub fn drag_value_i32(
        &mut self,
        id: impl Into<Id>,
        value: &mut i32,
        options: DragValueOptions,
    ) -> Response {
        let theme = self.theme().clone();
        let rect = self.allocate(Size::new(theme.drag_value_width, theme.item_height));
        self.drag_value_i32_in(id, rect, value, options)
    }

    pub fn drag_value_i32_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        value: &mut i32,
        options: DragValueOptions,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let (min, max) = options.bounds(i32::MIN as f32, i32::MAX as f32);
        let mut response = self.ctx.snapshot.response(id);
        let active = self.ctx.memory.active == Some(id)
            || response.dragged
            || response.changed;
        if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
            if active {
                *value = widget.value_i32.clamp(min as i32, max as i32);
                widget.value_i32 = *value;
            } else {
                widget.value_i32 = (*value).clamp(min as i32, max as i32);
            }
        } else {
            let mut widget = crate::memory::WidgetMemory::default();
            widget.value_i32 = *value;
            self.ctx.memory.widgets.insert(id, widget);
        }
        self.ctx.register_hit(
            id,
            rect,
            true,
            WidgetKind::DragValue {
                speed: options.speed,
                min,
                max,
                number: DragNumber::I32,
            },
        );
        let text = format!("{}", *value);
        self.draw_drag_value(rect, &text, &response, &theme);
        response.id = id;
        response
    }

    pub fn drag_value_u32(
        &mut self,
        id: impl Into<Id>,
        value: &mut u32,
        options: DragValueOptions,
    ) -> Response {
        let theme = self.theme().clone();
        let rect = self.allocate(Size::new(theme.drag_value_width, theme.item_height));
        self.drag_value_u32_in(id, rect, value, options)
    }

    pub fn drag_value_u32_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        value: &mut u32,
        options: DragValueOptions,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let (min, max) = options.bounds(0.0, u32::MAX as f32);
        let mut response = self.ctx.snapshot.response(id);
        let active = self.ctx.memory.active == Some(id)
            || response.dragged
            || response.changed;
        if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
            if active {
                *value = widget.value_u32.clamp(min.max(0.0) as u32, max.max(0.0) as u32);
                widget.value_u32 = *value;
            } else {
                widget.value_u32 = *value;
            }
        } else {
            let mut widget = crate::memory::WidgetMemory::default();
            widget.value_u32 = *value;
            self.ctx.memory.widgets.insert(id, widget);
        }
        self.ctx.register_hit(
            id,
            rect,
            true,
            WidgetKind::DragValue {
                speed: options.speed,
                min: min.max(0.0),
                max: max.max(0.0),
                number: DragNumber::U32,
            },
        );
        let text = format!("{}", *value);
        self.draw_drag_value(rect, &text, &response, &theme);
        response.id = id;
        response
    }

    fn draw_drag_value(
        &mut self,
        rect: Rect,
        text: &str,
        response: &Response,
        theme: &Theme,
    ) {
        let fill = if response.pressed || response.dragged {
            theme.widget_active
        } else if response.hovered {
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
                border: Some(Stroke::new(theme.border_width, theme.border)),
                shadow: None,
            });
        }
        let style = theme.text_style(theme.font_size);
        let size = self.measure_text(text, &style);
        self.push_clip(rect.inset(1.0));
        self.draw_text_at(
            text,
            Point::new(
                rect.min.x + theme.padding_x,
                rect.min.y + (rect.height() - size.height).max(0.0) * 0.5,
            ),
            &style,
        );
        self.pop_clip();
        if response.hovered || response.dragged {
            self.ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
    }

    pub fn selectable_label(
        &mut self,
        id: impl Into<Id>,
        label: &str,
        selected: bool,
    ) -> Response {
        let theme = self.theme().clone();
        let style = theme.text_style(theme.font_size);
        let text = self.measure_text(label, &style);
        let rect = self.allocate(Size::new(
            (text.width + theme.padding_x * 2.0).max(20.0),
            theme.item_height,
        ));
        self.selectable_label_in(id, rect, label, selected)
    }

    pub fn selectable_label_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        label: &str,
        selected: bool,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let mut response = self.ctx.snapshot.response(id);
        self.ctx.register_hit(id, rect, true, WidgetKind::Selectable);
        let fill = if selected {
            theme.selection
        } else if response.hovered {
            theme.widget_hovered
        } else {
            Color::TRANSPARENT
        };
        if !fill.is_transparent() {
            self.ctx.painter().rounded_rect(
                rect,
                fill,
                CornerRadius::uniform(theme.corner_radius),
            );
        }
        let style = theme.text_style(theme.font_size);
        let text = self.measure_text(label, &style);
        self.push_clip(rect);
        self.draw_text_at(
            label,
            Point::new(
                rect.min.x + theme.padding_x,
                rect.min.y + (rect.height() - text.height).max(0.0) * 0.5,
            ),
            &style,
        );
        self.pop_clip();
        if response.hovered {
            self.ctx.set_cursor_icon(CursorIcon::Pointer);
        }
        response.id = id;
        response
    }

    pub fn collapsing_header(
        &mut self,
        id: impl Into<Id>,
        label: &str,
        default_open: bool,
    ) -> bool {
        let (open, _) = self.collapsing_header_response(id, label, default_open);
        open
    }

    pub fn collapsing_header_response(
        &mut self,
        id: impl Into<Id>,
        label: &str,
        default_open: bool,
    ) -> (bool, Response) {
        let id = id.into();
        let theme = self.theme().clone();
        let style = theme.heading_style();
        let text = self.measure_text(label, &style);
        let rect = self.allocate(Size::new(
            self.layout.rect.width().max(text.width + 24.0),
            theme.item_height,
        ));
        self.collapsing_header_in(id, rect, label, default_open)
    }

    pub fn collapsing_header_in(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        label: &str,
        default_open: bool,
    ) -> (bool, Response) {
        let id = id.into();
        let theme = self.theme().clone();
        let mut response = self.ctx.snapshot.response(id);
        self.ctx
            .register_hit(id, rect, true, WidgetKind::CollapsingHeader);
        let open = if let Some(widget) = self.ctx.memory.widgets.get_mut(&id) {
            if widget.collapsed && default_open && !widget.checked {
                // First use keeps the requested default; `checked` records initialization.
                widget.collapsed = false;
                widget.checked = true;
            } else if !widget.checked {
                widget.collapsed = !default_open;
                widget.checked = true;
            }
            !widget.collapsed
        } else {
            let mut widget = crate::memory::WidgetMemory::default();
            widget.collapsed = !default_open;
            widget.checked = true;
            self.ctx.memory.widgets.insert(id, widget);
            default_open
        };
        if response.hovered {
            self.ctx
                .painter()
                .rounded_rect(rect, theme.widget_hovered, CornerRadius::uniform(theme.corner_radius));
        }
        let arrow_center = Point::new(rect.min.x + 10.0, rect.center().y);
        let color = theme.text_muted;
        {
            let mut painter = self.ctx.painter();
            if open {
                painter.line(
                    Point::new(arrow_center.x - 4.0, arrow_center.y - 2.0),
                    Point::new(arrow_center.x, arrow_center.y + 3.0),
                    1.5,
                    color,
                );
                painter.line(
                    Point::new(arrow_center.x, arrow_center.y + 3.0),
                    Point::new(arrow_center.x + 4.0, arrow_center.y - 2.0),
                    1.5,
                    color,
                );
            } else {
                painter.line(
                    Point::new(arrow_center.x - 2.0, arrow_center.y - 4.0),
                    Point::new(arrow_center.x + 3.0, arrow_center.y),
                    1.5,
                    color,
                );
                painter.line(
                    Point::new(arrow_center.x + 3.0, arrow_center.y),
                    Point::new(arrow_center.x - 2.0, arrow_center.y + 4.0),
                    1.5,
                    color,
                );
            }
        }
        let style = theme.heading_style();
        let text = self.measure_text(label, &style);
        self.draw_text_at(
            label,
            Point::new(
                rect.min.x + 22.0,
                rect.min.y + (rect.height() - text.height).max(0.0) * 0.5,
            ),
            &style,
        );
        if response.hovered {
            self.ctx.set_cursor_icon(CursorIcon::Pointer);
        }
        response.id = id;
        (open, response)
    }

    pub fn progress_bar(&mut self, value: f32, text: Option<&str>) {
        let theme = self.theme().clone();
        let rect = self.allocate(Size::new(
            self.layout.rect.width().max(40.0),
            theme.progress_height,
        ));
        self.progress_bar_in(rect, value, text);
    }

    pub fn progress_bar_in(&mut self, rect: Rect, value: f32, text: Option<&str>) {
        let theme = self.theme().clone();
        let t = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        {
            let mut painter = self.ctx.painter();
            painter.rounded_rect(
                rect,
                theme.progress_track,
                CornerRadius::uniform(theme.corner_radius),
            );
            if t > 0.0 {
                let width = rect.width() * t;
                if width >= 1.0 {
                    painter.rounded_rect(
                        Rect::new(rect.min.x, rect.min.y, width, rect.height()),
                        theme.progress_fill,
                        CornerRadius::uniform(theme.corner_radius),
                    );
                }
            }
        }
        if let Some(text) = text
            && !text.is_empty()
        {
            let style = theme.small_text_style().color(theme.text);
            let size = self.measure_text(text, &style);
            let pos = Point::new(
                rect.min.x + (rect.width() - size.width).max(0.0) * 0.5,
                rect.min.y + (rect.height() - size.height).max(0.0) * 0.5,
            );
            self.push_clip(rect);
            self.draw_text_at(text, pos, &style);
            self.pop_clip();
        }
    }

    pub fn image(
        &mut self,
        rect: Rect,
        texture: crate::TextureId,
        uv: Rect,
        tint: Color,
    ) {
        self.ctx.painter().image(rect, texture, uv, tint);
    }

    pub fn drag_handle(
        &mut self,
        id: impl Into<Id>,
        rect: Rect,
        label: &str,
        payload: u64,
    ) -> Response {
        let id = id.into();
        let theme = self.theme().clone();
        let mut response = self.ctx.snapshot.response(id);
        self.ctx
            .register_hit(id, rect, true, WidgetKind::DragHandle { payload });
        let style = theme.text_style(theme.font_size);
        let size = self.measure_text(label, &style);
        let fill = if response.dragged {
            theme.widget_active
        } else if response.hovered {
            theme.widget_hovered
        } else {
            theme.widget_bg
        };
        self.ctx
            .painter()
            .rounded_rect(rect, fill, CornerRadius::uniform(theme.corner_radius));
        self.draw_text_at(
            label,
            Point::new(
                rect.min.x + theme.padding_x,
                rect.min.y + (rect.height() - size.height).max(0.0) * 0.5,
            ),
            &style,
        );
        if response.hovered {
            self.ctx.set_cursor_icon(CursorIcon::Grabbing);
        }
        response.id = id;
        response
    }

    pub fn drag_payload(&self) -> Option<u64> {
        self.ctx.memory.drag_payload
    }

    pub fn drop_target(&self, rect: Rect) -> bool {
        self.drag_payload().is_some() && rect.contains(self.ctx.snapshot.pointer)
    }

    pub fn drag_ghost(&mut self, label: &str) {
        let Some(payload) = self.drag_payload() else {
            return;
        };
        let _ = payload;
        let theme = self.theme().clone();
        let style = theme.small_text_style().color(theme.text);
        let size = self.measure_text(label, &style);
        let pos = self.ctx.snapshot.pointer + Vec2::new(12.0, 12.0);
        let rect = Rect::from_min_size(
            pos,
            Size::new(size.width + theme.padding_x * 2.0, size.height + 6.0),
        );
        let previous = self.layer_order();
        self.layer(crate::context::TOOLTIP_LAYER);
        self.ctx
            .painter()
            .rounded_rect(rect, theme.popup, CornerRadius::uniform(theme.corner_radius));
        self.draw_text_at(
            label,
            Point::new(rect.min.x + theme.padding_x, rect.min.y + 3.0),
            &style,
        );
        self.layer(previous);
    }
}

#[allow(dead_code)]
fn _unused(_: TextStyle, _: Vec2) {}
