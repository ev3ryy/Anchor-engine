use std::fs;

use ash::vk;
use glam::{Mat4, Quat, Vec3};
use winit::window::Window;

use crate::gpu::GpuBuffer;
use crate::settings::{RenderSettings, TonemapMode};
use crate::{
    Camera, Context, MaterialDesc, RenderTarget, SamplerId, TextureClass, TexturePolicy,
};

const WIDTH: u32 = 512;
const HEIGHT: u32 = 512;

fn write_tga(path: &std::path::Path, width: u32, height: u32, rgb: [u8; 3]) {
    let pixels = width * height * 3;
    let mut out = Vec::with_capacity(18 + pixels as usize);
    out.extend_from_slice(&[0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&(width as u16).to_le_bytes());
    out.extend_from_slice(&(height as u16).to_le_bytes());
    out.extend_from_slice(&[24, 0x20]);
    for _ in 0..pixels {
        out.extend_from_slice(&[rgb[2], rgb[1], rgb[0]]);
    }
    fs::write(path, out).expect("tga write");
}

fn read_viewport(context: &mut Context) -> Result<Vec<u8>, String> {
    context
        .wait_frame()
        .map_err(|error| format!("wait: {error}"))?;
    let viewport = context
        .viewport
        .as_ref()
        .ok_or_else(|| "missing viewport".to_string())?;
    let image = viewport.image();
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
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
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
    Ok(unsafe { std::slice::from_raw_parts(staging.mapped(), bytes as usize) }.to_vec())
}

pub(crate) fn checks(window: &Window) -> Result<(), String> {
    let mut context = Context::new(window, 64, 64).map_err(|error| format!("context: {error}"))?;
    let mut settings = RenderSettings::default();
    settings.tonemap = TonemapMode::None;
    settings.bloom_enabled = false;
    settings.fxaa_enabled = false;
    settings.vignette_enabled = false;
    settings.grain_enabled = false;
    settings.gamma_correct = false;
    context
        .set_settings(settings)
        .map_err(|error| format!("settings: {error}"))?;

    let dir = std::env::temp_dir().join(format!(
        "engine-streaming-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|error| format!("temp dir: {error}"))?;
    let source = dir.join("red.tga");
    write_tga(&source, 320, 320, [200, 48, 64]);
    let cooked = asset::prepare_color_texture(&source).map_err(|error| format!("cook: {error}"))?;
    let texture = context
        .request_texture(
            cooked.id,
            TextureClass::Color,
            &cooked.ktx2,
            TexturePolicy::Streamed,
        )
        .map_err(|error| format!("request: {error}"))?;
    let material = context
        .create_material(MaterialDesc::Unlit {
            color: [1.0, 1.0, 1.0, 1.0],
            albedo: texture,
            sampler: SamplerId::LinearClamp,
        })
        .map_err(|error| format!("material: {error}"))?;

    let mut camera = Camera::new();
    camera.set_pose(Vec3::new(0.0, 0.0, 3.0), 0.0, 0.0);
    camera.set_lens(60.0_f32.to_radians(), 0.1, 100.0);
    let draws = [scene::Draw {
        entity: scene::Entity::from_saved(1),
        world: Mat4::from_scale_rotation_translation(Vec3::ONE, Quat::IDENTITY, Vec3::ZERO),
        model: scene::Model::Primitive(scene::Primitive::Cube),
        material: scene::MaterialRef {
            index: material.index,
            generation: material.generation,
        },
    }];

    let mut pixels = Vec::new();
    for _ in 0..16 {
        let status = context
            .draw(
                &camera,
                &draws,
                &crate::SkinFrame::empty(),
                &[],
                &[],
                None,
                u32::MAX,
                &particles::ParticleFrame::default(),
                RenderTarget::Viewport([WIDTH, HEIGHT]),
                None,
                None,
                |_| Ok(()),
                |_| Ok(()),
            )
            .map_err(|error| format!("draw: {error}"))?;
        if status != crate::DrawStatus::Ok {
            return Err("draw returned out-of-date".to_string());
        }
        pixels = read_viewport(&mut context)?;
    }
    let stats = context.texture_stats();
    if stats.promotions == 0 {
        return Err(format!(
            "streamed texture never promoted: {stats:?}"
        ));
    }
    if stats.resident_bytes == 0 || stats.target == 0 {
        return Err(format!("missing streaming accounting: {stats:?}"));
    }
    let center = ((HEIGHT / 2) * WIDTH + WIDTH / 2) as usize * 4;
    let b = pixels[center];
    let g = pixels[center + 1];
    let r = pixels[center + 2];
    if !(r > 140 && r > g + 60 && r > b + 60) {
        return Err(format!("center pixel ({r},{g},{b}) is not the red texture"));
    }
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}
