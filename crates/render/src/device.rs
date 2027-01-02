use ash::{Device, Instance, khr::surface, vk};

use crate::{Error, queue, supports_vulkan_1_3};

pub struct DeviceBundle {
    pub physical_device: vk::PhysicalDevice,
    pub device: Device,
    pub graphics: queue::Queue,
    pub texture_capacity: u32,
    /// `1.0` when the device has no sampler anisotropy. Otherwise at most 8.
    pub anisotropy: f32,
    pub memory_budget: bool,
    pub memory_heap: u32,
    pub memory_heap_size: u64,
}

impl DeviceBundle {
    /// Returns `(driver_limit, heap_size)` for the device-local heap. `driver_limit` is the
    /// driver's per-process budget when `VK_EXT_memory_budget` is available, otherwise the heap.
    pub fn memory_limit(&self, instance: &Instance) -> (u64, u64) {
        let limit = if self.memory_budget {
            let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
            let mut properties =
                vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
            unsafe {
                instance.get_physical_device_memory_properties2(self.physical_device, &mut properties);
            }
            let budget = budget.heap_budget[self.memory_heap as usize];
            if budget > 0 { budget } else { self.memory_heap_size }
        } else {
            self.memory_heap_size
        };
        (limit, self.memory_heap_size)
    }
}

impl Drop for DeviceBundle {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_device(None);
        }
    }
}

pub fn create(
    instance: &Instance,
    surface_loader: &surface::Instance,
    surface: vk::SurfaceKHR,
) -> Result<DeviceBundle, Error> {
    let (physical_device, texture_capacity, anisotropy) =
        pick_physical_device(instance, surface_loader, surface)?;
    let family =
        queue::find_graphics_present_family(instance, physical_device, surface_loader, surface)?;

    let queue_priorities = [1.0_f32];
    let queue_info = vk::DeviceQueueCreateInfo::default()
        .queue_family_index(family)
        .queue_priorities(&queue_priorities);

    let mut vulkan11 = vk::PhysicalDeviceVulkan11Features::default().shader_draw_parameters(true);
    let mut vulkan12 = vk::PhysicalDeviceVulkan12Features::default()
        .descriptor_indexing(true)
        .runtime_descriptor_array(true)
        .descriptor_binding_partially_bound(true)
        .descriptor_binding_sampled_image_update_after_bind(true)
        .descriptor_binding_update_unused_while_pending(true)
        .shader_sampled_image_array_non_uniform_indexing(true)
        .scalar_block_layout(true)
        .buffer_device_address(true);
    let mut vulkan13 = vk::PhysicalDeviceVulkan13Features::default()
        .synchronization2(true)
        .dynamic_rendering(true)
        .shader_demote_to_helper_invocation(true);
    let mut maintenance5 = vk::PhysicalDeviceMaintenance5FeaturesKHR::default().maintenance5(true);
    let memory_budget = has_extension(
        instance,
        physical_device,
        ash::ext::memory_budget::NAME,
    )?;
    let mut extension_names = vec![
        ash::khr::swapchain::NAME.as_ptr(),
        ash::khr::maintenance5::NAME.as_ptr(),
    ];
    if memory_budget {
        extension_names.push(ash::ext::memory_budget::NAME.as_ptr());
    }
    let mut features = vk::PhysicalDeviceFeatures2::default().features(
        vk::PhysicalDeviceFeatures::default()
            .texture_compression_bc(true)
            .sampler_anisotropy(anisotropy > 1.0)
            .image_cube_array(true)
            .shader_int64(true)
            .vertex_pipeline_stores_and_atomics(true)
            .fragment_stores_and_atomics(true)
            .geometry_shader(true),
    );
    let create_info = vk::DeviceCreateInfo::default()
        .queue_create_infos(std::slice::from_ref(&queue_info))
        .enabled_extension_names(&extension_names)
        .push_next(&mut vulkan11)
        .push_next(&mut vulkan12)
        .push_next(&mut vulkan13)
        .push_next(&mut maintenance5)
        .push_next(&mut features);

    let device = unsafe { instance.create_device(physical_device, &create_info, None) }?;
    let graphics = queue::get(&device, family);
    let memory = unsafe { instance.get_physical_device_memory_properties(physical_device) };
    let mut memory_heap = 0u32;
    let mut memory_heap_size = 0u64;
    for index in 0..memory.memory_heap_count {
        let heap = memory.memory_heaps[index as usize];
        if heap
            .flags
            .contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
            && heap.size > memory_heap_size
        {
            memory_heap = index;
            memory_heap_size = heap.size;
        }
    }

    Ok(DeviceBundle {
        physical_device,
        device,
        graphics,
        texture_capacity,
        anisotropy,
        memory_budget,
        memory_heap,
        memory_heap_size,
    })
}

fn has_maintenance5(instance: &Instance, device: vk::PhysicalDevice) -> Result<bool, Error> {
    has_extension(instance, device, ash::khr::maintenance5::NAME)
}

fn has_extension(
    instance: &Instance,
    device: vk::PhysicalDevice,
    wanted: &std::ffi::CStr,
) -> Result<bool, Error> {
    let extensions = unsafe { instance.enumerate_device_extension_properties(device)? };
    Ok(extensions
        .iter()
        .any(|extension| extension.extension_name_as_c_str().is_ok_and(|name| name == wanted)))
}

fn device_type_rank(device_type: vk::PhysicalDeviceType) -> u8 {
    match device_type {
        vk::PhysicalDeviceType::DISCRETE_GPU => 0,
        vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
        vk::PhysicalDeviceType::VIRTUAL_GPU => 2,
        vk::PhysicalDeviceType::CPU => 3,
        _ => 4,
    }
}

pub(crate) const MIN_TEXTURE_CAPACITY: u32 = 64;
const MAX_TEXTURE_CAPACITY: u32 = 8192;

pub(crate) fn texture_capacity(
    per_stage_images: u32,
    per_set_images: u32,
    per_stage_resources: u32,
) -> u32 {
    per_stage_images
        .min(per_set_images)
        .min(per_stage_resources)
        .min(MAX_TEXTURE_CAPACITY)
}

enum CapsError {
    Bindless,
    Compression,
    Features,
}

fn device_caps(instance: &Instance, device: vk::PhysicalDevice) -> Result<(u32, f32), CapsError> {
    let mut features11 = vk::PhysicalDeviceVulkan11Features::default();
    let mut features12 = vk::PhysicalDeviceVulkan12Features::default();
    let mut features13 = vk::PhysicalDeviceVulkan13Features::default();
    let (
        compression,
        anisotropy_feature,
        cube_array,
        int64,
        vertex_atomics,
        fragment_atomics,
        geometry,
    ) = {
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut features11)
            .push_next(&mut features12)
            .push_next(&mut features13);
        unsafe { instance.get_physical_device_features2(device, &mut features) };
        (
            features.features.texture_compression_bc,
            features.features.sampler_anisotropy,
            features.features.image_cube_array,
            features.features.shader_int64,
            features.features.vertex_pipeline_stores_and_atomics,
            features.features.fragment_stores_and_atomics,
            features.features.geometry_shader,
        )
    };
    if features12.descriptor_indexing == 0
        || features12.runtime_descriptor_array == 0
        || features12.descriptor_binding_partially_bound == 0
        || features12.descriptor_binding_sampled_image_update_after_bind == 0
        || features12.descriptor_binding_update_unused_while_pending == 0
        || features12.shader_sampled_image_array_non_uniform_indexing == 0
        || features12.scalar_block_layout == 0
        || features12.buffer_device_address == 0
        || cube_array == 0
    {
        return Err(CapsError::Bindless);
    }
    if int64 == 0
        || vertex_atomics == 0
        || fragment_atomics == 0
        || geometry == 0
        || features11.shader_draw_parameters == 0
        || features13.shader_demote_to_helper_invocation == 0
    {
        return Err(CapsError::Features);
    }
    if compression == 0 {
        return Err(CapsError::Compression);
    }

    let mut properties12 = vk::PhysicalDeviceVulkan12Properties::default();
    let limits = {
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut properties12);
        unsafe { instance.get_physical_device_properties2(device, &mut properties) };
        properties.properties.limits
    };
    let capacity = texture_capacity(
        properties12.max_per_stage_descriptor_update_after_bind_sampled_images,
        properties12.max_descriptor_set_update_after_bind_sampled_images,
        properties12.max_per_stage_update_after_bind_resources,
    );
    if capacity < MIN_TEXTURE_CAPACITY {
        return Err(CapsError::Bindless);
    }
    let anisotropy = if anisotropy_feature == 0 {
        1.0
    } else {
        limits.max_sampler_anisotropy.min(8.0)
    };
    Ok((capacity, anisotropy))
}

fn pick_physical_device(
    instance: &Instance,
    surface_loader: &surface::Instance,
    surface: vk::SurfaceKHR,
) -> Result<(vk::PhysicalDevice, u32, f32), Error> {
    let devices = unsafe { instance.enumerate_physical_devices() }?;
    let mut best: Option<(u8, vk::PhysicalDevice, u32, f32)> = None;
    let mut present_unsupported = false;
    let mut maintenance5_missing = false;
    let mut bindless_missing = false;
    let mut compression_missing = false;
    let mut features_missing = false;

    for &device in &devices {
        let props = unsafe { instance.get_physical_device_properties(device) };
        if !supports_vulkan_1_3(props.api_version) {
            continue;
        }
        match has_maintenance5(instance, device) {
            Ok(true) => {}
            Ok(false) => {
                maintenance5_missing = true;
                continue;
            }
            Err(err) => return Err(err),
        }

        match queue::find_graphics_present_family(instance, device, surface_loader, surface) {
            Ok(_) => {}
            Err(Error::NoGraphicsQueue) => continue,
            Err(Error::NoPresentQueue) => {
                present_unsupported = true;
                continue;
            }
            Err(err) => return Err(err),
        }

        match device_caps(instance, device) {
            Ok((capacity, anisotropy)) => {
                let rank = device_type_rank(props.device_type);
                if best.is_none_or(|(best_rank, _, _, _)| rank < best_rank) {
                    best = Some((rank, device, capacity, anisotropy));
                }
            }
            Err(CapsError::Bindless) => bindless_missing = true,
            Err(CapsError::Compression) => compression_missing = true,
            Err(CapsError::Features) => features_missing = true,
        }
    }

    let Some((_, physical, capacity, anisotropy)) = best else {
        return Err(if present_unsupported {
            Error::NoPresentQueue
        } else if compression_missing && !bindless_missing {
            Error::NoTextureCompression
        } else if bindless_missing {
            Error::NoBindless
        } else if features_missing {
            Error::NoRequiredFeatures
        } else if maintenance5_missing {
            Error::NoMaintenance5
        } else {
            Error::NoPhysicalDevice
        });
    };

    let props = unsafe { instance.get_physical_device_properties(physical) };
    match props.device_name_as_c_str() {
        Ok(name) => eprintln!("Using GPU: {name:?} ({capacity} bindless textures)"),
        Err(_) => eprintln!("Using GPU: <invalid name> ({capacity} bindless textures)"),
    }

    Ok((physical, capacity, anisotropy))
}

#[cfg(test)]
mod tests {
    use super::{MAX_TEXTURE_CAPACITY, MIN_TEXTURE_CAPACITY, texture_capacity};

    #[test]
    fn texture_capacity_uses_both_image_limits_and_the_stage_budget() {
        assert_eq!(texture_capacity(65000, 65000, 65000), MAX_TEXTURE_CAPACITY);
        assert_eq!(texture_capacity(512, 256, 1024), 256);
        assert_eq!(texture_capacity(128, 4096, 64), 64);
        assert!(texture_capacity(32, 4096, 4096) < MIN_TEXTURE_CAPACITY);
    }
}
