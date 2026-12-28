use std::mem::size_of;

use ash::{Device, Instance, vk};
use particles::{
    BlendMode, EffectRenderData, MAX_CPU_SLOTS, MAX_GPU_SLOTS, ParticleFrame, ParticleTextureId,
    RenderParticle,
};

use crate::Error;
use crate::gpu::{GpuBuffer, GpuImage};
use crate::shader::DrawBinding;
use crate::shader::layout::{PARTICLE_PUSH_BYTES, frame_push_stages};

pub const MAX_EFFECTS: u32 = 256;
pub const PARTICLE_QUEUE_CAPACITY: u32 = MAX_GPU_SLOTS + MAX_CPU_SLOTS;
pub const RADIX_BLOCK: u32 = 256;
pub const RADIX_BLOCKS: u32 = (PARTICLE_QUEUE_CAPACITY + RADIX_BLOCK - 1) / RADIX_BLOCK;

const SET2_BINDINGS: [(u32, vk::DescriptorType); 14] = [
    (0, vk::DescriptorType::STORAGE_BUFFER),
    (1, vk::DescriptorType::STORAGE_BUFFER),
    (2, vk::DescriptorType::STORAGE_BUFFER),
    (3, vk::DescriptorType::STORAGE_BUFFER),
    (4, vk::DescriptorType::STORAGE_BUFFER),
    (5, vk::DescriptorType::STORAGE_BUFFER),
    (6, vk::DescriptorType::STORAGE_BUFFER),
    (7, vk::DescriptorType::STORAGE_BUFFER),
    (8, vk::DescriptorType::STORAGE_BUFFER),
    (9, vk::DescriptorType::STORAGE_BUFFER),
    (10, vk::DescriptorType::STORAGE_BUFFER),
    (11, vk::DescriptorType::STORAGE_IMAGE),
    (12, vk::DescriptorType::SAMPLED_IMAGE),
    (13, vk::DescriptorType::SAMPLED_IMAGE),
];

#[repr(C)]
#[derive(Clone, Copy)]
struct ParticlePush {
    cpu_count: u32,
    max_queue: u32,
    sort_enabled: u32,
    effect_count: u32,
    shift: u32,
    pass_index: u32,
    pad: [u32; 10],
}

const _: () = assert!(size_of::<ParticlePush>() == PARTICLE_PUSH_BYTES as usize);
const _: () = assert!(size_of::<RenderParticle>() == 64);
const _: () = assert!(size_of::<EffectRenderData>() == 64);

impl ParticlePush {
    fn new() -> Self {
        Self {
            cpu_count: 0,
            max_queue: PARTICLE_QUEUE_CAPACITY,
            sort_enabled: 0,
            effect_count: 0,
            shift: 0,
            pass_index: 0,
            pad: [0; 10],
        }
    }

    fn bytes(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                size_of::<ParticlePush>(),
            )
        }
    }
}

#[derive(Clone, Copy)]
pub struct ParticleShaders {
    pub expand: DrawBinding,
    pub radix_hist: DrawBinding,
    pub radix_prefix: DrawBinding,
    pub radix_scatter: DrawBinding,
    pub args: DrawBinding,
    pub depth: DrawBinding,
    pub depth_msaa: DrawBinding,
    pub draw: DrawBinding,
}

impl ParticleShaders {
    pub fn load(shaders: &mut crate::shader::ShaderSet) -> Result<Self, Error> {
        Ok(Self {
            expand: shaders.compute("particle_expand")?,
            radix_hist: shaders.compute("particle_radix_hist")?,
            radix_prefix: shaders.compute("particle_radix_prefix")?,
            radix_scatter: shaders.compute("particle_radix_scatter")?,
            args: shaders.compute("particle_args")?,
            depth: shaders.compute("particle_depth")?,
            depth_msaa: shaders.compute("particle_depth_msaa")?,
            draw: shaders.pipeline("particle", &[])?,
        })
    }
}

struct DepthResolve {
    image: GpuImage,
    extent: vk::Extent2D,
    layout: vk::ImageLayout,
}

#[allow(dead_code)]
pub struct Particles {
    device: Device,
    instance: Instance,
    physical_device: vk::PhysicalDevice,
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    input_particles: GpuBuffer,
    cpu_upload: GpuBuffer,
    queue_particles: GpuBuffer,
    effects: GpuBuffer,
    keys_a: GpuBuffer,
    keys_b: GpuBuffer,
    values_a: GpuBuffer,
    values_b: GpuBuffer,
    histogram: GpuBuffer,
    offsets: GpuBuffer,
    counters: GpuBuffer,
    draw_args: GpuBuffer,
    depth_resolve: Option<DepthResolve>,
    last_resolved_view: vk::ImageView,
    last_scene_view: vk::ImageView,
    effect_data: Vec<EffectRenderData>,
    cpu_count: u32,
    effect_count: u32,
    sort_enabled: bool,
    active: bool,
}

impl Drop for Particles {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device
                .destroy_pipeline_layout(self.pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

impl Particles {
    pub fn create(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        bindless_layout: vk::DescriptorSetLayout,
        frame_layout: vk::DescriptorSetLayout,
    ) -> Result<Self, Error> {
        let render_size = size_of::<RenderParticle>() as vk::DeviceSize;
        let effect_size = size_of::<EffectRenderData>() as vk::DeviceSize;
        let input_particles = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            u64::from(MAX_CPU_SLOTS) * render_size,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        let cpu_upload = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            u64::from(MAX_CPU_SLOTS) * render_size,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let queue_particles = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            u64::from(PARTICLE_QUEUE_CAPACITY) * render_size,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let effects = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            u64::from(MAX_EFFECTS) * effect_size,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let word = size_of::<u32>() as vk::DeviceSize;
        let sort_bytes = u64::from(PARTICLE_QUEUE_CAPACITY) * word;
        let keys_a = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            sort_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let keys_b = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            sort_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let values_a = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            sort_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let values_b = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            sort_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let block_bytes = u64::from(RADIX_BLOCKS) * u64::from(RADIX_BLOCK) * word;
        let histogram = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            block_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let offsets = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            block_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let counters = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            16 * word,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        let draw_args = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            16,
            vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::INDIRECT_BUFFER
                | vk::BufferUsageFlags::TRANSFER_DST,
        )?;

        let set_layout = create_set_layout(device)?;
        let pipeline_layout =
            match create_pipeline_layout(device, bindless_layout, frame_layout, set_layout) {
                Ok(layout) => layout,
                Err(err) => {
                    unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                    return Err(err);
                }
            };
        let pool = match create_pool(device) {
            Ok(pool) => pool,
            Err(err) => {
                unsafe {
                    device.destroy_pipeline_layout(pipeline_layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(err);
            }
        };
        let set = match allocate_set(device, pool, set_layout) {
            Ok(set) => set,
            Err(err) => {
                unsafe {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_pipeline_layout(pipeline_layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(err);
            }
        };
        write_static_descriptors(
            device,
            set,
            &[
                input_particles.buffer,
                queue_particles.buffer,
                effects.buffer,
                keys_a.buffer,
                keys_b.buffer,
                values_a.buffer,
                values_b.buffer,
                histogram.buffer,
                offsets.buffer,
                counters.buffer,
                draw_args.buffer,
            ],
        );
        Ok(Self {
            device: device.clone(),
            instance: instance.clone(),
            physical_device,
            set_layout,
            pipeline_layout,
            pool,
            set,
            input_particles,
            cpu_upload,
            queue_particles,
            effects,
            keys_a,
            keys_b,
            values_a,
            values_b,
            histogram,
            offsets,
            counters,
            draw_args,
            depth_resolve: None,
            last_resolved_view: vk::ImageView::null(),
            last_scene_view: vk::ImageView::null(),
            effect_data: Vec::with_capacity(MAX_EFFECTS as usize),
            cpu_count: 0,
            effect_count: 0,
            sort_enabled: false,
            active: false,
        })
    }

    pub fn pipeline_layout(&self) -> vk::PipelineLayout {
        self.pipeline_layout
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn deactivate(&mut self) {
        self.active = false;
        self.cpu_count = 0;
        self.effect_count = 0;
    }

    pub fn prepare(&mut self, frame: &ParticleFrame, fallback_texture: u32) -> Result<(), Error> {
        self.effect_data.clear();
        for effect in &frame.effects {
            if self.effect_data.len() >= MAX_EFFECTS as usize {
                break;
            }
            let mut data = EffectRenderData::from_params(&effect.effect.params, 0, 0);
            data.texture_index = if effect.texture == ParticleTextureId::INVALID {
                fallback_texture
            } else {
                effect.texture.0
            };
            self.effect_data.push(data);
        }
        if self.effect_data.is_empty() {
            self.effect_data.push(default_effect(fallback_texture));
        }
        let any_alpha = self
            .effect_data
            .iter()
            .any(|effect| effect.blend == BlendMode::Alpha.code());
        self.effect_count = self.effect_data.len() as u32;
        let effects = self.effects.mapped().cast::<EffectRenderData>();
        for (index, effect) in self.effect_data.iter().enumerate() {
            unsafe { effects.add(index).write(*effect) };
        }
        self.cpu_count = frame.cpu_particles.len().min(MAX_CPU_SLOTS as usize) as u32;
        if self.cpu_count > 0 {
            let dst = self.cpu_upload.mapped().cast::<RenderParticle>();
            for (index, particle) in frame
                .cpu_particles
                .iter()
                .take(self.cpu_count as usize)
                .enumerate()
            {
                unsafe { dst.add(index).write(*particle) };
            }
        }
        self.sort_enabled = frame.sort_enabled || any_alpha;
        self.active = self.cpu_count > 0 || frame.has_gpu_instances();
        Ok(())
    }

    pub fn ensure_targets(
        &mut self,
        extent: vk::Extent2D,
        scene_depth_view: vk::ImageView,
    ) -> Result<(), Error> {
        if extent.width == 0 || extent.height == 0 {
            return Ok(());
        }
        let recreate = self
            .depth_resolve
            .as_ref()
            .is_none_or(|target| target.extent != extent);
        if recreate {
            let image = GpuImage::storage_sampled(
                &self.instance,
                self.physical_device,
                &self.device,
                extent,
                vk::Format::R32_SFLOAT,
            )?;
            self.depth_resolve = Some(DepthResolve {
                image,
                extent,
                layout: vk::ImageLayout::UNDEFINED,
            });
            self.last_resolved_view = vk::ImageView::null();
        }
        let resolved_view = self
            .depth_resolve
            .as_ref()
            .map(|target| target.image.view)
            .unwrap_or(vk::ImageView::null());
        if resolved_view != self.last_resolved_view || scene_depth_view != self.last_scene_view {
            self.write_depth_descriptors(resolved_view, scene_depth_view);
            self.last_resolved_view = resolved_view;
            self.last_scene_view = scene_depth_view;
        }
        Ok(())
    }

    fn write_depth_descriptors(
        &self,
        resolved_view: vk::ImageView,
        scene_depth_view: vk::ImageView,
    ) {
        let storage = [vk::DescriptorImageInfo::default()
            .image_view(resolved_view)
            .image_layout(vk::ImageLayout::GENERAL)];
        let sampled = [vk::DescriptorImageInfo::default()
            .image_view(resolved_view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let depth = [vk::DescriptorImageInfo::default()
            .image_view(scene_depth_view)
            .image_layout(vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL)];
        let writes = [
            image_write(self.set, 11, vk::DescriptorType::STORAGE_IMAGE, &storage),
            image_write(self.set, 12, vk::DescriptorType::SAMPLED_IMAGE, &sampled),
            image_write(self.set, 13, vk::DescriptorType::SAMPLED_IMAGE, &depth),
        ];
        unsafe { self.device.update_descriptor_sets(&writes, &[]) };
    }

    fn push_constants(&self) -> ParticlePush {
        let mut push = ParticlePush::new();
        push.cpu_count = self.cpu_count;
        push.sort_enabled = u32::from(self.sort_enabled);
        push.effect_count = self.effect_count;
        push
    }

    pub fn record_compute(
        &mut self,
        device: &ash::Device,
        command_buffer: vk::CommandBuffer,
        shaders: &ParticleShaders,
        bindless_set: vk::DescriptorSet,
        frame_set: vk::DescriptorSet,
        msaa_samples: vk::SampleCountFlags,
        extent: vk::Extent2D,
    ) {
        let sets = [bindless_set, frame_set, self.set];
        let mut push = self.push_constants();

        if self.cpu_count > 0 {
            let upload = vk::BufferMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::HOST)
                .src_access_mask(vk::AccessFlags2::HOST_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::TRANSFER)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
                .buffer(self.cpu_upload.buffer)
                .offset(0)
                .size(vk::WHOLE_SIZE);
            let prepare =
                vk::DependencyInfo::default().buffer_memory_barriers(std::slice::from_ref(&upload));
            unsafe { device.cmd_pipeline_barrier2(command_buffer, &prepare) };
            let size = u64::from(self.cpu_count) * size_of::<RenderParticle>() as u64;
            let copy = vk::BufferCopy::default()
                .src_offset(0)
                .dst_offset(0)
                .size(size);
            unsafe {
                device.cmd_copy_buffer(
                    command_buffer,
                    self.cpu_upload.buffer,
                    self.input_particles.buffer,
                    &[copy],
                )
            };
            let read = vk::BufferMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ)
                .buffer(self.input_particles.buffer)
                .offset(0)
                .size(vk::WHOLE_SIZE);
            let dependency =
                vk::DependencyInfo::default().buffer_memory_barriers(std::slice::from_ref(&read));
            unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
        }
        let effects_barrier = vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::HOST)
            .src_access_mask(vk::AccessFlags2::HOST_WRITE)
            .dst_stage_mask(
                vk::PipelineStageFlags2::VERTEX_SHADER
                    | vk::PipelineStageFlags2::FRAGMENT_SHADER
                    | vk::PipelineStageFlags2::COMPUTE_SHADER,
            )
            .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ)
            .buffer(self.effects.buffer)
            .offset(0)
            .size(vk::WHOLE_SIZE);
        let effects_dependency = vk::DependencyInfo::default()
            .buffer_memory_barriers(std::slice::from_ref(&effects_barrier));
        unsafe { device.cmd_pipeline_barrier2(command_buffer, &effects_dependency) };

        let fill = vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::TRANSFER)
            .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .buffer(self.counters.buffer)
            .offset(0)
            .size(vk::WHOLE_SIZE);
        let fill_dependency =
            vk::DependencyInfo::default().buffer_memory_barriers(std::slice::from_ref(&fill));
        unsafe { device.cmd_pipeline_barrier2(command_buffer, &fill_dependency) };
        unsafe {
            device.cmd_fill_buffer(command_buffer, self.counters.buffer, 0, 16, 0);
        }
        let fill_done = vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(
                vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
            )
            .buffer(self.counters.buffer)
            .offset(0)
            .size(vk::WHOLE_SIZE);
        let fill_done_dependency =
            vk::DependencyInfo::default().buffer_memory_barriers(std::slice::from_ref(&fill_done));
        unsafe { device.cmd_pipeline_barrier2(command_buffer, &fill_done_dependency) };

        if self.cpu_count > 0 {
            dispatch(
                device,
                command_buffer,
                &shaders.expand,
                &sets,
                &push,
                self.cpu_count.div_ceil(64),
            );
            compute_barrier(device, command_buffer);
        }
        let max_blocks = self.cpu_count.div_ceil(RADIX_BLOCK);
        if self.sort_enabled && max_blocks > 0 {
            for pass in 0..4u32 {
                push.shift = pass * 8;
                push.pass_index = pass;
                dispatch(
                    device,
                    command_buffer,
                    &shaders.radix_hist,
                    &sets,
                    &push,
                    max_blocks,
                );
                compute_barrier(device, command_buffer);
                dispatch(
                    device,
                    command_buffer,
                    &shaders.radix_prefix,
                    &sets,
                    &push,
                    1,
                );
                compute_barrier(device, command_buffer);
                dispatch(
                    device,
                    command_buffer,
                    &shaders.radix_scatter,
                    &sets,
                    &push,
                    max_blocks.div_ceil(64),
                );
                compute_barrier(device, command_buffer);
            }
        }
        push.shift = 0;
        push.pass_index = 0;
        dispatch(device, command_buffer, &shaders.args, &sets, &push, 1);

        let indirect = vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::DRAW_INDIRECT)
            .dst_access_mask(vk::AccessFlags2::INDIRECT_COMMAND_READ)
            .buffer(self.draw_args.buffer)
            .offset(0)
            .size(vk::WHOLE_SIZE);
        let storage = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(
                vk::PipelineStageFlags2::VERTEX_SHADER | vk::PipelineStageFlags2::FRAGMENT_SHADER,
            )
            .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ);
        let ready = vk::DependencyInfo::default()
            .memory_barriers(std::slice::from_ref(&storage))
            .buffer_memory_barriers(std::slice::from_ref(&indirect));
        unsafe { device.cmd_pipeline_barrier2(command_buffer, &ready) };

        self.record_depth_resolve(device, command_buffer, shaders, &sets, msaa_samples, extent);
    }

    fn record_depth_resolve(
        &mut self,
        device: &ash::Device,
        command_buffer: vk::CommandBuffer,
        shaders: &ParticleShaders,
        sets: &[vk::DescriptorSet; 3],
        msaa_samples: vk::SampleCountFlags,
        extent: vk::Extent2D,
    ) {
        let Some(target) = self.depth_resolve.as_ref() else {
            return;
        };
        let image = target.image.image();
        if target.layout != vk::ImageLayout::GENERAL {
            let (src_stage, src_access) = if target.layout == vk::ImageLayout::UNDEFINED {
                (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE)
            } else {
                (
                    vk::PipelineStageFlags2::FRAGMENT_SHADER,
                    vk::AccessFlags2::SHADER_SAMPLED_READ,
                )
            };
            let to_general = color_barrier(
                image,
                src_stage,
                src_access,
                vk::PipelineStageFlags2::COMPUTE_SHADER,
                vk::AccessFlags2::SHADER_STORAGE_WRITE,
                target.layout,
                vk::ImageLayout::GENERAL,
            );
            barrier_images(device, command_buffer, &[to_general]);
            if let Some(target) = self.depth_resolve.as_mut() {
                target.layout = vk::ImageLayout::GENERAL;
            }
        }
        let pipeline = if msaa_samples == vk::SampleCountFlags::TYPE_1 {
            &shaders.depth
        } else {
            &shaders.depth_msaa
        };
        unsafe {
            device.cmd_bind_pipeline(
                command_buffer,
                vk::PipelineBindPoint::COMPUTE,
                pipeline.pipeline,
            );
            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::COMPUTE,
                pipeline.layout,
                0,
                sets,
                &[],
            );
            device.cmd_dispatch(
                command_buffer,
                extent.width.div_ceil(8),
                extent.height.div_ceil(8),
                1,
            );
        }
        let to_sampled = color_barrier(
            image,
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_STORAGE_WRITE,
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        );
        barrier_images(device, command_buffer, &[to_sampled]);
        if let Some(target) = self.depth_resolve.as_mut() {
            target.layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        }
    }

    pub fn record_draw(
        &self,
        device: &ash::Device,
        command_buffer: vk::CommandBuffer,
        shaders: &ParticleShaders,
        bindless_set: vk::DescriptorSet,
        frame_set: vk::DescriptorSet,
        hdr_view: vk::ImageView,
        extent: vk::Extent2D,
    ) {
        let push = self.push_constants();
        let attachment = vk::RenderingAttachmentInfo::default()
            .image_view(hdr_view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE);
        let rendering = vk::RenderingInfo::default()
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent,
            })
            .layer_count(1)
            .color_attachments(std::slice::from_ref(&attachment));
        let sets = [bindless_set, frame_set, self.set];
        unsafe {
            device.cmd_begin_rendering(command_buffer, &rendering);
            device.cmd_bind_pipeline(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                shaders.draw.pipeline,
            );
            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                shaders.draw.layout,
                0,
                &sets,
                &[],
            );
            device.cmd_push_constants(
                command_buffer,
                shaders.draw.layout,
                shaders.draw.push_stages,
                shaders.draw.push_offset,
                push.bytes(),
            );
            device.cmd_set_viewport(
                command_buffer,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: extent.width as f32,
                    height: extent.height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            device.cmd_set_scissor(
                command_buffer,
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent,
                }],
            );
            device.cmd_draw_indirect(
                command_buffer,
                self.draw_args.buffer,
                0,
                1,
                size_of::<vk::DrawIndirectCommand>() as u32,
            );
            device.cmd_end_rendering(command_buffer);
        }
    }
}

fn default_effect(texture_index: u32) -> EffectRenderData {
    EffectRenderData {
        texture_index,
        blend: BlendMode::Alpha.code(),
        render_mode: 0,
        lighting: 0,
        atlas_columns: 1,
        atlas_rows: 1,
        atlas_count: 1,
        atlas_frame_start: 0,
        soft_distance: 0.0,
        collision_layers: 0,
        flags: 0,
        pad0: 0,
        luts_index: 0,
        emitter_start: 0,
        emitter_count: 0,
        pad1: 0,
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch(
    device: &Device,
    command_buffer: vk::CommandBuffer,
    pipeline: &DrawBinding,
    sets: &[vk::DescriptorSet; 3],
    push: &ParticlePush,
    groups_x: u32,
) {
    if groups_x == 0 {
        return;
    }
    unsafe {
        device.cmd_bind_pipeline(
            command_buffer,
            vk::PipelineBindPoint::COMPUTE,
            pipeline.pipeline,
        );
        device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::COMPUTE,
            pipeline.layout,
            0,
            sets,
            &[],
        );
        device.cmd_push_constants(
            command_buffer,
            pipeline.layout,
            pipeline.push_stages,
            pipeline.push_offset,
            push.bytes(),
        );
        device.cmd_dispatch(command_buffer, groups_x, 1, 1);
    }
}

fn compute_barrier(device: &Device, command_buffer: vk::CommandBuffer) {
    let barrier = vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
        .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
        .dst_access_mask(
            vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
        );
    let dependency = vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&barrier));
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
}

fn color_barrier(
    image: vk::Image,
    src_stage: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .src_stage_mask(src_stage)
        .src_access_mask(src_access)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access)
        .old_layout(old_layout)
        .new_layout(new_layout)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        })
}

fn barrier_images(
    device: &Device,
    command_buffer: vk::CommandBuffer,
    barriers: &[vk::ImageMemoryBarrier2<'_>],
) {
    let dependency: vk::DependencyInfo<'_> =
        vk::DependencyInfo::default().image_memory_barriers(barriers);
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
}

fn create_set_layout(device: &Device) -> Result<vk::DescriptorSetLayout, Error> {
    let stages = frame_push_stages();
    let bindings: Vec<vk::DescriptorSetLayoutBinding<'_>> = SET2_BINDINGS
        .iter()
        .map(|(binding, ty)| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(*binding)
                .descriptor_type(*ty)
                .descriptor_count(1)
                .stage_flags(stages)
        })
        .collect();
    let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
    unsafe {
        device
            .create_descriptor_set_layout(&info, None)
            .map_err(Error::from)
    }
}

fn create_pipeline_layout(
    device: &Device,
    bindless_layout: vk::DescriptorSetLayout,
    frame_layout: vk::DescriptorSetLayout,
    particle_layout: vk::DescriptorSetLayout,
) -> Result<vk::PipelineLayout, Error> {
    let push = vk::PushConstantRange::default()
        .stage_flags(frame_push_stages())
        .offset(0)
        .size(PARTICLE_PUSH_BYTES);
    let layouts = [bindless_layout, frame_layout, particle_layout];
    let info = vk::PipelineLayoutCreateInfo::default()
        .set_layouts(&layouts)
        .push_constant_ranges(std::slice::from_ref(&push));
    unsafe {
        device
            .create_pipeline_layout(&info, None)
            .map_err(Error::from)
    }
}

fn create_pool(device: &Device) -> Result<vk::DescriptorPool, Error> {
    let sizes = [
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::STORAGE_BUFFER,
            descriptor_count: 11,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::STORAGE_IMAGE,
            descriptor_count: 1,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLED_IMAGE,
            descriptor_count: 2,
        },
    ];
    let info = vk::DescriptorPoolCreateInfo::default()
        .max_sets(1)
        .pool_sizes(&sizes);
    unsafe {
        device
            .create_descriptor_pool(&info, None)
            .map_err(Error::from)
    }
}

fn allocate_set(
    device: &Device,
    pool: vk::DescriptorPool,
    layout: vk::DescriptorSetLayout,
) -> Result<vk::DescriptorSet, Error> {
    let info = vk::DescriptorSetAllocateInfo::default()
        .descriptor_pool(pool)
        .set_layouts(std::slice::from_ref(&layout));
    let sets = unsafe { device.allocate_descriptor_sets(&info)? };
    sets.into_iter().next().ok_or(Error::NoBindless)
}

fn write_static_descriptors(device: &Device, set: vk::DescriptorSet, buffers: &[vk::Buffer; 11]) {
    let infos: Vec<vk::DescriptorBufferInfo> = buffers
        .iter()
        .map(|buffer| {
            vk::DescriptorBufferInfo::default()
                .buffer(*buffer)
                .offset(0)
                .range(vk::WHOLE_SIZE)
        })
        .collect();
    let writes: Vec<vk::WriteDescriptorSet<'_>> = infos
        .iter()
        .enumerate()
        .map(|(binding, info)| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(info))
        })
        .collect();
    unsafe { device.update_descriptor_sets(&writes, &[]) };
}

fn image_write<'a>(
    set: vk::DescriptorSet,
    binding: u32,
    ty: vk::DescriptorType,
    info: &'a [vk::DescriptorImageInfo],
) -> vk::WriteDescriptorSet<'a> {
    vk::WriteDescriptorSet::default()
        .dst_set(set)
        .dst_binding(binding)
        .descriptor_type(ty)
        .image_info(info)
}
