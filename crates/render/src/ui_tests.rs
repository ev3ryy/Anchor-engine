use ash::vk;
use ui_core::{Color, Point, Rect, TestUi, TextStyle};
use winit::window::Window;

use crate::gpu::GpuBuffer;
use crate::settings::{RenderSettings, TonemapMode};
use crate::{Camera, Context, DrawStatus, Outline, RenderTarget, UiFrame};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 64;

pub(crate) fn read_viewport(context: &mut Context) -> Result<(Vec<u8>, bool), String> {
    context
        .wait_frame()
        .map_err(|error| format!("wait: {error}"))?;
    let viewport = context
        .viewport
        .as_ref()
        .ok_or_else(|| "missing viewport".to_string())?;
    if !viewport.transfer_src {
        return Err("viewport is not transfer source".to_string());
    }
    let image = viewport.image();
    let format = viewport.format;
    let bytes = (WIDTH * HEIGHT * 4) as vk::DeviceSize;
    let staging = GpuBuffer::host_visible(
        &context.instance.instance,
        context.device.physical_device,
        &context.device.device,
        bytes,
        vk::BufferUsageFlags::TRANSFER_DST,
    )
    .map_err(|error| format!("staging: {error}"))?;
    let queue = context.device.graphics.handle;
    context
        .commands
        .submit(queue, |device, command_buffer| {
            let to_source = crate::image_barrier(
                image,
                crate::color_range(),
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_READ,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            );
            crate::cmd_barriers(device, command_buffer, &[to_source]);
            let region = vk::BufferImageCopy::default()
                .buffer_offset(0)
                .buffer_row_length(0)
                .buffer_image_height(0)
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_offset(vk::Offset3D::default())
                .image_extent(vk::Extent3D {
                    width: WIDTH,
                    height: HEIGHT,
                    depth: 1,
                });
            unsafe {
                device.cmd_copy_image_to_buffer(
                    command_buffer,
                    image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    staging.buffer,
                    &[region],
                );
            }
            let back = crate::image_barrier(
                image,
                crate::color_range(),
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_READ,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            crate::cmd_barriers(device, command_buffer, &[back]);
            Ok(())
        })
        .map_err(|error| format!("readback: {error}"))?;
    let raw = unsafe { std::slice::from_raw_parts(staging.mapped(), bytes as usize) }.to_vec();
    let srgb = matches!(
        format,
        vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB
    );
    let bgra = matches!(
        format,
        vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB
    );
    let mut out = raw;
    if bgra {
        for pixel in out.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
    }
    Ok((out, srgb))
}

fn pixel_linear(pixels: &[u8], x: u32, y: u32, srgb: bool) -> [f32; 3] {
    let offset = ((y * WIDTH + x) * 4) as usize;
    let mut out = [0.0; 3];
    for channel in 0..3 {
        let value = f32::from(pixels[offset + channel]) / 255.0;
        out[channel] = if srgb {
            ui_core::srgb_to_linear(value)
        } else {
            value
        };
    }
    out
}

fn near(left: [f32; 3], right: [f32; 3], tolerance: f32) -> bool {
    left.iter()
        .zip(right)
        .all(|(a, b)| (a - b).abs() <= tolerance)
}

pub(crate) fn checks(window: &Window) -> Result<(), String> {
    let mut context = Context::new(window, 64, 64).map_err(|error| format!("context: {error}"))?;
    let mut settings = RenderSettings::default();
    settings.tonemap = TonemapMode::Aces;
    settings.exposure = 1.7;
    settings.bloom_enabled = false;
    settings.fxaa_enabled = true;
    settings.vignette_enabled = true;
    settings.grain_enabled = false;
    context
        .set_settings(settings)
        .map_err(|error| format!("settings: {error}"))?;
    context.outline = Outline {
        color: [0.0; 4],
        width: 0,
    };
    let mut camera = Camera::new();
    camera.set_pose(glam::Vec3::new(0.0, 0.0, 3.0), 0.0, 0.0);
    let particles = particles::ParticleFrame::default();

    let mut ui = TestUi::new([WIDTH, HEIGHT], 1.0);
    let texture = ui
        .textures_mut()
        .create_rgba8(2, 2, true)
        .map_err(|error| format!("texture: {error}"))?;
    {
        let mut painter = ui.begin();
        painter.fill_rect(Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32), Color::RED);
        painter.fill_rect(
            Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32),
            Color::srgba(1.0, 1.0, 1.0, 0.5),
        );
        painter.image(
            Rect::new(0.0, 0.0, 16.0, 16.0),
            texture,
            Rect::new(0.0, 0.0, 1.0, 1.0),
            Color::WHITE,
        );
    }
    let green = [0, 255, 0, 255].repeat(4);
    ui.deltas_mut()
        .push_set_rgba(texture, 2, 2, true, &green)
        .map_err(|error| format!("delta: {error}"))?;
    ui.finish();
    let frame = UiFrame {
        paint: ui.draw_data(),
        textures: ui.deltas(),
        externals: &[],
        clear_color: None,
    };
    let status = context
        .draw(
            &camera,
            &[],
            &crate::SkinFrame::empty(),
            &[],
            &[],
            None,
            0,
            &particles,
            RenderTarget::Viewport([WIDTH, HEIGHT]),
            Some(frame),
            None,
            |_| Ok(()),
            |_| Ok(()),
        )
        .map_err(|error| format!("draw: {error}"))?;
    if status != DrawStatus::Ok {
        return Err("draw returned out-of-date".to_string());
    }
    let (pixels, srgb) = read_viewport(&mut context)?;
    let blended = pixel_linear(&pixels, 32, 32, srgb);
    if !near(blended, [1.0, 0.5, 0.5], 0.06) {
        return Err(format!(
            "post-independent blend {blended:?}, expected [1.0, 0.5, 0.5]"
        ));
    }
    let image = pixel_linear(&pixels, 8, 8, srgb);
    if !near(image, [0.0, 1.0, 0.0], 0.06) {
        return Err(format!("image pixel {image:?}, expected green"));
    }
    let stats = context.ui_stats();
    if stats.rect_vertices == 0 || stats.image_vertices == 0 || stats.batches == 0 {
        return Err(format!("missing UI stats: {stats:?}"));
    }

    let status = context
        .draw(
            &camera,
            &[],
            &crate::SkinFrame::empty(),
            &[],
            &[],
            None,
            0,
            &particles,
            RenderTarget::Viewport([WIDTH, HEIGHT]),
            None,
            None,
            |_| Ok(()),
            |_| Ok(()),
        )
        .map_err(|error| format!("draw empty: {error}"))?;
    if status != DrawStatus::Ok {
        return Err("empty draw returned out-of-date".to_string());
    }
    let (empty, srgb) = read_viewport(&mut context)?;
    let background = pixel_linear(&empty, 32, 32, srgb);
    if near(background, [1.0, 0.5, 0.5], 0.1) {
        return Err("UI pass persisted into the next frame".to_string());
    }

    let mut text_ui = TestUi::new([WIDTH, HEIGHT], 1.0);
    let style = TextStyle::new(32.0).color(Color::BLACK);
    let text_result = {
        let mut painter = text_ui.begin();
        painter.fill_rect(
            Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32),
            Color::WHITE,
        );
        painter
            .text("A", Point::new(12.0, 10.0), &style)
            .map(|_| ())
    };
    text_result.map_err(|error| format!("text: {error}"))?;
    text_ui.finish();
    if text_ui.deltas().is_empty() {
        return Err("text produced no R8 atlas upload".to_string());
    }
    let frame = UiFrame {
        paint: text_ui.draw_data(),
        textures: text_ui.deltas(),
        externals: &[],
        clear_color: None,
    };
    let status = context
        .draw(
            &camera,
            &[],
            &crate::SkinFrame::empty(),
            &[],
            &[],
            None,
            0,
            &particles,
            RenderTarget::Viewport([WIDTH, HEIGHT]),
            Some(frame),
            None,
            |_| Ok(()),
            |_| Ok(()),
        )
        .map_err(|error| format!("text draw: {error}"))?;
    if status != DrawStatus::Ok {
        return Err("text draw returned out-of-date".to_string());
    }
    let stats = context.ui_stats();
    if stats.uploads < 2 || stats.image_vertices == 0 {
        return Err(format!("missing text UI stats: {stats:?}"));
    }
    let (text_pixels, srgb) = read_viewport(&mut context)?;
    let mut dark_pixels = 0;
    for y in 8..56 {
        for x in 8..56 {
            let pixel = pixel_linear(&text_pixels, x, y, srgb);
            if pixel[0] < 0.25 && pixel[1] < 0.25 && pixel[2] < 0.25 {
                dark_pixels += 1;
            }
        }
    }
    if dark_pixels == 0 {
        return Err("text glyph coverage did not reach the target".to_string());
    }

    let patch_result = {
        let mut painter = text_ui.begin();
        painter.fill_rect(
            Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32),
            Color::WHITE,
        );
        painter
            .text("B", Point::new(12.0, 10.0), &style)
            .map(|_| ())
    };
    patch_result.map_err(|error| format!("patch text: {error}"))?;
    text_ui.finish();
    if text_ui.deltas().is_empty() || text_ui.textures().dynamic_count() != 1 {
        return Err("new glyph did not patch the existing atlas page".to_string());
    }
    let frame = UiFrame {
        paint: text_ui.draw_data(),
        textures: text_ui.deltas(),
        externals: &[],
        clear_color: None,
    };
    let status = context
        .draw(
            &camera,
            &[],
            &crate::SkinFrame::empty(),
            &[],
            &[],
            None,
            0,
            &particles,
            RenderTarget::Viewport([WIDTH, HEIGHT]),
            Some(frame),
            None,
            |_| Ok(()),
            |_| Ok(()),
        )
        .map_err(|error| format!("patch text draw: {error}"))?;
    if status != DrawStatus::Ok {
        return Err("patch text draw returned out-of-date".to_string());
    }
    let (patch_pixels, srgb) = read_viewport(&mut context)?;
    let mut patch_dark = 0;
    for y in 8..56 {
        for x in 8..56 {
            let pixel = pixel_linear(&patch_pixels, x, y, srgb);
            if pixel[0] < 0.25 && pixel[1] < 0.25 && pixel[2] < 0.25 {
                patch_dark += 1;
            }
        }
    }
    if patch_dark == 0 {
        return Err("glyph patch did not reach the target".to_string());
    }
    Ok(())
}
