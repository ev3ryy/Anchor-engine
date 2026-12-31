//! Game HUD owner: interaction pass, paint-list assembly for `Project::update`, script commands
//! and `post_physics`, pause freeze, and the script snapshot installed before Lua runs.

use std::path::PathBuf;

use scene::AssetId;

use crate::hud_images::{HudFonts, HudImages};
use crate::Mode;

pub(crate) struct GameHud {
    ctx: ui::Context,
    images: HudImages,
    fonts: HudFonts,
    script_snapshot: script::UiSnapshot,
    frame_active: bool,
    surface_px: [u32; 2],
    pixels_per_point: f32,
    last_capture: ui::Capture,
    scratch_text: String,
    default_pointer_mode: ui::PointerMode,
    status: Option<String>,
}

impl GameHud {
    pub(crate) fn new(mode: Mode) -> Self {
        let pointer_mode = match mode {
            Mode::Game | Mode::Server => ui::PointerMode::Captured,
            Mode::Editor => ui::PointerMode::Free,
        };
        let ctx = ui::Context::new().with_pointer_mode(pointer_mode);
        Self {
            ctx,
            images: HudImages::new(),
            fonts: HudFonts::new(),
            script_snapshot: script::UiSnapshot::default(),
            frame_active: false,
            surface_px: [0, 0],
            pixels_per_point: 1.0,
            last_capture: ui::Capture::default(),
            scratch_text: String::new(),
            default_pointer_mode: pointer_mode,
            status: None,
        }
    }

    /// Play/Stop and scene changes clear widget memory, text layout caches and HUD images. Fonts
    /// and the glyph atlas stay resident in the text engine.
    pub(crate) fn reset(&mut self) {
        self.ctx.reset();
        self.ctx.text_mut().clear_layout_cache();
        self.ctx.set_pointer_mode(self.default_pointer_mode);
        self.images.reset();
        self.script_snapshot.clear();
        self.frame_active = false;
        self.last_capture = ui::Capture::default();
        self.scratch_text.clear();
    }

    pub(crate) fn set_asset_roots(&mut self, roots: Vec<PathBuf>) {
        self.images.set_roots(roots.clone());
        self.fonts.set_roots(roots);
    }

    pub(crate) fn begin_frame(
        &mut self,
        input: &ui::InputState,
        size_px: [u32; 2],
        pixels_per_point: f32,
    ) -> bool {
        if size_px[0] == 0 || size_px[1] == 0 {
            self.frame_active = false;
            return false;
        }
        self.surface_px = size_px;
        self.pixels_per_point = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };
        self.ctx
            .begin_frame(input, size_px, self.pixels_per_point);
        self.frame_active = true;
        self.last_capture = self.ctx.output().capture;
        self.fill_script_snapshot();
        true
    }

    /// Keeps the last built paint list while paused and re-tessellates it if the target resized.
    pub(crate) fn pause_frame(&mut self, size_px: [u32; 2], pixels_per_point: f32) {
        if !self.frame_active || size_px[0] == 0 || size_px[1] == 0 {
            return;
        }
        let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
            pixels_per_point
        } else {
            1.0
        };
        if size_px != self.surface_px || (ppp - self.pixels_per_point).abs() > f32::EPSILON {
            self.surface_px = size_px;
            self.pixels_per_point = ppp;
            self.ctx.resize_preserving_paint(size_px, ppp);
        }
        self.ctx.output_mut().textures.clear();
    }

    pub(crate) fn frame_active(&self) -> bool {
        self.frame_active
    }

    pub(crate) fn ui(&mut self) -> ui::Ui<'_> {
        let mut ui = self.ctx.ui_continue();
        ui.layer(0);
        ui
    }

    pub(crate) fn output(&self) -> &ui::UiOutput {
        self.ctx.output()
    }

    pub(crate) fn surface_px(&self) -> [u32; 2] {
        self.surface_px
    }

    pub(crate) fn pixels_per_point(&self) -> f32 {
        self.pixels_per_point
    }

    pub(crate) fn externals(&self) -> &[render::UiExternal] {
        self.images.externals()
    }

    pub(crate) fn capture(&self) -> ui::Capture {
        self.last_capture
    }

    pub(crate) fn pointer_mode(&self) -> ui::PointerMode {
        self.ctx.pointer_mode()
    }

    pub(crate) fn script_snapshot(&self) -> &script::UiSnapshot {
        &self.script_snapshot
    }

    pub(crate) fn take_status(&mut self) -> Option<String> {
        self.images
            .take_status()
            .or_else(|| self.fonts.take_status())
            .or_else(|| self.status.take())
    }

    pub(crate) fn replay_frame(
        &mut self,
        frame: &script::UiCommandFrame,
        render: Option<&mut render::Context>,
    ) {
        let Self {
            ctx,
            images,
            fonts,
            scratch_text,
            ..
        } = self;
        let mut ui = ctx.ui_continue();
        ui.layer(0);
        replay_commands(&mut ui, images, fonts, scratch_text, frame, render);
    }

    pub(crate) fn finish_frame(
        &mut self,
        projection: Option<ui::WorldProjection>,
    ) -> &ui::UiOutput {
        self.ctx.set_world_projection(projection);
        let ui = self.ctx.ui_continue();
        let _ = ui.end();
        self.ctx.output()
    }

    fn fill_script_snapshot(&mut self) {
        let snapshot = self.ctx.snapshot();
        let out = self.ctx.output();
        let size = self.ctx.logical_size();
        self.script_snapshot.clear();
        self.script_snapshot.logical_width = size.width;
        self.script_snapshot.logical_height = size.height;
        self.script_snapshot.pointer_x = snapshot.pointer.x;
        self.script_snapshot.pointer_y = snapshot.pointer.y;
        self.script_snapshot.pointer_over_ui = snapshot.pointer_over_ui;
        self.script_snapshot.pointer_down = snapshot.pointer_down;
        self.script_snapshot.scroll_consumed = snapshot.scroll_consumed;
        self.script_snapshot.capture_pointer = out.capture.pointer;
        self.script_snapshot.capture_keyboard = out.capture.keyboard;
        self.script_snapshot.duplicate_ids = snapshot.duplicate_ids;
        for record in &snapshot.records {
            self.script_snapshot.widgets.push(script::UiWidgetSnapshot {
                id: record.id.value(),
                flags: script::UiWidgetFlags {
                    clicked: record.clicked,
                    hovered: record.hovered,
                    pressed: record.pressed,
                    released: record.released,
                    dragged: record.dragged,
                    changed: record.changed,
                    focused: record.focused,
                    secondary_clicked: record.secondary_clicked,
                },
                value_f32: record.value_f32,
                value_i32: record.value_i32,
                value_u32: record.value_u32,
                checked: record.checked,
                text: record.text.clone(),
            });
        }
        self.script_snapshot
            .widgets
            .sort_by_key(|widget| widget.id);
    }
}

pub(crate) fn replay_commands(
    ui: &mut ui::Ui<'_>,
    images: &mut HudImages,
    fonts: &mut HudFonts,
    scratch_text: &mut String,
    frame: &script::UiCommandFrame,
    mut render: Option<&mut render::Context>,
) {
    images.begin_frame(ui, render.as_deref_mut());
    for command in frame.commands.iter() {
        match command {
            script::UiCommand::Rect {
                rect,
                color,
                radius,
                border_width,
                border_color,
                shadow_blur,
                shadow_offset,
                shadow_color,
            } => {
                let fill = to_color(*color);
                let border = (*border_width > 0.0).then(|| {
                    ui::Stroke::new(*border_width, to_color(*border_color))
                });
                let shadow = (*shadow_blur > 0.0
                    || shadow_offset[0] != 0.0
                    || shadow_offset[1] != 0.0
                    || shadow_color[3] > 0.0)
                    .then(|| {
                        ui::Shadow::new(
                            to_color(*shadow_color),
                            *shadow_blur,
                            ui::Vec2::new(shadow_offset[0], shadow_offset[1]),
                        )
                    });
                ui.painter().rect(ui::RectShape {
                    rect: to_rect(*rect),
                    corner_radius: ui::CornerRadius::new(radius[0], radius[1], radius[2], radius[3]),
                    fill: Some(fill),
                    border,
                    shadow,
                });
            }
            script::UiCommand::Line {
                from,
                to,
                width,
                color: line_color,
            } => {
                ui.painter().line(
                    ui::Point::new(from[0], from[1]),
                    ui::Point::new(to[0], to[1]),
                    *width,
                    to_color(*line_color),
                );
            }
            script::UiCommand::Polyline {
                points,
                width,
                color: line_color,
            } => {
                let converted: Vec<ui::Point> = points
                    .iter()
                    .map(|point| ui::Point::new(point[0], point[1]))
                    .collect();
                ui.painter().polyline(&converted, *width, to_color(*line_color));
            }
            script::UiCommand::Image {
                asset,
                rect: image_rect,
                uv,
                tint,
                nearest,
                slice,
            } => {
                let texture = images.resolve(*asset, ui, render.as_deref_mut());
                let sampler = if *nearest {
                    ui::Sampler::NearestClamp
                } else {
                    ui::Sampler::LinearClamp
                };
                let dest = to_rect(*image_rect);
                let uv_rect = ui::Rect::new(uv[0], uv[1], uv[2] - uv[0], uv[3] - uv[1]);
                let tint = to_color(*tint);
                let slice = [slice[0], slice[1], slice[2], slice[3]];
                let has_slice = slice.iter().any(|value| *value > 0.0);
                if has_slice && texture != ui::TextureId::MISSING {
                    let dimensions = crate::hud_images::image_dimensions(images, *asset);
                    draw_slice(
                        ui,
                        dest,
                        texture,
                        uv_rect,
                        dimensions,
                        slice,
                        tint,
                        sampler,
                    );
                } else {
                    ui.painter()
                        .image_ext(dest, texture, uv_rect, tint, sampler, false);
                }
            }
            script::UiCommand::Text {
                text,
                pos,
                size,
                color: text_color,
                font,
                weight,
                align,
                wrap_width,
                outline,
                shadow,
            } => {
                let style = script_text_style(
                    *size,
                    *text_color,
                    *font,
                    *weight,
                    *align,
                    *wrap_width,
                    *outline,
                    *shadow,
                    ui,
                    fonts,
                );
                ui.draw_text_at(
                    frame.text(*text),
                    ui::Point::new(pos[0], pos[1]),
                    &style,
                );
            }
            script::UiCommand::WorldText {
                text,
                position,
                size,
                color: text_color,
                font,
                weight,
                align,
                wrap_width,
                outline,
                shadow,
                marker,
            } => {
                let style = script_text_style(
                    *size,
                    *text_color,
                    *font,
                    *weight,
                    *align,
                    *wrap_width,
                    *outline,
                    *shadow,
                    ui,
                    fonts,
                );
                ui.world_text(
                    *position,
                    frame.text(*text),
                    &style,
                    script_marker_options(*marker),
                );
            }
            script::UiCommand::WorldRect {
                position,
                size,
                color: rect_color,
                radius,
                border_width,
                border_color,
                shadow_blur,
                shadow_offset,
                shadow_color,
                marker,
            } => {
                let fill = Some(to_color(*rect_color));
                let border = (*border_width > 0.0).then(|| {
                    ui::Stroke::new(*border_width, to_color(*border_color))
                });
                let shadow = (*shadow_blur > 0.0
                    || shadow_offset[0] != 0.0
                    || shadow_offset[1] != 0.0
                    || shadow_color[3] > 0.0)
                    .then(|| {
                        ui::Shadow::new(
                            to_color(*shadow_color),
                            *shadow_blur,
                            ui::Vec2::new(shadow_offset[0], shadow_offset[1]),
                        )
                    });
                ui.world_rect(
                    *position,
                    ui::WorldRectStyle {
                        size: ui::Size::new(size[0], size[1]),
                        corner_radius: ui::CornerRadius::new(
                            radius[0], radius[1], radius[2], radius[3],
                        ),
                        fill,
                        border,
                        shadow,
                    },
                    script_marker_options(*marker),
                );
            }
            script::UiCommand::Button {
                id,
                rect: button_rect,
                label,
                enabled,
            } => {
                let _ = ui.button_with(
                    ui::Id::from_u64(*id),
                    to_rect(*button_rect),
                    frame.text(*label),
                    *enabled,
                );
            }
            script::UiCommand::Checkbox {
                id,
                rect: check_rect,
                label,
                checked,
                enabled,
            } => {
                let mut value = *checked;
                let _ = ui.checkbox_with(
                    ui::Id::from_u64(*id),
                    to_rect(*check_rect),
                    frame.text(*label),
                    &mut value,
                    *enabled,
                );
            }
            script::UiCommand::Slider {
                id,
                rect: slider_rect,
                value,
                min,
                max,
                enabled,
            } => {
                let mut current = *value;
                let _ = ui.slider_with(
                    ui::Id::from_u64(*id),
                    to_rect(*slider_rect),
                    &mut current,
                    *min,
                    *max,
                    *enabled,
                );
            }
            script::UiCommand::TextInput {
                id,
                rect: input_rect,
                text,
                placeholder,
                max_length,
                enabled,
            } => {
                scratch_text.clear();
                scratch_text.push_str(frame.text(*text));
                let options = ui::TextEditOptions::new()
                    .placeholder(frame.text(*placeholder))
                    .max_chars((*max_length).max(1) as usize)
                    .enabled(*enabled);
                let _ = ui.text_edit_in(
                    ui::Id::from_u64(*id),
                    to_rect(*input_rect),
                    scratch_text,
                    &options,
                );
            }
            script::UiCommand::Focus { id } => ui.focus(ui::Id::from_u64(*id)),
            script::UiCommand::ReleaseFocus => ui.release_focus(),
            script::UiCommand::SetPointerMode { mode } => {
                ui.set_pointer_mode(match mode {
                    script::UiPointerMode::Captured => ui::PointerMode::Captured,
                    script::UiPointerMode::Free => ui::PointerMode::Free,
                });
            }
            script::UiCommand::Layer { order, .. } => ui.layer(*order),
            script::UiCommand::PushClip { rect: clip_rect } => {
                ui.push_clip(to_rect(*clip_rect));
            }
            script::UiCommand::PopClip => ui.pop_clip(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn script_text_style(
    size: f32,
    text_color: [f32; 4],
    font: Option<AssetId>,
    weight: script::UiWeight,
    align: script::UiAlign,
    wrap_width: Option<f32>,
    outline: Option<script::UiOutline>,
    shadow: Option<script::UiTextShadow>,
    ui: &mut ui::Ui<'_>,
    fonts: &mut HudFonts,
) -> ui::TextStyle {
    let mut style = ui::TextStyle::new(size)
        .color(to_color(text_color))
        .weight(match weight {
            script::UiWeight::Regular => ui::FontWeight::Regular,
            script::UiWeight::Medium => ui::FontWeight::Medium,
            script::UiWeight::Bold => ui::FontWeight::Bold,
        })
        .align(match align {
            script::UiAlign::Left => ui::TextAlign::Left,
            script::UiAlign::Center => ui::TextAlign::Center,
            script::UiAlign::Right => ui::TextAlign::Right,
        });
    if let Some(font_asset) = font {
        style = style.font(fonts.resolve(font_asset, ui));
    }
    if let Some(width) = wrap_width {
        style = style.wrap_width(width);
    }
    if let Some(outline) = outline {
        style = style.outline(ui::TextOutline::new(outline.width, to_color(outline.color)));
    }
    if let Some(shadow) = shadow {
        style = style.shadow(ui::TextShadow::new(
            to_color(shadow.color),
            ui::Vec2::new(shadow.offset[0], shadow.offset[1]),
        ));
    }
    style
}

fn script_marker_options(marker: script::UiWorldMarkerOptions) -> ui::WorldMarkerOptions {
    ui::WorldMarkerOptions {
        offset: ui::Vec2::new(marker.offset[0], marker.offset[1]),
        clamp: marker.clamp,
        margin: marker.margin,
        opacity: 1.0,
        sort_by_depth: marker.sort_by_depth,
        fade_distance: marker.fade_distance,
    }
}

fn to_rect(value: [f32; 4]) -> ui::Rect {
    ui::Rect::new(value[0], value[1], value[2], value[3])
}

fn to_color(value: [f32; 4]) -> ui::Color {
    let clamp = |channel: f32| {
        if channel.is_finite() {
            channel.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    ui::Color::new(
        clamp(value[0]),
        clamp(value[1]),
        clamp(value[2]),
        clamp(value[3]),
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_slice(
    ui: &mut ui::Ui<'_>,
    dest: ui::Rect,
    texture: ui::TextureId,
    uv: ui::Rect,
    dimensions: [u32; 2],
    slice: [f32; 4],
    tint: ui::Color,
    sampler: ui::Sampler,
) {
    let source_w = dimensions[0].max(1) as f32;
    let source_h = dimensions[1].max(1) as f32;
    let mut left = (slice[0].max(0.0) / source_w).min(1.0);
    let mut top = (slice[1].max(0.0) / source_h).min(1.0);
    let mut right = (slice[2].max(0.0) / source_w).min(1.0);
    let mut bottom = (slice[3].max(0.0) / source_h).min(1.0);
    if left + right > 1.0 {
        let scale = 1.0 / (left + right);
        left *= scale;
        right *= scale;
    }
    if top + bottom > 1.0 {
        let scale = 1.0 / (top + bottom);
        top *= scale;
        bottom *= scale;
    }
    let u0 = uv.min.x;
    let v0 = uv.min.y;
    let u1 = uv.max.x;
    let v1 = uv.max.y;
    let us = [u0, u0 + (u1 - u0) * left, u1 - (u1 - u0) * right, u1];
    let vs = [v0, v0 + (v1 - v0) * top, v1 - (v1 - v0) * bottom, v1];
    let xs = [
        dest.min.x,
        dest.min.x + dest.width() * left,
        dest.max.x - dest.width() * right,
        dest.max.x,
    ];
    let ys = [
        dest.min.y,
        dest.min.y + dest.height() * top,
        dest.max.y - dest.height() * bottom,
        dest.max.y,
    ];
    for row in 0..3 {
        if ys[row + 1] <= ys[row] {
            continue;
        }
        for column in 0..3 {
            if xs[column + 1] <= xs[column] {
                continue;
            }
            let dest_rect = ui::Rect::from_min_max(
                ui::Point::new(xs[column], ys[row]),
                ui::Point::new(xs[column + 1], ys[row + 1]),
            );
            let uv_rect = ui::Rect::from_min_max(
                ui::Point::new(us[column], vs[row]),
                ui::Point::new(us[column + 1], vs[row + 1]),
            );
            ui.painter()
                .image_ext(dest_rect, texture, uv_rect, tint, sampler, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::{Event, InputState, MouseButton, Rect};

    fn button_frame(hud: &mut GameHud, input: &InputState, id: &str, clicked: &mut bool) {
        hud.begin_frame(input, [400, 300], 1.0);
        let mut ui = hud.ui();
        let response = ui.button_with(
            ui::Id::from_str(id),
            Rect::new(20.0, 20.0, 120.0, 32.0),
            "Play",
            true,
        );
        *clicked = response.clicked;
        let _ = ui.end();
    }

    #[test]
    fn button_click_needs_two_frames_and_captures_pointer() {
        let mut hud = GameHud::new(Mode::Game);
        let mut input = InputState::new();
        let mut clicked = false;
        button_frame(&mut hud, &input, "play", &mut clicked);
        assert!(!hud.capture().pointer);
        assert!(!clicked);
        input.end_frame();

        input.set_cursor_points(40.0, 35.0);
        input.feed(Event::PointerButton {
            button: MouseButton::Left,
            pressed: true,
            repeat: false,
        });
        button_frame(&mut hud, &input, "play", &mut clicked);
        assert!(!clicked);
        assert!(hud.capture().pointer);
        let snapshot = hud.script_snapshot();
        let id = script::hash_ui_id("play");
        assert!(snapshot.hovered(id));
        assert!(!snapshot.clicked(id));
        input.end_frame();

        input.feed(Event::PointerButton {
            button: MouseButton::Left,
            pressed: false,
            repeat: false,
        });
        button_frame(&mut hud, &input, "play", &mut clicked);
        assert!(clicked);
        assert!(hud.script_snapshot().clicked(script::hash_ui_id("play")));
        let _ = &mut hud;
    }

    #[test]
    fn reset_clears_widget_memory_and_hits() {
        let mut hud = GameHud::new(Mode::Game);
        let mut input = InputState::new();
        let mut clicked = false;
        button_frame(&mut hud, &input, "play", &mut clicked);
        input.end_frame();
        input.set_cursor_points(40.0, 35.0);
        input.feed(Event::PointerButton {
            button: MouseButton::Left,
            pressed: true,
            repeat: false,
        });
        hud.begin_frame(&input, [400, 300], 1.0);
        assert!(hud.capture().pointer);
        let _ = hud.ui().end();
        hud.reset();
        assert!(!hud.frame_active());
        input.end_frame();
        button_frame(&mut hud, &input, "play", &mut clicked);
        assert!(!hud.capture().pointer);
    }

    #[test]
    fn pause_preserves_paint_and_resizes_target() {
        let mut hud = GameHud::new(Mode::Game);
        let input = InputState::new();
        hud.begin_frame(&input, [400, 300], 1.0);
        let mut ui = hud.ui();
        ui.painter().fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), ui::Color::WHITE);
        let _ = ui.end();
        assert_eq!(hud.output().paint.size_px, [400, 300]);
        assert!(!hud.output().paint.is_empty());
        hud.pause_frame([800, 600], 2.0);
        assert_eq!(hud.output().paint.size_px, [800, 600]);
        assert!(!hud.output().paint.is_empty());
        assert!(hud.output().textures.is_empty());
    }

    #[test]
    fn replay_world_markers_use_the_final_camera_projection() {
        let mut hud = GameHud::new(Mode::Game);
        let input = InputState::new();
        let camera = render::Camera::new();
        let position = camera.position();
        let projection = ui::WorldProjection::new(
            camera.view_proj_cols(800, 600),
            [position.x, position.y, position.z],
            [800, 600],
            1.0,
        );
        hud.begin_frame(&input, [800, 600], 1.0);
        hud.ctx.set_world_projection(Some(projection));
        let mut scratch = String::new();
        let mut images = HudImages::new();
        let mut fonts = HudFonts::new();
        let mut frame = script::UiCommandFrame::default();
        frame.commands.push(script::UiCommand::WorldRect {
            position: [0.0, 0.0, 0.0],
            size: [10.0, 10.0],
            color: [1.0; 4],
            radius: [0.0; 4],
            border_width: 0.0,
            border_color: [0.0; 4],
            shadow_blur: 0.0,
            shadow_offset: [0.0; 2],
            shadow_color: [0.0; 4],
            marker: script::UiWorldMarkerOptions {
                offset: [0.0, 0.0],
                clamp: false,
                margin: 0.0,
                sort_by_depth: false,
                fade_distance: None,
            },
        });
        let start = frame.strings.len() as u32;
        frame.strings.push_str("Player");
        frame.commands.push(script::UiCommand::WorldText {
            text: script::UiText {
                start,
                end: start + 6,
            },
            position: [0.0, 1.0, 0.0],
            size: 16.0,
            color: [1.0; 4],
            font: None,
            weight: script::UiWeight::Regular,
            align: script::UiAlign::Left,
            wrap_width: None,
            outline: None,
            shadow: None,
            marker: script::UiWorldMarkerOptions::default(),
        });
        {
            let mut ui = hud.ui();
            replay_commands(&mut ui, &mut images, &mut fonts, &mut scratch, &frame, None);
            let _ = ui.end();
        }
        let draw = &hud.output().paint;
        assert!(!draw.vertices_rect.is_empty());
        assert!(!draw.vertices_image.is_empty());
        let center = draw.vertices_rect[0].rect;
        assert!((center[0] - 405.0).abs() < 1.0, "{center:?}");
        assert!((center[1] - 305.0).abs() < 1.0, "{center:?}");
    }

    #[test]
    fn replay_disabled_checkbox_and_slider_ignore_clicks() {
        let mut hud = GameHud::new(Mode::Game);
        let mut input = InputState::new();
        let check_id = script::hash_ui_id("disabled_check");
        let slider_id = script::hash_ui_id("disabled_slider");
        let mut frame = script::UiCommandFrame::default();
        frame.commands.push(script::UiCommand::Checkbox {
            id: check_id,
            rect: [10.0, 10.0, 120.0, 28.0],
            label: script::UiText::EMPTY,
            checked: false,
            enabled: false,
        });
        frame.commands.push(script::UiCommand::Slider {
            id: slider_id,
            rect: [10.0, 50.0, 120.0, 28.0],
            value: 0.25,
            min: 0.0,
            max: 1.0,
            enabled: false,
        });
        let mut scratch = String::new();
        let mut images = HudImages::new();
        let mut fonts = HudFonts::new();
        hud.begin_frame(&input, [400, 300], 1.0);
        {
            let mut ui = hud.ui();
            replay_commands(&mut ui, &mut images, &mut fonts, &mut scratch, &frame, None);
            let _ = ui.end();
        }
        input.end_frame();

        input.set_cursor_points(20.0, 20.0);
        input.feed(Event::PointerButton {
            button: MouseButton::Left,
            pressed: true,
            repeat: false,
        });
        hud.begin_frame(&input, [400, 300], 1.0);
        assert!(!hud.capture().pointer);
        assert!(!hud.script_snapshot().clicked(check_id));
        assert!(!hud.script_snapshot().clicked(slider_id));
        input.end_frame();
    }

    #[test]
    fn replay_text_input_and_slider_use_engine_values() {
        let mut hud = GameHud::new(Mode::Game);
        let mut input = InputState::new();
        let rect = [10.0, 10.0, 120.0, 24.0];
        let text_rect = [10.0, 50.0, 120.0, 24.0];
        let slider_id = script::hash_ui_id("vol");
        let text_id = script::hash_ui_id("name");
        let mut scratch = String::new();
        let mut images = HudImages::new();
        let mut fonts = HudFonts::new();
        // Frame 1 initializes both widgets from script values.
        hud.begin_frame(&input, [400, 300], 1.0);
        let mut frame = script::UiCommandFrame::default();
        frame.commands.push(script::UiCommand::Slider {
            id: slider_id,
            rect,
            value: 0.5,
            min: 0.0,
            max: 1.0,
            enabled: true,
        });
        let start = frame.strings.len() as u32;
        frame.strings.push_str("initial");
        frame.commands.push(script::UiCommand::TextInput {
            id: text_id,
            rect: text_rect,
            text: script::UiText { start, end: start + 7 },
            placeholder: script::UiText::EMPTY,
            max_length: 32,
            enabled: true,
        });
        {
            let mut ui = hud.ui();
            replay_commands(&mut ui, &mut images, &mut fonts, &mut scratch, &frame, None);
            let _ = ui.end();
        }
        input.end_frame();

        // Frame 2 press on slider at 25% and focus the text field.
        input.set_cursor_points(10.0 + 0.25 * 120.0, 22.0);
        input.feed(Event::PointerButton {
            button: MouseButton::Left,
            pressed: true,
            repeat: false,
        });
        hud.begin_frame(&input, [400, 300], 1.0);
        let value = hud.script_snapshot().value_f32(slider_id).unwrap_or(0.0);
        assert!((value - 0.25).abs() < 0.05, "slider value {value}");
        input.end_frame();

        input.feed(Event::PointerButton {
            button: MouseButton::Left,
            pressed: false,
            repeat: false,
        });
        input.feed(Event::Text("x".to_string()));
        input.set_cursor_points(20.0, 60.0);
        hud.begin_frame(&input, [400, 300], 1.0);
        assert_eq!(hud.script_snapshot().text(text_id), Some("initial"));
        assert!(!hud.script_snapshot().focused(text_id));
        input.end_frame();

        // Frame 3 click text field then type into it on frame 4.
        input.set_cursor_points(20.0, 60.0);
        input.feed(Event::PointerButton {
            button: MouseButton::Left,
            pressed: true,
            repeat: false,
        });
        hud.begin_frame(&input, [400, 300], 1.0);
        assert!(hud.capture().pointer);
        input.end_frame();
        input.feed(Event::PointerButton {
            button: MouseButton::Left,
            pressed: false,
            repeat: false,
        });
        hud.begin_frame(&input, [400, 300], 1.0);
        assert!(hud.script_snapshot().focused(text_id));
        input.end_frame();
        input.feed(Event::Text("x".to_string()));
        hud.begin_frame(&input, [400, 300], 1.0);
        assert_eq!(hud.script_snapshot().text(text_id), Some("xinitial"));
        let _ = (slider_id, &mut scratch);
    }
}
