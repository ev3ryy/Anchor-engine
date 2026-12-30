use std::ops::Range;

use ash::{Device, Instance, vk};

use ui_core as ui_types;
use ui_types::{
    ClipRect, Pipeline, TextureDelta, TextureDeltas, TextureId as UiTextureId, UiDrawData,
};

use crate::Error;
use crate::bindless::Bindless;
use crate::commands::CommandBundle;
use crate::gpu::{GpuBuffer, GpuImage, ImageRegion, record_image_upload};
use crate::shader::DrawBinding;
use crate::shader::layout::UI_PUSH_BYTES;

pub(crate) const TEXTURE_CAPACITY: u32 = ui_types::UI_TEXTURE_CAPACITY as u32;
pub(crate) const SAMPLER_COUNT: u32 = ui_types::UI_SAMPLER_COUNT as u32;

const INITIAL_VERTEX_CAPACITY: usize = 16 * 1024;
const MAX_VERTEX_CAPACITY: usize = ui_types::UI_MAX_RECT_VERTICES;
const INITIAL_INDEX_CAPACITY: usize = 32 * 1024;
const MAX_INDEX_CAPACITY: usize = ui_types::UI_MAX_INDICES;
const INITIAL_STAGING_BYTES: usize = 8 * 1024 * 1024;
const MAX_STAGING_BYTES: usize = 32 * 1024 * 1024;
const RECT_VERTEX_BYTES: usize = ui_types::RECT_VERTEX_BYTES;
const IMAGE_VERTEX_BYTES: usize = ui_types::IMAGE_VERTEX_BYTES;
const WHITE_PIXEL: [u8; 4] = [255, 255, 255, 255];
const MISSING_PIXEL: [u8; 4] = [255, 0, 255, 255];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiExternal {
    Viewport,
    RenderTexture(crate::TextureId),
}

#[derive(Clone, Copy)]
pub struct UiFrame<'a> {
    pub paint: &'a UiDrawData,
    pub textures: &'a TextureDeltas,
    pub externals: &'a [UiExternal],
    pub clear_color: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiStats {
    pub rect_vertices: u32,
    pub image_vertices: u32,
    pub indices: u32,
    pub batches: u32,
    pub uploads: u32,
    pub upload_bytes: u64,
    pub descriptor_updates: u64,
    pub stale_ids: u32,
    pub external_failures: u32,
    pub overflow_batches: u32,
    pub size_mismatches: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct UiPipelines {
    pub rect: DrawBinding,
    pub image: DrawBinding,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct UiPush {
    target_size: [f32; 2],
    flags: u32,
}

const _: () = assert!(std::mem::size_of::<UiPush>() == UI_PUSH_BYTES as usize);
const _: () = assert!(TEXTURE_CAPACITY == 128);
const _: () = assert!(SAMPLER_COUNT == 4);

struct Stream {
    buffer: GpuBuffer,
    capacity: usize,
    elem_size: usize,
    limit: usize,
    usage: vk::BufferUsageFlags,
}

impl Stream {
    fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        initial: usize,
        elem_size: usize,
        limit: usize,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        let capacity = initial.min(limit);
        let buffer = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            (capacity * elem_size) as vk::DeviceSize,
            usage,
        )?;
        Ok(Self {
            buffer,
            capacity,
            elem_size,
            limit,
            usage,
        })
    }

    fn ensure(
        &mut self,
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        needed: usize,
    ) -> Result<(), Error> {
        let target = needed.min(self.limit);
        if target <= self.capacity {
            return Ok(());
        }
        let mut capacity = self.capacity;
        while capacity < target {
            let next = capacity.saturating_mul(2).min(self.limit);
            if next <= capacity {
                break;
            }
            capacity = next;
        }
        if capacity <= self.capacity {
            return Ok(());
        }
        let buffer = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            (capacity * self.elem_size) as vk::DeviceSize,
            self.usage,
        )?;
        self.buffer = buffer;
        self.capacity = capacity;
        Ok(())
    }
}

struct UiBuffers {
    rect: Stream,
    image: Stream,
    indices: Stream,
    staging: Option<GpuBuffer>,
    staging_bytes: usize,
}

impl UiBuffers {
    fn ensure_staging(
        &mut self,
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        needed: usize,
    ) -> Result<(), Error> {
        if needed == 0 {
            return Ok(());
        }
        let target = needed.clamp(INITIAL_STAGING_BYTES, MAX_STAGING_BYTES);
        if self.staging_bytes >= target && self.staging.is_some() {
            return Ok(());
        }
        let mut capacity = self.staging_bytes.max(INITIAL_STAGING_BYTES);
        while capacity < target {
            capacity = capacity.saturating_mul(2).min(MAX_STAGING_BYTES);
        }
        let staging = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            capacity as vk::DeviceSize,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        self.staging = Some(staging);
        self.staging_bytes = capacity;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotSource {
    None,
    OwnedR8 { width: u32, height: u32 },
    OwnedRgba { width: u32, height: u32 },
    ExternalViewport,
    ExternalTexture(crate::TextureId),
}

struct UiSlot {
    view: vk::ImageView,
    source: SlotSource,
    generation: u32,
    owned: Option<GpuImage>,
    width: u32,
    height: u32,
    patch_planned: bool,
    new_this_frame: bool,
}

impl UiSlot {
    fn clear_owned(&mut self, retired: &mut Vec<GpuImage>) {
        if let Some(image) = self.owned.take() {
            retired.push(image);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PackedUiBatch {
    pipeline: Pipeline,
    clip: ClipRect,
    first_index: u32,
    index_count: u32,
    base_vertex: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PreparedUiPass {
    first_batch: u32,
    batch_count: u32,
    clear_color: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug)]
struct ImageCopyPlan {
    image: vk::Image,
    buffer: vk::Buffer,
    buffer_offset: u64,
    buffer_row_length: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

pub(crate) struct UiRenderer {
    instance: Instance,
    physical_device: vk::PhysicalDevice,
    device: Device,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    samplers: Vec<vk::Sampler>,
    _white_image: GpuImage,
    _missing_image: GpuImage,
    missing_view: vk::ImageView,
    slots: Vec<UiSlot>,
    dirty: [bool; TEXTURE_CAPACITY as usize],
    dirty_order: Vec<u32>,
    buffers: UiBuffers,
    copy_align: usize,
    staging_used: usize,
    oversize: Vec<GpuBuffer>,
    retired_owned: Vec<GpuImage>,
    new_images: Vec<vk::Image>,
    patch_images: Vec<vk::Image>,
    copy_plan: Vec<ImageCopyPlan>,
    image_barriers: Vec<vk::ImageMemoryBarrier2<'static>>,
    buffer_barriers: Vec<vk::BufferMemoryBarrier2<'static>>,
    packed_batches: Vec<PackedUiBatch>,
    scene_pass: Option<PreparedUiPass>,
    screen_pass: Option<PreparedUiPass>,
    rect_used: usize,
    image_used: usize,
    index_used: usize,
    viewport_view: Option<vk::ImageView>,
    stats: UiStats,
    diag_overflow: bool,
    diag_stale: bool,
    diag_external: bool,
    diag_size: bool,
    diag_upload: bool,
    diag_scene_ignored: bool,
}

impl Drop for UiRenderer {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device
                .destroy_descriptor_set_layout(self.set_layout, None);
            for sampler in &self.samplers {
                self.device.destroy_sampler(*sampler, None);
            }
        }
    }
}

impl UiRenderer {
    pub(crate) fn create(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        queue: vk::Queue,
        commands: &CommandBundle,
    ) -> Result<Self, Error> {
        let properties = unsafe { instance.get_physical_device_properties(physical_device) };
        let copy_align = (properties.limits.optimal_buffer_copy_offset_alignment as usize).max(16);

        let white_image = GpuImage::sampled(
            instance,
            physical_device,
            device,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            vk::Format::R8G8B8A8_UNORM,
            1,
        )?;
        let missing_image = GpuImage::sampled(
            instance,
            physical_device,
            device,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            vk::Format::R8G8B8A8_UNORM,
            1,
        )?;
        {
            let staging = GpuBuffer::host_visible(
                instance,
                physical_device,
                device,
                128,
                vk::BufferUsageFlags::TRANSFER_SRC,
            )?;
            let mapped = staging.mapped();
            unsafe {
                // SAFETY: the host-visible staging buffer is 128 bytes and mapped.
                std::ptr::copy_nonoverlapping(WHITE_PIXEL.as_ptr(), mapped, 4);
                std::ptr::copy_nonoverlapping(MISSING_PIXEL.as_ptr(), mapped.add(64), 4);
            }
            let extent = vk::Extent2D {
                width: 1,
                height: 1,
            };
            let regions_white = [ImageRegion {
                buffer_offset: 0,
                mip_level: 0,
                extent,
            }];
            let regions_missing = [ImageRegion {
                buffer_offset: 64,
                mip_level: 0,
                extent,
            }];
            commands.submit(queue, |device, command_buffer| {
                record_image_upload(
                    device,
                    command_buffer,
                    staging.buffer,
                    white_image.image(),
                    1,
                    &regions_white,
                );
                record_image_upload(
                    device,
                    command_buffer,
                    staging.buffer,
                    missing_image.image(),
                    1,
                    &regions_missing,
                );
                Ok(())
            })?;
        }

        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(TEXTURE_CAPACITY)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(SAMPLER_COUNT)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let set_layout = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?
        };
        let sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: TEXTURE_CAPACITY,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLER,
                descriptor_count: SAMPLER_COUNT,
            },
        ];
        let pool = match unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )
        } {
            Ok(pool) => pool,
            Err(err) => {
                unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                return Err(err.into());
            }
        };
        let set = match unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(std::slice::from_ref(&set_layout)),
            )
        } {
            Ok(mut sets) => match sets.pop() {
                Some(set) => set,
                None => {
                    unsafe {
                        device.destroy_descriptor_pool(pool, None);
                        device.destroy_descriptor_set_layout(set_layout, None);
                    }
                    return Err(Error::NoBindless);
                }
            },
            Err(err) => {
                unsafe {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(err.into());
            }
        };

        let mut samplers = Vec::with_capacity(SAMPLER_COUNT as usize);
        for (filter, address) in [
            (vk::Filter::LINEAR, vk::SamplerAddressMode::CLAMP_TO_EDGE),
            (vk::Filter::NEAREST, vk::SamplerAddressMode::CLAMP_TO_EDGE),
            (vk::Filter::LINEAR, vk::SamplerAddressMode::REPEAT),
            (vk::Filter::NEAREST, vk::SamplerAddressMode::REPEAT),
        ] {
            match create_ui_sampler(device, filter, address) {
                Ok(sampler) => samplers.push(sampler),
                Err(err) => {
                    unsafe {
                        for sampler in &samplers {
                            device.destroy_sampler(*sampler, None);
                        }
                        device.destroy_descriptor_pool(pool, None);
                        device.destroy_descriptor_set_layout(set_layout, None);
                    }
                    return Err(err);
                }
            }
        }

        let white_view = white_image.view;
        let missing_view = missing_image.view;
        let image_infos = std::array::from_fn::<_, { TEXTURE_CAPACITY as usize }, _>(|index| {
            let view = if index == 1 || index == 2 {
                missing_view
            } else {
                white_view
            };
            vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        });
        let sampler_infos = std::array::from_fn::<_, { SAMPLER_COUNT as usize }, _>(|index| {
            vk::DescriptorImageInfo::default().sampler(samplers[index])
        });
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&image_infos),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&sampler_infos),
        ];
        unsafe { device.update_descriptor_sets(&writes, &[]) };

        let slots = (0..TEXTURE_CAPACITY as usize)
            .map(|index| UiSlot {
                view: if index == 1 || index == 2 {
                    missing_view
                } else {
                    white_view
                },
                source: SlotSource::None,
                generation: 0,
                owned: None,
                width: 0,
                height: 0,
                patch_planned: false,
                new_this_frame: false,
            })
            .collect::<Vec<_>>();

        let rect = Stream::new(
            instance,
            physical_device,
            device,
            INITIAL_VERTEX_CAPACITY,
            RECT_VERTEX_BYTES,
            MAX_VERTEX_CAPACITY,
            vk::BufferUsageFlags::VERTEX_BUFFER,
        )?;
        let image = Stream::new(
            instance,
            physical_device,
            device,
            INITIAL_VERTEX_CAPACITY,
            IMAGE_VERTEX_BYTES,
            MAX_VERTEX_CAPACITY,
            vk::BufferUsageFlags::VERTEX_BUFFER,
        )?;
        let indices = Stream::new(
            instance,
            physical_device,
            device,
            INITIAL_INDEX_CAPACITY,
            std::mem::size_of::<u32>(),
            MAX_INDEX_CAPACITY,
            vk::BufferUsageFlags::INDEX_BUFFER,
        )?;

        Ok(Self {
            instance: instance.clone(),
            physical_device,
            device: device.clone(),
            set_layout,
            pool,
            set,
            samplers,
            _white_image: white_image,
            _missing_image: missing_image,
            missing_view,
            slots,
            dirty: [false; TEXTURE_CAPACITY as usize],
            dirty_order: Vec::with_capacity(TEXTURE_CAPACITY as usize),
            buffers: UiBuffers {
                rect,
                image,
                indices,
                staging: None,
                staging_bytes: 0,
            },
            copy_align,
            staging_used: 0,
            oversize: Vec::new(),
            retired_owned: Vec::new(),
            new_images: Vec::with_capacity(64),
            patch_images: Vec::with_capacity(64),
            copy_plan: Vec::with_capacity(128),
            image_barriers: Vec::with_capacity(256),
            buffer_barriers: Vec::with_capacity(3),
            packed_batches: Vec::with_capacity(1024),
            scene_pass: None,
            screen_pass: None,
            rect_used: 0,
            image_used: 0,
            index_used: 0,
            viewport_view: None,
            stats: UiStats::default(),
            diag_overflow: false,
            diag_stale: false,
            diag_external: false,
            diag_size: false,
            diag_upload: false,
            diag_scene_ignored: false,
        })
    }

    pub(crate) fn set_layout(&self) -> vk::DescriptorSetLayout {
        self.set_layout
    }

    pub(crate) fn stats(&self) -> UiStats {
        self.stats
    }

    pub(crate) fn note_ignored_scene_ui(&mut self) {
        warn_once(
            &mut self.diag_scene_ignored,
            "scene UI ignored: there is no scene target",
        );
    }

    pub(crate) fn scene_pass(&self) -> Option<PreparedUiPass> {
        self.scene_pass
    }

    pub(crate) fn screen_pass(&self) -> Option<PreparedUiPass> {
        self.screen_pass
    }

    pub(crate) fn prepare_frame(
        &mut self,
        bindless: &mut Bindless,
        scene_ui: Option<UiFrame<'_>>,
        screen_ui: Option<UiFrame<'_>>,
        scene_extent: [u32; 2],
        swapchain_extent: [u32; 2],
        viewport_view: Option<vk::ImageView>,
    ) -> Result<(), Error> {
        let _span = profile::span!("ui.prepare", profile::COLOR_RENDER);
        self.retired_owned.clear();
        self.oversize.clear();
        self.dirty_order.clear();
        self.new_images.clear();
        self.patch_images.clear();
        self.copy_plan.clear();
        self.packed_batches.clear();
        self.scene_pass = None;
        self.screen_pass = None;
        self.rect_used = 0;
        self.image_used = 0;
        self.index_used = 0;
        self.staging_used = 0;
        self.stats.rect_vertices = 0;
        self.stats.image_vertices = 0;
        self.stats.indices = 0;
        self.stats.batches = 0;
        self.stats.uploads = 0;
        self.stats.upload_bytes = 0;
        self.stats.descriptor_updates = 0;
        self.stats.stale_ids = 0;
        self.stats.external_failures = 0;
        self.stats.overflow_batches = 0;
        self.stats.size_mismatches = 0;
        for slot in &mut self.slots {
            slot.patch_planned = false;
            slot.new_this_frame = false;
        }

        if self.viewport_view != viewport_view {
            self.viewport_view = viewport_view;
            let replacement = viewport_view.unwrap_or(self.missing_view);
            for index in 0..self.slots.len() {
                if rebind_viewport_slot(&mut self.slots[index], replacement) {
                    self.mark_dirty(index as u32);
                }
            }
        }

        let mut needed = 0usize;
        if let Some(frame) = scene_ui {
            for op in frame.textures.ops() {
                needed = needed
                    .saturating_add(delta_byte_len(op))
                    .saturating_add(self.copy_align);
            }
        }
        if let Some(frame) = screen_ui {
            for op in frame.textures.ops() {
                needed = needed
                    .saturating_add(delta_byte_len(op))
                    .saturating_add(self.copy_align);
            }
        }
        self.buffers
            .ensure_staging(&self.instance, self.physical_device, &self.device, needed)?;

        if let Some(frame) = scene_ui {
            self.apply_texture_deltas(bindless, frame.textures, frame.externals)?;
        }
        if let Some(frame) = screen_ui {
            self.apply_texture_deltas(bindless, frame.textures, frame.externals)?;
        }
        self.flush_descriptor_updates();

        if let Some(frame) = scene_ui {
            let pass = self.pack_pass(frame, scene_extent, false)?;
            self.scene_pass = Some(pass);
        }
        if let Some(frame) = screen_ui {
            let pass = self.pack_pass(frame, swapchain_extent, true)?;
            self.screen_pass = Some(pass);
        }
        self.stats.rect_vertices = self.rect_used as u32;
        self.stats.image_vertices = self.image_used as u32;
        self.stats.indices = self.index_used as u32;
        self.stats.batches = self.packed_batches.len() as u32;
        Ok(())
    }

    fn mark_dirty(&mut self, slot: u32) {
        if let Some(dirty) = self.dirty.get_mut(slot as usize) {
            if !*dirty {
                *dirty = true;
                self.dirty_order.push(slot);
            }
        }
    }

    fn flush_descriptor_updates(&mut self) {
        if self.dirty_order.is_empty() {
            return;
        }
        let count = self.dirty_order.len().min(TEXTURE_CAPACITY as usize);
        let mut image_infos =
            std::array::from_fn::<vk::DescriptorImageInfo, { TEXTURE_CAPACITY as usize }, _>(
                |_| vk::DescriptorImageInfo::default(),
            );
        for (position, slot_index) in self.dirty_order.iter().take(count).enumerate() {
            if let Some(slot) = self.slots.get(*slot_index as usize) {
                image_infos[position] = vk::DescriptorImageInfo::default()
                    .image_view(slot.view)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
            }
        }
        let mut writes =
            std::array::from_fn::<vk::WriteDescriptorSet<'_>, { TEXTURE_CAPACITY as usize }, _>(
                |_| vk::WriteDescriptorSet::default(),
            );
        for (position, slot_index) in self.dirty_order.iter().take(count).enumerate() {
            writes[position] = vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(0)
                .dst_array_element(*slot_index)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(std::slice::from_ref(&image_infos[position]));
        }
        unsafe {
            self.device.update_descriptor_sets(&writes[..count], &[]);
        }
        self.stats.descriptor_updates = self.stats.descriptor_updates.saturating_add(count as u64);
        for slot_index in self.dirty_order.drain(..) {
            if let Some(dirty) = self.dirty.get_mut(slot_index as usize) {
                *dirty = false;
            }
        }
    }

    fn apply_texture_deltas(
        &mut self,
        bindless: &mut Bindless,
        deltas: &TextureDeltas,
        externals: &[UiExternal],
    ) -> Result<(), Error> {
        for op in deltas.ops() {
            match op {
                TextureDelta::SetR8 {
                    id,
                    width,
                    height,
                    bytes,
                } => {
                    if !valid_owned_slot(*id) {
                        self.note_upload_error(
                            "owned texture id uses a reserved or out-of-range slot",
                        );
                        continue;
                    }
                    let Some(data) = deltas.bytes().get(range_usize(bytes)) else {
                        self.note_upload_error("r8 range is outside the byte arena");
                        continue;
                    };
                    let Some(expected) = checked_image_bytes(*width, *height, 1) else {
                        self.note_upload_error("r8 upload dimensions overflow");
                        continue;
                    };
                    if data.len() != expected {
                        self.note_upload_error("r8 upload length does not match dimensions");
                        continue;
                    }
                    let image = GpuImage::sampled(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        vk::Extent2D {
                            width: *width,
                            height: *height,
                        },
                        vk::Format::R8_UNORM,
                        1,
                    )
                    .map_err(|err| Error::UiUpload(err.to_string()))?;
                    let view = image.view;
                    let Some(staged) = self.stage_bytes(data)? else {
                        continue;
                    };
                    self.replace_owned_slot(
                        bindless,
                        id,
                        image,
                        view,
                        SlotSource::OwnedR8 {
                            width: *width,
                            height: *height,
                        },
                        *width,
                        *height,
                    );
                    let image_handle = self.slots[id.index as usize]
                        .owned
                        .as_ref()
                        .map(GpuImage::image)
                        .unwrap_or(vk::Image::null());
                    self.new_images.push(image_handle);
                    self.copy_plan.push(ImageCopyPlan {
                        image: image_handle,
                        buffer: staged.0,
                        buffer_offset: staged.1,
                        buffer_row_length: 0,
                        x: 0,
                        y: 0,
                        width: *width,
                        height: *height,
                    });
                    self.stats.uploads = self.stats.uploads.saturating_add(1);
                    self.stats.upload_bytes =
                        self.stats.upload_bytes.saturating_add(data.len() as u64);
                }
                TextureDelta::SetRgba {
                    id,
                    width,
                    height,
                    srgb,
                    bytes,
                } => {
                    if !valid_owned_slot(*id) {
                        self.note_upload_error(
                            "owned texture id uses a reserved or out-of-range slot",
                        );
                        continue;
                    }
                    let Some(data) = deltas.bytes().get(range_usize(bytes)) else {
                        self.note_upload_error("rgba range is outside the byte arena");
                        continue;
                    };
                    let Some(expected) = checked_image_bytes(*width, *height, 4) else {
                        self.note_upload_error("rgba upload dimensions overflow");
                        continue;
                    };
                    if data.len() != expected {
                        self.note_upload_error("rgba upload length does not match dimensions");
                        continue;
                    }
                    let format = if *srgb {
                        vk::Format::R8G8B8A8_SRGB
                    } else {
                        vk::Format::R8G8B8A8_UNORM
                    };
                    let image = GpuImage::sampled(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        vk::Extent2D {
                            width: *width,
                            height: *height,
                        },
                        format,
                        1,
                    )
                    .map_err(|err| Error::UiUpload(err.to_string()))?;
                    let view = image.view;
                    let Some(staged) = self.stage_bytes(data)? else {
                        continue;
                    };
                    self.replace_owned_slot(
                        bindless,
                        id,
                        image,
                        view,
                        SlotSource::OwnedRgba {
                            width: *width,
                            height: *height,
                        },
                        *width,
                        *height,
                    );
                    let image_handle = self.slots[id.index as usize]
                        .owned
                        .as_ref()
                        .map(GpuImage::image)
                        .unwrap_or(vk::Image::null());
                    self.new_images.push(image_handle);
                    self.copy_plan.push(ImageCopyPlan {
                        image: image_handle,
                        buffer: staged.0,
                        buffer_offset: staged.1,
                        buffer_row_length: 0,
                        x: 0,
                        y: 0,
                        width: *width,
                        height: *height,
                    });
                    self.stats.uploads = self.stats.uploads.saturating_add(1);
                    self.stats.upload_bytes =
                        self.stats.upload_bytes.saturating_add(data.len() as u64);
                }
                TextureDelta::Patch {
                    id,
                    rect,
                    row_pitch,
                    bytes,
                } => {
                    self.apply_patch(deltas, *id, *rect, *row_pitch, bytes);
                }
                TextureDelta::Free { id } => self.apply_free(bindless, *id),
                TextureDelta::BindExternal { id, external } => {
                    self.apply_bind_external(bindless, *id, *external, externals);
                }
                TextureDelta::Unbind { id } => self.apply_unbind(bindless, *id),
            }
        }
        Ok(())
    }

    fn replace_owned_slot(
        &mut self,
        bindless: &mut Bindless,
        id: &UiTextureId,
        image: GpuImage,
        view: vk::ImageView,
        source: SlotSource,
        width: u32,
        height: u32,
    ) {
        let index = id.index as usize;
        if index >= self.slots.len() || index < 3 {
            self.note_upload_error("owned texture id uses a reserved or out-of-range slot");
            return;
        }
        let old_source = self.slots[index].source;
        if let SlotSource::ExternalTexture(old_id) = old_source {
            if bindless.release_texture_lease(old_id).is_err() {
                self.note_external_failure();
            }
        }
        self.slots[index].clear_owned(&mut self.retired_owned);
        let slot = &mut self.slots[index];
        slot.view = view;
        slot.owned = Some(image);
        slot.source = source;
        slot.generation = id.generation;
        slot.width = width;
        slot.height = height;
        slot.new_this_frame = true;
        self.mark_dirty(id.index);
    }

    fn apply_patch(
        &mut self,
        deltas: &TextureDeltas,
        id: UiTextureId,
        rect: [u32; 4],
        row_pitch: u32,
        bytes: &Range<u32>,
    ) {
        let index = id.index as usize;
        if index >= self.slots.len() {
            self.note_stale();
            return;
        }
        let slot = &self.slots[index];
        if slot.generation != id.generation || slot.owned.is_none() {
            self.note_stale();
            return;
        }
        let (width, height, bpp) = match slot.source {
            SlotSource::OwnedR8 { width, height } => (width, height, 1u32),
            SlotSource::OwnedRgba { width, height } => (width, height, 4u32),
            _ => {
                self.note_stale();
                return;
            }
        };
        let [x, y, patch_width, patch_height] = rect;
        if patch_width == 0 || patch_height == 0 {
            self.note_upload_error("patch rect is empty");
            return;
        }
        let Some(right) = x.checked_add(patch_width) else {
            self.note_upload_error("patch rect x overflows");
            return;
        };
        let Some(bottom) = y.checked_add(patch_height) else {
            self.note_upload_error("patch rect y overflows");
            return;
        };
        if right > width || bottom > height {
            self.note_upload_error("patch rect is outside the texture");
            return;
        }
        let Some(min_pitch) = patch_width.checked_mul(bpp) else {
            self.note_upload_error("patch row pitch overflows");
            return;
        };
        if row_pitch < min_pitch || row_pitch % bpp != 0 {
            self.note_upload_error("patch row pitch is invalid");
            return;
        }
        let Some(expected) = (row_pitch as usize).checked_mul(patch_height as usize) else {
            self.note_upload_error("patch size overflows");
            return;
        };
        let Some(data) = deltas.bytes().get(range_usize(bytes)) else {
            self.note_upload_error("patch range is outside the byte arena");
            return;
        };
        if data.len() != expected {
            self.note_upload_error("patch byte length does not match its rect");
            return;
        }
        let staged = match self.stage_bytes(data) {
            Ok(staged) => staged,
            Err(err) => {
                let _ = err;
                self.note_upload_error("patch staging failed");
                return;
            }
        };
        let Some(staged) = staged else {
            return;
        };
        let image_handle = self.slots[index]
            .owned
            .as_ref()
            .map(GpuImage::image)
            .unwrap_or(vk::Image::null());
        if image_handle == vk::Image::null() {
            self.note_stale();
            return;
        }
        if !self.slots[index].patch_planned && !self.slots[index].new_this_frame {
            self.slots[index].patch_planned = true;
            self.patch_images.push(image_handle);
        }
        self.copy_plan.push(ImageCopyPlan {
            image: image_handle,
            buffer: staged.0,
            buffer_offset: staged.1,
            buffer_row_length: row_pitch / bpp,
            x,
            y,
            width: patch_width,
            height: patch_height,
        });
        self.stats.uploads = self.stats.uploads.saturating_add(1);
        self.stats.upload_bytes = self.stats.upload_bytes.saturating_add(data.len() as u64);
    }

    fn apply_free(&mut self, bindless: &mut Bindless, id: UiTextureId) {
        let index = id.index as usize;
        if index >= self.slots.len() || index < 3 {
            return;
        }
        if self.slots[index].source == SlotSource::None {
            return;
        }
        if self.slots[index].generation != id.generation {
            self.note_stale();
            return;
        }
        self.clear_slot_binding(bindless, index, self.missing_view);
    }

    fn apply_unbind(&mut self, bindless: &mut Bindless, id: UiTextureId) {
        let index = id.index as usize;
        if index >= self.slots.len() || index < 3 {
            return;
        }
        let slot = &self.slots[index];
        if !matches!(
            slot.source,
            SlotSource::ExternalTexture(_) | SlotSource::ExternalViewport
        ) {
            return;
        }
        if slot.generation != id.generation {
            self.note_stale();
            return;
        }
        self.clear_slot_binding(bindless, index, self.missing_view);
    }

    fn clear_slot_binding(&mut self, bindless: &mut Bindless, index: usize, view: vk::ImageView) {
        let old_source = self.slots[index].source;
        if let SlotSource::ExternalTexture(old_id) = old_source {
            if bindless.release_texture_lease(old_id).is_err() {
                self.note_external_failure();
            }
        }
        self.slots[index].clear_owned(&mut self.retired_owned);
        let slot = &mut self.slots[index];
        slot.view = view;
        slot.source = SlotSource::None;
        slot.generation = 0;
        slot.width = 0;
        slot.height = 0;
        self.mark_dirty(index as u32);
    }

    fn apply_bind_external(
        &mut self,
        bindless: &mut Bindless,
        id: UiTextureId,
        external: u64,
        externals: &[UiExternal],
    ) {
        let index = id.index as usize;
        if index >= self.slots.len() || index < 2 {
            self.note_external_failure();
            return;
        }
        let resolved = usize::try_from(external)
            .ok()
            .and_then(|index| externals.get(index))
            .copied();
        let (new_view, new_source) = match resolved {
            Some(UiExternal::Viewport) => (
                self.viewport_view.unwrap_or(self.missing_view),
                SlotSource::ExternalViewport,
            ),
            Some(UiExternal::RenderTexture(texture)) => match bindless.lease_texture(texture) {
                Ok(view) => (view, SlotSource::ExternalTexture(texture)),
                Err(_) => {
                    self.note_external_failure();
                    (self.missing_view, SlotSource::None)
                }
            },
            None => {
                self.note_external_failure();
                (self.missing_view, SlotSource::None)
            }
        };
        let old_source = self.slots[index].source;
        if let SlotSource::ExternalTexture(old_id) = old_source {
            if bindless.release_texture_lease(old_id).is_err() {
                self.note_external_failure();
            }
        }
        self.slots[index].clear_owned(&mut self.retired_owned);
        let slot = &mut self.slots[index];
        slot.view = new_view;
        slot.source = new_source;
        slot.generation = if new_source == SlotSource::None {
            0
        } else {
            id.generation
        };
        slot.width = 0;
        slot.height = 0;
        slot.new_this_frame = false;
        self.mark_dirty(id.index);
    }

    fn stage_bytes(&mut self, data: &[u8]) -> Result<Option<(vk::Buffer, u64)>, Error> {
        if data.is_empty() {
            return Ok(None);
        }
        let align = self.copy_align.max(1);
        let aligned = align_up(self.staging_used, align);
        let fits_staging = self.buffers.staging.is_some()
            && aligned
                .checked_add(data.len())
                .is_some_and(|end| end <= self.buffers.staging_bytes);
        if fits_staging {
            let Some(staging) = self.buffers.staging.as_ref() else {
                return Ok(None);
            };
            let mapped = staging.mapped();
            unsafe {
                // SAFETY: `aligned + data.len() <= staging_bytes` and the staging buffer is
                // persistently mapped host-visible memory of that size.
                std::ptr::copy_nonoverlapping(data.as_ptr(), mapped.add(aligned), data.len());
            }
            self.staging_used = aligned + data.len();
            return Ok(Some((staging.buffer, aligned as u64)));
        }
        let capacity = align_up(data.len(), align).max(align);
        let buffer = GpuBuffer::host_visible(
            &self.instance,
            self.physical_device,
            &self.device,
            capacity as vk::DeviceSize,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )
        .map_err(|err| Error::UiUpload(err.to_string()))?;
        unsafe {
            // SAFETY: the temporary host-visible buffer was allocated with `capacity >= data.len()`.
            std::ptr::copy_nonoverlapping(data.as_ptr(), buffer.mapped(), data.len());
        }
        let handle = buffer.buffer;
        self.oversize.push(buffer);
        Ok(Some((handle, 0)))
    }

    fn pack_pass(
        &mut self,
        frame: UiFrame<'_>,
        extent: [u32; 2],
        screen: bool,
    ) -> Result<PreparedUiPass, Error> {
        let paint = frame.paint;
        if paint.size_px != extent {
            self.stats.size_mismatches = self.stats.size_mismatches.saturating_add(1);
            warn_once(
                &mut self.diag_size,
                "paint size does not match the render target",
            );
        }
        let first_batch = self.packed_batches.len() as u32;
        let batch_total = paint.batches.len();
        for (batch_index, batch) in paint.batches.iter().enumerate() {
            if batch.index_count == 0 {
                continue;
            }
            let Some((source_vertex_base, vertex_count, index_start, index_count)) =
                batch_span(batch, paint)
            else {
                let dropped = (batch_total - batch_index) as u32;
                self.note_overflow(dropped);
                break;
            };
            if vertex_count == 0 {
                continue;
            }
            let rect_vertex_limit = self.buffers.rect.limit;
            let image_vertex_limit = self.buffers.image.limit;
            let index_limit = self.buffers.indices.limit;
            let (rect_needed, image_needed) = match batch.pipeline {
                Pipeline::Rect => (self.rect_used.saturating_add(vertex_count), self.image_used),
                Pipeline::Image => (self.rect_used, self.image_used.saturating_add(vertex_count)),
            };
            let index_needed = self.index_used.saturating_add(index_count);
            if rect_needed > rect_vertex_limit
                || image_needed > image_vertex_limit
                || index_needed > index_limit
            {
                let dropped = (batch_total - batch_index) as u32;
                self.note_overflow(dropped);
                break;
            }
            let vertex_base = match batch.pipeline {
                Pipeline::Rect => self.rect_used,
                Pipeline::Image => self.image_used,
            };
            let index_base = self.index_used;
            match batch.pipeline {
                Pipeline::Rect => {
                    self.buffers.rect.ensure(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        rect_needed,
                    )?;
                    let Some(source) = paint
                        .vertices_rect
                        .get(source_vertex_base..source_vertex_base + vertex_count)
                    else {
                        self.note_overflow((batch_total - batch_index) as u32);
                        break;
                    };
                    let destination = unsafe {
                        // SAFETY: `ensure` guarantees the mapped rect stream has capacity for
                        // `rect_needed` vertices, and `vertex_base + vertex_count == rect_needed`.
                        self.buffers
                            .rect
                            .buffer
                            .mapped()
                            .add(vertex_base * RECT_VERTEX_BYTES)
                    };
                    unsafe {
                        // SAFETY: source and destination do not overlap; bytes are a valid
                        // `RectVertex` range (48 bytes per vertex).
                        std::ptr::copy_nonoverlapping(
                            source.as_ptr().cast::<u8>(),
                            destination,
                            vertex_count * RECT_VERTEX_BYTES,
                        );
                    }
                    self.rect_used = rect_needed;
                }
                Pipeline::Image => {
                    self.buffers.image.ensure(
                        &self.instance,
                        self.physical_device,
                        &self.device,
                        image_needed,
                    )?;
                    let Some(source) = paint
                        .vertices_image
                        .get(source_vertex_base..source_vertex_base + vertex_count)
                    else {
                        self.note_overflow((batch_total - batch_index) as u32);
                        break;
                    };
                    let destination = unsafe {
                        // SAFETY: `ensure` guarantees the mapped image stream has capacity for
                        // `image_needed` vertices, and `vertex_base + vertex_count == image_needed`.
                        self.buffers
                            .image
                            .buffer
                            .mapped()
                            .add(vertex_base * IMAGE_VERTEX_BYTES)
                    };
                    unsafe {
                        // SAFETY: source and destination do not overlap; bytes are a valid
                        // `ImageVertex` range (32 bytes per vertex).
                        std::ptr::copy_nonoverlapping(
                            source.as_ptr().cast::<u8>(),
                            destination,
                            vertex_count * IMAGE_VERTEX_BYTES,
                        );
                    }
                    self.image_used = image_needed;
                }
            }
            self.buffers.indices.ensure(
                &self.instance,
                self.physical_device,
                &self.device,
                index_needed,
            )?;
            let Some(source_indices) = paint.indices.get(index_start..index_start + index_count)
            else {
                self.note_overflow((batch_total - batch_index) as u32);
                break;
            };
            let destination = unsafe {
                // SAFETY: `ensure` guarantees the mapped index stream has capacity for
                // `index_needed` u32 values, and `index_base + index_count == index_needed`.
                self.buffers
                    .indices
                    .buffer
                    .mapped()
                    .add(index_base * std::mem::size_of::<u32>())
            };
            unsafe {
                // SAFETY: source and destination do not overlap and both cover `index_count` u32s.
                std::ptr::copy_nonoverlapping(
                    source_indices.as_ptr().cast::<u8>(),
                    destination,
                    index_count * std::mem::size_of::<u32>(),
                );
            }
            self.index_used = index_needed;
            self.packed_batches.push(PackedUiBatch {
                pipeline: batch.pipeline,
                clip: batch.clip,
                first_index: index_base as u32,
                index_count: index_count as u32,
                base_vertex: vertex_base as u32,
            });
        }
        let batch_count = self.packed_batches.len() as u32 - first_batch;
        Ok(PreparedUiPass {
            first_batch,
            batch_count,
            clear_color: if screen { frame.clear_color } else { None },
        })
    }

    fn note_overflow(&mut self, batches: u32) {
        self.stats.overflow_batches = self.stats.overflow_batches.saturating_add(batches);
        warn_once(
            &mut self.diag_overflow,
            "buffer limit reached; batches truncated",
        );
    }

    fn note_stale(&mut self) {
        self.stats.stale_ids = self.stats.stale_ids.saturating_add(1);
        warn_once(&mut self.diag_stale, "texture delta references a stale id");
    }

    fn note_external_failure(&mut self) {
        self.stats.external_failures = self.stats.external_failures.saturating_add(1);
        warn_once(
            &mut self.diag_external,
            "external texture could not be bound; drawing fallback",
        );
    }

    fn note_upload_error(&mut self, message: &str) {
        if !self.diag_upload {
            self.diag_upload = true;
            eprintln!("ui: texture delta rejected: {message}");
        }
    }

    pub(crate) fn record_uploads(&mut self, device: &Device, command_buffer: vk::CommandBuffer) {
        let _span = profile::span!("ui.upload", profile::COLOR_UI);
        if self.rect_used > 0 || self.image_used > 0 || self.index_used > 0 {
            self.buffer_barriers.clear();
            let mut push = |buffer: vk::Buffer| {
                self.buffer_barriers.push(
                    vk::BufferMemoryBarrier2::default()
                        .src_stage_mask(vk::PipelineStageFlags2::HOST)
                        .src_access_mask(vk::AccessFlags2::HOST_WRITE)
                        .dst_stage_mask(
                            vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT
                                | vk::PipelineStageFlags2::INDEX_INPUT,
                        )
                        .dst_access_mask(
                            vk::AccessFlags2::VERTEX_ATTRIBUTE_READ | vk::AccessFlags2::INDEX_READ,
                        )
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .buffer(buffer)
                        .offset(0)
                        .size(vk::WHOLE_SIZE),
                );
            };
            if self.rect_used > 0 {
                push(self.buffers.rect.buffer.buffer);
            }
            if self.image_used > 0 {
                push(self.buffers.image.buffer.buffer);
            }
            if self.index_used > 0 {
                push(self.buffers.indices.buffer.buffer);
            }
            let dependency =
                vk::DependencyInfo::default().buffer_memory_barriers(&self.buffer_barriers);
            unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
        }

        if self.copy_plan.is_empty() {
            return;
        }

        self.image_barriers.clear();
        for &image in &self.new_images {
            self.image_barriers.push(ui_image_barrier(
                image,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags2::NONE,
                vk::AccessFlags2::NONE,
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_WRITE,
            ));
        }
        for &image in &self.patch_images {
            self.image_barriers.push(ui_image_barrier(
                image,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_WRITE,
            ));
        }
        if !self.image_barriers.is_empty() {
            let dependency =
                vk::DependencyInfo::default().image_memory_barriers(&self.image_barriers);
            unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
        }

        let subresource = vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        };
        for copy in &self.copy_plan {
            let region = vk::BufferImageCopy::default()
                .buffer_offset(copy.buffer_offset)
                .buffer_row_length(copy.buffer_row_length)
                .buffer_image_height(0)
                .image_subresource(subresource)
                .image_offset(vk::Offset3D {
                    x: copy.x as i32,
                    y: copy.y as i32,
                    z: 0,
                })
                .image_extent(vk::Extent3D {
                    width: copy.width,
                    height: copy.height,
                    depth: 1,
                });
            unsafe {
                device.cmd_copy_buffer_to_image(
                    command_buffer,
                    copy.buffer,
                    copy.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[region],
                );
            }
        }

        self.image_barriers.clear();
        for &image in &self.patch_images {
            self.image_barriers.push(ui_image_barrier(
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_WRITE,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
            ));
        }
        for &image in &self.new_images {
            self.image_barriers.push(ui_image_barrier(
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_WRITE,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
            ));
        }
        if !self.image_barriers.is_empty() {
            let dependency =
                vk::DependencyInfo::default().image_memory_barriers(&self.image_barriers);
            unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
        }
    }

    pub(crate) fn record_pass(
        &self,
        device: &Device,
        command_buffer: vk::CommandBuffer,
        pass: PreparedUiPass,
        view: vk::ImageView,
        extent: vk::Extent2D,
        pipelines: UiPipelines,
    ) {
        if extent.width == 0 || extent.height == 0 {
            return;
        }
        let has_batches = pass.batch_count > 0;
        let clear_color = pass.clear_color;
        if !has_batches && clear_color.is_none() {
            return;
        }
        let load_op = if clear_color.is_some() {
            vk::AttachmentLoadOp::CLEAR
        } else {
            vk::AttachmentLoadOp::LOAD
        };
        let color = clear_color.unwrap_or([0.0, 0.0, 0.0, 0.0]);
        let attachment = vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(load_op)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                color: vk::ClearColorValue { float32: color },
            });
        let rendering = vk::RenderingInfo::default()
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent,
            })
            .layer_count(1)
            .color_attachments(std::slice::from_ref(&attachment));
        unsafe {
            device.cmd_begin_rendering(command_buffer, &rendering);
        }
        if has_batches {
            let start = pass.first_batch as usize;
            let end = start.saturating_add(pass.batch_count as usize);
            if let Some(batches) = self.packed_batches.get(start..end) {
                let push = UiPush {
                    target_size: [extent.width as f32, extent.height as f32],
                    flags: 0,
                };
                let layout = pipelines.rect.layout;
                unsafe {
                    device.cmd_bind_index_buffer(
                        command_buffer,
                        self.buffers.indices.buffer.buffer,
                        0,
                        vk::IndexType::UINT32,
                    );
                    device.cmd_bind_descriptor_sets(
                        command_buffer,
                        vk::PipelineBindPoint::GRAPHICS,
                        layout,
                        0,
                        std::slice::from_ref(&self.set),
                        &[],
                    );
                    device.cmd_push_constants(
                        command_buffer,
                        layout,
                        pipelines.rect.push_stages,
                        pipelines.rect.push_offset,
                        bytemuck::bytes_of(&push),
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
                }
                let mut bound: Option<Pipeline> = None;
                let mut scissor: Option<[i32; 4]> = None;
                for batch in batches {
                    let Some(next_scissor) = clipped_scissor(batch.clip, extent) else {
                        continue;
                    };
                    if bound != Some(batch.pipeline) {
                        let binding = match batch.pipeline {
                            Pipeline::Rect => pipelines.rect,
                            Pipeline::Image => pipelines.image,
                        };
                        let vertex_buffer = match batch.pipeline {
                            Pipeline::Rect => self.buffers.rect.buffer.buffer,
                            Pipeline::Image => self.buffers.image.buffer.buffer,
                        };
                        unsafe {
                            device.cmd_bind_pipeline(
                                command_buffer,
                                vk::PipelineBindPoint::GRAPHICS,
                                binding.pipeline,
                            );
                            device.cmd_bind_vertex_buffers(
                                command_buffer,
                                0,
                                &[vertex_buffer],
                                &[0],
                            );
                        }
                        bound = Some(batch.pipeline);
                    }
                    if scissor != Some(next_scissor) {
                        let rect = vk::Rect2D {
                            offset: vk::Offset2D {
                                x: next_scissor[0],
                                y: next_scissor[1],
                            },
                            extent: vk::Extent2D {
                                width: next_scissor[2] as u32,
                                height: next_scissor[3] as u32,
                            },
                        };
                        unsafe {
                            device.cmd_set_scissor(command_buffer, 0, &[rect]);
                        }
                        scissor = Some(next_scissor);
                    }
                    unsafe {
                        device.cmd_draw_indexed(
                            command_buffer,
                            batch.index_count,
                            1,
                            batch.first_index,
                            batch.base_vertex as i32,
                            0,
                        );
                    }
                }
            }
        }
        unsafe { device.cmd_end_rendering(command_buffer) };
    }
}

fn create_ui_sampler(
    device: &Device,
    filter: vk::Filter,
    address: vk::SamplerAddressMode,
) -> Result<vk::Sampler, Error> {
    let linear = filter == vk::Filter::LINEAR;
    let mipmap = if linear {
        vk::SamplerMipmapMode::LINEAR
    } else {
        vk::SamplerMipmapMode::NEAREST
    };
    let info = vk::SamplerCreateInfo::default()
        .mag_filter(filter)
        .min_filter(filter)
        .mipmap_mode(mipmap)
        .address_mode_u(address)
        .address_mode_v(address)
        .address_mode_w(address)
        .min_lod(0.0)
        .max_lod(0.0);
    unsafe { device.create_sampler(&info, None).map_err(Error::from) }
}

fn rebind_viewport_slot(slot: &mut UiSlot, replacement: vk::ImageView) -> bool {
    if slot.source == SlotSource::ExternalViewport {
        slot.view = replacement;
        true
    } else {
        false
    }
}

fn warn_once(flag: &mut bool, message: &str) {
    if !*flag {
        *flag = true;
        eprintln!("ui: {message}");
    }
}

fn valid_owned_slot(id: UiTextureId) -> bool {
    (id.index as usize) < TEXTURE_CAPACITY as usize && id.index >= 3 && id.generation != 0
}

fn range_usize(range: &Range<u32>) -> Range<usize> {
    range.start as usize..range.end as usize
}

fn delta_byte_len(op: &TextureDelta) -> usize {
    match op {
        TextureDelta::SetR8 { bytes, .. }
        | TextureDelta::SetRgba { bytes, .. }
        | TextureDelta::Patch { bytes, .. } => (bytes.end.saturating_sub(bytes.start)) as usize,
        TextureDelta::Free { .. }
        | TextureDelta::BindExternal { .. }
        | TextureDelta::Unbind { .. } => 0,
    }
}

fn checked_image_bytes(width: u32, height: u32, bpp: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(bpp as usize)
}

fn align_up(value: usize, align: usize) -> usize {
    let align = align.max(1);
    let remainder = value % align;
    if remainder == 0 {
        value
    } else {
        value.saturating_add(align - remainder)
    }
}

fn ui_image_barrier(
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

fn batch_span(batch: &ui_types::Batch, paint: &UiDrawData) -> Option<(usize, usize, usize, usize)> {
    let index_start = batch.first_index as usize;
    let index_count = batch.index_count as usize;
    if index_count == 0 {
        return None;
    }
    let index_end = index_start.checked_add(index_count)?;
    let indices = paint.indices.get(index_start..index_end)?;
    let mut max_index = 0u32;
    for &index in indices {
        max_index = max_index.max(index);
    }
    let vertex_count = usize::try_from(max_index).ok()?.checked_add(1)?;
    let vertex_base = batch.base_vertex as usize;
    let vertex_end = vertex_base.checked_add(vertex_count)?;
    let stream_len = match batch.pipeline {
        Pipeline::Rect => paint.vertices_rect.len(),
        Pipeline::Image => paint.vertices_image.len(),
    };
    if vertex_end > stream_len {
        return None;
    }
    Some((vertex_base, vertex_count, index_start, index_count))
}

fn clipped_scissor(clip: ClipRect, extent: vk::Extent2D) -> Option<[i32; 4]> {
    let max_w = extent.width as i64;
    let max_h = extent.height as i64;
    let x0 = (clip.x as i64).clamp(0, max_w);
    let y0 = (clip.y as i64).clamp(0, max_h);
    let x1 = (clip.x as i64 + clip.width as i64).clamp(0, max_w);
    let y1 = (clip.y as i64 + clip.height as i64).clamp(0, max_h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some([x0 as i32, y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32])
}

#[cfg(test)]
mod tests {
    use super::*;
    use ash::vk::Handle;
    use ui_types::{Color, Rect, TestUi};

    #[test]
    fn scissor_clamps_to_target_and_drops_empty() {
        let extent = vk::Extent2D {
            width: 100,
            height: 50,
        };
        assert_eq!(
            clipped_scissor(
                ClipRect {
                    x: -10,
                    y: -5,
                    width: 40,
                    height: 30,
                },
                extent,
            ),
            Some([0, 0, 30, 25])
        );
        assert_eq!(
            clipped_scissor(
                ClipRect {
                    x: 90,
                    y: 45,
                    width: 40,
                    height: 30,
                },
                extent,
            ),
            Some([90, 45, 10, 5])
        );
        assert_eq!(
            clipped_scissor(
                ClipRect {
                    x: 100,
                    y: 0,
                    width: 10,
                    height: 10,
                },
                extent,
            ),
            None
        );
        assert_eq!(
            clipped_scissor(
                ClipRect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 10,
                },
                extent,
            ),
            None
        );
    }

    #[test]
    fn upload_alignment_is_monotonic_and_never_overflows() {
        assert_eq!(align_up(0, 16), 0);
        assert_eq!(align_up(1, 16), 16);
        assert_eq!(align_up(16, 16), 16);
        assert_eq!(align_up(17, 64), 64);
        assert_eq!(align_up(usize::MAX - 1, 16), usize::MAX);
    }

    #[test]
    fn batch_span_validates_indices_and_vertex_bounds() {
        let mut ui = TestUi::new([64, 64], 1.0);
        let draw = ui.frame(|p| {
            p.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE);
            p.image(
                Rect::new(0.0, 0.0, 10.0, 10.0),
                UiTextureId::WHITE,
                Rect::new(0.0, 0.0, 1.0, 1.0),
                Color::WHITE,
            );
        });
        assert_eq!(draw.batches.len(), 2);
        let rect = batch_span(&draw.batches[0], draw).expect("valid rect batch");
        assert_eq!((rect.0, rect.1, rect.2, rect.3), (0, 4, 0, 6));
        let image = batch_span(&draw.batches[1], draw).expect("valid image batch");
        assert_eq!((image.0, image.1, image.2, image.3), (0, 4, 6, 6));

        let mut bad = *draw.batches.first().expect("batch");
        bad.first_index = draw.indices.len() as u32;
        assert!(batch_span(&bad, draw).is_none());
        let mut bad_base = *draw.batches.first().expect("batch");
        bad_base.base_vertex = 1;
        assert!(batch_span(&bad_base, draw).is_none());
    }

    #[test]
    fn render_limits_match_ui_contract() {
        assert_eq!(RECT_VERTEX_BYTES, 48);
        assert_eq!(IMAGE_VERTEX_BYTES, 32);
        assert_eq!(MAX_VERTEX_CAPACITY, 256 * 1024);
        assert_eq!(MAX_INDEX_CAPACITY, 512 * 1024);
        let max_bytes = MAX_VERTEX_CAPACITY * RECT_VERTEX_BYTES
            + MAX_VERTEX_CAPACITY * IMAGE_VERTEX_BYTES
            + MAX_INDEX_CAPACITY * 4;
        assert!(max_bytes <= 24 * 1024 * 1024);
        assert_eq!(
            UiPush {
                target_size: [0.0; 2],
                flags: 0
            }
            .flags,
            0
        );
    }

    #[test]
    fn viewport_rebind_updates_only_viewport_slots() {
        let null = vk::ImageView::null();
        let old = vk::ImageView::from_raw(1);
        let new = vk::ImageView::from_raw(2);
        let mut slots = vec![
            UiSlot {
                view: old,
                source: SlotSource::ExternalViewport,
                generation: 1,
                owned: None,
                width: 0,
                height: 0,
                patch_planned: false,
                new_this_frame: false,
            },
            UiSlot {
                view: old,
                source: SlotSource::ExternalTexture(crate::TextureId {
                    index: 5,
                    generation: 1,
                }),
                generation: 1,
                owned: None,
                width: 0,
                height: 0,
                patch_planned: false,
                new_this_frame: false,
            },
            UiSlot {
                view: old,
                source: SlotSource::None,
                generation: 0,
                owned: None,
                width: 0,
                height: 0,
                patch_planned: false,
                new_this_frame: false,
            },
        ];
        assert!(rebind_viewport_slot(&mut slots[0], new));
        assert!(!rebind_viewport_slot(&mut slots[1], new));
        assert!(!rebind_viewport_slot(&mut slots[2], new));
        assert_eq!(slots[0].view, new);
        assert_eq!(slots[1].view, old);
        assert_eq!(slots[2].view, old);
        assert_ne!(new, null);
    }

    #[test]
    fn image_delta_byte_len_only_counts_payload_ops() {
        let id = UiTextureId::new(3, 1);
        assert_eq!(
            delta_byte_len(&TextureDelta::SetR8 {
                id,
                width: 2,
                height: 2,
                bytes: 4..8,
            }),
            4
        );
        assert_eq!(delta_byte_len(&TextureDelta::Free { id }), 0);
    }
}
