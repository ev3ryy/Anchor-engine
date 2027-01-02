use animation::SkinMatrix;
use ash::{Device, Instance, vk};

use crate::Error;
use crate::gpu::GpuBuffer;
use crate::instances;
use crate::skin;
use crate::material::{
    GpuLight, HEADER_STRIDE, LIGHT_CAPACITY, LIGHT_STRIDE, MATERIAL_CAPACITY, MaterialDesc,
    MaterialId, MaterialStore, PARAM_STRIDE,
};
use crate::shader::layout::{FRAME_PUSH_BYTES, frame_push_stages};
use crate::texture::{SamplerId, TextureId, TextureStore};

pub const TEXTURE_STREAM_STRIDE: usize = 32;

/// Mirrors `TextureStreamState` in `bindless_lib.slang`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TextureStreamState {
    pub base_width: u32,
    pub base_height: u32,
    pub full_levels: u32,
    pub resident_from: u32,
    pub demand: u32,
    pub pad: [u32; 3],
}

const _: () =
    assert!(std::mem::size_of::<TextureStreamState>() == TEXTURE_STREAM_STRIDE);

enum Resolved {
    Unlit {
        albedo: u32,
        sampler: SamplerId,
        color: [f32; 4],
    },
    Pbr {
        albedo: u32,
        normal: u32,
        orm: u32,
        sampler: SamplerId,
        color: [f32; 4],
        metallic: f32,
        roughness: f32,
        alpha_cutoff: f32,
    },
}

pub struct Bindless {
    device: Device,
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    samplers: Vec<vk::Sampler>,
    headers: GpuBuffer,
    params: GpuBuffer,
    worlds: GpuBuffer,
    lights: GpuBuffer,
    skin_matrices: GpuBuffer,
    texture_streaming: GpuBuffer,
    textures: TextureStore,
    materials: MaterialStore,
}

impl Drop for Bindless {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device
                .destroy_pipeline_layout(self.pipeline_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.set_layout, None);
            for sampler in &self.samplers {
                self.device.destroy_sampler(*sampler, None);
            }
        }
    }
}

impl Bindless {
    pub fn allocate(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        texture_capacity: u32,
        anisotropy: f32,
        frame_layout: vk::DescriptorSetLayout,
    ) -> Result<Self, Error> {
        let set_layout = create_set_layout(device, texture_capacity)?;
        let pipeline_layout = match create_pipeline_layout(device, set_layout, frame_layout) {
            Ok(layout) => layout,
            Err(err) => {
                unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                return Err(err);
            }
        };
        let pool = match create_pool(device, texture_capacity) {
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

        let header_bytes = MATERIAL_CAPACITY as vk::DeviceSize * HEADER_STRIDE as vk::DeviceSize;
        let param_bytes = MATERIAL_CAPACITY as vk::DeviceSize * PARAM_STRIDE as vk::DeviceSize;
        let headers = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            header_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        );
        let headers = match headers {
            Ok(buffer) => buffer,
            Err(err) => {
                unsafe {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_pipeline_layout(pipeline_layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(err);
            }
        };
        let params = match GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            param_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        ) {
            Ok(buffer) => buffer,
            Err(err) => {
                drop(headers);
                unsafe {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_pipeline_layout(pipeline_layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(err);
            }
        };

        let world_bytes = instances::CAPACITY as vk::DeviceSize
            * std::mem::size_of::<glam::Mat4>() as vk::DeviceSize;
        let worlds = match GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            world_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        ) {
            Ok(buffer) => buffer,
            Err(err) => {
                drop(params);
                drop(headers);
                unsafe {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_pipeline_layout(pipeline_layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(err);
            }
        };

        let light_bytes = LIGHT_CAPACITY as vk::DeviceSize * LIGHT_STRIDE as vk::DeviceSize;
        let lights = match GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            light_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        ) {
            Ok(buffer) => buffer,
            Err(err) => {
                drop(worlds);
                drop(params);
                drop(headers);
                unsafe {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_pipeline_layout(pipeline_layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(err);
            }
        };

        let skin_bytes = (skin::MAX_SKIN_JOINTS * std::mem::size_of::<SkinMatrix>())
            as vk::DeviceSize;
        let skin_matrices = match GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            skin_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        ) {
            Ok(buffer) => buffer,
            Err(err) => {
                drop(lights);
                drop(worlds);
                drop(params);
                drop(headers);
                unsafe {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_pipeline_layout(pipeline_layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(err);
            }
        };

        let stream_bytes =
            texture_capacity as vk::DeviceSize * TEXTURE_STREAM_STRIDE as vk::DeviceSize;
        let texture_streaming = match GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            stream_bytes,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        ) {
            Ok(buffer) => buffer,
            Err(err) => {
                drop(skin_matrices);
                drop(lights);
                drop(worlds);
                drop(params);
                drop(headers);
                unsafe {
                    device.destroy_descriptor_pool(pool, None);
                    device.destroy_pipeline_layout(pipeline_layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(err);
            }
        };
        let mut heap = Self {
            device: device.clone(),
            set_layout,
            pipeline_layout,
            pool,
            set,
            samplers: Vec::new(),
            headers,
            params,
            worlds,
            lights,
            skin_matrices,
            texture_streaming,
            textures: TextureStore::new(instance, physical_device, device, texture_capacity),
            materials: MaterialStore::new(MATERIAL_CAPACITY),
        };
        let mapped = heap
            .texture_streaming
            .mapped()
            .cast::<TextureStreamState>();
        for index in 0..texture_capacity as usize {
            // SAFETY: `index` is inside the mapped buffer of `texture_capacity` entries.
            unsafe {
                mapped.add(index).write(TextureStreamState {
                    demand: u32::MAX,
                    ..TextureStreamState::default()
                });
            }
        }
        let header = heap.headers.buffer;
        let params = heap.params.buffer;
        let worlds = heap.worlds.buffer;
        let lights = heap.lights.buffer;
        let skin = heap.skin_matrices.buffer;
        let streaming = heap.texture_streaming.buffer;
        heap.write_buffer(2, header)?;
        heap.write_buffer(3, params)?;
        heap.write_buffer(4, worlds)?;
        heap.write_buffer(5, lights)?;
        heap.write_buffer(6, skin)?;
        heap.write_buffer(7, streaming)?;
        heap.create_samplers(anisotropy)?;
        Ok(heap)
    }

    pub fn prepare_fallbacks(&mut self) -> Result<(), Error> {
        self.textures.prepare_fallbacks()
    }

    pub fn pipeline_layout(&self) -> vk::PipelineLayout {
        self.pipeline_layout
    }

    pub fn set_layout(&self) -> vk::DescriptorSetLayout {
        self.set_layout
    }

    pub fn descriptor_set(&self) -> vk::DescriptorSet {
        self.set
    }

    pub fn prepare_texture(&mut self, width: u32, height: u32, pixels: &[u8]) -> Result<(), Error> {
        self.textures.prepare(width, height, pixels)
    }

    pub fn prepare_image(
        &mut self,
        id: TextureId,
        source: crate::texture::ImageSource<'_>,
    ) -> Result<crate::texture::Staged, Error> {
        self.textures.prepare_into(id, source)
    }

    pub(crate) fn retire_submitted_staging(&mut self) {
        self.textures.retire_submitted();
    }

    pub(crate) fn arm_texture_inflight(&mut self) {
        self.textures.arm_inflight();
    }

    pub(crate) fn release_staging(&mut self) {
        self.textures.release_staging();
    }

    pub fn reserve_texture(
        &mut self,
        class: crate::texture::TextureClass,
    ) -> Result<TextureId, Error> {
        let id = self.textures.reserve(class)?;
        let view = self.textures.class_view(class);
        if let Err(err) = write_sampled(&self.device, self.set, id.index, view) {
            let _ = self.textures.free(id);
            return Err(err);
        }
        self.set_texture_stream(id.index, 0, 0, 0, 0);
        Ok(id)
    }

    pub fn texture_bytes(&self) -> u64 {
        self.textures.bytes()
    }

    pub fn release_texture_image(
        &mut self,
        id: TextureId,
        class: crate::texture::TextureClass,
    ) -> Result<(), Error> {
        self.textures.release_image(id, class)
    }

    pub fn set_texture_stream(
        &mut self,
        index: u32,
        base_width: u32,
        base_height: u32,
        full_levels: u32,
        resident_from: u32,
    ) {
        let count = (self.texture_streaming.size() as usize) / TEXTURE_STREAM_STRIDE;
        if index as usize >= count {
            return;
        }
        let entry = unsafe {
            self.texture_streaming
                .mapped()
                .cast::<TextureStreamState>()
                .add(index as usize)
        };
        // SAFETY: `index` is inside the mapped streaming table.
        unsafe {
            (*entry).base_width = base_width;
            (*entry).base_height = base_height;
            (*entry).full_levels = full_levels;
            (*entry).resident_from = resident_from;
            (*entry).demand = u32::MAX;
        }
    }

    /// Reads and clears the shader demand table: `(texture slot, finest needed original level)`.
    pub fn take_texture_demands(&mut self, out: &mut Vec<(u32, u32)>) {
        out.clear();
        let count = (self.texture_streaming.size() as usize) / TEXTURE_STREAM_STRIDE;
        let mapped = self
            .texture_streaming
            .mapped()
            .cast::<TextureStreamState>();
        for index in 0..count {
            // SAFETY: `index` is inside the mapped streaming table.
            unsafe {
                let entry = &mut *mapped.add(index);
                if entry.demand != u32::MAX {
                    out.push((index as u32, entry.demand));
                    entry.demand = u32::MAX;
                }
            }
        }
    }

    pub fn material_textures(&self, index: u32) -> Option<([u32; 3], u32)> {
        self.materials.textures(index)
    }

    pub fn show_error(&mut self, id: TextureId) -> Result<(), Error> {
        let view = self.textures.error_view();
        self.textures.queue_view(id, view)
    }

    pub fn texture_index(&self, id: TextureId) -> Result<u32, Error> {
        self.textures.index(id)
    }

    pub fn texture_loaded(&self, id: TextureId) -> bool {
        self.textures.is_loaded(id)
    }

    pub fn fallback_texture(&self, class: crate::texture::TextureClass) -> TextureId {
        self.textures.fallback(class)
    }

    pub fn error_texture(&self) -> TextureId {
        self.textures.error_texture()
    }

    pub fn has_pending_upload(&self) -> bool {
        self.textures.has_pending()
    }

    pub fn record_upload(&self, device: &Device, command_buffer: vk::CommandBuffer) {
        self.textures.record(device, command_buffer);
    }

    pub fn cancel_upload(&mut self) {
        self.textures.cancel_upload()
    }

    pub fn finish_upload(&mut self) -> Result<TextureId, Error> {
        let device = &self.device;
        let set = self.set;
        let published = self
            .textures
            .finish_immediate(|index, view| write_sampled(device, set, index, view))?;
        published.into_iter().next().ok_or(Error::InvalidImage)
    }

    pub fn finish_upload_deferred(&mut self) -> Result<Vec<TextureId>, Error> {
        self.textures.finish_deferred()
    }

    pub fn free_texture(&mut self, id: TextureId) -> Result<(), Error> {
        self.set_texture_stream(id.index, 0, 0, 0, 0);
        self.textures.free(id)
    }

    pub fn lease_texture(&mut self, id: TextureId) -> Result<vk::ImageView, Error> {
        self.textures.lease_view(id)
    }

    pub fn release_texture_lease(&mut self, id: TextureId) -> Result<(), Error> {
        self.textures.release_lease(id)
    }

    pub fn create_material(&mut self, desc: MaterialDesc) -> Result<MaterialId, Error> {
        match self.resolve(desc)? {
            Resolved::Unlit {
                albedo,
                sampler,
                color,
            } => self.materials.create(albedo, sampler, color),
            Resolved::Pbr {
                albedo,
                normal,
                orm,
                sampler,
                color,
                metallic,
                roughness,
                alpha_cutoff,
            } => self.materials.create_pbr(
                albedo,
                normal,
                orm,
                sampler,
                color,
                metallic,
                roughness,
                alpha_cutoff,
            ),
        }
    }

    pub fn update_material(&mut self, id: MaterialId, desc: MaterialDesc) -> Result<(), Error> {
        match self.resolve(desc)? {
            Resolved::Unlit {
                albedo,
                sampler,
                color,
            } => self.materials.update(id, albedo, sampler, color),
            Resolved::Pbr {
                albedo,
                normal,
                orm,
                sampler,
                color,
                metallic,
                roughness,
                alpha_cutoff,
            } => self.materials.update_pbr(
                id,
                albedo,
                normal,
                orm,
                sampler,
                color,
                metallic,
                roughness,
                alpha_cutoff,
            ),
        }
    }

    pub fn free_material(&mut self, id: MaterialId) -> Result<(), Error> {
        self.materials.free(id)
    }

    pub fn material_index(&self, id: MaterialId) -> Result<u32, Error> {
        self.materials.index(id)
    }

    pub fn material_cutout(&self, index: u32) -> bool {
        self.materials.is_cutout(index)
    }

    pub fn host_buffers(&self) -> [vk::Buffer; 5] {
        [
            self.headers.buffer,
            self.params.buffer,
            self.worlds.buffer,
            self.lights.buffer,
            self.skin_matrices.buffer,
        ]
    }

    pub fn write_skin_palette(&mut self, base: u32, palette: &[SkinMatrix]) -> bool {
        let start = base as usize;
        let end = match start.checked_add(palette.len()) {
            Some(end) => end,
            None => return false,
        };
        if end > skin::SKIN_PALETTE_CAPACITY {
            return false;
        }
        let mapped = self.skin_matrices.mapped().cast::<SkinMatrix>();
        for (offset, entry) in palette.iter().enumerate() {
            // SAFETY: every slot from `start` to `end` is inside the host-mapped palette.
            unsafe {
                mapped.add(start + offset).write(*entry);
            }
        }
        true
    }

    pub fn write_lights(&mut self, lights: &[GpuLight], count: u32) {
        let count = count.min(LIGHT_CAPACITY) as usize;
        let mapped = self.lights.mapped().cast::<GpuLight>();
        for (slot, light) in lights.iter().take(count).enumerate() {
            unsafe {
                mapped.add(slot).write(*light);
            }
        }
    }

    pub fn write_worlds(&mut self, draws: &[scene::Draw], order: &[usize]) {
        debug_assert!(order.len() <= instances::CAPACITY);
        let mapped = self.worlds.mapped().cast::<glam::Mat4>();
        for (slot, &index) in order.iter().enumerate() {
            unsafe {
                mapped.add(slot).write(draws[index].world);
            }
        }
    }

    pub fn flush(&mut self) {
        self.materials
            .flush(self.headers.mapped(), self.params.mapped());
        let device = &self.device;
        let set = self.set;
        self.textures
            .flush(|index, view| write_sampled(device, set, index, view));
    }

    fn resolve(&self, desc: MaterialDesc) -> Result<Resolved, Error> {
        match desc {
            MaterialDesc::Unlit {
                color,
                albedo,
                sampler,
            } => Ok(Resolved::Unlit {
                albedo: self.textures.index(albedo)?,
                sampler,
                color,
            }),
            MaterialDesc::Pbr {
                color,
                metallic,
                roughness,
                alpha_cutoff,
                albedo,
                normal,
                orm,
                sampler,
            } => Ok(Resolved::Pbr {
                albedo: self.textures.index(albedo)?,
                normal: self.textures.index(normal)?,
                orm: self.textures.index(orm)?,
                sampler,
                color,
                metallic,
                roughness,
                alpha_cutoff,
            }),
        }
    }

    fn create_samplers(&mut self, anisotropy: f32) -> Result<(), Error> {
        let specs = [
            (vk::Filter::LINEAR, vk::SamplerAddressMode::REPEAT),
            (vk::Filter::LINEAR, vk::SamplerAddressMode::CLAMP_TO_EDGE),
            (vk::Filter::NEAREST, vk::SamplerAddressMode::REPEAT),
            (vk::Filter::NEAREST, vk::SamplerAddressMode::CLAMP_TO_EDGE),
        ];
        for (index, (filter, address)) in specs.into_iter().enumerate() {
            let sampler = create_sampler(&self.device, filter, address, anisotropy)?;
            self.write_sampler(index as u32, sampler);
            self.samplers.push(sampler);
        }
        Ok(())
    }

    fn write_sampler(&self, index: u32, sampler: vk::Sampler) {
        let info = vk::DescriptorImageInfo::default().sampler(sampler);
        let write = vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(1)
            .dst_array_element(index)
            .descriptor_type(vk::DescriptorType::SAMPLER)
            .image_info(std::slice::from_ref(&info));
        unsafe { self.device.update_descriptor_sets(&[write], &[]) };
    }

    fn write_buffer(&self, binding: u32, buffer: vk::Buffer) -> Result<(), Error> {
        let info = vk::DescriptorBufferInfo::default()
            .buffer(buffer)
            .offset(0)
            .range(vk::WHOLE_SIZE);
        let write = vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(binding)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(std::slice::from_ref(&info));
        unsafe { self.device.update_descriptor_sets(&[write], &[]) };
        Ok(())
    }
}

fn write_sampled(
    device: &Device,
    set: vk::DescriptorSet,
    index: u32,
    view: vk::ImageView,
) -> Result<(), Error> {
    let info = vk::DescriptorImageInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
    let write = vk::WriteDescriptorSet::default()
        .dst_set(set)
        .dst_binding(0)
        .dst_array_element(index)
        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
        .image_info(std::slice::from_ref(&info));
    unsafe { device.update_descriptor_sets(&[write], &[]) };
    Ok(())
}

fn create_set_layout(
    device: &Device,
    texture_capacity: u32,
) -> Result<vk::DescriptorSetLayout, Error> {
    let stages = frame_push_stages();
    let mesh = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::COMPUTE;
    let bindings = [
        vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .descriptor_count(texture_capacity)
            .stage_flags(stages),
        vk::DescriptorSetLayoutBinding::default()
            .binding(1)
            .descriptor_type(vk::DescriptorType::SAMPLER)
            .descriptor_count(4)
            .stage_flags(stages),
        vk::DescriptorSetLayoutBinding::default()
            .binding(2)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(stages),
        vk::DescriptorSetLayoutBinding::default()
            .binding(3)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(stages),
        vk::DescriptorSetLayoutBinding::default()
            .binding(4)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(mesh),
        vk::DescriptorSetLayoutBinding::default()
            .binding(5)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(stages),
        vk::DescriptorSetLayoutBinding::default()
            .binding(6)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(mesh),
        vk::DescriptorSetLayoutBinding::default()
            .binding(7)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(stages),
    ];
    let flags = [
        vk::DescriptorBindingFlags::PARTIALLY_BOUND | vk::DescriptorBindingFlags::UPDATE_AFTER_BIND,
        vk::DescriptorBindingFlags::empty(),
        vk::DescriptorBindingFlags::empty(),
        vk::DescriptorBindingFlags::empty(),
        vk::DescriptorBindingFlags::empty(),
        vk::DescriptorBindingFlags::empty(),
        vk::DescriptorBindingFlags::empty(),
        vk::DescriptorBindingFlags::empty(),
    ];
    let mut binding_flags =
        vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
    let info = vk::DescriptorSetLayoutCreateInfo::default()
        .flags(vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL)
        .bindings(&bindings)
        .push_next(&mut binding_flags);
    unsafe {
        device
            .create_descriptor_set_layout(&info, None)
            .map_err(Error::from)
    }
}

fn create_pipeline_layout(
    device: &Device,
    set_layout: vk::DescriptorSetLayout,
    frame_layout: vk::DescriptorSetLayout,
) -> Result<vk::PipelineLayout, Error> {
    let push = vk::PushConstantRange::default()
        .stage_flags(frame_push_stages())
        .offset(0)
        .size(FRAME_PUSH_BYTES);
    let layouts = [set_layout, frame_layout];
    let info = vk::PipelineLayoutCreateInfo::default()
        .set_layouts(&layouts)
        .push_constant_ranges(std::slice::from_ref(&push));
    unsafe {
        device
            .create_pipeline_layout(&info, None)
            .map_err(Error::from)
    }
}

fn create_pool(device: &Device, texture_capacity: u32) -> Result<vk::DescriptorPool, Error> {
    let sizes = [
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLED_IMAGE,
            descriptor_count: texture_capacity,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLER,
            descriptor_count: 4,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::STORAGE_BUFFER,
            descriptor_count: 6,
        },
    ];
    let info = vk::DescriptorPoolCreateInfo::default()
        .flags(vk::DescriptorPoolCreateFlags::UPDATE_AFTER_BIND)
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
    Ok(sets[0])
}

fn create_sampler(
    device: &Device,
    filter: vk::Filter,
    address: vk::SamplerAddressMode,
    anisotropy: f32,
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
        .max_lod(vk::LOD_CLAMP_NONE)
        .anisotropy_enable(linear && anisotropy > 1.0)
        .max_anisotropy(if linear { anisotropy } else { 1.0 });
    unsafe { device.create_sampler(&info, None).map_err(Error::from) }
}
