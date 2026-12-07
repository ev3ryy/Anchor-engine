use ash::{Device, Instance, vk};

use crate::Error;
use crate::commands::CommandBundle;
#[cfg(feature = "tracy")]
use crate::gpu;
#[cfg(feature = "tracy")]
use crate::gpu_mem;

#[cfg(feature = "tracy")]
const QUERY_COUNT: u32 = 64;
#[cfg(feature = "tracy")]
const CAPTURE_WIDTH: u32 = 320;
#[cfg(feature = "tracy")]
const CAPTURE_HEIGHT: u32 = 180;
#[cfg(feature = "tracy")]
const CAPTURE_EVERY: u32 = 4;

pub struct GpuProfiler {
    #[cfg(feature = "tracy")]
    live: Option<Live>,
}

pub struct GpuZone {
    #[cfg(feature = "tracy")]
    span: Option<profile::GpuSpan>,
    #[cfg(feature = "tracy")]
    start: Option<u32>,
    ended: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CaptureSource {
    None,
    Swapchain,
    Scene,
}

#[cfg(feature = "tracy")]
struct PendingZone {
    span: profile::GpuSpan,
    start: u32,
    end: u32,
}

#[cfg(feature = "tracy")]
struct Capture {
    image: vk::Image,
    image_memory: vk::DeviceMemory,
    staging: vk::Buffer,
    staging_memory: vk::DeviceMemory,
    mapped: *mut u8,
    format: vk::Format,
    swap_rb: bool,
    layout: vk::ImageLayout,
    bytes: vk::DeviceSize,
}

#[cfg(feature = "tracy")]
struct Live {
    instance: Instance,
    physical_device: vk::PhysicalDevice,
    device: Device,
    pool: vk::QueryPool,
    period: f32,
    context: Option<profile::GpuContext>,
    pending: Vec<PendingZone>,
    used: u32,
    submitted: bool,
    last_timestamp: i64,
    capture_frame: u32,
    capture_pending: bool,
    capture: Option<Capture>,
}

impl GpuProfiler {
    pub fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        commands: &CommandBundle,
        queue: vk::Queue,
    ) -> Self {
        #[cfg(not(feature = "tracy"))]
        {
            let _ = (instance, physical_device, device, commands, queue);
            Self {}
        }
        #[cfg(feature = "tracy")]
        {
            let properties = unsafe { instance.get_physical_device_properties(physical_device) };
            if properties.limits.timestamp_compute_and_graphics != vk::TRUE
                || properties.limits.timestamp_period == 0.0
            {
                return Self { live: None };
            }
            match Live::start(
                instance,
                physical_device,
                device,
                commands,
                queue,
                properties.limits.timestamp_period,
            ) {
                Ok(live) => Self { live: Some(live) },
                Err(err) => {
                    eprintln!("gpu profiler disabled: {err}");
                    Self { live: None }
                }
            }
        }
    }

    pub fn collect(&mut self, device: &Device) -> Result<(), Error> {
        #[cfg(not(feature = "tracy"))]
        {
            let _ = device;
            Ok(())
        }
        #[cfg(feature = "tracy")]
        {
            let Some(live) = self.live.as_mut() else {
                return Ok(());
            };
            live.collect(device)
        }
    }

    pub fn discard(&mut self) {
        #[cfg(feature = "tracy")]
        if let Some(live) = self.live.as_mut() {
            live.discard();
        }
    }

    pub fn begin_commands(&mut self, device: &Device, command_buffer: vk::CommandBuffer) {
        #[cfg(feature = "tracy")]
        if let Some(live) = self.live.as_mut() {
            live.begin_commands(device, command_buffer);
        }
        #[cfg(not(feature = "tracy"))]
        let _ = (device, command_buffer);
    }

    pub fn mark_submitted(&mut self) {
        #[cfg(feature = "tracy")]
        if let Some(live) = self.live.as_mut() {
            live.submitted = true;
        }
    }

    #[cfg(feature = "tracy")]
    pub fn open(
        &mut self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        location: &'static profile::SpanLocation,
    ) -> GpuZone {
        let Some(live) = self.live.as_mut() else {
            return GpuZone::empty();
        };
        live.open(device, command_buffer, location)
    }

    #[cfg(not(feature = "tracy"))]
    pub fn open_noop(&mut self) -> GpuZone {
        GpuZone::empty()
    }

    pub fn end(&mut self, zone: &mut GpuZone, device: &Device, command_buffer: vk::CommandBuffer) {
        #[cfg(feature = "tracy")]
        if let Some(live) = self.live.as_mut() {
            live.end(zone, device, command_buffer);
            return;
        }
        let _ = (device, command_buffer);
        zone.ended = true;
    }

    pub fn record_capture(
        &mut self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        image: vk::Image,
        extent: vk::Extent2D,
        format: vk::Format,
        layout: vk::ImageLayout,
    ) -> bool {
        #[cfg(not(feature = "tracy"))]
        {
            let _ = (device, command_buffer, image, extent, format, layout);
            false
        }
        #[cfg(feature = "tracy")]
        {
            let Some(live) = self.live.as_mut() else {
                return false;
            };
            live.record_capture(device, command_buffer, image, extent, format, layout)
        }
    }
}

impl Drop for GpuProfiler {
    fn drop(&mut self) {
        #[cfg(feature = "tracy")]
        if let Some(live) = self.live.take() {
            live.destroy();
        }
    }
}

impl GpuZone {
    fn empty() -> Self {
        Self {
            #[cfg(feature = "tracy")]
            span: None,
            #[cfg(feature = "tracy")]
            start: None,
            ended: true,
        }
    }
}

#[cfg(feature = "tracy")]
impl Live {
    fn start(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        commands: &CommandBundle,
        queue: vk::Queue,
        period: f32,
    ) -> Result<Self, Error> {
        let pool = unsafe {
            device.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(QUERY_COUNT),
                None,
            )?
        };
        // Calibrate timestamps only. Creating the Tracy GPU context before the
        // profiler connects races with on-demand handshake and crashes Tracy
        // (null GPU ctx on zone begin — wolfpld/tracy#1150).
        let timestamp = match calibrate(device, commands, queue, pool) {
            Ok(timestamp) => timestamp,
            Err(err) => {
                unsafe { device.destroy_query_pool(pool, None) };
                return Err(err);
            }
        };
        Ok(Self {
            instance: instance.clone(),
            physical_device,
            device: device.clone(),
            pool,
            period,
            context: None,
            pending: Vec::new(),
            used: 0,
            submitted: false,
            last_timestamp: timestamp,
            capture_frame: 0,
            capture_pending: false,
            capture: None,
        })
    }

    fn ensure_context(&mut self) {
        if self.context.is_some() || !profile::connected() {
            return;
        }
        self.context = profile::new_gpu_context(self.last_timestamp, self.period);
    }

    fn destroy(mut self) {
        self.discard();
        if let Some(capture) = self.capture.take() {
            capture.destroy(&self.device);
        }
        unsafe { self.device.destroy_query_pool(self.pool, None) };
    }

    fn begin_commands(&mut self, device: &Device, command_buffer: vk::CommandBuffer) {
        self.used = 0;
        unsafe { device.cmd_reset_query_pool(command_buffer, self.pool, 0, QUERY_COUNT) };
    }

    fn open(
        &mut self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        location: &'static profile::SpanLocation,
    ) -> GpuZone {
        self.ensure_context();
        if self.context.is_none() {
            return GpuZone::empty();
        }
        let Some(start) = self.write(device, command_buffer, vk::PipelineStageFlags2::TOP_OF_PIPE)
        else {
            return GpuZone::empty();
        };
        let span = self
            .context
            .as_ref()
            .and_then(|context| context.span(location).ok());
        GpuZone {
            span,
            start: Some(start),
            ended: false,
        }
    }

    fn end(&mut self, zone: &mut GpuZone, device: &Device, command_buffer: vk::CommandBuffer) {
        if zone.ended {
            return;
        }
        zone.ended = true;
        let Some(start) = zone.start.take() else {
            zone.span.take();
            return;
        };
        let Some(end) = self.write(
            device,
            command_buffer,
            vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
        ) else {
            zone.span.take();
            return;
        };
        if let Some(span) = zone.span.as_mut() {
            span.end_zone();
        }
        if let Some(span) = zone.span.take() {
            self.pending.push(PendingZone { span, start, end });
        }
    }

    fn write(
        &mut self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        stage: vk::PipelineStageFlags2,
    ) -> Option<u32> {
        if self.used >= QUERY_COUNT {
            return None;
        }
        let query = self.used;
        self.used += 1;
        unsafe { device.cmd_write_timestamp2(command_buffer, stage, self.pool, query) };
        Some(query)
    }

    fn collect(&mut self, device: &Device) -> Result<(), Error> {
        self.read_capture();
        if !self.submitted {
            self.discard();
            return Ok(());
        }
        self.submitted = false;
        let count = self.used;
        if count == 0 || self.pending.is_empty() {
            self.pending.clear();
            self.used = 0;
            return Ok(());
        }
        let mut stamps = vec![0u64; count as usize];
        if let Err(err) = unsafe {
            device.get_query_pool_results(
                self.pool,
                0,
                &mut stamps,
                vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
            )
        } {
            self.discard();
            return Err(err.into());
        }
        let mut last = self.last_timestamp;
        for zone in self.pending.drain(..) {
            let start = (stamps[zone.start as usize] as i64).max(last);
            let end = (stamps[zone.end as usize] as i64).max(start);
            zone.span.upload_timestamp_start(start);
            zone.span.upload_timestamp_end(end);
            last = end;
        }
        self.last_timestamp = last;
        self.used = 0;
        Ok(())
    }

    fn discard(&mut self) {
        let stamp = self.last_timestamp;
        for zone in self.pending.drain(..) {
            zone.span.upload_timestamp_start(stamp);
            zone.span.upload_timestamp_end(stamp);
        }
        self.submitted = false;
        self.used = 0;
    }

    fn read_capture(&mut self) {
        if !self.capture_pending {
            return;
        }
        self.capture_pending = false;
        let Some(capture) = self.capture.as_ref() else {
            return;
        };
        let byte_count = (CAPTURE_WIDTH * CAPTURE_HEIGHT * 4) as usize;
        let mut pixels = vec![0u8; byte_count];
        unsafe {
            std::ptr::copy_nonoverlapping(capture.mapped, pixels.as_mut_ptr(), byte_count);
        }
        if capture.swap_rb {
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }
        profile::frame_image(&pixels, CAPTURE_WIDTH as u16, CAPTURE_HEIGHT as u16, 1);
    }

    fn record_capture(
        &mut self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        image: vk::Image,
        extent: vk::Extent2D,
        format: vk::Format,
        layout: vk::ImageLayout,
    ) -> bool {
        if !profile::connected() || self.capture_pending {
            return false;
        }
        if extent.width == 0 || extent.height == 0 {
            return false;
        }
        self.capture_frame = self.capture_frame.wrapping_add(1);
        if self.capture_frame % CAPTURE_EVERY != 0 {
            return false;
        }
        let Some((target_format, swap_rb)) = capture_format(format) else {
            return false;
        };
        if self.ensure_capture(target_format, swap_rb).is_err() {
            return false;
        }
        let Some(capture) = self.capture.as_mut() else {
            return false;
        };
        let to_src = image_barrier(
            image,
            layout,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            vk::PipelineStageFlags2::BLIT,
            vk::AccessFlags2::TRANSFER_READ,
        );
        let to_dst = image_barrier(
            capture.image,
            capture.layout,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            if capture.layout == vk::ImageLayout::UNDEFINED {
                vk::PipelineStageFlags2::NONE
            } else {
                vk::PipelineStageFlags2::COPY
            },
            vk::AccessFlags2::NONE,
            vk::PipelineStageFlags2::BLIT,
            vk::AccessFlags2::TRANSFER_WRITE,
        );
        cmd_barriers(device, command_buffer, &[to_src, to_dst]);
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .mip_level(0)
            .base_array_layer(0)
            .layer_count(1);
        let blit = vk::ImageBlit::default()
            .src_subresource(layers)
            .src_offsets([
                vk::Offset3D { x: 0, y: 0, z: 0 },
                vk::Offset3D {
                    x: extent.width as i32,
                    y: extent.height as i32,
                    z: 1,
                },
            ])
            .dst_subresource(layers)
            .dst_offsets([
                vk::Offset3D { x: 0, y: 0, z: 0 },
                vk::Offset3D {
                    x: CAPTURE_WIDTH as i32,
                    y: CAPTURE_HEIGHT as i32,
                    z: 1,
                },
            ]);
        unsafe {
            device.cmd_blit_image(
                command_buffer,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                capture.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[blit],
                vk::Filter::LINEAR,
            );
        }
        let to_copy = image_barrier(
            capture.image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::PipelineStageFlags2::BLIT,
            vk::AccessFlags2::TRANSFER_WRITE,
            vk::PipelineStageFlags2::COPY,
            vk::AccessFlags2::TRANSFER_READ,
        );
        cmd_barriers(device, command_buffer, &[to_copy]);
        let region = vk::BufferImageCopy::default()
            .buffer_offset(0)
            .buffer_row_length(0)
            .buffer_image_height(0)
            .image_subresource(layers)
            .image_extent(vk::Extent3D {
                width: CAPTURE_WIDTH,
                height: CAPTURE_HEIGHT,
                depth: 1,
            });
        unsafe {
            device.cmd_copy_image_to_buffer(
                command_buffer,
                capture.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                capture.staging,
                &[region],
            );
        }
        let host = vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(capture.staging)
            .offset(0)
            .size(capture.bytes);
        let dependency =
            vk::DependencyInfo::default().buffer_memory_barriers(std::slice::from_ref(&host));
        unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
        capture.layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        self.capture_pending = true;
        true
    }

    fn ensure_capture(&mut self, format: vk::Format, swap_rb: bool) -> Result<(), Error> {
        if self
            .capture
            .as_ref()
            .is_some_and(|capture| capture.format == format)
        {
            return Ok(());
        }
        if let Some(previous) = self.capture.take() {
            previous.destroy(&self.device);
        }
        self.capture = Some(Capture::create(
            &self.instance,
            self.physical_device,
            &self.device,
            format,
            swap_rb,
        )?);
        Ok(())
    }
}

#[cfg(feature = "tracy")]
impl Capture {
    fn create(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        format: vk::Format,
        swap_rb: bool,
    ) -> Result<Self, Error> {
        let extent = vk::Extent3D {
            width: CAPTURE_WIDTH,
            height: CAPTURE_HEIGHT,
            depth: 1,
        };
        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(extent)
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = unsafe { device.create_image(&image_info, None)? };
        let requirements = unsafe { device.get_image_memory_requirements(image) };
        let image_memory = match allocate(
            instance,
            physical_device,
            device,
            requirements,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        ) {
            Ok(memory) => memory,
            Err(err) => {
                unsafe { device.destroy_image(image, None) };
                return Err(err);
            }
        };
        if let Err(err) = unsafe { device.bind_image_memory(image, image_memory, 0) } {
            gpu_mem::freed(image_memory);
            unsafe {
                device.free_memory(image_memory, None);
                device.destroy_image(image, None);
            }
            return Err(err.into());
        }
        let bytes = (CAPTURE_WIDTH * CAPTURE_HEIGHT * 4) as vk::DeviceSize;
        let buffer_info = vk::BufferCreateInfo::default()
            .size(bytes)
            .usage(vk::BufferUsageFlags::TRANSFER_DST)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let staging = match unsafe { device.create_buffer(&buffer_info, None) } {
            Ok(buffer) => buffer,
            Err(err) => {
                gpu_mem::freed(image_memory);
                unsafe {
                    device.free_memory(image_memory, None);
                    device.destroy_image(image, None);
                }
                return Err(err.into());
            }
        };
        let staging_requirements = unsafe { device.get_buffer_memory_requirements(staging) };
        let staging_memory = match allocate(
            instance,
            physical_device,
            device,
            staging_requirements,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        ) {
            Ok(memory) => memory,
            Err(err) => {
                gpu_mem::freed(image_memory);
                unsafe {
                    device.destroy_buffer(staging, None);
                    device.free_memory(image_memory, None);
                    device.destroy_image(image, None);
                }
                return Err(err);
            }
        };
        if let Err(err) = unsafe { device.bind_buffer_memory(staging, staging_memory, 0) } {
            gpu_mem::freed(image_memory);
            gpu_mem::freed(staging_memory);
            unsafe {
                device.free_memory(staging_memory, None);
                device.destroy_buffer(staging, None);
                device.free_memory(image_memory, None);
                device.destroy_image(image, None);
            }
            return Err(err.into());
        }
        let mapped = match unsafe {
            device.map_memory(staging_memory, 0, bytes, vk::MemoryMapFlags::empty())
        } {
            Ok(pointer) => pointer.cast::<u8>(),
            Err(err) => {
                gpu_mem::freed(image_memory);
                gpu_mem::freed(staging_memory);
                unsafe {
                    device.free_memory(staging_memory, None);
                    device.destroy_buffer(staging, None);
                    device.free_memory(image_memory, None);
                    device.destroy_image(image, None);
                }
                return Err(err.into());
            }
        };
        Ok(Self {
            image,
            image_memory,
            staging,
            staging_memory,
            mapped,
            format,
            swap_rb,
            layout: vk::ImageLayout::UNDEFINED,
            bytes,
        })
    }

    fn destroy(self, device: &Device) {
        unsafe {
            device.unmap_memory(self.staging_memory);
            device.destroy_buffer(self.staging, None);
            gpu_mem::freed(self.staging_memory);
            device.free_memory(self.staging_memory, None);
            device.destroy_image(self.image, None);
            gpu_mem::freed(self.image_memory);
            device.free_memory(self.image_memory, None);
        }
    }
}

#[cfg(feature = "tracy")]
fn calibrate(
    device: &Device,
    commands: &CommandBundle,
    queue: vk::Queue,
    pool: vk::QueryPool,
) -> Result<i64, Error> {
    commands.submit(queue, |device, command_buffer| {
        unsafe {
            device.cmd_reset_query_pool(command_buffer, pool, 0, 1);
            device.cmd_write_timestamp2(
                command_buffer,
                vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
                pool,
                0,
            );
        }
        Ok(())
    })?;
    let mut stamp = [0u64; 1];
    unsafe {
        device.get_query_pool_results(
            pool,
            0,
            &mut stamp,
            vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
        )?;
    }
    Ok(stamp[0] as i64)
}

#[cfg(feature = "tracy")]
fn allocate(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    device: &Device,
    requirements: vk::MemoryRequirements,
    properties: vk::MemoryPropertyFlags,
) -> Result<vk::DeviceMemory, Error> {
    let type_index = gpu::memory_type_index(
        instance,
        physical_device,
        requirements.memory_type_bits,
        properties,
    )?;
    let info = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(type_index);
    let memory = unsafe { device.allocate_memory(&info, None)? };
    gpu_mem::allocated(
        memory,
        requirements.size,
        gpu::counts_as_device(instance, physical_device, type_index),
    );
    Ok(memory)
}

#[cfg(feature = "tracy")]
fn capture_format(format: vk::Format) -> Option<(vk::Format, bool)> {
    match format {
        vk::Format::B8G8R8A8_SRGB | vk::Format::B8G8R8A8_UNORM => {
            Some((vk::Format::B8G8R8A8_UNORM, true))
        }
        vk::Format::R8G8B8A8_SRGB | vk::Format::R8G8B8A8_UNORM => {
            Some((vk::Format::R8G8B8A8_UNORM, false))
        }
        _ => None,
    }
}

#[cfg(feature = "tracy")]
fn image_barrier(
    image: vk::Image,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    src_stage: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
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

#[cfg(feature = "tracy")]
fn cmd_barriers(
    device: &Device,
    command_buffer: vk::CommandBuffer,
    barriers: &[vk::ImageMemoryBarrier2],
) {
    let dependency = vk::DependencyInfo::default().image_memory_barriers(barriers);
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
}
