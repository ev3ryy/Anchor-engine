use std::mem::size_of;

use ash::{Device, Instance, vk};
use bytemuck::{Pod, Zeroable};
use particles::MAX_EMITTERS;
use particles::{
    BlendMode, ColliderCellPod, ColliderGridPod, ColliderPod, EffectRenderData, EmitterLutPod,
    EmitterPod, EmitterStatePod, GPU_SLICE_GRANULARITY, INSTANCE_FLAG_ACTIVE,
    INSTANCE_FLAG_PLAYING, INTEGRATED_GPU_SLOTS, MAX_CPU_SLOTS, MAX_GPU_COLLIDER_CELLS,
    MAX_GPU_COLLIDER_INDICES, MAX_GPU_COLLIDERS, MAX_GPU_EMITTERS, MAX_GPU_INSTANCES,
    MAX_GPU_LUTS, MAX_GPU_MODULES, MAX_GPU_SLOTS, ModulePod, ParticleFrame, ParticleInstancePod,
    ParticleTextureId, RenderParticle, SimParticle,
};

use crate::Error;
use crate::gpu::{GpuBuffer, GpuImage};
use crate::shader::DrawBinding;
use crate::shader::layout::{PARTICLE_PUSH_BYTES, frame_push_stages};

pub const MAX_EFFECTS: u32 = 256;
pub const RADIX_BLOCK: u32 = 256;
pub const GPU_POOL_MEMORY_BUDGET: u64 = 64 * 1024 * 1024;
const WORKGROUP: u32 = 64;

/// Host-side accounting of the GPU pool allocations, including host-visible buffers.
pub const fn pool_memory_bytes(gpu_capacity: u32) -> u64 {
    let word = size_of::<u32>() as u64;
    let render = size_of::<RenderParticle>() as u64;
    let queue_capacity = gpu_capacity as u64 + MAX_CPU_SLOTS as u64;
    let radix_blocks = (queue_capacity + RADIX_BLOCK as u64 - 1) / RADIX_BLOCK as u64;
    let gpu_slots = if gpu_capacity == 0 {
        1
    } else {
        gpu_capacity as u64
    };
    let input_and_upload = 2 * MAX_CPU_SLOTS as u64 * render;
    let queue = queue_capacity * render;
    let effects = MAX_EFFECTS as u64 * size_of::<EffectRenderData>() as u64;
    let sort = 4 * queue_capacity * word;
    let radix = 2 * radix_blocks * RADIX_BLOCK as u64 * word;
    let counters = 2 * 16 * word;
    let sim = gpu_slots * size_of::<SimParticle>() as u64;
    let instances = MAX_GPU_INSTANCES as u64 * size_of::<ParticleInstancePod>() as u64;
    let emitters = MAX_GPU_EMITTERS as u64 * size_of::<EmitterPod>() as u64;
    let modules = MAX_GPU_MODULES as u64 * size_of::<ModulePod>() as u64;
    let luts = MAX_GPU_LUTS as u64 * size_of::<EmitterLutPod>() as u64;
    let collider_grid = size_of::<ColliderGridPod>() as u64;
    let collider_cells = MAX_GPU_COLLIDER_CELLS as u64 * size_of::<ColliderCellPod>() as u64;
    let collider_indices = MAX_GPU_COLLIDER_INDICES as u64 * word;
    let colliders = MAX_GPU_COLLIDERS as u64 * size_of::<ColliderPod>() as u64;
    let emitter_states = MAX_GPU_INSTANCES as u64
        * MAX_EMITTERS as u64
        * size_of::<EmitterStatePod>() as u64;
    let persistent = 16 * word;
    let live_and_free = 3 * gpu_slots * word;
    input_and_upload
        + queue
        + effects
        + sort
        + radix
        + counters
        + sim
        + instances
        + emitters
        + modules
        + luts
        + collider_grid
        + collider_cells
        + collider_indices
        + colliders
        + emitter_states
        + persistent
        + live_and_free
}

const _: () = assert!(pool_memory_bytes(MAX_GPU_SLOTS) <= GPU_POOL_MEMORY_BUDGET);

/// Initial GPU pool capacity from the device type and storage-buffer range limit.
pub(crate) fn initial_gpu_capacity(integrated: bool, max_storage_range: u64) -> u32 {
    let desired = if integrated {
        INTEGRATED_GPU_SLOTS
    } else {
        MAX_GPU_SLOTS
    };
    let max_by_sim = (max_storage_range / size_of::<SimParticle>() as u64) as u32;
    let max_by_queue = (max_storage_range / size_of::<RenderParticle>() as u64)
        .saturating_sub(u64::from(MAX_CPU_SLOTS)) as u32;
    let mut capacity = desired.min(max_by_sim).min(max_by_queue);
    capacity -= capacity % GPU_SLICE_GRANULARITY;
    capacity
}

/// Opt-in GPU readback of frame counters. Never consumed by the normal frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParticleGpuDiagnostics {
    pub active_instances: u32,
    pub cpu_particles: u32,
    pub live_particles: u32,
    pub queued_particles: u32,
    pub dropped_spawns: u32,
}

/// Set 2 storage buffers, in binding order. Bindings 11..=13 are the depth images updated
/// separately.
const STORAGE_BINDINGS: [u32; 25] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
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
    instance_count: u32,
    live_source: u32,
    dt: f32,
    gpu_active: u32,
    diagnostics: u32,
    pad: [u32; 5],
}

const _: () = assert!(size_of::<ParticlePush>() == PARTICLE_PUSH_BYTES as usize);
const _: () = assert!(size_of::<RenderParticle>() == 64);
const _: () = assert!(size_of::<SimParticle>() == 96);
const _: () = assert!(size_of::<EffectRenderData>() == 64);
const _: () = assert!(size_of::<ParticleInstancePod>() == 128);
const _: () = assert!(size_of::<EmitterStatePod>() == 64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_pool_memory_fits_the_64_mib_budget() {
        assert_eq!(pool_memory_bytes(MAX_GPU_SLOTS), 63_226_096);
        assert!(pool_memory_bytes(MAX_GPU_SLOTS) <= GPU_POOL_MEMORY_BUDGET);
        assert!(pool_memory_bytes(INTEGRATED_GPU_SLOTS) < pool_memory_bytes(MAX_GPU_SLOTS));
        assert!(pool_memory_bytes(0) > 0);
    }

    #[test]
    fn initial_capacity_honors_integrated_limit_and_storage_range() {
        let huge = 1u64 << 40;
        assert_eq!(initial_gpu_capacity(false, huge), MAX_GPU_SLOTS);
        assert_eq!(initial_gpu_capacity(true, huge), INTEGRATED_GPU_SLOTS);
        let narrow = (u64::from(MAX_CPU_SLOTS) + 300) * size_of::<RenderParticle>() as u64;
        assert_eq!(initial_gpu_capacity(false, narrow), 256);
        assert_eq!(initial_gpu_capacity(true, narrow), 256);
        let too_small = u64::from(MAX_CPU_SLOTS) * size_of::<RenderParticle>() as u64;
        assert_eq!(initial_gpu_capacity(false, too_small), 0);
        assert_eq!(initial_gpu_capacity(true, 0), 0);
    }
}

impl ParticlePush {
    fn new() -> Self {
        Self {
            cpu_count: 0,
            max_queue: 0,
            sort_enabled: 0,
            effect_count: 0,
            shift: 0,
            pass_index: 0,
            instance_count: 0,
            live_source: 0,
            dt: 0.0,
            gpu_active: 0,
            diagnostics: 0,
            pad: [0; 5],
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `ParticlePush` is a repr(C) POD with no padding beyond initialized fields.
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
    pub sim: DrawBinding,
    pub compact: DrawBinding,
    pub emit_prepass: DrawBinding,
    pub emit: DrawBinding,
    pub gpu_expand: DrawBinding,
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
            sim: shaders.compute("particle_sim")?,
            compact: shaders.compute("particle_compact")?,
            emit_prepass: shaders.compute("particle_emit_prepass")?,
            emit: shaders.compute("particle_emit")?,
            gpu_expand: shaders.compute("particle_gpu_expand")?,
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

#[derive(Clone, Copy, Debug, Default)]
struct GpuSlot {
    id: u64,
    generation: u32,
    active: bool,
    last_seed: u32,
    claimed: bool,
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
    sim_particles: GpuBuffer,
    instances: GpuBuffer,
    emitters: GpuBuffer,
    modules: GpuBuffer,
    luts: GpuBuffer,
    collider_grid: GpuBuffer,
    collider_cells: GpuBuffer,
    collider_indices: GpuBuffer,
    colliders: GpuBuffer,
    emitter_states: GpuBuffer,
    persistent: GpuBuffer,
    free_next: GpuBuffer,
    live_a: GpuBuffer,
    live_b: GpuBuffer,
    depth_resolve: Option<DepthResolve>,
    last_resolved_view: vk::ImageView,
    last_scene_view: vk::ImageView,
    effect_data: Vec<EffectRenderData>,
    uploaded_effects: Vec<EffectRenderData>,
    scratch_emitters: Vec<EmitterPod>,
    uploaded_emitters: Vec<EmitterPod>,
    scratch_modules: Vec<ModulePod>,
    uploaded_modules: Vec<ModulePod>,
    scratch_luts: Vec<EmitterLutPod>,
    uploaded_luts: Vec<EmitterLutPod>,
    gpu_slots: Vec<GpuSlot>,
    scratch_pods: Vec<ParticleInstancePod>,
    uploaded_pods: Vec<ParticleInstancePod>,
    reset_slots: Vec<u32>,
    next_generation: u32,
    uploaded_grid: ColliderGridPod,
    uploaded_colliders: Vec<ColliderPod>,
    uploaded_cells: Vec<ColliderCellPod>,
    uploaded_indices: Vec<u32>,
    gpu_capacity: u32,
    queue_capacity: u32,
    radix_blocks: u32,
    gpu_enabled: bool,
    gpu_active: bool,
    disabled_reason: Option<&'static str>,
    diagnostics_enabled: bool,
    gpu_instance_count: u32,
    gpu_dt: f32,
    live_source: u32,
    cpu_count: u32,
    effect_count: u32,
    sort_enabled: bool,
    host_visible_dirty: bool,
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
        let properties = unsafe { instance.get_physical_device_properties(physical_device) };
        let integrated = properties.device_type == vk::PhysicalDeviceType::INTEGRATED_GPU;
        let max_range = u64::from(properties.limits.max_storage_buffer_range);
        let mut capacity = initial_gpu_capacity(integrated, max_range);
        let mut last_error = None;
        while capacity >= GPU_SLICE_GRANULARITY {
            match Self::create_with_capacity(
                instance,
                physical_device,
                device,
                bindless_layout,
                frame_layout,
                capacity,
            ) {
                Ok(particles) => return Ok(particles),
                Err(error) => last_error = Some(error),
            }
            capacity /= 2;
            capacity -= capacity % GPU_SLICE_GRANULARITY;
        }
        // The GPU pool could not be allocated at the minimum slice size. Keep CPU particle
        // rendering operational with a GPU-disabled pool instead of failing the whole context.
        match Self::create_with_capacity(
            instance,
            physical_device,
            device,
            bindless_layout,
            frame_layout,
            0,
        ) {
            Ok(mut particles) => {
                particles.gpu_enabled = false;
                particles.gpu_capacity = 0;
                particles.disabled_reason = Some("gpu pool allocation failed");
                eprintln!(
                    "particle GPU backend disabled: pool allocation failed ({})",
                    last_error
                        .as_ref()
                        .map(|error| error.to_string())
                        .unwrap_or_else(|| "storage buffer range too small".to_string())
                );
                Ok(particles)
            }
            Err(error) => Err(error),
        }
    }

    fn create_with_capacity(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        bindless_layout: vk::DescriptorSetLayout,
        frame_layout: vk::DescriptorSetLayout,
        gpu_capacity: u32,
    ) -> Result<Self, Error> {
        let gpu_enabled = gpu_capacity >= GPU_SLICE_GRANULARITY;
        let gpu_buffer_slots = gpu_capacity.max(1);
        let queue_capacity = gpu_capacity.saturating_add(MAX_CPU_SLOTS);
        let radix_blocks = queue_capacity.div_ceil(RADIX_BLOCK);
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
            u64::from(queue_capacity) * render_size,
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
        let sort_bytes = u64::from(queue_capacity) * word;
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
        let block_bytes = u64::from(radix_blocks) * u64::from(RADIX_BLOCK) * word;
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
            16 * word,
            vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::INDIRECT_BUFFER
                | vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        let sim_particles = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            u64::from(gpu_buffer_slots) * size_of::<SimParticle>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let instances = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            u64::from(MAX_GPU_INSTANCES) * size_of::<ParticleInstancePod>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let emitters = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            u64::from(MAX_GPU_EMITTERS) * size_of::<EmitterPod>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let modules = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            u64::from(MAX_GPU_MODULES) * size_of::<ModulePod>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let luts = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            u64::from(MAX_GPU_LUTS) * size_of::<EmitterLutPod>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let collider_grid = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            size_of::<ColliderGridPod>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let collider_cells = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            u64::from(MAX_GPU_COLLIDER_CELLS) * size_of::<ColliderCellPod>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let collider_indices = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            u64::from(MAX_GPU_COLLIDER_INDICES) * word,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let colliders = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            u64::from(MAX_GPU_COLLIDERS) * size_of::<ColliderPod>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let emitter_states = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            u64::from(MAX_GPU_INSTANCES)
                * u64::from(MAX_EMITTERS as u32)
                * size_of::<EmitterStatePod>() as vk::DeviceSize,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        let persistent = GpuBuffer::host_visible(
            instance,
            physical_device,
            device,
            16 * word,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let free_next = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            u64::from(gpu_buffer_slots) * word,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let live_a = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            u64::from(gpu_buffer_slots) * word,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let live_b = GpuBuffer::device_local(
            instance,
            physical_device,
            device,
            u64::from(gpu_buffer_slots) * word,
            vk::BufferUsageFlags::STORAGE_BUFFER,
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
        let buffers = [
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
            sim_particles.buffer,
            instances.buffer,
            emitters.buffer,
            modules.buffer,
            luts.buffer,
            collider_grid.buffer,
            collider_cells.buffer,
            collider_indices.buffer,
            colliders.buffer,
            emitter_states.buffer,
            persistent.buffer,
            free_next.buffer,
            live_a.buffer,
            live_b.buffer,
        ];
        write_static_descriptors(device, set, &buffers);
        let zero_pod = ParticleInstancePod::zeroed();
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
            sim_particles,
            instances,
            emitters,
            modules,
            luts,
            collider_grid,
            collider_cells,
            collider_indices,
            colliders,
            emitter_states,
            persistent,
            free_next,
            live_a,
            live_b,
            depth_resolve: None,
            last_resolved_view: vk::ImageView::null(),
            last_scene_view: vk::ImageView::null(),
            effect_data: Vec::with_capacity(MAX_EFFECTS as usize),
            uploaded_effects: Vec::with_capacity(MAX_EFFECTS as usize),
            scratch_emitters: Vec::with_capacity(MAX_GPU_EMITTERS as usize),
            uploaded_emitters: Vec::with_capacity(MAX_GPU_EMITTERS as usize),
            scratch_modules: Vec::with_capacity(MAX_GPU_MODULES as usize),
            uploaded_modules: Vec::with_capacity(MAX_GPU_MODULES as usize),
            scratch_luts: Vec::with_capacity(MAX_GPU_LUTS as usize),
            uploaded_luts: Vec::with_capacity(MAX_GPU_LUTS as usize),
            gpu_slots: vec![GpuSlot::default(); MAX_GPU_INSTANCES as usize],
            scratch_pods: vec![zero_pod; MAX_GPU_INSTANCES as usize],
            uploaded_pods: vec![zero_pod; MAX_GPU_INSTANCES as usize],
            reset_slots: Vec::with_capacity(MAX_GPU_INSTANCES as usize),
            next_generation: 1,
            uploaded_grid: ColliderGridPod::default(),
            uploaded_colliders: Vec::with_capacity(MAX_GPU_COLLIDERS as usize),
            uploaded_cells: Vec::with_capacity(MAX_GPU_COLLIDER_CELLS as usize),
            uploaded_indices: Vec::with_capacity(MAX_GPU_COLLIDER_INDICES as usize),
            gpu_capacity,
            queue_capacity,
            radix_blocks,
            gpu_enabled,
            gpu_active: false,
            disabled_reason: None,
            diagnostics_enabled: false,
            gpu_instance_count: 0,
            gpu_dt: 0.0,
            live_source: 0,
            cpu_count: 0,
            effect_count: 0,
            sort_enabled: false,
            host_visible_dirty: false,
            active: false,
        })
    }

    pub fn pipeline_layout(&self) -> vk::PipelineLayout {
        self.pipeline_layout
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn gpu_enabled(&self) -> bool {
        self.gpu_enabled
    }

    pub fn gpu_capacity(&self) -> u32 {
        if self.gpu_enabled {
            self.gpu_capacity
        } else {
            0
        }
    }

    pub fn disabled_reason(&self) -> Option<&'static str> {
        self.disabled_reason
    }

    pub fn pool_memory_bytes(&self) -> u64 {
        pool_memory_bytes(self.gpu_capacity())
    }

    pub fn diagnostics_enabled(&self) -> bool {
        self.diagnostics_enabled
    }

    pub fn set_diagnostics(&mut self, enabled: bool) {
        self.diagnostics_enabled = enabled;
    }

    /// Reads the opt-in diagnostics counters written by the last submitted frame.
    ///
    /// Callers must wait for that frame's fence before reading; the host-visible `persistent`
    /// buffer is otherwise still in flight.
    pub fn read_diagnostics(&self) -> ParticleGpuDiagnostics {
        let values = if self.diagnostics_enabled && self.gpu_enabled {
            // SAFETY: `persistent` is a persistently mapped host-visible coherent buffer of
            // sixteen `u32` words, and the caller waited for the frame that wrote them.
            unsafe {
                std::slice::from_raw_parts(self.persistent.mapped().cast::<u32>(), 16)
            }
        } else {
            return ParticleGpuDiagnostics::default();
        };
        ParticleGpuDiagnostics {
            active_instances: self.gpu_instance_count,
            cpu_particles: self.cpu_count,
            live_particles: values[0],
            queued_particles: values[2],
            dropped_spawns: values[1],
        }
    }

    pub fn deactivate(&mut self) {
        self.active = false;
        self.gpu_active = false;
        self.gpu_instance_count = 0;
        self.cpu_count = 0;
        self.effect_count = 0;
        self.reset_slots.clear();
        self.host_visible_dirty = false;
        for slot in &mut self.gpu_slots {
            slot.active = false;
            slot.claimed = false;
            slot.id = 0;
            slot.generation = 0;
        }
    }

    pub fn prepare(&mut self, frame: &ParticleFrame, fallback_texture: u32) -> Result<(), Error> {
        let gpu_dt = if frame.paused {
            0.0
        } else if frame.gpu_dt.is_finite() {
            frame.gpu_dt.clamp(0.0, 1.0 / 30.0)
        } else {
            0.0
        };
        self.gpu_dt = gpu_dt;
        self.effect_data.clear();
        self.scratch_emitters.clear();
        self.scratch_modules.clear();
        self.scratch_luts.clear();
        for effect in frame.effects.iter().take(MAX_EFFECTS as usize) {
            let mut data =
                EffectRenderData::from_params(&effect.effect.params, 0, 0);
            data.texture_index = if effect.texture == ParticleTextureId::INVALID {
                fallback_texture
            } else {
                effect.texture.0
            };
            let emitter_start = self.scratch_emitters.len() as u32;
            let module_start = self.scratch_modules.len() as u32;
            let lut_start = self.scratch_luts.len() as u32;
            let fits = self.scratch_emitters.len() + effect.effect.emitters.len()
                <= MAX_GPU_EMITTERS as usize
                && self.scratch_modules.len() + effect.effect.modules.len()
                    <= MAX_GPU_MODULES as usize
                && self.scratch_luts.len() + effect.effect.luts.len() <= MAX_GPU_LUTS as usize;
            if fits {
                self.scratch_modules.extend_from_slice(&effect.effect.modules);
                for emitter in &effect.effect.emitters {
                    let mut pod = *emitter;
                    pod.module_start = module_start + emitter.module_start;
                    self.scratch_emitters.push(pod);
                }
                self.scratch_luts.extend_from_slice(&effect.effect.luts);
                data.emitter_start = emitter_start;
                data.luts_index = lut_start;
                data.emitter_count = effect.effect.emitters.len() as u32;
            } else {
                data.emitter_start = emitter_start;
                data.luts_index = lut_start;
                data.emitter_count = 0;
            }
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
        let effects_dirty = self.uploaded_effects != self.effect_data;
        if effects_dirty {
            write_pods(&self.effects, &self.effect_data);
            self.uploaded_effects.clear();
            self.uploaded_effects.extend_from_slice(&self.effect_data);
        }

        self.cpu_count = frame.cpu_particles.len().min(MAX_CPU_SLOTS as usize) as u32;
        if self.cpu_count > 0 {
            write_pods(
                &self.cpu_upload,
                &frame.cpu_particles[..self.cpu_count as usize],
            );
        }

        self.host_visible_dirty = effects_dirty;
        let mut gpu_data_dirty = false;
        if self.uploaded_emitters != self.scratch_emitters {
            write_pods(&self.emitters, &self.scratch_emitters);
            self.uploaded_emitters.clear();
            self.uploaded_emitters.extend_from_slice(&self.scratch_emitters);
            gpu_data_dirty = true;
        }
        if self.uploaded_modules != self.scratch_modules {
            write_pods(&self.modules, &self.scratch_modules);
            self.uploaded_modules.clear();
            self.uploaded_modules.extend_from_slice(&self.scratch_modules);
            gpu_data_dirty = true;
        }
        if self.uploaded_luts != self.scratch_luts {
            write_pods(&self.luts, &self.scratch_luts);
            self.uploaded_luts.clear();
            self.uploaded_luts.extend_from_slice(&self.scratch_luts);
            gpu_data_dirty = true;
        }

        // GPU instance slots: stable slot index per instance id, generation bump on reset/seed.
        self.reset_slots.clear();
        self.gpu_instance_count = 0;
        for slot in &mut self.gpu_slots {
            slot.claimed = false;
        }
        let zero_pod = ParticleInstancePod::zeroed();
        self.scratch_pods.fill(zero_pod);
        for instance in frame
            .instances
            .iter()
            .filter(|instance| instance.backend.is_gpu())
            .take(MAX_GPU_INSTANCES as usize)
        {
            let existing = self
                .gpu_slots
                .iter()
                .position(|slot| slot.active && slot.id == instance.id && !slot.claimed);
            let slot_index = match existing {
                Some(index) => index,
                None => {
                    let free = self
                        .gpu_slots
                        .iter()
                        .position(|slot| !slot.claimed && !slot.active)
                        .or_else(|| self.gpu_slots.iter().position(|slot| !slot.claimed));
                    let Some(index) = free else {
                        break;
                    };
                    let generation = self.next_generation.max(1);
                    self.next_generation = generation.wrapping_add(1).max(1);
                    self.gpu_slots[index] = GpuSlot {
                        id: instance.id,
                        generation,
                        active: true,
                        last_seed: instance.seed,
                        claimed: false,
                    };
                    self.reset_slots.push(index as u32);
                    index
                }
            };
            let slot = &mut self.gpu_slots[slot_index];
            slot.claimed = true;
            if slot.last_seed != instance.seed {
                let generation = self.next_generation.max(1);
                self.next_generation = generation.wrapping_add(1).max(1);
                slot.generation = generation;
                slot.last_seed = instance.seed;
                if !self.reset_slots.contains(&(slot_index as u32)) {
                    self.reset_slots.push(slot_index as u32);
                }
            }
            let pod = &mut self.scratch_pods[slot_index];
            pod.world = instance.world.to_cols_array();
            pod.tint = instance.tint;
            pod.seed = instance.seed;
            pod.effect_index = instance.effect_index;
            pod.slot_start = instance.slot_start;
            pod.slot_capacity = instance.slot_capacity;
            pod.rate_scale = instance.rate_scale;
            pod.time_scale = instance.time_scale;
            pod.size_scale = instance.size_scale;
            pod.flags = INSTANCE_FLAG_ACTIVE
                | if instance.playing {
                    INSTANCE_FLAG_PLAYING
                } else {
                    0
                };
            pod.generation = slot.generation;
            self.gpu_instance_count = self.gpu_instance_count.max(slot_index as u32 + 1);
        }
        for index in 0..self.gpu_slots.len() {
            if self.gpu_slots[index].active && !self.gpu_slots[index].claimed {
                self.gpu_slots[index].active = false;
                self.gpu_slots[index].id = 0;
                self.gpu_slots[index].generation = 0;
            }
        }
        self.gpu_active = self.gpu_enabled && self.gpu_instance_count > 0;
        if !self.gpu_active {
            self.gpu_instance_count = 0;
            self.reset_slots.clear();
        }
        if self.gpu_active && self.uploaded_pods != self.scratch_pods {
            write_pods(&self.instances, &self.scratch_pods);
            self.uploaded_pods.clone_from(&self.scratch_pods);
            gpu_data_dirty = true;
        }
        if self.gpu_active {
            let data = frame.colliders.to_gpu_data();
            let fits = data.grid.collider_count <= MAX_GPU_COLLIDERS
                && data.grid.cell_count <= MAX_GPU_COLLIDER_CELLS
                && data.grid.index_count <= MAX_GPU_COLLIDER_INDICES;
            let (grid, colliders, cells, indices) = if fits {
                (
                    data.grid,
                    data.colliders.as_slice(),
                    data.cells.as_slice(),
                    data.cell_indices.as_slice(),
                )
            } else {
                (
                    ColliderGridPod::default(),
                    &[][..],
                    &[][..],
                    &[][..],
                )
            };
            if self.uploaded_grid != grid {
                write_pod(&self.collider_grid, &grid);
                self.uploaded_grid = grid;
                gpu_data_dirty = true;
            }
            if self.uploaded_colliders.as_slice() != colliders {
                write_pods(&self.colliders, colliders);
                self.uploaded_colliders.clear();
                self.uploaded_colliders.extend_from_slice(colliders);
                gpu_data_dirty = true;
            }
            if self.uploaded_cells.as_slice() != cells {
                write_pods(&self.collider_cells, cells);
                self.uploaded_cells.clear();
                self.uploaded_cells.extend_from_slice(cells);
                gpu_data_dirty = true;
            }
            if self.uploaded_indices.as_slice() != indices {
                write_pods(&self.collider_indices, indices);
                self.uploaded_indices.clear();
                self.uploaded_indices.extend_from_slice(indices);
                gpu_data_dirty = true;
            }
        }
        self.host_visible_dirty |= gpu_data_dirty;
        self.sort_enabled = frame.sort_enabled || any_alpha;
        self.active = self.cpu_count > 0 || self.gpu_active;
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
        push.max_queue = self.queue_capacity;
        push.sort_enabled = u32::from(self.sort_enabled);
        push.effect_count = self.effect_count;
        push.instance_count = self.gpu_instance_count;
        push.live_source = self.live_source;
        push.dt = self.gpu_dt;
        push.gpu_active = u32::from(self.gpu_active);
        push.diagnostics = u32::from(self.diagnostics_enabled);
        push
    }

    pub fn record_compute(
        &mut self,
        device: &ash::Device,
        command_buffer: vk::CommandBuffer,
        shaders: &ParticleShaders,
        bindless_set: vk::DescriptorSet,
        frame_set: vk::DescriptorSet,
        gpu: &mut crate::tracy_gpu::GpuProfiler,
    ) {
        let sets = [bindless_set, frame_set, self.set];
        let mut push = self.push_constants();

        if self.gpu_active {
            // Ensure the persistent simulation buffers written by the previous frame are visible
            // to this frame's compute passes even when an empty frame interrupted the sequence.
            compute_barrier(device, command_buffer);
        }

        if self.host_visible_dirty {
            let buffers = [
                self.effects.buffer,
                self.instances.buffer,
                self.emitters.buffer,
                self.modules.buffer,
                self.luts.buffer,
                self.collider_grid.buffer,
                self.collider_cells.buffer,
                self.collider_indices.buffer,
                self.colliders.buffer,
            ];
            let barriers: [vk::BufferMemoryBarrier2; 9] = std::array::from_fn(|index| {
                vk::BufferMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::HOST)
                    .src_access_mask(vk::AccessFlags2::HOST_WRITE)
                    .dst_stage_mask(
                        vk::PipelineStageFlags2::VERTEX_SHADER
                            | vk::PipelineStageFlags2::FRAGMENT_SHADER
                            | vk::PipelineStageFlags2::COMPUTE_SHADER,
                    )
                    .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ)
                    .buffer(buffers[index])
                    .offset(0)
                    .size(vk::WHOLE_SIZE)
            });
            let dependency =
                vk::DependencyInfo::default().buffer_memory_barriers(&barriers);
            unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
        }

        if !self.reset_slots.is_empty() {
            let state_bytes = size_of::<EmitterStatePod>() as vk::DeviceSize;
            let block = u64::from(MAX_EMITTERS as u32) * state_bytes;
            for &slot in &self.reset_slots {
                let offset = u64::from(slot) * block;
                unsafe {
                    device.cmd_fill_buffer(
                        command_buffer,
                        self.emitter_states.buffer,
                        offset,
                        block,
                        0,
                    );
                }
            }
            let barrier = vk::BufferMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .dst_access_mask(
                    vk::AccessFlags2::SHADER_STORAGE_READ
                        | vk::AccessFlags2::SHADER_STORAGE_WRITE,
                )
                .buffer(self.emitter_states.buffer)
                .offset(0)
                .size(vk::WHOLE_SIZE);
            let dependency =
                vk::DependencyInfo::default().buffer_memory_barriers(std::slice::from_ref(&barrier));
            unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
            self.reset_slots.clear();
        }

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
            device.cmd_fill_buffer(
                command_buffer,
                self.counters.buffer,
                0,
                16 * size_of::<u32>() as vk::DeviceSize,
                0,
            );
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
            let mut zone =
                profile::gpu_zone!(gpu, device, command_buffer, "particles.gpu.expand");
            dispatch(
                device,
                command_buffer,
                &shaders.expand,
                &sets,
                &push,
                self.cpu_count.div_ceil(WORKGROUP),
            );
            compute_barrier(device, command_buffer);
            gpu.end(&mut zone, device, command_buffer);
        }

        if self.gpu_active {
            let pool_groups = self.gpu_capacity.div_ceil(WORKGROUP).max(1);
            let mut zone = profile::gpu_zone!(gpu, device, command_buffer, "particles.gpu.sim");
            dispatch(
                device,
                command_buffer,
                &shaders.sim,
                &sets,
                &push,
                pool_groups,
            );
            compute_barrier(device, command_buffer);
            dispatch(
                device,
                command_buffer,
                &shaders.compact,
                &sets,
                &push,
                pool_groups,
            );
            compute_barrier(device, command_buffer);
            let emitter_threads = self.gpu_instance_count.saturating_mul(MAX_EMITTERS as u32);
            dispatch(
                device,
                command_buffer,
                &shaders.emit_prepass,
                &sets,
                &push,
                emitter_threads.div_ceil(WORKGROUP).max(1),
            );
            compute_barrier(device, command_buffer);
            dispatch(
                device,
                command_buffer,
                &shaders.emit,
                &sets,
                &push,
                emitter_threads.max(1),
            );
            compute_barrier(device, command_buffer);
            gpu.end(&mut zone, device, command_buffer);
            let mut zone =
                profile::gpu_zone!(gpu, device, command_buffer, "particles.gpu.expand");
            dispatch(
                device,
                command_buffer,
                &shaders.gpu_expand,
                &sets,
                &push,
                pool_groups,
            );
            compute_barrier(device, command_buffer);
            gpu.end(&mut zone, device, command_buffer);
        }
        push.shift = 0;
        push.pass_index = 0;
        dispatch(device, command_buffer, &shaders.args, &sets, &push, 1);

        let indirect_ready = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::DRAW_INDIRECT)
            .dst_access_mask(vk::AccessFlags2::INDIRECT_COMMAND_READ);
        let indirect_dependency = vk::DependencyInfo::default()
            .memory_barriers(std::slice::from_ref(&indirect_ready));
        unsafe { device.cmd_pipeline_barrier2(command_buffer, &indirect_dependency) };

        if self.sort_enabled {
            let mut zone = profile::gpu_zone!(gpu, device, command_buffer, "particles.gpu.sort");
            for pass in 0..4u32 {
                push.shift = pass * 8;
                push.pass_index = pass;
                dispatch_indirect(
                    device,
                    command_buffer,
                    &shaders.radix_hist,
                    &sets,
                    &push,
                    self.draw_args.buffer,
                    4 * size_of::<u32>() as u64,
                );
                compute_barrier(device, command_buffer);
                dispatch_indirect(
                    device,
                    command_buffer,
                    &shaders.radix_prefix,
                    &sets,
                    &push,
                    self.draw_args.buffer,
                    7 * size_of::<u32>() as u64,
                );
                compute_barrier(device, command_buffer);
                dispatch_indirect(
                    device,
                    command_buffer,
                    &shaders.radix_scatter,
                    &sets,
                    &push,
                    self.draw_args.buffer,
                    10 * size_of::<u32>() as u64,
                );
                compute_barrier(device, command_buffer);
            }
            gpu.end(&mut zone, device, command_buffer);
        }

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
                vk::PipelineStageFlags2::VERTEX_SHADER
                    | vk::PipelineStageFlags2::FRAGMENT_SHADER
                    | vk::PipelineStageFlags2::COMPUTE_SHADER,
            )
            .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ);
        let ready = vk::DependencyInfo::default()
            .memory_barriers(std::slice::from_ref(&storage))
            .buffer_memory_barriers(std::slice::from_ref(&indirect));
        unsafe { device.cmd_pipeline_barrier2(command_buffer, &ready) };

        if self.gpu_active {
            self.live_source ^= 1;
        }
    }

    pub fn record_depth_resolve(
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
        self.record_depth_resolve_inner(device, command_buffer, shaders, &sets, msaa_samples, extent);
    }

    fn record_depth_resolve_inner(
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

fn write_pod<T: Pod>(buffer: &GpuBuffer, value: &T) {
    let bytes = bytemuck::bytes_of(value);
    let length = bytes.len().min(buffer.size() as usize);
    // SAFETY: the mapped range is at least `length` bytes by the min above; the buffer is
    // host-visible and coherent and writes are ordered before the shader barrier.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.mapped(), length);
    }
}

fn write_pods<T: Pod>(buffer: &GpuBuffer, values: &[T]) {
    if values.is_empty() {
        return;
    }
    let bytes = bytemuck::cast_slice(values);
    let length = bytes.len().min(buffer.size() as usize);
    // SAFETY: the mapped range is at least `length` bytes by the min above.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.mapped(), length);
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

fn dispatch_indirect(
    device: &Device,
    command_buffer: vk::CommandBuffer,
    pipeline: &DrawBinding,
    sets: &[vk::DescriptorSet; 3],
    push: &ParticlePush,
    args_buffer: vk::Buffer,
    offset: vk::DeviceSize,
) {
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
        device.cmd_dispatch_indirect(command_buffer, args_buffer, offset);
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
    let mut bindings: Vec<vk::DescriptorSetLayoutBinding<'_>> = Vec::with_capacity(28);
    for &binding in &STORAGE_BINDINGS {
        bindings.push(
            vk::DescriptorSetLayoutBinding::default()
                .binding(binding)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(stages),
        );
    }
    bindings.push(
        vk::DescriptorSetLayoutBinding::default()
            .binding(11)
            .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
            .descriptor_count(1)
            .stage_flags(stages),
    );
    bindings.push(
        vk::DescriptorSetLayoutBinding::default()
            .binding(12)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT),
    );
    bindings.push(
        vk::DescriptorSetLayoutBinding::default()
            .binding(13)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE),
    );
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
            descriptor_count: STORAGE_BINDINGS.len() as u32,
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

fn write_static_descriptors(device: &Device, set: vk::DescriptorSet, buffers: &[vk::Buffer]) {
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
        .map(|(index, info)| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(STORAGE_BINDINGS[index])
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
