use serde::{Deserialize, Serialize};

use crate::{Color, FontId, FontWeight};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    pub panel: Color,
    pub window: Color,
    pub popup: Color,
    pub overlay: Color,
    pub widget_bg: Color,
    pub widget_hovered: Color,
    pub widget_active: Color,
    pub widget_disabled: Color,
    pub text: Color,
    pub text_muted: Color,
    pub text_disabled: Color,
    pub accent: Color,
    pub accent_hovered: Color,
    pub border: Color,
    pub border_focused: Color,
    pub selection: Color,
    pub scrollbar_track: Color,
    pub scrollbar_thumb: Color,
    pub shadow: Color,
    pub progress_track: Color,
    pub progress_fill: Color,
    pub tooltip_bg: Color,
    pub modal_dim: Color,
    pub corner_radius: f32,
    pub border_width: f32,
    pub padding_x: f32,
    pub padding_y: f32,
    pub spacing: f32,
    pub item_height: f32,
    pub widget_min_width: f32,
    pub slider_width: f32,
    pub drag_value_width: f32,
    pub text_edit_width: f32,
    pub checkbox_size: f32,
    pub scrollbar_width: f32,
    pub font_size: f32,
    pub heading_size: f32,
    pub small_size: f32,
    pub font: FontId,
    pub mono_font: FontId,
    pub text_weight: FontWeight,
    pub heading_weight: FontWeight,
    pub tooltip_delay: f32,
    pub tooltip_padding: f32,
    pub tooltip_max_width: f32,
    pub modal_width: f32,
    pub modal_padding: f32,
    pub combo_max_height: f32,
    pub progress_height: f32,
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            panel: Color::from_rgba8(24, 27, 33, 245),
            window: Color::from_rgba8(20, 22, 27, 240),
            popup: Color::from_rgba8(32, 36, 43, 250),
            overlay: Color::from_rgba8(0, 0, 0, 160),
            widget_bg: Color::from_rgba8(45, 50, 60, 255),
            widget_hovered: Color::from_rgba8(62, 69, 82, 255),
            widget_active: Color::from_rgba8(78, 87, 103, 255),
            widget_disabled: Color::from_rgba8(36, 39, 46, 200),
            text: Color::from_rgba8(236, 239, 244, 255),
            text_muted: Color::from_rgba8(166, 173, 186, 255),
            text_disabled: Color::from_rgba8(106, 112, 124, 255),
            accent: Color::from_rgba8(74, 144, 226, 255),
            accent_hovered: Color::from_rgba8(96, 164, 242, 255),
            border: Color::from_rgba8(72, 78, 90, 255),
            border_focused: Color::from_rgba8(96, 164, 242, 255),
            selection: Color::from_rgba8(70, 120, 195, 150),
            scrollbar_track: Color::from_rgba8(36, 40, 48, 180),
            scrollbar_thumb: Color::from_rgba8(92, 100, 116, 255),
            shadow: Color::from_rgba8(0, 0, 0, 120),
            progress_track: Color::from_rgba8(42, 47, 57, 255),
            progress_fill: Color::from_rgba8(74, 144, 226, 255),
            tooltip_bg: Color::from_rgba8(18, 20, 25, 248),
            modal_dim: Color::from_rgba8(0, 0, 0, 140),
            corner_radius: 4.0,
            border_width: 1.0,
            padding_x: 8.0,
            padding_y: 5.0,
            spacing: 6.0,
            item_height: 28.0,
            widget_min_width: 64.0,
            slider_width: 180.0,
            drag_value_width: 96.0,
            text_edit_width: 180.0,
            checkbox_size: 16.0,
            scrollbar_width: 8.0,
            font_size: 14.0,
            heading_size: 16.0,
            small_size: 12.0,
            font: FontId::SANS,
            mono_font: FontId::MONO,
            text_weight: FontWeight::Regular,
            heading_weight: FontWeight::Bold,
            tooltip_delay: 0.45,
            tooltip_padding: 6.0,
            tooltip_max_width: 320.0,
            modal_width: 360.0,
            modal_padding: 14.0,
            combo_max_height: 200.0,
            progress_height: 18.0,
        }
    }

    pub fn text_style(&self, size: f32) -> crate::TextStyle {
        crate::TextStyle::new(size)
            .font(self.font)
            .weight(self.text_weight)
            .color(self.text)
    }

    pub fn small_text_style(&self) -> crate::TextStyle {
        crate::TextStyle::new(self.small_size)
            .font(self.font)
            .weight(self.text_weight)
            .color(self.text_muted)
    }

    pub fn heading_style(&self) -> crate::TextStyle {
        crate::TextStyle::new(self.heading_size)
            .font(self.font)
            .weight(self.heading_weight)
            .color(self.text)
    }
}
