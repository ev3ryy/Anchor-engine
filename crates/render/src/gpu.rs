use ash::{Device, Instance, vk};

use crate::Error;

pub struct GpuBuffer {
    device: Device,
    memory: vk::DeviceMemory,
    pub buffer: vk::Buffer,
    size: vk::DeviceSize,
    mapped: *mut u8,
}

impl Drop for GpuBuffer {
    fn drop(&mut self) {
        unsafe {
            if !self.mapped.is_null() {
                self.device.unmap_memory(self.memory);
            }
            self.device.destroy_buffer(self.buffer, None);
            crate::gpu_mem::freed(self.memory);
            self.device.free_memory(self.memory, None);
        }
    }
}

impl GpuBuffer {
    pub fn device_address(&self, device: &Device) -> u64 {
        let info = vk::BufferDeviceAddressInfo::default().buffer(self.buffer);
        unsafe { device.get_buffer_device_address(&info) }
    }

    pub fn mapped(&self) -> *mut u8 {
        self.mapped
    }

    pub fn size(&self) -> vk::DeviceSize {
        self.size
    }

    pub fn host_visible(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        Self::create(
            instance,
            physical_device,
            device,
            size,
            usage,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            true,
        )
    }

    pub fn device_local(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
    ) -> Result<Self, Error> {
        Self::create(
            instance,
            physical_device,
            device,
            size,
            usage,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            false,
        )
    }
}

pub struct GpuImage {
    device: Device,
    memory: vk::DeviceMemory,
    image: vk::Image,
    pub view: vk::ImageView,
    bytes: vk::DeviceSize,
}

impl Drop for GpuImage {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.image, None);
            crate::gpu_mem::freed(self.memory);
            self.device.free_memory(self.memory, None);
        }
    }
}

impl GpuImage {
    pub fn sampled(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        extent: vk::Extent2D,
        format: vk::Format,
        mip_levels: u32,
    ) -> Result<Self, Error> {
        Self::create(
            instance,
            physical_device,
            device,
            extent,
            format,
            mip_levels,
            vk::ImageCreateFlags::empty(),
            vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
            vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST,
        )
    }

    pub fn storage_sampled(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        extent: vk::Extent2D,
        format: vk::Format,
    ) -> Result<Self, Error> {
        Self::create(
            instance,
            physical_device,
            device,
            extent,
            format,
            1,
            vk::ImageCreateFlags::empty(),
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED,
            vk::FormatFeatureFlags::STORAGE_IMAGE | vk::FormatFeatureFlags::SAMPLED_IMAGE,
        )
    }

    pub fn color_target(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        extent: vk::Extent2D,
        format: vk::Format,
        transfer_src: bool,
    ) -> Result<(Self, bool), Error> {
        if transfer_src {
            let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC;
            let features = vk::FormatFeatureFlags::COLOR_ATTACHMENT
                | vk::FormatFeatureFlags::SAMPLED_IMAGE
                | vk::FormatFeatureFlags::TRANSFER_SRC;
            match Self::create(
                instance,
                physical_device,
                device,
                extent,
                format,
                1,
                vk::ImageCreateFlags::empty(),
                usage,
                features,
            ) {
                Ok(image) => return Ok((image, true)),
                Err(Error::UnsupportedFormat) => {}
                Err(err) => return Err(err),
            }
        }
        let image = Self::create(
            instance,
            physical_device,
            device,
            extent,
            format,
            1,
            vk::ImageCreateFlags::empty(),
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            vk::FormatFeatureFlags::COLOR_ATTACHMENT | vk::FormatFeatureFlags::SAMPLED_IMAGE,
        )?;
        Ok((image, false))
    }

    fn create(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        extent: vk::Extent2D,
        format: vk::Format,
        mip_levels: u32,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
        features: vk::FormatFeatureFlags,
    ) -> Result<Self, Error> {
        let props =
            unsafe { instance.get_physical_device_format_properties(physical_device, format) };
        if !props.optimal_tiling_features.contains(features) {
            return Err(Error::UnsupportedFormat);
        }

        let image_info = vk::ImageCreateInfo::default()
            .flags(flags)
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            })
            .mip_levels(mip_levels.max(1))
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = unsafe { device.create_image(&image_info, None)? };
        let requirements = unsafe { device.get_image_memory_requirements(image) };
        let memory = match allocate(
            instance,
            physical_device,
            device,
            requirements,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            false,
        ) {
            Ok(memory) => memory,
            Err(err) => {
                unsafe { device.destroy_image(image, None) };
                return Err(err);
            }
        };
        if let Err(err) = unsafe { device.bind_image_memory(image, memory, 0) } {
            unsafe {
                crate::gpu_mem::freed(memory);
                device.free_memory(memory, None);
                device.destroy_image(image, None);
            }
            return Err(err.into());
        }
        let view_info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(color_range(mip_levels.max(1)));
        let view = match unsafe { device.create_image_view(&view_info, None) } {
            Ok(view) => view,
            Err(err) => {
                unsafe {
                    crate::gpu_mem::freed(memory);
                    device.free_memory(memory, None);
                    device.destroy_image(image, None);
                }
                return Err(err.into());
            }
        };
        Ok(Self {
            device: device.clone(),
            memory,
            image,
            view,
            bytes: requirements.size,
        })
    }

    pub fn image(&self) -> vk::Image {
        self.image
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

pub struct ImageRegion {
    pub buffer_offset: vk::DeviceSize,
    pub mip_level: u32,
    pub extent: vk::Extent2D,
}

pub fn record_image_upload(
    device: &Device,
    command_buffer: vk::CommandBuffer,
    staging: vk::Buffer,
    image: vk::Image,
    mip_levels: u32,
    regions: &[ImageRegion],
) {
    let range = color_range(mip_levels.max(1));
    let to_copy = vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::NONE)
        .src_access_mask(vk::AccessFlags2::NONE)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .old_layout(vk::ImageLayout::UNDEFINED)
        .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(range);
    let prepare =
        vk::DependencyInfo::default().image_memory_barriers(std::slice::from_ref(&to_copy));
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &prepare) };

    let copies: Vec<vk::BufferImageCopy> = regions
        .iter()
        .map(|region| {
            vk::BufferImageCopy::default()
                .buffer_offset(region.buffer_offset)
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: region.mip_level,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width: region.extent.width,
                    height: region.extent.height,
                    depth: 1,
                })
        })
        .collect();
    unsafe {
        device.cmd_copy_buffer_to_image(
            command_buffer,
            staging,
            image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &copies,
        );
    }

    let to_sample = vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(
            vk::PipelineStageFlags2::FRAGMENT_SHADER | vk::PipelineStageFlags2::COMPUTE_SHADER,
        )
        .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
        .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(range);
    let publish =
        vk::DependencyInfo::default().image_memory_barriers(std::slice::from_ref(&to_sample));
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &publish) };
}

impl GpuBuffer {
    fn create(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        size: vk::DeviceSize,
        usage: vk::BufferUsageFlags,
        properties: vk::MemoryPropertyFlags,
        mapped: bool,
    ) -> Result<Self, Error> {
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.create_buffer(&info, None)? };
        let requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
        let device_address = usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS);
        let memory = match allocate(
            instance,
            physical_device,
            device,
            requirements,
            properties,
            device_address,
        ) {
            Ok(memory) => memory,
            Err(err) => {
                unsafe { device.destroy_buffer(buffer, None) };
                return Err(err);
            }
        };
        if let Err(err) = unsafe { device.bind_buffer_memory(buffer, memory, 0) } {
            unsafe {
                crate::gpu_mem::freed(memory);
                device.free_memory(memory, None);
                device.destroy_buffer(buffer, None);
            }
            return Err(err.into());
        }
        let mapped = if mapped {
            match unsafe { device.map_memory(memory, 0, size, vk::MemoryMapFlags::empty()) } {
                Ok(pointer) => {
                    let pointer = pointer.cast::<u8>();
                    unsafe { pointer.write_bytes(0, size as usize) };
                    pointer
                }
                Err(err) => {
                    unsafe {
                        crate::gpu_mem::freed(memory);
                        device.free_memory(memory, None);
                        device.destroy_buffer(buffer, None);
                    }
                    return Err(err.into());
                }
            }
        } else {
            std::ptr::null_mut()
        };
        Ok(Self {
            device: device.clone(),
            memory,
            buffer,
            size,
            mapped,
        })
    }
}

fn allocate(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    device: &Device,
    requirements: vk::MemoryRequirements,
    properties: vk::MemoryPropertyFlags,
    device_address: bool,
) -> Result<vk::DeviceMemory, Error> {
    let type_index = memory_type_index(
        instance,
        physical_device,
        requirements.memory_type_bits,
        properties,
    )?;
    let mut flags =
        vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
    let mut info = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(type_index);
    if device_address {
        info = info.push_next(&mut flags);
    }
    let memory = unsafe { device.allocate_memory(&info, None).map_err(Error::from)? };
    let device_local = counts_as_device(instance, physical_device, type_index);
    crate::gpu_mem::allocated(memory, requirements.size, device_local);
    Ok(memory)
}

pub(crate) fn memory_type_index(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    type_bits: u32,
    properties: vk::MemoryPropertyFlags,
) -> Result<u32, Error> {
    let memory = unsafe { instance.get_physical_device_memory_properties(physical_device) };
    (0..memory.memory_type_count)
        .find(|&index| {
            type_bits & (1 << index) != 0
                && memory.memory_types[index as usize]
                    .property_flags
                    .contains(properties)
        })
        .ok_or(Error::NoMemoryType)
}

pub(crate) fn counts_as_device(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    type_index: u32,
) -> bool {
    let memory = unsafe { instance.get_physical_device_memory_properties(physical_device) };
    !memory.memory_types[type_index as usize]
        .property_flags
        .contains(vk::MemoryPropertyFlags::HOST_VISIBLE)
}

fn color_range(level_count: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count,
        base_array_layer: 0,
        layer_count: 1,
    }
}
