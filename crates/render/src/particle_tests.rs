use std::sync::Arc;

use ash::vk;
use glam::{Mat4, Quat, Vec3};
use particles::{
    AnalyticCollider, AnalyticShape, Backend, ColliderSnapshot, CookedEffect, CpuInstanceDesc,
    CpuRuntime, EffectFrame, ParticleCommandBuffer, ParticleFrame, ParticleInstanceFrame,
    ParticleTextureId, RenderParticle,
};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::gpu::GpuBuffer;
use crate::settings::{RenderSettings, TonemapMode};
use crate::{Camera, Context, DrawStatus, MaterialDesc, Outline, RenderTarget, SamplerId};

const WIDTH: u32 = 16;
const HEIGHT: u32 = 16;

fn effect_ron(blend: &str, render: &str, lighting: &str, soft_distance: f32) -> String {
    format!(
        r#"(
            version: 1,
            guid: "11111111-1111-4111-8111-111111111111",
            simulation: gpu,
            deterministic: false,
            budget: (priority: 0),
            blend: {blend},
            render: {render},
            lighting: {lighting},
            texture: "white.png",
            atlas: (columns: 1, rows: 1, count: 1),
            soft_distance: {soft_distance},
            collision_layers: [],
            emitters: [(
                name: "test",
                max_particles: 64,
                spawn: (rate: 0.0, bursts: [], duration: 1.0, loop: false, delay: 0.0),
                shape: (kind: point),
                velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 0.0, speed: [0.0, 0.0]),
                lifetime: (1.0, 1.0),
                size: [(0.0, 1.0)],
                color: [(0.0, [1.0, 1.0, 1.0, 1.0])],
                rotation: (0.0, 0.0),
                frame: random,
                modules: [],
                events: []
            )]
        )"#
    )
}

fn effect(blend: &str, render: &str, lighting: &str, soft_distance: f32) -> Arc<CookedEffect> {
    let ron = effect_ron(blend, render, lighting, soft_distance);
    Arc::new(particles::cook_text(&ron).expect("cooked effect"))
}

fn particle(position: [f32; 3], size: f32, color: [f32; 4], effect: u32) -> RenderParticle {
    RenderParticle {
        position,
        size,
        color,
        velocity: [0.0; 3],
        rotation: 0.0,
        effect_index: effect,
        frame: 0,
        flags: 0,
        depth: 0.0,
    }
}

struct Harness {
    checks: fn(&Window) -> Result<(), String>,
    result: Option<Result<(), String>>,
}

impl ApplicationHandler for Harness {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.result.is_some() {
            return;
        }
        let attributes = WindowAttributes::default()
            .with_visible(false)
            .with_inner_size(LogicalSize::new(64.0, 64.0));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => window,
            Err(error) => {
                self.result = Some(Err(format!("window: {error}")));
                event_loop.exit();
                return;
            }
        };
        self.result = Some((self.checks)(&window));
        event_loop.exit();
    }

    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        _event: WindowEvent,
    ) {
    }
}

fn run_hardware(checks: fn(&Window) -> Result<(), String>) -> Result<(), String> {
    let mut builder = EventLoop::builder();
    #[cfg(windows)]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    let event_loop = builder
        .build()
        .map_err(|error| format!("event loop: {error}"))?;
    let mut harness = Harness {
        checks,
        result: None,
    };
    event_loop
        .run_app(&mut harness)
        .map_err(|error| format!("run app: {error}"))?;
    harness
        .result
        .unwrap_or_else(|| Err("no resumed event".to_string()))
}

fn render(
    context: &mut Context,
    camera: &Camera,
    frame: &ParticleFrame,
    draws: &[scene::Draw],
    selection: &[scene::Entity],
    lights: &[scene::ExtractedLight],
    environment: Option<scene::ExtractedEnvironment>,
) -> Result<(), String> {
    render_viewport(
        context,
        camera,
        frame,
        draws,
        selection,
        lights,
        environment,
        WIDTH,
        HEIGHT,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_viewport(
    context: &mut Context,
    camera: &Camera,
    frame: &ParticleFrame,
    draws: &[scene::Draw],
    selection: &[scene::Entity],
    lights: &[scene::ExtractedLight],
    environment: Option<scene::ExtractedEnvironment>,
    width: u32,
    height: u32,
) -> Result<(), String> {
    render_viewport_skin(
        context,
        camera,
        frame,
        draws,
        &crate::SkinFrame::empty(),
        selection,
        lights,
        environment,
        width,
        height,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_viewport_skin(
    context: &mut Context,
    camera: &Camera,
    frame: &ParticleFrame,
    draws: &[scene::Draw],
    skin: &crate::SkinFrame<'_>,
    selection: &[scene::Entity],
    lights: &[scene::ExtractedLight],
    environment: Option<scene::ExtractedEnvironment>,
    width: u32,
    height: u32,
) -> Result<(), String> {
    let status = context
        .draw(
            camera,
            draws,
            skin,
            selection,
            lights,
            environment,
            u32::MAX,
            frame,
            RenderTarget::Viewport([width, height]),
            None,
            None,
            |_| Ok(()),
            |_| Ok(()),
        )
        .map_err(|error| format!("draw: {error}"))?;
    if status != DrawStatus::Ok {
        return Err("draw returned out-of-date".to_string());
    }
    Ok(())
}

fn read_viewport(context: &mut Context) -> Result<(Vec<u8>, bool), String> {
    read_viewport_size(context, WIDTH, HEIGHT)
}

fn read_viewport_size(context: &mut Context, width: u32, height: u32) -> Result<(Vec<u8>, bool), String> {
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
    let bytes = (width * height * 4) as vk::DeviceSize;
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
                    width,
                    height,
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
    Ok((unswizzle(&raw, format), srgb))
}

fn unswizzle(raw: &[u8], format: vk::Format) -> Vec<u8> {
    let bgra = matches!(
        format,
        vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB
    );
    if !bgra {
        return raw.to_vec();
    }
    let mut out = raw.to_vec();
    for pixel in out.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    out
}

fn pixel(pixels: &[u8], x: u32, y: u32, srgb: bool) -> [f32; 3] {
    pixel_at(pixels, WIDTH, x, y, srgb)
}

fn pixel_at(pixels: &[u8], width: u32, x: u32, y: u32, srgb: bool) -> [f32; 3] {
    let offset = ((y * width + x) * 4) as usize;
    let mut out = [0.0; 3];
    for channel in 0..3 {
        let value = f32::from(pixels[offset + channel]) / 255.0;
        out[channel] = if srgb {
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        } else {
            value
        };
    }
    out
}

fn read_hdr_center(context: &mut Context) -> Result<[u16; 4], String> {
    context
        .wait_frame()
        .map_err(|error| format!("wait: {error}"))?;
    let (image, _, layout) = context.frame.hdr();
    let bytes = (WIDTH * HEIGHT * 8) as u64;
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
            let to_src = crate::image_barrier(
                image,
                crate::color_range(),
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_READ,
                layout,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            );
            crate::cmd_barriers(device, command_buffer, &[to_src]);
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
                layout,
            );
            crate::cmd_barriers(device, command_buffer, &[back]);
            Ok(())
        })
        .map_err(|error| format!("read hdr: {error}"))?;
    let raw = unsafe { std::slice::from_raw_parts(staging.mapped(), bytes as usize) };
    let offset = ((HEIGHT / 2 * WIDTH + WIDTH / 2) * 8) as usize;
    let half = |at: usize| u16::from_le_bytes(raw[at..at + 2].try_into().unwrap_or([0; 2]));
    Ok([
        half(offset),
        half(offset + 2),
        half(offset + 4),
        half(offset + 6),
    ])
}

fn near(left: [f32; 3], right: [f32; 3], tolerance: f32) -> bool {
    left.iter()
        .zip(right)
        .all(|(a, b)| (a - b).abs() <= tolerance)
}

fn run_checks(window: &Window) -> Result<(), String> {
    let mut context = Context::new(window, 64, 64).map_err(|error| format!("context: {error}"))?;
    let mut settings = RenderSettings::default();
    settings.tonemap = TonemapMode::None;
    settings.bloom_enabled = false;
    settings.fxaa_enabled = false;
    settings.vignette_enabled = false;
    settings.gamma_correct = false;
    context
        .set_settings(settings)
        .map_err(|error| format!("settings: {error}"))?;
    context.outline = Outline {
        color: [0.0; 4],
        width: 0,
    };

    let white = vec![255u8; 4 * 4 * 4];
    let texture = context
        .create_texture(4, 4, &white)
        .map_err(|error| format!("texture: {error}"))?;
    let texture_index = context
        .texture_index(texture)
        .map_err(|error| format!("texture index: {error}"))?;
    let material = context
        .create_material(MaterialDesc::Unlit {
            color: [0.1, 0.1, 0.1, 1.0],
            albedo: texture,
            sampler: SamplerId::LinearClamp,
        })
        .map_err(|error| format!("material: {error}"))?;

    let mut camera = Camera::new();
    camera.set_pose(Vec3::new(0.0, 0.0, 3.0), 0.0, 0.0);
    camera.set_lens(60.0_f32.to_radians(), 0.1, 100.0);

    let alpha = effect("alpha", "billboard", "unlit", 0.0);
    let additive = effect("additive", "billboard", "unlit", 0.0);
    let soft = effect("alpha", "billboard", "unlit", 0.5);
    let lit = effect("alpha", "billboard", "lit", 0.0);
    let stretch = effect("alpha", "stretch", "unlit", 0.0);

    let empty = ParticleFrame::default();
    render(&mut context, &camera, &empty, &[], &[], &[], None)?;
    let (base, srgb) = read_viewport(&mut context)?;
    let center = pixel(&base, WIDTH / 2, HEIGHT / 2, srgb);
    let background = [0.02, 0.02, 0.02];
    if !near(center, background, 0.03) {
        return Err(format!("empty center {center:?}, expected background"));
    }
    render(&mut context, &camera, &empty, &[], &[], &[], None)?;
    let (again, _) = read_viewport(&mut context)?;
    if base != again {
        return Err("empty particle frame changed the frame".to_string());
    }

    let effects = |list: Vec<Arc<CookedEffect>>| {
        list.into_iter()
            .map(|effect| EffectFrame {
                effect,
                texture: ParticleTextureId(texture_index),
            })
            .collect::<Vec<_>>()
    };

    let sorting = ParticleFrame {
        sort_enabled: true,
        effects: effects(vec![Arc::clone(&alpha), Arc::clone(&additive)]),
        cpu_particles: vec![
            particle([0.0, 0.0, 0.6], 2.0, [1.0, 0.0, 0.0, 0.5], 0),
            particle([0.0, 0.0, 0.0], 2.0, [0.0, 1.0, 0.0, 1.0], 1),
        ],
        ..ParticleFrame::default()
    };
    render(&mut context, &camera, &sorting, &[], &[], &[], None)?;
    let (pixels, srgb) = read_viewport(&mut context)?;
    let center = pixel(&pixels, WIDTH / 2, HEIGHT / 2, srgb);
    let expected = [0.52, 0.51, 0.01];
    if !near(center, expected, 0.08) {
        return Err(format!(
            "sorted alpha/additive center {center:?}, expected about {expected:?}"
        ));
    }

    let entity = scene::Entity::from_saved(1);
    let world = Mat4::from_scale_rotation_translation(Vec3::splat(1.5), Quat::IDENTITY, Vec3::ZERO);
    let cube = [scene::Draw {
        entity,
        world,
        model: scene::Model::Primitive(scene::Primitive::Cube),
        material: scene::MaterialRef {
            index: material.index,
            generation: material.generation,
        },
    }];
    render(&mut context, &camera, &empty, &cube, &[], &[], None)?;
    let (cube_pixels, srgb) = read_viewport(&mut context)?;
    let cube_pixel = pixel(&cube_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if !near(cube_pixel, [0.1, 0.1, 0.1], 0.04) {
        return Err(format!("cube center {cube_pixel:?}, expected 0.1 grey"));
    }

    let soft_full = ParticleFrame {
        sort_enabled: true,
        effects: effects(vec![Arc::clone(&alpha)]),
        cpu_particles: vec![particle([0.0, 0.0, 1.0], 1.5, [1.0, 1.0, 1.0, 1.0], 0)],
        ..ParticleFrame::default()
    };
    render(&mut context, &camera, &soft_full, &cube, &[], &[], None)?;
    let (full_pixels, srgb) = read_viewport(&mut context)?;
    let full = pixel(&full_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if full[1] < 0.85 {
        return Err(format!("soft full particle {full:?}, expected near white"));
    }
    let soft_faded = ParticleFrame {
        sort_enabled: true,
        effects: effects(vec![Arc::clone(&soft)]),
        cpu_particles: vec![particle([0.0, 0.0, 1.0], 1.5, [1.0, 1.0, 1.0, 1.0], 0)],
        ..ParticleFrame::default()
    };
    render(&mut context, &camera, &soft_faded, &cube, &[], &[], None)?;
    let (faded_pixels, srgb) = read_viewport(&mut context)?;
    let faded = pixel(&faded_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if !(faded[1] > cube_pixel[1] + 0.15 && faded[1] < full[1] - 0.15) {
        return Err(format!(
            "soft fade center {faded:?} not between cube {:?} and full {full:?}",
            cube_pixel[1]
        ));
    }
    let behind = ParticleFrame {
        sort_enabled: true,
        effects: effects(vec![Arc::clone(&alpha)]),
        cpu_particles: vec![particle([0.0, 0.0, -0.5], 1.5, [1.0, 1.0, 1.0, 1.0], 0)],
        ..ParticleFrame::default()
    };
    render(&mut context, &camera, &behind, &cube, &[], &[], None)?;
    let (behind_pixels, srgb) = read_viewport(&mut context)?;
    let occluded = pixel(&behind_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if !near(occluded, cube_pixel, 0.04) {
        return Err(format!(
            "particle behind the cube was not discarded: {occluded:?} vs {cube_pixel:?}"
        ));
    }

    let point_light = [scene::ExtractedLight {
        entity: scene::Entity::from_saved(2),
        position: Vec3::new(0.0, 0.0, 2.5),
        direction: Vec3::NEG_Z,
        color: Vec3::new(0.0, 0.0, 1.0),
        intensity: 8.0,
        light_type: 1,
        range: 10.0,
        inner_cone_cos: 0.0,
        outer_cone_cos: 0.0,
    }];
    let unlit_frame = ParticleFrame {
        sort_enabled: true,
        effects: effects(vec![Arc::clone(&alpha)]),
        cpu_particles: vec![particle([0.0, 0.0, 0.0], 2.0, [1.0, 1.0, 1.0, 1.0], 0)],
        ..ParticleFrame::default()
    };
    render(
        &mut context,
        &camera,
        &unlit_frame,
        &[],
        &[],
        &point_light,
        None,
    )?;
    let (unlit_pixels, srgb) = read_viewport(&mut context)?;
    let unlit = pixel(&unlit_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if unlit[1] < 0.8 {
        return Err(format!("unlit white particle {unlit:?}, expected white"));
    }
    let lit_frame = ParticleFrame {
        sort_enabled: true,
        effects: effects(vec![Arc::clone(&lit)]),
        cpu_particles: vec![particle([0.0, 0.0, 0.0], 2.0, [1.0, 1.0, 1.0, 1.0], 0)],
        ..ParticleFrame::default()
    };
    render(
        &mut context,
        &camera,
        &lit_frame,
        &[],
        &[],
        &point_light,
        None,
    )?;
    let (lit_pixels, srgb) = read_viewport(&mut context)?;
    let lit_pixel = pixel(&lit_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if !(lit_pixel[1] < 0.25 && lit_pixel[2] > 0.7) {
        return Err(format!(
            "lit particle from clustered blue light {lit_pixel:?}, expected blue"
        ));
    }

    let selection_frame = ParticleFrame {
        sort_enabled: true,
        effects: effects(vec![Arc::clone(&alpha)]),
        cpu_particles: vec![particle([0.0, 0.0, 1.0], 1.8, [1.0, 0.0, 0.0, 0.5], 0)],
        ..ParticleFrame::default()
    };
    render(
        &mut context,
        &camera,
        &selection_frame,
        &cube,
        &[entity],
        &[],
        None,
    )?;
    let hdr = read_hdr_center(&mut context)?;
    if hdr[3] != 0x3C00 {
        return Err(format!(
            "HDR selection alpha changed under a particle: {:#06x}",
            hdr[3]
        ));
    }

    let stretch_frame = ParticleFrame {
        sort_enabled: true,
        effects: effects(vec![Arc::clone(&stretch)]),
        cpu_particles: vec![RenderParticle {
            velocity: [4.0, 0.0, 0.0],
            ..particle([0.0, 0.0, 0.0], 0.5, [1.0, 1.0, 1.0, 1.0], 0)
        }],
        ..ParticleFrame::default()
    };
    render(&mut context, &camera, &stretch_frame, &[], &[], &[], None)?;
    let (stretch_pixels, srgb) = read_viewport(&mut context)?;
    let stretched = pixel(&stretch_pixels, WIDTH / 2 + 3, HEIGHT / 2, srgb);
    let narrow = pixel(&stretch_pixels, WIDTH / 2, HEIGHT / 2 + 3, srgb);
    if stretched[1] < 0.7 || !near(narrow, background, 0.08) {
        return Err(format!(
            "stretch billboard horizontal {stretched:?}, vertical {narrow:?}"
        ));
    }

    let gpu_ron = effect_ron("alpha", "billboard", "unlit", 0.0)
        .replace("max_particles: 64", "max_particles: 1024")
        .replace(
            "bursts: []",
            "bursts: [(time: 0.0, count: 1024)]",
        );
    let gpu_effect = Arc::new(particles::cook_text(&gpu_ron).expect("cooked gpu effect"));
    let gpu_frame = ParticleFrame {
        gpu_dt: 1.0 / 60.0,
        paused: false,
        sort_enabled: true,
        effects: vec![EffectFrame {
            effect: Arc::clone(&gpu_effect),
            texture: ParticleTextureId(texture_index),
        }],
        instances: vec![ParticleInstanceFrame {
            id: 1,
            effect_index: 0,
            backend: Backend::Gpu,
            playing: true,
            world: Mat4::IDENTITY,
            seed: 7,
            tint: [1.0; 4],
            rate_scale: 1.0,
            time_scale: 1.0,
            size_scale: 1.0,
            slot_start: 0,
            slot_capacity: 1024,
        }],
        ..ParticleFrame::default()
    };
    render(&mut context, &camera, &gpu_frame, &[], &[], &[], None)?;
    let (gpu_pixels, srgb) = read_viewport(&mut context)?;
    let gpu_center = pixel(&gpu_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if gpu_center[1] < 0.7 {
        return Err(format!(
            "GPU-simulated burst did not reach the center: {gpu_center:?}"
        ));
    }
    // The second frame simulates the existing particle and compacts it into the other live list.
    render(&mut context, &camera, &gpu_frame, &[], &[], &[], None)?;
    let (gpu_pixels, srgb) = read_viewport(&mut context)?;
    let gpu_second = pixel(&gpu_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if gpu_second[1] < 0.7 {
        return Err(format!(
            "GPU-simulated burst disappeared on the second frame: {gpu_second:?}"
        ));
    }
    // Pausing keeps the last simulated state visible without advancing the emitter.
    let paused_frame = ParticleFrame {
        paused: true,
        gpu_dt: 1.0 / 60.0,
        ..gpu_frame.clone()
    };
    render(&mut context, &camera, &paused_frame, &[], &[], &[], None)?;
    let (gpu_pixels, srgb) = read_viewport(&mut context)?;
    let gpu_paused = pixel(&gpu_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if gpu_paused[1] < 0.7 {
        return Err(format!(
            "paused GPU particle was not kept visible: {gpu_paused:?}"
        ));
    }
    // Removing the instance and activating a fresh one with the same id restarts lazily.
    render(&mut context, &camera, &empty, &[], &[], &[], None)?;
    let restarted = ParticleFrame {
        instances: vec![ParticleInstanceFrame {
            id: 2,
            seed: 11,
            ..gpu_frame.instances[0].clone()
        }],
        ..gpu_frame.clone()
    };
    render(&mut context, &camera, &restarted, &[], &[], &[], None)?;
    let (gpu_pixels, srgb) = read_viewport(&mut context)?;
    let gpu_restart = pixel(&gpu_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if gpu_restart[1] < 0.7 {
        return Err(format!(
            "GPU particle did not restart after removal: {gpu_restart:?}"
        ));
    }
    // A paused fresh instance must not emit its time-0 burst.
    let paused_fresh = ParticleFrame {
        paused: true,
        instances: vec![ParticleInstanceFrame {
            id: 3,
            seed: 12,
            ..gpu_frame.instances[0].clone()
        }],
        ..gpu_frame.clone()
    };
    render(&mut context, &camera, &paused_fresh, &[], &[], &[], None)?;
    let (fresh_pixels, srgb) = read_viewport(&mut context)?;
    let fresh_center = pixel(&fresh_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if !near(fresh_center, background, 0.08) {
        return Err(format!(
            "paused fresh GPU instance emitted particles: {fresh_center:?}"
        ));
    }

    // Analytic collision on the GPU grid: a kill-mode box at the origin removes the particle on
    // its first integrated frame.
    let mut collider_scene = scene::Scene::new();
    let collider_entity = collider_scene.spawn();
    collider_scene
        .insert(
            collider_entity,
            scene::Collider {
                shape: scene::ColliderShape::Box {
                    half_extent: Vec3::splat(1.0),
                },
                layer: scene::CollisionLayer::World,
                ..scene::Collider::default()
            },
        )
        .unwrap();
    collider_scene.update();
    let colliders = particles::ColliderSnapshot::from_scene(&collider_scene, 1).unwrap();
    let collision_ron = effect_ron("alpha", "billboard", "unlit", 0.0)
        .replace("max_particles: 64", "max_particles: 16")
        .replace("bursts: []", "bursts: [(time: 0.0, count: 1)]")
        .replace("collision_layers: []", "collision_layers: [world]")
        .replace(
            "modules: []",
            "modules: [collision(mode: kill, restitution: 0.0, friction: 0.0, max_contacts: 1)]",
        );
    let collision_effect = Arc::new(particles::cook_text(&collision_ron).expect("collision"));
    let collision_frame = ParticleFrame {
        gpu_dt: 1.0 / 60.0,
        paused: false,
        sort_enabled: true,
        effects: vec![EffectFrame {
            effect: collision_effect,
            texture: ParticleTextureId(texture_index),
        }],
        instances: vec![ParticleInstanceFrame {
            id: 4,
            effect_index: 0,
            backend: Backend::Gpu,
            playing: true,
            world: Mat4::IDENTITY,
            seed: 5,
            tint: [1.0; 4],
            rate_scale: 1.0,
            time_scale: 1.0,
            size_scale: 1.0,
            slot_start: 0,
            slot_capacity: 256,
        }],
        colliders,
        ..ParticleFrame::default()
    };
    render(
        &mut context,
        &camera,
        &collision_frame,
        &[],
        &[],
        &[],
        None,
    )?;
    let (spawned_pixels, srgb) = read_viewport(&mut context)?;
    let spawned_center = pixel(&spawned_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if spawned_center[1] < 0.7 {
        return Err(format!(
            "collision test particle did not spawn: {spawned_center:?}"
        ));
    }
    render(
        &mut context,
        &camera,
        &collision_frame,
        &[],
        &[],
        &[],
        None,
    )?;
    let (killed_pixels, srgb) = read_viewport(&mut context)?;
    let killed_center = pixel(&killed_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if !near(killed_center, background, 0.08) {
        return Err(format!(
            "kill-mode GPU collision did not remove the particle: {killed_center:?}"
        ));
    }
    // The GPU expansion and the CPU packing path produce the same image for the same particle.
    let parity_frame = ParticleFrame {
        sort_enabled: true,
        effects: vec![EffectFrame {
            effect: Arc::clone(&collision_frame.effects[0].effect),
            texture: ParticleTextureId(texture_index),
        }],
        cpu_particles: vec![particle([0.0, 0.0, 0.0], 1.0, [1.0, 1.0, 1.0, 1.0], 0)],
        ..ParticleFrame::default()
    };
    render(&mut context, &camera, &parity_frame, &[], &[], &[], None)?;
    let (parity_pixels, srgb) = read_viewport(&mut context)?;
    let parity_center = pixel(&parity_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if !near(parity_center, spawned_center, 0.05) {
        return Err(format!(
            "CPU/GPU expansion differ: cpu {parity_center:?}, gpu {spawned_center:?}"
        ));
    }

    // Continuous rate emission with a short lifetime recycles dead GPU slots through the free
    // stack across many frames.
    let rate_ron = effect_ron("alpha", "billboard", "unlit", 0.0)
        .replace("max_particles: 64", "max_particles: 8")
        .replace("rate: 0.0", "rate: 120.0")
        .replace("lifetime: (1.0, 1.0)", "lifetime: (0.05, 0.05)");
    let rate_effect = Arc::new(particles::cook_text(&rate_ron).expect("rate effect"));
    let rate_frame = ParticleFrame {
        gpu_dt: 1.0 / 30.0,
        paused: false,
        sort_enabled: true,
        effects: vec![EffectFrame {
            effect: rate_effect,
            texture: ParticleTextureId(texture_index),
        }],
        instances: vec![ParticleInstanceFrame {
            id: 5,
            effect_index: 0,
            backend: Backend::Gpu,
            playing: true,
            world: Mat4::IDENTITY,
            seed: 3,
            tint: [1.0; 4],
            rate_scale: 1.0,
            time_scale: 1.0,
            size_scale: 1.0,
            slot_start: 0,
            slot_capacity: 256,
        }],
        ..ParticleFrame::default()
    };
    for _ in 0..12 {
        render(&mut context, &camera, &rate_frame, &[], &[], &[], None)?;
    }
    let (rate_pixels, srgb) = read_viewport(&mut context)?;
    let rate_center = pixel(&rate_pixels, WIDTH / 2, HEIGHT / 2, srgb);
    if rate_center[1] < 0.7 {
        return Err(format!(
            "rate emission / slot recycling stopped drawing: {rate_center:?}"
        ));
    }

    render(&mut context, &camera, &empty, &[], &[], &[], None)?;
    let (without_particles, _) = read_viewport(&mut context)?;
    render(&mut context, &camera, &empty, &[], &[], &[], None)?;
    let (again, _) = read_viewport(&mut context)?;
    if without_particles != again {
        return Err("empty particle frame changed the frame".to_string());
    }
    Ok(())
}

fn combined_hardware_checks(window: &Window) -> Result<(), String> {
    run_checks(window)?;
    skinned_checks(window)?;
    crate::ui_tests::checks(window)?;
    crate::streaming_tests::checks(window)
}

#[test]
fn particle_pipeline_draws_through_offscreen_viewport() {
    run_hardware(combined_hardware_checks).unwrap();
}

fn skinned_texture(context: &mut Context) -> Result<crate::TextureId, String> {
    let row = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255,
    ];
    let mut pixels = Vec::with_capacity(4 * 4 * 4);
    for _ in 0..4 {
        pixels.extend_from_slice(&row);
    }
    context
        .create_texture(4, 4, &pixels)
        .map_err(|error| format!("skin texture: {error}"))
}

fn skinned_mesh() -> scene::MeshData {
    use scene::{MeshVertex, SkinVertex};
    let vertices = vec![
        MeshVertex {
            position: [-0.5, -0.5, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0, 0.0],
        },
        MeshVertex {
            position: [0.5, -0.5, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [1.0, 0.0],
        },
        MeshVertex {
            position: [0.5, 0.5, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [1.0, 1.0],
        },
        MeshVertex {
            position: [-0.5, 0.5, 0.0],
            normal: [0.0, 0.0, 1.0],
            uv: [0.0, 1.0],
        },
    ];
    let skin = scene::MeshSkin {
        rig: scene::AssetId([7; 16]),
        rig_hash: 7,
        joint_count: 1,
        vertices: vec![
            SkinVertex {
                joints: [0, 0, 0, 0],
                weights: [255, 0, 0, 0],
            };
            4
        ],
    };
    scene::MeshData::from_parts_with_skin(vertices, vec![0, 1, 2, 0, 2, 3], Some(skin))
        .expect("mesh")
}

fn translated_skin(x: f32) -> animation::SkinMatrix {
    let matrix = animation::Mat4::from_cols([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [x, 0.0, 0.0, 1.0],
    ]);
    animation::SkinMatrix {
        skin: matrix,
        normal: animation::normal_matrix(matrix),
    }
}

fn skinned_checks(window: &Window) -> Result<(), String> {
    use crate::{Outline, TextureClass};
    let mut context =
        Context::new(window, 64, 64).map_err(|error| format!("context: {error}"))?;
    let mut settings = RenderSettings::default();
    settings.tonemap = TonemapMode::None;
    settings.bloom_enabled = false;
    settings.fxaa_enabled = false;
    settings.vignette_enabled = false;
    settings.gamma_correct = false;
    context
        .set_settings(settings)
        .map_err(|error| format!("settings: {error}"))?;
    context.outline = Outline {
        color: [0.0; 4],
        width: 0,
    };
    let texture = skinned_texture(&mut context)?;
    let unlit = context
        .create_material(MaterialDesc::Unlit {
            color: [1.0, 1.0, 1.0, 1.0],
            albedo: texture,
            sampler: SamplerId::NearestClamp,
        })
        .map_err(|error| format!("unlit: {error}"))?;
    let pbr = context
        .create_material(MaterialDesc::Pbr {
            color: [1.0, 1.0, 1.0, 1.0],
            metallic: 0.0,
            roughness: 0.8,
            alpha_cutoff: 0.5,
            albedo: texture,
            normal: context.fallback_texture(TextureClass::Normal),
            orm: context.fallback_texture(TextureClass::Orm),
            sampler: SamplerId::NearestClamp,
        })
        .map_err(|error| format!("pbr: {error}"))?;
    let mesh = skinned_mesh();
    let asset_id = scene::AssetId([0x42; 16]);
    context.queue_mesh(asset_id, &mesh);
    let entity = scene::Entity::from_saved(5);
    let empty = ParticleFrame::default();
    let size = 64u32;
    let mut camera = Camera::new();
    camera.set_pose(Vec3::new(0.0, 0.0, 3.0), 0.0, 0.0);
    camera.set_lens(60.0_f32.to_radians(), 0.1, 100.0);

    let draw = |material: crate::MaterialId| {
        vec![scene::Draw {
            entity,
            world: Mat4::IDENTITY,
            model: scene::Model::Mesh(asset_id),
            material: scene::MaterialRef {
                index: material.index,
                generation: material.generation,
            },
        }]
    };
    let draws = draw(unlit);

    let identity = [translated_skin(0.0)];
    let identity_bounds = crate::skin_bounds(&identity, mesh.aabb.min, mesh.aabb.max);
    let identity_entries = [crate::SkinEntry {
        entity,
        palette: &identity,
        bounds: Some(identity_bounds),
    }];
    render_viewport_skin(
        &mut context,
        &camera,
        &empty,
        &draws,
        &crate::SkinFrame::new(&identity_entries),
        &[],
        &[],
        None,
        size,
        size,
    )?;
    let (bind_pixels, srgb) = read_viewport_size(&mut context, size, size)?;
    let bind_center = pixel_at(&bind_pixels, size, 32, 32, srgb);
    if !(bind_center[1] > 0.8 && bind_center[0] < 0.2 && bind_center[2] < 0.2) {
        return Err(format!("bind pose center {bind_center:?}, expected green"));
    }

    let moved = [translated_skin(1.0)];
    let moved_bounds = crate::skin_bounds(&moved, mesh.aabb.min, mesh.aabb.max);
    let moved_entries = [crate::SkinEntry {
        entity,
        palette: &moved,
        bounds: Some(moved_bounds),
    }];
    render_viewport_skin(
        &mut context,
        &camera,
        &empty,
        &draws,
        &crate::SkinFrame::new(&moved_entries),
        &[],
        &[],
        None,
        size,
        size,
    )?;
    let (moved_pixels, srgb) = read_viewport_size(&mut context, size, size)?;
    let old_center = pixel_at(&moved_pixels, size, 32, 32, srgb);
    if !near(old_center, [0.02, 0.02, 0.02], 0.03) {
        return Err(format!(
            "skinned draw left a pixel at the bind position: {old_center:?}"
        ));
    }
    let moved_pixel = pixel_at(&moved_pixels, size, 50, 32, srgb);
    if !(moved_pixel[1] > 0.8 && moved_pixel[0] < 0.2 && moved_pixel[2] < 0.2) {
        return Err(format!(
            "skinned pixel {moved_pixel:?}, expected the middle green texel (compute skinning)"
        ));
    }
    let diagnostics = context.skin_diagnostics();
    if diagnostics.skinned_draws == 0
        || diagnostics.palette_joints != 1
        || diagnostics.palette_fallbacks != 0
        || diagnostics.palette_overflows != 0
    {
        return Err(format!("skin diagnostics {diagnostics:?}"));
    }

    // The moved quad lies inside a camera aimed at x = 4 while the bind AABB is off-screen;
    // culling only keeps it because the frame supplies the skinned local bounds.
    let far = [translated_skin(4.0)];
    let far_bounds = crate::skin_bounds(&far, mesh.aabb.min, mesh.aabb.max);
    let far_entries = [crate::SkinEntry {
        entity,
        palette: &far,
        bounds: Some(far_bounds),
    }];
    let mut far_camera = Camera::new();
    far_camera.set_pose(Vec3::new(4.0, 0.0, 3.0), 0.0, 0.0);
    far_camera.set_lens(60.0_f32.to_radians(), 0.1, 100.0);
    render_viewport_skin(
        &mut context,
        &far_camera,
        &empty,
        &draws,
        &crate::SkinFrame::new(&far_entries),
        &[],
        &[],
        None,
        size,
        size,
    )?;
    let (far_pixels, srgb) = read_viewport_size(&mut context, size, size)?;
    let far_center = pixel_at(&far_pixels, size, 32, 32, srgb);
    if !(far_center[1] > 0.8 && far_center[0] < 0.2 && far_center[2] < 0.2) {
        return Err(format!(
            "skinned bounds were not used for culling: {far_center:?}"
        ));
    }

    // Cutout PBR material, a shadow-casting directional light and a selection outline exercise
    // visibility_cutout_skinned, shadow_skinned, shadow_cutout_skinned and silhouette_skinned.
    let pbr_draws = draw(pbr);
    let light = scene::ExtractedLight {
        entity: scene::Entity::from_saved(6),
        position: Vec3::new(0.0, 2.0, 2.0),
        direction: Vec3::new(0.1, -0.2, -1.0).normalize(),
        color: Vec3::ONE,
        intensity: 3.0,
        light_type: crate::material::LIGHT_DIRECTIONAL,
        range: 0.0,
        inner_cone_cos: 0.0,
        outer_cone_cos: 0.0,
    };
    context.outline = Outline {
        color: [1.0, 0.0, 0.0, 1.0],
        width: 2,
    };
    render_viewport_skin(
        &mut context,
        &camera,
        &empty,
        &pbr_draws,
        &crate::SkinFrame::new(&moved_entries),
        &[entity],
        std::slice::from_ref(&light),
        None,
        size,
        size,
    )?;
    let (cutout_pixels, srgb) = read_viewport_size(&mut context, size, size)?;
    let cutout_pixel = pixel_at(&cutout_pixels, size, 50, 32, srgb);
    let changed = cutout_pixels
        .chunks_exact(4)
        .zip(moved_pixels.chunks_exact(4))
        .filter(|(left, right)| left != right)
        .count();
    if cutout_pixel[0] == 0.0 && cutout_pixel[1] == 0.0 && cutout_pixel[2] == 0.0 {
        return Err(format!("cutout/skinned draw is black: {cutout_pixel:?}"));
    }
    if changed <= 64 {
        return Err("cutout/shadow/silhouette passes drew nothing".to_string());
    }
    Ok(())
}

fn setup_particle_context(context: &mut Context) -> Result<(Camera, u32), String> {
    let mut settings = RenderSettings::default();
    settings.tonemap = TonemapMode::None;
    settings.bloom_enabled = false;
    settings.fxaa_enabled = false;
    settings.vignette_enabled = false;
    settings.gamma_correct = false;
    context
        .set_settings(settings)
        .map_err(|error| format!("settings: {error}"))?;
    context.outline = Outline {
        color: [0.0; 4],
        width: 0,
    };
    let white = vec![255u8; 4 * 4 * 4];
    let texture = context
        .create_texture(4, 4, &white)
        .map_err(|error| format!("texture: {error}"))?;
    let texture_index = context
        .texture_index(texture)
        .map_err(|error| format!("texture index: {error}"))?;
    let mut camera = Camera::new();
    camera.set_pose(Vec3::new(0.0, 0.0, 3.0), 0.0, 0.0);
    camera.set_lens(60.0_f32.to_radians(), 0.1, 100.0);
    Ok((camera, texture_index))
}

fn diagnostics_checks(window: &Window) -> Result<(), String> {
    let mut context =
        Context::new(window, 64, 64).map_err(|error| format!("context: {error}"))?;
    let (camera, texture_index) = setup_particle_context(&mut context)?;
    if context.particle_diagnostics().map_err(|e| e.to_string())?.is_some() {
        return Err("diagnostics must be off by default".to_string());
    }
    context.set_particle_diagnostics(true);
    let ron = effect_ron("alpha", "billboard", "unlit", 0.0)
        .replace("max_particles: 64", "max_particles: 8")
        .replace("bursts: []", "bursts: [(time: 0.0, count: 100)]");
    let effect = Arc::new(particles::cook_text(&ron).expect("cooked effect"));
    let frame = ParticleFrame {
        gpu_dt: 1.0 / 60.0,
        paused: false,
        sort_enabled: true,
        effects: vec![EffectFrame {
            effect,
            texture: ParticleTextureId(texture_index),
        }],
        instances: vec![ParticleInstanceFrame {
            id: 1,
            effect_index: 0,
            backend: Backend::Gpu,
            playing: true,
            world: Mat4::IDENTITY,
            seed: 7,
            tint: [1.0; 4],
            rate_scale: 1.0,
            time_scale: 1.0,
            size_scale: 1.0,
            slot_start: 0,
            slot_capacity: 256,
        }],
        ..ParticleFrame::default()
    };
    render(&mut context, &camera, &frame, &[], &[], &[], None)?;
    let diagnostics = context
        .particle_diagnostics()
        .map_err(|error| format!("diagnostics: {error}"))?
        .ok_or_else(|| "diagnostics did not return data".to_string())?;
    if diagnostics.live_particles != 8 {
        return Err(format!(
            "live particle counter {} expected 8",
            diagnostics.live_particles
        ));
    }
    if diagnostics.dropped_spawns < 92 {
        return Err(format!(
            "dropped spawn counter {} expected at least 92",
            diagnostics.dropped_spawns
        ));
    }
    if diagnostics.queued_particles == 0 || diagnostics.active_instances != 1 {
        return Err(format!("unexpected diagnostics {diagnostics:?}"));
    }
    context.set_particle_diagnostics(false);
    if context
        .particle_diagnostics()
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err("diagnostics should stop when disabled".to_string());
    }
    Ok(())
}

#[test]
#[ignore = "opt-in GPU diagnostics test (requires Vulkan device)"]
fn particle_gpu_diagnostics_counts_live_and_dropped() {
    run_hardware(diagnostics_checks).unwrap();
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn stress_checks(window: &Window) -> Result<(), String> {
    let mut context =
        Context::new(window, 64, 64).map_err(|error| format!("context: {error}"))?;
    let (camera, texture_index) = setup_particle_context(&mut context)?;
    let capacity = context.particle_gpu_capacity();
    if capacity == 0 {
        return Err(format!(
            "GPU particle backend unavailable: {}",
            context.particle_gpu_status()
        ));
    }
    let per_instance = if capacity >= 60 * 4096 {
        4096
    } else {
        ((capacity / 60) / 64 * 64).max(64)
    };
    let instances = 60u32;
    let total_slots = per_instance * instances;
    if total_slots > capacity {
        return Err(format!(
            "test scene requests {total_slots} slots, pool has {capacity}"
        ));
    }
    let ron = format!(
        r#"(
            version: 1,
            guid: "11111111-1111-4111-8111-111111111111",
            simulation: gpu,
            deterministic: false,
            budget: (priority: 0),
            blend: alpha,
            render: billboard,
            lighting: lit,
            texture: "white.png",
            atlas: (columns: 1, rows: 1, count: 1),
            soft_distance: 0.0,
            collision_layers: [world],
            emitters: [(
                name: "stress",
                max_particles: {per_instance},
                spawn: (rate: 0.0, bursts: [(time: 0.0, count: {per_instance})], duration: 1.0, loop: false, delay: 0.0),
                shape: (kind: sphere, radius: 0.18, surface: false),
                velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 180.0, speed: [0.1, 0.4]),
                lifetime: (20.0, 20.0),
                size: [(0.0, 0.03), (1.0, 0.03)],
                color: [(0.0, [0.8, 0.85, 1.0, 0.35]), (1.0, [0.8, 0.85, 1.0, 0.35])],
                rotation: (0.0, 0.0),
                frame: random,
                modules: [
                    gravity(scale: 0.1),
                    drag(linear: 0.2),
                    turbulence(strength: 0.1, frequency: 0.5, octaves: 2),
                    collision(mode: bounce, restitution: 0.2, friction: 0.1, max_contacts: 1),
                    kill_planes([(normal: [0, -1, 0], offset: -2.0)])
                ],
                events: []
            )]
        )"#
    );
    let effect = Arc::new(particles::cook_text(&ron).expect("cooked stress effect"));
    let floor = particles::ColliderSnapshot::from_colliders(
        2.0,
        [particles::AnalyticCollider {
            shape: particles::AnalyticShape::Plane {
                normal: Vec3::Y,
                constant: 1.0,
            },
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            layer: 1,
            entity: None,
        }],
    );
    let columns = 10u32;
    let rows = 6u32;
    let mut frames = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            let index = row * columns + column;
            let x = (column as f32 - 4.5) * 0.58;
            let y = (2.5 - row as f32) * 0.45;
            frames.push(ParticleInstanceFrame {
                id: u64::from(index) + 1,
                effect_index: 0,
                backend: Backend::Gpu,
                playing: true,
                world: Mat4::from_translation(Vec3::new(x, y, 0.0)),
                seed: 100 + index,
                tint: [0.8 + (index % 3) as f32 * 0.1, 0.8, 1.0, 1.0],
                rate_scale: 1.0,
                time_scale: 1.0,
                size_scale: 1.0,
                slot_start: index * per_instance,
                slot_capacity: per_instance,
            });
        }
    }
    let frame = ParticleFrame {
        gpu_dt: 1.0 / 60.0,
        paused: false,
        sort_enabled: true,
        effects: vec![EffectFrame {
            effect,
            texture: ParticleTextureId(texture_index),
        }],
        instances: frames,
        colliders: floor,
        ..ParticleFrame::default()
    };
    context.set_particle_diagnostics(true);
    for _ in 0..10 {
        render_viewport(
            &mut context,
            &camera,
            &frame,
            &[],
            &[],
            &[],
            None,
            1920,
            1080,
        )?;
    }
    let diagnostics = context
        .particle_diagnostics()
        .map_err(|error| format!("diagnostics: {error}"))?
        .ok_or_else(|| "diagnostics missing".to_string())?;
    if diagnostics.live_particles != total_slots || diagnostics.dropped_spawns != 0 {
        return Err(format!(
            "stress scene live={} dropped={} expected {total_slots} live and no drops",
            diagnostics.live_particles, diagnostics.dropped_spawns
        ));
    }
    context.set_particle_diagnostics(false);
    let mut times = Vec::with_capacity(60);
    for _ in 0..60 {
        let start = std::time::Instant::now();
        render_viewport(
            &mut context,
            &camera,
            &frame,
            &[],
            &[],
            &[],
            None,
            1920,
            1080,
        )?;
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    context.wait_frame().map_err(|error| format!("wait: {error}"))?;
    let mut empty_times = Vec::with_capacity(60);
    let empty = ParticleFrame::default();
    for _ in 0..60 {
        let start = std::time::Instant::now();
        render_viewport(
            &mut context,
            &camera,
            &empty,
            &[],
            &[],
            &[],
            None,
            1920,
            1080,
        )?;
        empty_times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    context.wait_frame().map_err(|error| format!("wait: {error}"))?;
    times.sort_by(f64::total_cmp);
    empty_times.sort_by(f64::total_cmp);
    println!(
        "particle GPU stress: pool={capacity} pool_bytes={} instances={instances} slots/instance={per_instance} live={} queue={} dropped={} frame_ms p50={:.3} p95={:.3} p99={:.3}; empty p50={:.3} p95={:.3} p99={:.3}",
        context.particle_pool_memory(),
        diagnostics.live_particles,
        diagnostics.queued_particles,
        diagnostics.dropped_spawns,
        percentile(&times, 0.50),
        percentile(&times, 0.95),
        percentile(&times, 0.99),
        percentile(&empty_times, 0.50),
        percentile(&empty_times, 0.95),
        percentile(&empty_times, 0.99),
    );
    Ok(())
}

#[test]
#[ignore = "opt-in GPU stress/measurement test (requires Vulkan device)"]
fn particle_gpu_stress_60_instances_measurement() {
    run_hardware(stress_checks).unwrap();
}

const PARITY_SIZE: u32 = 64;

fn parity_checks(window: &Window) -> Result<(), String> {
    let mut context =
        Context::new(window, 64, 64).map_err(|error| format!("context: {error}"))?;
    let (camera, texture_index) = setup_particle_context(&mut context)?;
    let ron = r#"(
        version: 1,
        guid: "11111111-1111-4111-8111-111111111111",
        simulation: cpu,
        deterministic: false,
        budget: (priority: 0),
        blend: alpha,
        render: billboard,
        lighting: unlit,
        texture: "white.png",
        atlas: (columns: 2, rows: 2, count: 4),
        soft_distance: 0.0,
        collision_layers: [world],
        emitters: [(
            name: "parity",
            max_particles: 64,
            spawn: (rate: 0.0, bursts: [(time: 0.0, count: 24)], duration: 1.0, loop: false, delay: 0.0),
            shape: (kind: sphere, radius: 0.3, surface: false),
            velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 45.0, speed: [0.5, 1.5], radial: 0.1),
            lifetime: (2.0, 3.0),
            size: [(0.0, 0.25), (0.5, 0.4), (1.0, 0.15)],
            color: [(0.0, [1.0, 0.8, 0.4, 1.0]), (1.0, [0.4, 0.2, 0.1, 0.0])],
            rotation: (0.0, 2.0),
            frame: sequence,
            modules: [
                gravity(scale: 0.5),
                drag(linear: 0.2),
                wind(vector: [0.2, 0.0, 0.0]),
                turbulence(strength: 0.5, frequency: 1.0, octaves: 2),
                collision(mode: bounce, restitution: 0.3, friction: 0.2, max_contacts: 2),
                kill_planes([(normal: [0, -1, 0], offset: -2.5)])
            ],
            events: []
        )]
    )"#;
    let effect = Arc::new(particles::cook_text(ron).expect("cooked parity effect"));
    let colliders = ColliderSnapshot::from_colliders(
        1.0,
        [
            AnalyticCollider {
                shape: AnalyticShape::Plane {
                    normal: Vec3::Y,
                    constant: 0.5,
                },
                position: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                layer: 1,
                entity: None,
            },
            AnalyticCollider {
                shape: AnalyticShape::Sphere { radius: 0.2 },
                position: Vec3::new(0.1, 0.35, 0.0),
                rotation: Quat::IDENTITY,
                layer: 1,
                entity: None,
            },
        ],
    );
    let dt = particles::SIM_TICK;
    let mut cpu = CpuRuntime::new();
    let mut desc = CpuInstanceDesc::new(Arc::clone(&effect));
    desc.seed = 17;
    desc.component_seed = 17;
    desc.stable_order = 1;
    cpu.activate(desc).map_err(|error| format!("cpu activate: {error:?}"))?;
    let mut commands = ParticleCommandBuffer::new();
    for tick in 0..40u64 {
        cpu.step(tick, &colliders, &mut commands);
    }
    let cpu_live = cpu.alive_count();
    let cpu_frame = ParticleFrame {
        sort_enabled: true,
        effects: vec![EffectFrame {
            effect: Arc::clone(&effect),
            texture: ParticleTextureId(texture_index),
        }],
        cpu_particles: cpu.pack_particles(1.0, &[0]),
        ..ParticleFrame::default()
    };
    render_viewport(
        &mut context,
        &camera,
        &cpu_frame,
        &[],
        &[],
        &[],
        None,
        PARITY_SIZE,
        PARITY_SIZE,
    )?;
    let (cpu_pixels, srgb) = read_viewport_size(&mut context, PARITY_SIZE, PARITY_SIZE)?;

    let gpu_frame = ParticleFrame {
        gpu_dt: dt,
        paused: false,
        sort_enabled: true,
        effects: vec![EffectFrame {
            effect: Arc::clone(&effect),
            texture: ParticleTextureId(texture_index),
        }],
        instances: vec![ParticleInstanceFrame {
            id: 1,
            effect_index: 0,
            backend: Backend::Gpu,
            playing: true,
            world: Mat4::IDENTITY,
            seed: 17,
            tint: [1.0; 4],
            rate_scale: 1.0,
            time_scale: 1.0,
            size_scale: 1.0,
            slot_start: 0,
            slot_capacity: 256,
        }],
        colliders,
        ..ParticleFrame::default()
    };
    for _ in 0..40 {
        render_viewport(
            &mut context,
            &camera,
            &gpu_frame,
            &[],
            &[],
            &[],
            None,
            PARITY_SIZE,
            PARITY_SIZE,
        )?;
    }
    let (gpu_pixels, _) = read_viewport_size(&mut context, PARITY_SIZE, PARITY_SIZE)?;
    if cpu_live == 0 {
        return Err("CPU parity scene produced no live particles".to_string());
    }
    let mut sum = 0.0f64;
    let mut max = 0.0f32;
    let mut energy = 0.0f64;
    for y in 0..PARITY_SIZE {
        for x in 0..PARITY_SIZE {
            let a = pixel_at(&cpu_pixels, PARITY_SIZE, x, y, srgb);
            let b = pixel_at(&gpu_pixels, PARITY_SIZE, x, y, srgb);
            for channel in 0..3 {
                let diff = (a[channel] - b[channel]).abs();
                sum += f64::from(diff);
                max = max.max(diff);
                energy += f64::from(a[channel]);
            }
        }
    }
    let count = f64::from(PARITY_SIZE * PARITY_SIZE * 3);
    let mean = sum / count;
    let mean_energy = energy / count;
    println!(
        "particle parity: cpu_live={cpu_live} mean_abs_diff={mean:.5} max_abs_diff={max:.4} mean_energy={mean_energy:.5}"
    );
    if mean_energy <= 0.001 {
        return Err("parity image is empty".to_string());
    }
    if mean > 0.01 || max > 0.25 {
        return Err(format!(
            "CPU/GPU parity mismatch: mean {mean:.5}, max {max:.4}"
        ));
    }
    Ok(())
}

#[test]
#[ignore = "opt-in GPU parity test (requires Vulkan device)"]
fn particle_cpu_gpu_visual_parity() {
    run_hardware(parity_checks).unwrap();
}
