use crate::Error;
use crate::camera::Camera;
use crate::gpu::GpuBuffer;
use crate::lighting::{
    CASCADE_COUNT, CSM_SIZE, POINT_CAPACITY, POINT_SIZE, PreparedLights, SPOT_CAPACITY, SPOT_SIZE,
};
use ash::{Device, Instance, vk};

pub const TILE: u32 = 64;
pub const Z_SLICES: u32 = 16;
pub const MAX_LIGHTS_PER_CLUSTER: u32 = 256;
const MAX_GRID_X: u32 = 64;
const MAX_GRID_Y: u32 = 64;
const MATRIX_COUNT: usize = 36;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FrameData {
    pub view: [f32; 16],
    pub inv_proj: [f32; 16],
    pub view_proj: [f32; 16],
    pub view_position: [f32; 4],
    pub tile_size: [f32; 2],
    pub screen_size: [f32; 2],
    pub z_near: f32,
    pub z_far: f32,
    pub grid_x: u32,
    pub grid_y: u32,
    pub grid_z: u32,
    pub total_lights: u32,
    pub dir_light_count: u32,
    pub msaa_samples: u32,
    pub skybox_texture: u32,
    pub pad2: u32,
    pub matrices: [[f32; 16]; MATRIX_COUNT],
    pub splits: [f32; 4],
    pub texel_sizes: [f32; 4],
    pub point_params: [[f32; 4]; POINT_CAPACITY],
    pub ambient_sky: [f32; 3],
    pub ambient_intensity: f32,
    pub ambient_ground: [f32; 3],
    pub skybox_intensity: f32,
    pub skybox_rotation: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct InstanceData {
    pub vertex_address: u64,
    pub index_address: u64,
    pub skin_address: u64,
    pub material_index: u32,
    pub index_offset: u32,
    /// Base entry in the frame skin palette, or [`crate::skin::SKIN_NONE`] for static draws.
    pub skin_base: u32,
    /// Selection coverage for the shade pass, which writes it into the HDR alpha channel.
    pub selected: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BloomPush {
    pub texel: [f32; 2],
    pub threshold: f32,
    pub knee: f32,
    pub first: u32,
    pub radius: f32,
    pub exposure: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub bloom_intensity: f32,
    pub vignette_intensity: f32,
    pub vignette_radius: f32,
    pub vignette_smoothness: f32,
    pub grain_intensity: f32,
    pub grain_time: f32,
    pub tonemap_mode: u32,
    pub flags: u32,
    pub outline_color: [f32; 4],
    pub outline_extent: [u32; 2],
    pub outline_width: u32,
}

const _: () = assert!(std::mem::size_of::<InstanceData>() == 40);
const _: () = assert!(std::mem::offset_of!(InstanceData, skin_address) == 16);
const _: () = assert!(std::mem::offset_of!(InstanceData, material_index) == 24);
const _: () = assert!(std::mem::offset_of!(InstanceData, skin_base) == 32);
const _: () = assert!(std::mem::offset_of!(InstanceData, selected) == 36);
const _: () = assert!(std::mem::size_of::<BloomPush>() == 96);

struct DepthArray {
    memory: vk::DeviceMemory,
    image: vk::Image,
    sampled: vk::ImageView,
    layers: Vec<vk::ImageView>,
    layout: vk::ImageLayout,
}

struct ColorImage {
    memory: vk::DeviceMemory,
    image: vk::Image,
    view: vk::ImageView,
    sampled: vk::ImageView,
    layout: vk::ImageLayout,
    extent: vk::Extent2D,
    format: vk::Format,
    samples: vk::SampleCountFlags,
}

struct BloomImage {
    memory: vk::DeviceMemory,
    image: vk::Image,
    views: Vec<vk::ImageView>,
    layouts: Vec<vk::ImageLayout>,
    extent: vk::Extent2D,
}

pub struct FrameTargets {
    device: Device,
    _instance: Instance,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    fullscreen_pool: vk::DescriptorPool,
    fullscreen_set_layout: vk::DescriptorSetLayout,
    sampler: vk::Sampler,
    shadow_sampler: vk::Sampler,
    frame: GpuBuffer,
    clusters: GpuBuffer,
    light_indices: GpuBuffer,
    instances: GpuBuffer,
    csm: DepthArray,
    spot: DepthArray,
    point: DepthArray,
    visibility: ColorImage,
    hdr: ColorImage,
    bloom: BloomImage,
    ldr: ColorImage,
    down_sets: Vec<vk::DescriptorSet>,
    up_sets: Vec<vk::DescriptorSet>,
    post_set: vk::DescriptorSet,
    fxaa_set: vk::DescriptorSet,
    pub grid: (u32, u32, u32),
}

impl Drop for FrameTargets {
    fn drop(&mut self) {
        unsafe {
            self.device
                .destroy_descriptor_pool(self.fullscreen_pool, None);
            self.device
                .destroy_descriptor_set_layout(self.fullscreen_set_layout, None);
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device
                .destroy_descriptor_set_layout(self.set_layout, None);
            self.device.destroy_sampler(self.sampler, None);
            self.device.destroy_sampler(self.shadow_sampler, None);
            destroy_color(&self.device, &self.visibility);
            destroy_color(&self.device, &self.hdr);
            destroy_color(&self.device, &self.ldr);
            destroy_bloom(&self.device, &self.bloom);
            destroy_depth(&self.device, &self.csm);
            destroy_depth(&self.device, &self.spot);
            destroy_depth(&self.device, &self.point);
        }
    }
}

impl FrameTargets {
    pub fn set_layout(device: &Device) -> Result<vk::DescriptorSetLayout, Error> {
        let stages = vk::ShaderStageFlags::VERTEX
            | vk::ShaderStageFlags::FRAGMENT
            | vk::ShaderStageFlags::COMPUTE;
        let bindings = [
            storage(0, stages),
            storage(1, stages),
            storage(2, stages),
            storage(3, stages),
            sampler_binding(4, stages),
            sampled(5, stages),
            sampled(6, stages),
            sampled(7, stages),
            sampled(8, stages),
            storage_image(9, stages),
        ];
        let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        unsafe {
            device
                .create_descriptor_set_layout(&info, None)
                .map_err(Error::from)
        }
    }

    pub fn fullscreen_layout(device: &Device) -> Result<vk::PipelineLayout, Error> {
        let stages = crate::shader::layout::frame_push_stages();
        let bindings = [
            sampled(0, stages),
            sampled(1, stages),
            sampler_binding(2, stages),
        ];
        let set_info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        let set = unsafe { device.create_descriptor_set_layout(&set_info, None)? };
        let push = vk::PushConstantRange::default()
            .stage_flags(stages)
            .offset(0)
            .size(crate::shader::layout::FULLSCREEN_PUSH_BYTES);
        let layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(std::slice::from_ref(&set))
            .push_constant_ranges(std::slice::from_ref(&push));
        let layout = unsafe { device.create_pipeline_layout(&layout_info, None) };
        unsafe { device.destroy_descriptor_set_layout(set, None) };
        layout.map_err(Error::from)
    }

    pub fn create(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        set_layout: vk::DescriptorSetLayout,
        color_format: vk::Format,
    ) -> Result<Self, Error> {
        let pool = create_frame_pool(device)?;
        let set = allocate_one(device, pool, set_layout)?;
        let fullscreen_pool = create_fullscreen_pool(device)?;
        let fullscreen_set_layout = fullscreen_set_layout(device)?;
        let shadow_sampler = comparison_sampler(device)?;
        let sampler = linear_sampler(device)?;
        let frame = host_buffer(
            instance,
            physical_device,
            device,
            std::mem::size_of::<FrameData>() as u64,
        )?;
        let clusters = host_buffer(
            instance,
            physical_device,
            device,
            (MAX_GRID_X * MAX_GRID_Y * Z_SLICES * 8) as u64,
        )?;
        let light_indices = host_buffer(
            instance,
            physical_device,
            device,
            (MAX_GRID_X * MAX_GRID_Y * Z_SLICES * MAX_LIGHTS_PER_CLUSTER * 4) as u64,
        )?;
        let instances = host_buffer(
            instance,
            physical_device,
            device,
            (crate::instances::CAPACITY * std::mem::size_of::<InstanceData>()) as u64,
        )?;
        let csm = depth_array(
            instance,
            physical_device,
            device,
            CSM_SIZE as u32,
            CASCADE_COUNT as u32,
            false,
        )?;
        let spot = depth_array(
            instance,
            physical_device,
            device,
            SPOT_SIZE as u32,
            SPOT_CAPACITY as u32,
            false,
        )?;
        let point = depth_array(
            instance,
            physical_device,
            device,
            POINT_SIZE as u32,
            (POINT_CAPACITY * 6) as u32,
            true,
        )?;
        let visibility = color_image(
            instance,
            physical_device,
            device,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            vk::Format::R32G32_UINT,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            vk::SampleCountFlags::TYPE_1,
            false,
            None,
        )?;
        let hdr = color_image(
            instance,
            physical_device,
            device,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            vk::Format::R16G16B16A16_SFLOAT,
            vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_DST
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::COLOR_ATTACHMENT,
            vk::SampleCountFlags::TYPE_1,
            true,
            None,
        )?;
        let ldr = color_image(
            instance,
            physical_device,
            device,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            color_format,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            vk::SampleCountFlags::TYPE_1,
            false,
            unorm_view_format(color_format),
        )?;
        let bloom = bloom_image(
            instance,
            physical_device,
            device,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
        )?;
        let mut targets = Self {
            device: device.clone(),
            _instance: instance.clone(),
            set_layout,
            pool,
            set,
            fullscreen_pool,
            fullscreen_set_layout,
            sampler,
            shadow_sampler,
            frame,
            clusters,
            light_indices,
            instances,
            csm,
            spot,
            point,
            visibility,
            hdr,
            bloom,
            ldr,
            down_sets: Vec::new(),
            up_sets: Vec::new(),
            post_set: vk::DescriptorSet::null(),
            fxaa_set: vk::DescriptorSet::null(),
            grid: (1, 1, Z_SLICES),
        };
        targets.write_set()?;
        targets.rebuild_fullscreen_sets()?;
        Ok(targets)
    }

    pub fn ensure(
        &mut self,
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        extent: vk::Extent2D,
        samples: vk::SampleCountFlags,
        color_format: vk::Format,
    ) -> Result<(), Error> {
        if extent.width == 0 || extent.height == 0 {
            return Ok(());
        }
        let visibility_ok = self.visibility.extent == extent && self.visibility.samples == samples;
        let color_ok = self.hdr.extent == extent;
        let ldr_ok = self.ldr.extent == extent && self.ldr.format == color_format;
        if visibility_ok && color_ok && ldr_ok {
            return Ok(());
        }
        if !visibility_ok {
            let visibility = color_image(
                instance,
                physical_device,
                &self.device,
                extent,
                vk::Format::R32G32_UINT,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
                samples,
                false,
                None,
            )?;
            destroy_color(&self.device, &self.visibility);
            self.visibility = visibility;
        }
        if !color_ok {
            let hdr = color_image(
                instance,
                physical_device,
                &self.device,
                extent,
                vk::Format::R16G16B16A16_SFLOAT,
                vk::ImageUsageFlags::STORAGE
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_DST
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::COLOR_ATTACHMENT,
                vk::SampleCountFlags::TYPE_1,
                true,
                None,
            )?;
            let bloom = bloom_image(instance, physical_device, &self.device, extent)?;
            destroy_color(&self.device, &self.hdr);
            destroy_bloom(&self.device, &self.bloom);
            self.hdr = hdr;
            self.bloom = bloom;
        }
        if !ldr_ok {
            let ldr = color_image(
                instance,
                physical_device,
                &self.device,
                extent,
                color_format,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
                vk::SampleCountFlags::TYPE_1,
                false,
                unorm_view_format(color_format),
            )?;
            destroy_color(&self.device, &self.ldr);
            self.ldr = ldr;
        }
        if !visibility_ok || !color_ok {
            self.write_set()?;
        }
        if !ldr_ok || !color_ok {
            self.rebuild_fullscreen_sets()?;
        }
        Ok(())
    }

    pub fn write_frame(
        &mut self,
        camera: &Camera,
        extent: vk::Extent2D,
        prepared: &PreparedLights,
        msaa_samples: u32,
        environment: Option<scene::ExtractedEnvironment>,
        skybox_texture: u32,
    ) {
        let grid_x = extent.width.div_ceil(TILE).clamp(1, MAX_GRID_X);
        let grid_y = extent.height.div_ceil(TILE).clamp(1, MAX_GRID_Y);
        self.grid = (grid_x, grid_y, Z_SLICES);
        let mut matrices = [[0.0; 16]; MATRIX_COUNT];
        for (index, matrix) in prepared.csm.iter().enumerate() {
            matrices[index] = matrix.to_cols_array();
        }
        for (index, matrix) in prepared.spots.iter().enumerate() {
            matrices[CASCADE_COUNT + index] = matrix.to_cols_array();
        }
        for (index, matrix) in prepared.point_faces.iter().enumerate() {
            matrices[CASCADE_COUNT + SPOT_CAPACITY + index] = matrix.to_cols_array();
        }
        let aspect = extent.width as f32 / extent.height.max(1) as f32;
        let projection = camera.projection(aspect);
        let data = FrameData {
            view: camera.view().to_cols_array(),
            inv_proj: projection.inverse().to_cols_array(),
            view_proj: camera.view_proj(extent).to_cols_array(),
            view_position: camera.position().extend(1.0).to_array(),
            tile_size: [TILE as f32, TILE as f32],
            screen_size: [extent.width as f32, extent.height as f32],
            z_near: camera.near(),
            z_far: camera.far(),
            grid_x,
            grid_y,
            grid_z: Z_SLICES,
            total_lights: prepared.count,
            dir_light_count: prepared.dir_count,
            msaa_samples,
            skybox_texture,
            pad2: 0,
            matrices,
            splits: prepared.splits,
            texel_sizes: prepared.texel_sizes,
            point_params: prepared.point_params,
            ambient_sky: environment
                .map(|env| env.sky.to_array())
                .unwrap_or([0.0; 3]),
            ambient_intensity: environment.map(|env| env.ambient_intensity).unwrap_or(0.0),
            ambient_ground: environment
                .map(|env| env.ground.to_array())
                .unwrap_or([0.0; 3]),
            skybox_intensity: environment.map(|env| env.skybox_intensity).unwrap_or(0.0),
            skybox_rotation: environment.map(|env| env.skybox_rotation).unwrap_or(0.0),
        };
        unsafe { self.frame.mapped().cast::<FrameData>().write(data) };
    }

    pub fn write_instances(&mut self, records: &[InstanceData]) {
        let mapped = self.instances.mapped().cast::<InstanceData>();
        for (index, record) in records.iter().enumerate() {
            unsafe { mapped.add(index).write(*record) };
        }
    }

    pub fn descriptor_set(&self) -> vk::DescriptorSet {
        self.set
    }

    pub fn frame_buffer(&self) -> vk::Buffer {
        self.frame.buffer
    }

    pub fn instance_buffer(&self) -> vk::Buffer {
        self.instances.buffer
    }

    pub fn cluster_buffers(&self) -> [vk::Buffer; 2] {
        [self.clusters.buffer, self.light_indices.buffer]
    }

    pub fn visibility(&self) -> (vk::Image, vk::ImageView, vk::ImageLayout, vk::Extent2D) {
        (
            self.visibility.image,
            self.visibility.view,
            self.visibility.layout,
            self.visibility.extent,
        )
    }

    pub fn set_visibility_layout(&mut self, layout: vk::ImageLayout) {
        self.visibility.layout = layout;
    }

    pub fn hdr(&self) -> (vk::Image, vk::ImageView, vk::ImageLayout) {
        (self.hdr.image, self.hdr.view, self.hdr.layout)
    }

    pub fn set_hdr_layout(&mut self, layout: vk::ImageLayout) {
        self.hdr.layout = layout;
    }

    pub fn csm_target(&self) -> (vk::Image, &[vk::ImageView], vk::ImageLayout) {
        (self.csm.image, &self.csm.layers, self.csm.layout)
    }

    pub fn spot_target(&self) -> (vk::Image, &[vk::ImageView], vk::ImageLayout) {
        (self.spot.image, &self.spot.layers, self.spot.layout)
    }

    pub fn point_target(&self) -> (vk::Image, &[vk::ImageView], vk::ImageLayout) {
        (self.point.image, &self.point.layers, self.point.layout)
    }

    pub fn set_csm_layout(&mut self, layout: vk::ImageLayout) {
        self.csm.layout = layout;
    }

    pub fn set_spot_layout(&mut self, layout: vk::ImageLayout) {
        self.spot.layout = layout;
    }

    pub fn set_point_layout(&mut self, layout: vk::ImageLayout) {
        self.point.layout = layout;
    }

    pub fn bloom_views(&self) -> &[vk::ImageView] {
        &self.bloom.views
    }

    pub fn bloom_image(&self) -> vk::Image {
        self.bloom.image
    }

    pub fn bloom_layout(&self, mip: usize) -> vk::ImageLayout {
        self.bloom.layouts[mip]
    }

    pub fn set_bloom_layout(&mut self, mip: usize, layout: vk::ImageLayout) {
        self.bloom.layouts[mip] = layout;
    }

    pub fn bloom_extent(&self, mip: usize) -> vk::Extent2D {
        vk::Extent2D {
            width: (self.bloom.extent.width >> mip).max(1),
            height: (self.bloom.extent.height >> mip).max(1),
        }
    }

    pub fn down_set(&self, index: usize) -> vk::DescriptorSet {
        self.down_sets[index]
    }

    pub fn up_set(&self, index: usize) -> vk::DescriptorSet {
        self.up_sets[index]
    }

    pub fn post_set(&self) -> vk::DescriptorSet {
        self.post_set
    }

    pub fn fxaa_set(&self) -> vk::DescriptorSet {
        self.fxaa_set
    }

    pub fn ldr(&self) -> (vk::Image, vk::ImageView, vk::ImageView, vk::ImageLayout) {
        (
            self.ldr.image,
            self.ldr.view,
            self.ldr.sampled,
            self.ldr.layout,
        )
    }

    pub fn set_ldr_layout(&mut self, layout: vk::ImageLayout) {
        self.ldr.layout = layout;
    }

    fn write_set(&mut self) -> Result<(), Error> {
        let buffers = [
            buffer_info(self.frame.buffer),
            buffer_info(self.clusters.buffer),
            buffer_info(self.light_indices.buffer),
            buffer_info(self.instances.buffer),
        ];
        let sampler = [vk::DescriptorImageInfo::default().sampler(self.shadow_sampler)];
        let images = [
            image_info_layout(self.csm.sampled, vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL),
            image_info_layout(self.spot.sampled, vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL),
            image_info_layout(self.point.sampled, vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL),
            image_info(self.visibility.sampled),
        ];
        let storage = [vk::DescriptorImageInfo::default()
            .image_view(self.hdr.view)
            .image_layout(vk::ImageLayout::GENERAL)];
        let writes = [
            buffer_write(self.set, 0, &buffers[0..1]),
            buffer_write(self.set, 1, &buffers[1..2]),
            buffer_write(self.set, 2, &buffers[2..3]),
            buffer_write(self.set, 3, &buffers[3..4]),
            vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(4)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&sampler),
            image_write(
                self.set,
                5,
                vk::DescriptorType::SAMPLED_IMAGE,
                &images[0..1],
            ),
            image_write(
                self.set,
                6,
                vk::DescriptorType::SAMPLED_IMAGE,
                &images[1..2],
            ),
            image_write(
                self.set,
                7,
                vk::DescriptorType::SAMPLED_IMAGE,
                &images[2..3],
            ),
            image_write(
                self.set,
                8,
                vk::DescriptorType::SAMPLED_IMAGE,
                &images[3..4],
            ),
            image_write(self.set, 9, vk::DescriptorType::STORAGE_IMAGE, &storage),
        ];
        unsafe { self.device.update_descriptor_sets(&writes, &[]) };
        Ok(())
    }

    fn rebuild_fullscreen_sets(&mut self) -> Result<(), Error> {
        unsafe {
            self.device.reset_descriptor_pool(
                self.fullscreen_pool,
                vk::DescriptorPoolResetFlags::empty(),
            )?
        };
        let layout = self.fullscreen_set_layout;
        let mips = self.bloom.views.len();
        self.down_sets.clear();
        self.up_sets.clear();
        for index in 0..mips {
            let source = if index == 0 {
                self.hdr.sampled
            } else {
                self.bloom.views[index - 1]
            };
            self.down_sets
                .push(self.fullscreen_set(layout, source, self.hdr.sampled)?);
        }
        for index in 0..mips.saturating_sub(1) {
            self.up_sets.push(self.fullscreen_set(
                layout,
                self.bloom.views[index + 1],
                self.hdr.sampled,
            )?);
        }
        let top = self
            .bloom
            .views
            .first()
            .copied()
            .unwrap_or(self.hdr.sampled);
        self.post_set = self.fullscreen_set(layout, self.hdr.sampled, top)?;
        self.fxaa_set = self.fullscreen_set(layout, self.ldr.sampled, self.hdr.sampled)?;
        Ok(())
    }

    fn fullscreen_set(
        &self,
        layout: vk::DescriptorSetLayout,
        source: vk::ImageView,
        bloom: vk::ImageView,
    ) -> Result<vk::DescriptorSet, Error> {
        let set = allocate_one(&self.device, self.fullscreen_pool, layout)?;
        let images = [image_info(source), image_info(bloom)];
        let sampler = [vk::DescriptorImageInfo::default().sampler(self.sampler)];
        let writes = [
            image_write(set, 0, vk::DescriptorType::SAMPLED_IMAGE, &images[0..1]),
            image_write(set, 1, vk::DescriptorType::SAMPLED_IMAGE, &images[1..2]),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(2)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&sampler),
        ];
        unsafe { self.device.update_descriptor_sets(&writes, &[]) };
        Ok(set)
    }
}

fn fullscreen_set_layout(device: &Device) -> Result<vk::DescriptorSetLayout, Error> {
    let stages = crate::shader::layout::frame_push_stages();
    let bindings = [
        sampled(0, stages),
        sampled(1, stages),
        sampler_binding(2, stages),
    ];
    let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
    unsafe {
        device
            .create_descriptor_set_layout(&info, None)
            .map_err(Error::from)
    }
}

fn storage(binding: u32, stages: vk::ShaderStageFlags) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .stage_flags(stages)
}

fn sampled(binding: u32, stages: vk::ShaderStageFlags) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
        .descriptor_count(1)
        .stage_flags(stages)
}

fn sampler_binding(
    binding: u32,
    stages: vk::ShaderStageFlags,
) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::SAMPLER)
        .descriptor_count(1)
        .stage_flags(stages)
}

fn storage_image(
    binding: u32,
    stages: vk::ShaderStageFlags,
) -> vk::DescriptorSetLayoutBinding<'static> {
    vk::DescriptorSetLayoutBinding::default()
        .binding(binding)
        .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
        .descriptor_count(1)
        .stage_flags(stages)
}

fn create_frame_pool(device: &Device) -> Result<vk::DescriptorPool, Error> {
    let sizes = [
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::STORAGE_BUFFER,
            descriptor_count: 4,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLER,
            descriptor_count: 1,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLED_IMAGE,
            descriptor_count: 4,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::STORAGE_IMAGE,
            descriptor_count: 1,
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

fn create_fullscreen_pool(device: &Device) -> Result<vk::DescriptorPool, Error> {
    let sizes = [
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLED_IMAGE,
            descriptor_count: 64,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLER,
            descriptor_count: 32,
        },
    ];
    let info = vk::DescriptorPoolCreateInfo::default()
        .flags(vk::DescriptorPoolCreateFlags::empty())
        .max_sets(32)
        .pool_sizes(&sizes);
    unsafe {
        device
            .create_descriptor_pool(&info, None)
            .map_err(Error::from)
    }
}

fn allocate_one(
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

fn host_buffer(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    device: &Device,
    size: u64,
) -> Result<GpuBuffer, Error> {
    GpuBuffer::host_visible(
        instance,
        physical_device,
        device,
        size.max(16),
        vk::BufferUsageFlags::STORAGE_BUFFER,
    )
}

fn comparison_sampler(device: &Device) -> Result<vk::Sampler, Error> {
    let info = vk::SamplerCreateInfo::default()
        .mag_filter(vk::Filter::LINEAR)
        .min_filter(vk::Filter::LINEAR)
        .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .compare_enable(true)
        .compare_op(vk::CompareOp::LESS_OR_EQUAL)
        .min_lod(0.0)
        .max_lod(0.0);
    unsafe { device.create_sampler(&info, None).map_err(Error::from) }
}

fn linear_sampler(device: &Device) -> Result<vk::Sampler, Error> {
    let info = vk::SamplerCreateInfo::default()
        .mag_filter(vk::Filter::LINEAR)
        .min_filter(vk::Filter::LINEAR)
        .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .max_lod(vk::LOD_CLAMP_NONE);
    unsafe { device.create_sampler(&info, None).map_err(Error::from) }
}

fn buffer_info(buffer: vk::Buffer) -> vk::DescriptorBufferInfo {
    vk::DescriptorBufferInfo {
        buffer,
        offset: 0,
        range: vk::WHOLE_SIZE,
    }
}

fn image_info(view: vk::ImageView) -> vk::DescriptorImageInfo {
    image_info_layout(view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
}

fn image_info_layout(view: vk::ImageView, layout: vk::ImageLayout) -> vk::DescriptorImageInfo {
    vk::DescriptorImageInfo::default()
        .image_view(view)
        .image_layout(layout)
}

fn buffer_write(
    set: vk::DescriptorSet,
    binding: u32,
    info: &[vk::DescriptorBufferInfo],
) -> vk::WriteDescriptorSet<'_> {
    vk::WriteDescriptorSet::default()
        .dst_set(set)
        .dst_binding(binding)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .buffer_info(info)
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

fn depth_array(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    device: &Device,
    size: u32,
    layers: u32,
    cube: bool,
) -> Result<DepthArray, Error> {
    let mut flags = vk::ImageCreateFlags::empty();
    if cube {
        flags |= vk::ImageCreateFlags::CUBE_COMPATIBLE;
    }
    let image = create_image(
        device,
        vk::Format::D32_SFLOAT,
        vk::Extent2D {
            width: size,
            height: size,
        },
        1,
        layers,
        flags,
        vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
        vk::SampleCountFlags::TYPE_1,
    )?;
    let memory = bind_image(instance, physical_device, device, image)?;
    let sampled = match image_view(
        device,
        image,
        if cube {
            vk::ImageViewType::CUBE_ARRAY
        } else {
            vk::ImageViewType::TYPE_2D_ARRAY
        },
        vk::Format::D32_SFLOAT,
        vk::ImageAspectFlags::DEPTH,
        0,
        1,
        0,
        layers,
    ) {
        Ok(view) => view,
        Err(err) => {
            unsafe {
                release_memory(device, memory);
                device.destroy_image(image, None);
            }
            return Err(err);
        }
    };
    let mut layer_views = Vec::with_capacity(layers as usize);
    for layer in 0..layers {
        match image_view(
            device,
            image,
            vk::ImageViewType::TYPE_2D,
            vk::Format::D32_SFLOAT,
            vk::ImageAspectFlags::DEPTH,
            0,
            1,
            layer,
            1,
        ) {
            Ok(view) => layer_views.push(view),
            Err(err) => {
                unsafe {
                    for view in layer_views {
                        device.destroy_image_view(view, None);
                    }
                    device.destroy_image_view(sampled, None);
                    release_memory(device, memory);
                    device.destroy_image(image, None);
                }
                return Err(err);
            }
        }
    }
    Ok(DepthArray {
        memory,
        image,
        sampled,
        layers: layer_views,
        layout: vk::ImageLayout::UNDEFINED,
    })
}

fn unorm_view_format(format: vk::Format) -> Option<vk::Format> {
    match format {
        vk::Format::B8G8R8A8_SRGB => Some(vk::Format::B8G8R8A8_UNORM),
        vk::Format::R8G8B8A8_SRGB => Some(vk::Format::R8G8B8A8_UNORM),
        _ => None,
    }
}

fn color_image(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    device: &Device,
    extent: vk::Extent2D,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
    samples: vk::SampleCountFlags,
    separate_sampled: bool,
    unorm: Option<vk::Format>,
) -> Result<ColorImage, Error> {
    let mut flags = vk::ImageCreateFlags::empty();
    if unorm.is_some() {
        flags |= vk::ImageCreateFlags::MUTABLE_FORMAT;
    }
    let image = create_image(device, format, extent, 1, 1, flags, usage, samples)?;
    let memory = bind_image(instance, physical_device, device, image)?;
    let view = match image_view(
        device,
        image,
        vk::ImageViewType::TYPE_2D,
        format,
        vk::ImageAspectFlags::COLOR,
        0,
        1,
        0,
        1,
    ) {
        Ok(view) => view,
        Err(err) => {
            unsafe {
                release_memory(device, memory);
                device.destroy_image(image, None);
            }
            return Err(err);
        }
    };
    let sampled = if let Some(unorm) = unorm {
        match image_view(
            device,
            image,
            vk::ImageViewType::TYPE_2D,
            unorm,
            vk::ImageAspectFlags::COLOR,
            0,
            1,
            0,
            1,
        ) {
            Ok(view) => view,
            Err(err) => {
                unsafe {
                    device.destroy_image_view(view, None);
                    release_memory(device, memory);
                    device.destroy_image(image, None);
                }
                return Err(err);
            }
        }
    } else if separate_sampled {
        match image_view(
            device,
            image,
            vk::ImageViewType::TYPE_2D,
            format,
            vk::ImageAspectFlags::COLOR,
            0,
            1,
            0,
            1,
        ) {
            Ok(view) => view,
            Err(err) => {
                unsafe {
                    device.destroy_image_view(view, None);
                    release_memory(device, memory);
                    device.destroy_image(image, None);
                }
                return Err(err);
            }
        }
    } else {
        view
    };
    Ok(ColorImage {
        memory,
        image,
        view,
        sampled,
        layout: vk::ImageLayout::UNDEFINED,
        extent,
        format,
        samples,
    })
}

fn bloom_image(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    device: &Device,
    extent: vk::Extent2D,
) -> Result<BloomImage, Error> {
    let mips = bloom_mips(extent);
    let image = create_image(
        device,
        vk::Format::R16G16B16A16_SFLOAT,
        extent,
        mips,
        1,
        vk::ImageCreateFlags::empty(),
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
        vk::SampleCountFlags::TYPE_1,
    )?;
    let memory = bind_image(instance, physical_device, device, image)?;
    let mut views = Vec::with_capacity(mips as usize);
    for mip in 0..mips {
        match image_view(
            device,
            image,
            vk::ImageViewType::TYPE_2D,
            vk::Format::R16G16B16A16_SFLOAT,
            vk::ImageAspectFlags::COLOR,
            mip,
            1,
            0,
            1,
        ) {
            Ok(view) => views.push(view),
            Err(err) => {
                unsafe {
                    for view in views {
                        device.destroy_image_view(view, None);
                    }
                    release_memory(device, memory);
                    device.destroy_image(image, None);
                }
                return Err(err);
            }
        }
    }
    Ok(BloomImage {
        memory,
        image,
        layouts: vec![vk::ImageLayout::UNDEFINED; views.len()],
        views,
        extent,
    })
}

fn bloom_mips(extent: vk::Extent2D) -> u32 {
    let mut width = extent.width.max(1);
    let mut height = extent.height.max(1);
    let mut count = 1;
    while width.min(height) > 1 {
        width = (width / 2).max(1);
        height = (height / 2).max(1);
        count += 1;
    }
    count
}

fn create_image(
    device: &Device,
    format: vk::Format,
    extent: vk::Extent2D,
    mips: u32,
    layers: u32,
    flags: vk::ImageCreateFlags,
    usage: vk::ImageUsageFlags,
    samples: vk::SampleCountFlags,
) -> Result<vk::Image, Error> {
    let info = vk::ImageCreateInfo::default()
        .flags(flags)
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D {
            width: extent.width,
            height: extent.height,
            depth: 1,
        })
        .mip_levels(mips)
        .array_layers(layers)
        .samples(samples)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED);
    unsafe { device.create_image(&info, None).map_err(Error::from) }
}

fn bind_image(
    instance: &Instance,
    physical_device: vk::PhysicalDevice,
    device: &Device,
    image: vk::Image,
) -> Result<vk::DeviceMemory, Error> {
    let requirements = unsafe { device.get_image_memory_requirements(image) };
    let memory_props = unsafe { instance.get_physical_device_memory_properties(physical_device) };
    let type_index = (0..memory_props.memory_type_count)
        .find(|&index| {
            let bit = 1 << index;
            requirements.memory_type_bits & bit != 0
                && memory_props.memory_types[index as usize]
                    .property_flags
                    .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
        })
        .ok_or(Error::NoMemoryType)?;
    let info = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(type_index);
    let memory = match unsafe { device.allocate_memory(&info, None) } {
        Ok(memory) => {
            crate::gpu_mem::allocated(
                memory,
                requirements.size,
                crate::gpu::counts_as_device(instance, physical_device, type_index),
            );
            memory
        }
        Err(err) => {
            unsafe { device.destroy_image(image, None) };
            return Err(err.into());
        }
    };
    if let Err(err) = unsafe { device.bind_image_memory(image, memory, 0) } {
        unsafe {
            release_memory(device, memory);
            device.destroy_image(image, None);
        }
        return Err(err.into());
    }
    Ok(memory)
}

fn image_view(
    device: &Device,
    image: vk::Image,
    view_type: vk::ImageViewType,
    format: vk::Format,
    aspect: vk::ImageAspectFlags,
    base_mip: u32,
    mip_count: u32,
    base_layer: u32,
    layer_count: u32,
) -> Result<vk::ImageView, Error> {
    let info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(view_type)
        .format(format)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: aspect,
            base_mip_level: base_mip,
            level_count: mip_count,
            base_array_layer: base_layer,
            layer_count,
        });
    unsafe { device.create_image_view(&info, None).map_err(Error::from) }
}

fn release_memory(device: &Device, memory: vk::DeviceMemory) {
    crate::gpu_mem::freed(memory);
    unsafe { device.free_memory(memory, None) };
}

fn destroy_color(device: &Device, image: &ColorImage) {
    unsafe {
        if image.sampled != image.view {
            device.destroy_image_view(image.sampled, None);
        }
        device.destroy_image_view(image.view, None);
        device.destroy_image(image.image, None);
        release_memory(device, image.memory);
    }
}

fn destroy_bloom(device: &Device, image: &BloomImage) {
    unsafe {
        for view in &image.views {
            device.destroy_image_view(*view, None);
        }
        device.destroy_image(image.image, None);
        release_memory(device, image.memory);
    }
}

fn destroy_depth(device: &Device, image: &DepthArray) {
    unsafe {
        for view in &image.layers {
            device.destroy_image_view(*view, None);
        }
        device.destroy_image_view(image.sampled, None);
        device.destroy_image(image.image, None);
        release_memory(device, image.memory);
    }
}
