use std::sync::Arc;

use ash::vk;
use glam::{Mat4, Quat, Vec3};
use particles::{
    Backend, CookedEffect, EffectFrame, ParticleFrame, ParticleInstanceFrame, ParticleTextureId,
    RenderParticle,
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
    let status = context
        .draw(
            camera,
            draws,
            selection,
            lights,
            environment,
            u32::MAX,
            frame,
            RenderTarget::Viewport([WIDTH, HEIGHT]),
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
    let offset = ((y * WIDTH + x) * 4) as usize;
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

#[test]
fn particle_pipeline_draws_through_offscreen_viewport() {
    run_hardware(run_checks).unwrap();
}
