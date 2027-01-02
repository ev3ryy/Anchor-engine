mod bindless;
mod camera;
mod commands;
mod culling;
mod depth;
mod device;
mod frame;
mod gpu;
mod gpu_mem;
mod instance;
mod instances;
mod lighting;
mod material;
mod meshes;
mod particle;
#[cfg(test)]
mod particle_tests;
mod pipeline;
pub mod primitive;
mod queue;
mod settings;
mod shader;
mod skin;
mod streaming;
#[cfg(test)]
mod streaming_tests;
mod surface;
mod swapchain;
mod sync;
mod texture;
mod texture_cache;
mod tracy_gpu;
mod ui;
#[cfg(test)]
mod ui_tests;
mod viewport;

pub use camera::Camera;
pub use material::{MaterialDesc, MaterialId, mip_bias_quarters, with_mip_bias};
pub use particle::ParticleGpuDiagnostics;
pub use settings::{MsaaSamples, RenderSettings, TonemapMode, effective_msaa};
pub use skin::{
    MAX_SKIN_JOINTS, SKIN_NONE, SKIN_PALETTE_CAPACITY, SkinBounds, SkinDiagnostics, SkinEntry,
    SkinFrame, skin_bounds,
};
pub use streaming::TextureStats;
pub use texture::{
    ImageLevel, PlannedCopy, SamplerId, TextureClass, TextureFormat, TextureId, level_extent,
    mip_count, plan_copies,
};
pub use texture_cache::TexturePolicy;
pub use ui::{UiExternal, UiFrame, UiStats};

pub use ash;

use ash::vk;
use raw_window_handle::{HandleError, HasDisplayHandle, HasWindowHandle};

#[derive(Debug)]
pub enum Error {
    Loading(ash::LoadingError),
    Vulkan(vk::Result),
    WindowHandle(HandleError),
    UnsupportedApiVersion(u32),
    NoPhysicalDevice,
    NoGraphicsQueue,
    NoPresentQueue,
    NoMaintenance5,
    NoBindless,
    NoRequiredFeatures,
    NoTextureCompression,
    NoSurfaceFormat,
    NoDepthFormat,
    NoMemoryType,
    UnsupportedFormat,
    InvalidImage,
    OutOfTextures,
    OutOfMaterials,
    OutOfInstances,
    StaleTexture,
    StaleMaterial,
    Shader(std::io::Error),
    ShaderCompile { file: String, message: String },
    ShaderInterface(String),
    UnknownShader(String),
    Overlay(String),
    TextureLoad(String),
    UiTextureLimit,
    UiUpload(String),
}

impl From<vk::Result> for Error {
    fn from(result: vk::Result) -> Self {
        Self::Vulkan(result)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Loading(err) => write!(f, "failed to load Vulkan: {err}"),
            Self::Vulkan(err) => write!(f, "Vulkan error: {err}"),
            Self::WindowHandle(err) => write!(f, "invalid window handle: {err}"),
            Self::UnsupportedApiVersion(version) => {
                let major = vk::api_version_major(*version);
                let minor = vk::api_version_minor(*version);
                write!(f, "Vulkan 1.3 required, found {major}.{minor}")
            }
            Self::NoPhysicalDevice => write!(f, "no suitable physical device found"),
            Self::NoGraphicsQueue => write!(f, "no graphics queue family found"),
            Self::NoPresentQueue => write!(f, "no graphics queue supports presentation"),
            Self::NoMaintenance5 => write!(f, "no device supports VK_KHR_maintenance5"),
            Self::NoBindless => write!(f, "no device supports bindless materials"),
            Self::NoRequiredFeatures => {
                write!(f, "no device supports the required Vulkan shader features")
            }
            Self::NoTextureCompression => write!(f, "no device supports BC texture compression"),
            Self::NoSurfaceFormat => write!(f, "no surface format found"),
            Self::NoDepthFormat => write!(f, "no supported depth format found"),
            Self::NoMemoryType => write!(f, "no suitable device memory type found"),
            Self::UnsupportedFormat => write!(f, "texture format is not supported"),
            Self::InvalidImage => write!(f, "texture byte length does not match its extent"),
            Self::OutOfTextures => write!(f, "bindless texture heap is full"),
            Self::OutOfMaterials => write!(f, "material table is full"),
            Self::OutOfInstances => write!(f, "instance buffer is full"),
            Self::StaleTexture => write!(f, "texture handle is stale"),
            Self::StaleMaterial => write!(f, "material handle is stale"),
            Self::Shader(err) => write!(f, "failed to read SPIR-V: {err}"),
            Self::ShaderCompile { file, message } => {
                write!(f, "failed to compile {file}: {message}")
            }
            Self::ShaderInterface(message) => write!(f, "{message}"),
            Self::UnknownShader(name) => write!(f, "unknown shader {name}"),
            Self::Overlay(message) => write!(f, "{message}"),
            Self::TextureLoad(message) => write!(f, "failed to load texture: {message}"),
            Self::UiTextureLimit => write!(f, "ui: texture slot limit reached"),
            Self::UiUpload(message) => write!(f, "ui upload: {message}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Loading(err) => Some(err),
            Self::Vulkan(err) => Some(err),
            Self::WindowHandle(err) => Some(err),
            Self::Shader(err) => Some(err),
            Self::UnsupportedApiVersion(_)
            | Self::NoPhysicalDevice
            | Self::NoGraphicsQueue
            | Self::NoPresentQueue
            | Self::NoMaintenance5
            | Self::NoBindless
            | Self::NoRequiredFeatures
            | Self::NoTextureCompression
            | Self::NoSurfaceFormat
            | Self::NoDepthFormat
            | Self::NoMemoryType
            | Self::UnsupportedFormat
            | Self::InvalidImage
            | Self::OutOfTextures
            | Self::OutOfMaterials
            | Self::OutOfInstances
            | Self::StaleTexture
            | Self::StaleMaterial
            | Self::ShaderCompile { .. }
            | Self::ShaderInterface(_)
            | Self::UnknownShader(_)
            | Self::Overlay(_)
            | Self::TextureLoad(_)
            | Self::UiTextureLimit
            | Self::UiUpload(_) => None,
        }
    }
}

pub(crate) fn supports_vulkan_1_3(version: u32) -> bool {
    let major = vk::api_version_major(version);
    let minor = vk::api_version_minor(version);
    major > 1 || (major == 1 && minor >= 3)
}

/// Selection silhouette drawn over the shaded image by `post`.
#[derive(Clone, Copy, Debug)]
pub struct Outline {
    /// Straight color; `a` fades the edge.
    pub color: [f32; 4],
    /// Edge thickness in scene pixels.
    pub width: u32,
}

impl Default for Outline {
    fn default() -> Self {
        Self {
            color: [1.0, 0.78, 0.16, 1.0],
            width: 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawStatus {
    Ok,
    OutOfDate,
}

/// Where the scene is drawn. The overlay always targets the swapchain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderTarget {
    /// Scene and overlay share the window image.
    Swapchain,
    /// Scene goes to an offscreen color image of this pixel size.
    /// The overlay samples that image while drawing the window.
    Viewport([u32; 2]),
}

pub struct Overlay<'a> {
    pub device: &'a ash::Device,
    pub command_buffer: vk::CommandBuffer,
    pub color_view: vk::ImageView,
    pub extent: vk::Extent2D,
    pub load_op: vk::AttachmentLoadOp,
    /// Scene color view when the scene was drawn into a texture.
    pub scene_view: Option<vk::ImageView>,
}

pub struct Context {
    // Drop order: shaders, ui, particles, bindless, frame, sync, commands, swapchain, viewport,
    // retired viewports, depth, primitive cache, device, surface, instance.
    // The window must outlive this context. ShaderSet drops while the device is still alive,
    // and before the UI descriptor layout and particle/bindless pipeline layouts it borrows.
    shaders: shader::ShaderSet,
    ui: ui::UiRenderer,
    particles: particle::Particles,
    bindless: bindless::Bindless,
    frame: frame::FrameTargets,
    textures: texture_cache::TextureCache,
    sync: sync::FrameSync,
    commands: commands::CommandBundle,
    swapchain: swapchain::SwapchainBundle,
    viewport: Option<viewport::ViewportTarget>,
    retired_viewports: Vec<viewport::ViewportTarget>,
    depth: Option<depth::DepthBuffer>,
    primitives: primitive::Cache,
    meshes: meshes::MeshCache,
    draw_order: Vec<usize>,
    draw_batches: Vec<instances::Batch>,
    draw_list: instances::DrawList,
    skin_draws: Vec<skin::SkinDraw>,
    skin_lookup: Vec<(scene::Entity, usize)>,
    skin_diagnostics: SkinDiagnostics,
    outline: Outline,
    settings: RenderSettings,
    sample_support: vk::SampleCountFlags,
    current_msaa: vk::SampleCountFlags,
    grain_time: f32,
    particle_supported: bool,
    streaming: streaming::Streaming,
    frame_index: u64,
    demands: Vec<(u32, u32)>,
    visible_textures: Vec<u32>,
    view_signature: Option<u64>,
    demand_probe: bool,
    gpu: tracy_gpu::GpuProfiler,
    device: device::DeviceBundle,
    surface: surface::SurfaceBundle,
    instance: instance::InstanceBundle,
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device.device_wait_idle();
        }
    }
}

impl Context {
    pub fn new(
        window: &(impl HasDisplayHandle + HasWindowHandle),
        width: u32,
        height: u32,
    ) -> Result<Self, Error> {
        let instance = instance::create(window)?;
        let surface = surface::create(&instance.entry, &instance.instance, window)?;
        let device = device::create(&instance.instance, &surface.loader, surface.surface)?;
        let commands = commands::create(&device.device, device.graphics.family)?;
        let settings = RenderSettings::default();
        let swapchain = swapchain::create(
            &instance.instance,
            &device.device,
            device.physical_device,
            &surface.loader,
            surface.surface,
            width,
            height,
            settings.vsync,
            vk::SwapchainKHR::null(),
        )?;
        let sync = sync::create(&device.device)?;
        let depth_format = depth::choose_format(&instance.instance, device.physical_device)?;
        let particle_supported = {
            let properties = unsafe {
                instance.instance.get_physical_device_format_properties(
                    device.physical_device,
                    vk::Format::R16G16B16A16_SFLOAT,
                )
            };
            let needed = vk::FormatFeatureFlags::COLOR_ATTACHMENT
                | vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND;
            let supported = properties.optimal_tiling_features.contains(needed);
            if !supported {
                eprintln!(
                    "particle rendering disabled: R16G16B16A16_SFLOAT does not support color attachment blending"
                );
            }
            supported
        };
        let sample_support =
            query_sample_support(&instance.instance, device.physical_device, depth_format);
        let frame_layout = frame::FrameTargets::set_layout(&device.device)?;
        let mut bindless = match bindless::Bindless::allocate(
            &instance.instance,
            device.physical_device,
            &device.device,
            device.texture_capacity,
            device.anisotropy,
            frame_layout,
        ) {
            Ok(bindless) => bindless,
            Err(err) => {
                unsafe {
                    device
                        .device
                        .destroy_descriptor_set_layout(frame_layout, None)
                };
                return Err(err);
            }
        };
        bindless.prepare_fallbacks()?;
        if let Err(err) = commands.submit(device.graphics.handle, |device, command_buffer| {
            bindless.record_upload(device, command_buffer);
            Ok(())
        }) {
            bindless.cancel_upload();
            return Err(err);
        }
        bindless.finish_upload()?;
        let ui = ui::UiRenderer::create(
            &instance.instance,
            device.physical_device,
            &device.device,
            device.graphics.handle,
            &commands,
        )?;
        let particles = particle::Particles::create(
            &instance.instance,
            device.physical_device,
            &device.device,
            bindless.set_layout(),
            frame_layout,
        )?;
        let primitives =
            primitive::Cache::create(&instance.instance, device.physical_device, &device.device)?;
        let fullscreen_layout = frame::FrameTargets::fullscreen_layout(&device.device)?;
        let shaders = match shader::ShaderSet::new(
            &instance.instance,
            device.physical_device,
            &device.device,
            swapchain.format,
            depth_format,
            bindless.pipeline_layout(),
            fullscreen_layout,
            particles.pipeline_layout(),
            ui.set_layout(),
            particle_supported,
        ) {
            Ok(shaders) => shaders,
            Err(err) => {
                unsafe {
                    device
                        .device
                        .destroy_pipeline_layout(fullscreen_layout, None)
                };
                return Err(err);
            }
        };
        let frame = frame::FrameTargets::create(
            &instance.instance,
            device.physical_device,
            &device.device,
            frame_layout,
            swapchain.format,
        )?;
        let gpu = tracy_gpu::GpuProfiler::new(
            &instance.instance,
            device.physical_device,
            &device.device,
            &commands,
            device.graphics.handle,
        );
        let streaming = streaming::Streaming::new(
            settings.texture_streaming,
            settings.texture_budget_mb,
        );
        Ok(Self {
            shaders,
            ui,
            particles,
            bindless,
            frame,
            textures: texture_cache::TextureCache::new(),
            sync,
            commands,
            swapchain,
            viewport: None,
            retired_viewports: Vec::new(),
            depth: None,
            primitives,
            meshes: meshes::MeshCache::new(),
            draw_order: Vec::new(),
            draw_batches: Vec::new(),
            draw_list: instances::DrawList::new(),
            skin_draws: Vec::new(),
            skin_lookup: Vec::new(),
            skin_diagnostics: SkinDiagnostics::default(),
            outline: Outline::default(),
            settings,
            sample_support,
            current_msaa: vk::SampleCountFlags::TYPE_1,
            grain_time: 0.0,
            particle_supported,
            streaming,
            frame_index: 0,
            demands: Vec::new(),
            visible_textures: Vec::new(),
            view_signature: None,
            demand_probe: false,
            gpu,
            device,
            surface,
            instance,
        })
    }

    pub fn set_settings(&mut self, settings: RenderSettings) -> Result<(), Error> {
        let vsync_changed = self.settings.vsync != settings.vsync;
        let msaa = effective_msaa(settings.msaa, self.sample_support).as_vk();
        let msaa_changed = self.current_msaa != msaa;
        let streaming_changed = self.settings.texture_streaming != settings.texture_streaming
            || self.settings.texture_budget_mb != settings.texture_budget_mb;
        if streaming_changed {
            self.streaming
                .configure(settings.texture_streaming, settings.texture_budget_mb);
            self.view_signature = None;
        }
        self.settings = settings;
        if msaa_changed {
            unsafe { self.device.device.device_wait_idle() }?;
            self.current_msaa = msaa;
            self.shaders.set_mesh_samples(msaa);
            self.depth = None;
        }
        if vsync_changed {
            let extent = self.swapchain.extent;
            self.resize(extent.width, extent.height)?;
        }
        Ok(())
    }

    pub fn supported_msaa(&self) -> vk::SampleCountFlags {
        self.sample_support
    }

    pub fn settings(&self) -> &RenderSettings {
        &self.settings
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), Error> {
        if width == 0 || height == 0 {
            return Ok(());
        }

        unsafe { self.device.device.device_wait_idle() }?;
        self.shaders.flush_retired();
        self.bindless.flush();
        let replacement = swapchain::create(
            &self.instance.instance,
            &self.device.device,
            self.device.physical_device,
            &self.surface.loader,
            self.surface.surface,
            width,
            height,
            self.settings.vsync,
            self.swapchain.swapchain,
        )?;
        if self.shaders.color_format() != replacement.format {
            let depth_format = self.shaders.depth_format();
            self.shaders.recreate(replacement.format, depth_format)?;
            self.shaders.flush_retired();
        }
        let _old = std::mem::replace(&mut self.swapchain, replacement);
        Ok(())
    }

    /// Offscreen scene image sampled by the editor viewport.
    /// Recreated when `width`, `height`, or the swapchain format changes.
    /// Waits for the previous frame before replacing the image.
    pub fn scene_target(&mut self, width: u32, height: u32) -> Result<vk::ImageView, Error> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidImage);
        }
        self.wait_frame()?;
        self.bindless.retire_submitted_staging();
        self.meshes.retire();
        self.ensure_viewport(width, height)?;
        Ok(self.viewport.as_ref().expect("scene target").view())
    }

    pub fn create_texture(
        &mut self,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<TextureId, Error> {
        self.wait_frame()?;
        self.bindless.retire_submitted_staging();
        self.meshes.retire();
        self.shaders.flush_retired();
        self.bindless.flush();
        self.bindless.prepare_texture(width, height, pixels)?;
        if let Err(err) =
            self.commands
                .submit(self.device.graphics.handle, |device, command_buffer| {
                    self.bindless.record_upload(device, command_buffer);
                    Ok(())
                })
        {
            self.bindless.cancel_upload();
            return Err(err);
        }
        self.bindless.finish_upload()
    }

    pub fn fallback_texture(&self, class: TextureClass) -> TextureId {
        self.bindless.fallback_texture(class)
    }

    pub fn error_texture(&self) -> TextureId {
        self.bindless.error_texture()
    }

    pub fn texture_index(&self, id: TextureId) -> Result<u32, Error> {
        self.bindless.texture_index(id)
    }

    /// Whether an asynchronously loaded texture is ready to sample from UI external slots.
    pub fn texture_ready(&self, id: TextureId) -> bool {
        self.bindless.texture_loaded(id)
    }

    pub fn request_texture(
        &mut self,
        id: scene::AssetId,
        class: TextureClass,
        path: impl AsRef<std::path::Path>,
        policy: TexturePolicy,
    ) -> Result<TextureId, Error> {
        let policy = if self.settings.texture_streaming {
            policy
        } else {
            TexturePolicy::Pinned
        };
        self.textures
            .request(&mut self.bindless, id, class, path.as_ref(), policy)
    }

    pub fn set_texture_policy(
        &mut self,
        id: scene::AssetId,
        policy: TexturePolicy,
    ) -> Result<(), Error> {
        let policy = if self.settings.texture_streaming {
            policy
        } else {
            TexturePolicy::Pinned
        };
        self.textures.set_policy(&mut self.bindless, id, policy)
    }

    pub fn texture_stats(&self) -> TextureStats {
        self.streaming.stats(
            self.bindless.texture_bytes(),
            self.textures.pinned_bytes(),
            self.textures.resident_count(),
            self.textures.pending_loads(),
        )
    }

    pub fn release_texture(&mut self, id: scene::AssetId) -> Result<(), Error> {
        self.textures.release(&mut self.bindless, id)
    }

    pub fn reload_texture(&mut self, id: scene::AssetId, ktx2: &[u8]) -> Result<(), Error> {
        let queue = self.device.graphics.handle;
        self.textures
            .reload(&mut self.bindless, &self.commands, queue, id, ktx2)
    }

    pub fn free_texture(&mut self, id: TextureId) -> Result<(), Error> {
        self.bindless.free_texture(id)
    }

    pub fn create_material(&mut self, desc: MaterialDesc) -> Result<MaterialId, Error> {
        self.bindless.create_material(desc)
    }

    pub fn update_material(&mut self, id: MaterialId, desc: MaterialDesc) -> Result<(), Error> {
        self.bindless.update_material(id, desc)
    }

    pub fn free_material(&mut self, id: MaterialId) -> Result<(), Error> {
        self.bindless.free_material(id)
    }

    pub fn streaming(&self) -> bool {
        self.textures.busy() || self.meshes.streaming() || self.demand_probe
    }

    pub fn queue_mesh(&mut self, id: scene::AssetId, mesh: &scene::MeshData) {
        self.meshes.queue(id, mesh);
    }

    pub fn free_mesh(&mut self, id: scene::AssetId) {
        self.meshes.free(id);
    }

    pub fn clear_meshes(&mut self) {
        self.meshes.clear();
    }

    /// Whether the GPU particle backend can accept instances. It is fixed for the lifetime of the
    /// render context; callers resolve `gpu`/`auto` against it at activation time.
    pub fn particle_gpu_available(&self) -> bool {
        self.particle_supported && self.particles.gpu_enabled()
    }

    /// Slot capacity of the GPU pool. Zero when the GPU particle backend is unavailable.
    pub fn particle_gpu_capacity(&self) -> u32 {
        if self.particle_gpu_available() {
            self.particles.gpu_capacity()
        } else {
            0
        }
    }

    /// Stable diagnostic reason for the GPU particle backend state.
    pub fn particle_gpu_status(&self) -> &'static str {
        if self.particle_gpu_available() {
            "available"
        } else if !self.particle_supported {
            "hdr blend unsupported"
        } else {
            self.particles
                .disabled_reason()
                .unwrap_or("gpu backend unavailable")
        }
    }

    /// Bytes accounted by the particle GPU pool (device-local plus host-visible buffers).
    pub fn particle_pool_memory(&self) -> u64 {
        self.particles.pool_memory_bytes()
    }

    /// Opt-in GPU diagnostics: enables the extra counter pass in `particle_args`.
    pub fn set_particle_diagnostics(&mut self, enabled: bool) {
        self.particles.set_diagnostics(enabled);
    }

    pub fn particle_diagnostics_enabled(&self) -> bool {
        self.particles.diagnostics_enabled()
    }

    /// Reads the opt-in GPU diagnostics after waiting for the last submitted frame.
    ///
    /// Returns `None` unless diagnostics were enabled; the normal frame path never calls this.
    pub fn particle_diagnostics(&mut self) -> Result<Option<ParticleGpuDiagnostics>, Error> {
        if !self.particles.diagnostics_enabled() {
            return Ok(None);
        }
        self.wait_frame()?;
        let diagnostics = self.particles.read_diagnostics();
        profile::plot_particles_gpu_live(f64::from(diagnostics.live_particles));
        profile::plot_particles_gpu_dropped(f64::from(diagnostics.dropped_spawns));
        Ok(Some(diagnostics))
    }

    /// `selection` marks draws [`Outline`] should surround; an empty slice draws no outline.
    pub fn draw(
        &mut self,
        camera: &Camera,
        draws: &[scene::Draw],
        skin: &SkinFrame<'_>,
        selection: &[scene::Entity],
        lights: &[scene::ExtractedLight],
        environment: Option<scene::ExtractedEnvironment>,
        skybox_texture: u32,
        particles: &particles::ParticleFrame,
        target: RenderTarget,
        scene_ui: Option<UiFrame<'_>>,
        screen_ui: Option<UiFrame<'_>>,
        prepare: impl FnOnce(vk::Queue) -> Result<(), Error>,
        overlay: impl FnOnce(Overlay<'_>) -> Result<(), Error>,
    ) -> Result<DrawStatus, Error> {
        {
            let _span = profile::span!("wait", profile::COLOR_RENDER);
            self.wait_frame()?;
        }
        self.gpu.collect(&self.device.device)?;
        self.frame_index = self.frame_index.wrapping_add(1);
        {
            let _span = profile::span!("streaming", profile::COLOR_RENDER);
            self.bindless.retire_submitted_staging();
            self.meshes.retire();
            self.textures.begin_frame();
            self.bindless.take_texture_demands(&mut self.demands);
            self.textures.apply_demands(&self.demands, self.frame_index);
            self.textures.pump(&mut self.bindless)?;
        }
        {
            let _span = profile::span!("editor.prepare", profile::COLOR_RENDER);
            prepare(self.device.graphics.handle)?;
        }

        if self.swapchain.extent.width == 0 || self.swapchain.extent.height == 0 {
            profile::frame_mark();
            return Ok(DrawStatus::Ok);
        }

        let (kind, depth) = {
            let _span = profile::span!("targets", profile::COLOR_RENDER);
            let kind = match target {
                RenderTarget::Swapchain => SceneKind::Swapchain,
                RenderTarget::Viewport([width, height]) if width > 0 && height > 0 => {
                    self.ensure_viewport(width, height)?;
                    let viewport = self.viewport.as_ref().expect("scene target");
                    SceneKind::Viewport(ScenePass {
                        image: viewport.image(),
                        view: viewport.view(),
                        fxaa_srgb_attachment: is_srgb_format(viewport.format),
                        layout: viewport.layout,
                        extent: viewport.extent,
                        offscreen: true,
                    })
                }
                RenderTarget::Viewport(_) => SceneKind::None,
            };
            let draws_scene = !matches!(kind, SceneKind::None);
            let scene_extent = match &kind {
                SceneKind::Viewport(scene) => scene.extent,
                SceneKind::Swapchain | SceneKind::None => self.swapchain.extent,
            };
            if draws_scene {
                self.ensure_depth(scene_extent)?;
                self.frame.ensure(
                    &self.instance.instance,
                    self.device.physical_device,
                    scene_extent,
                    self.current_msaa,
                    self.swapchain.format,
                )?;
            }
            let depth = self.depth.as_ref().map(|depth| DepthPass {
                image: depth.image,
                view: depth.view,
                layout: depth.layout,
            });
            (kind, depth)
        };
        let draws_scene = !matches!(kind, SceneKind::None);
        let scene_ui = if draws_scene {
            scene_ui
        } else {
            if scene_ui.is_some() {
                self.ui.note_ignored_scene_ui();
            }
            None
        };

        {
            let _span = profile::span!("shaders", profile::COLOR_RENDER);
            self.shaders.flush_retired();
            self.shaders.poll();
        }
        if draws_scene {
            {
                let _span = profile::span!("mesh.prepare", profile::COLOR_RENDER);
                self.meshes.prepare(
                    &self.instance.instance,
                    self.device.physical_device,
                    &self.device.device,
                )?;
            }
            {
                let _span = profile::span!("plan", profile::COLOR_RENDER);
                let mut order = std::mem::take(&mut self.draw_order);
                let mut batches = std::mem::take(&mut self.draw_batches);
                let index_counts = self.primitives.index_counts();
                let planned = instances::plan_draws(
                    draws,
                    |material| {
                        self.bindless
                            .material_index(MaterialId {
                                index: material.index,
                                generation: material.generation,
                            })
                            .ok()
                    },
                    |model| match model {
                        scene::Model::Primitive(primitive) => {
                            index_counts[primitive.kind() as usize]
                        }
                        scene::Model::Mesh(id) => self.meshes.index_count(id).unwrap_or(0),
                    },
                    &mut order,
                    &mut batches,
                );
                self.draw_order = order;
                self.draw_batches = batches;
                planned?;
            }
            {
                let _span = profile::span!("worlds", profile::COLOR_RENDER);
                self.bindless.write_worlds(draws, &self.draw_order);
            }
        } else {
            self.draw_order.clear();
            self.draw_batches.clear();
            self.draw_list.clear();
        }

        let acquire = {
            let _span = profile::span!("acquire", profile::COLOR_RENDER);
            unsafe {
                self.swapchain.loader.acquire_next_image(
                    self.swapchain.swapchain,
                    u64::MAX,
                    self.sync.image_available,
                    vk::Fence::null(),
                )
            }
        };
        let (image_index, suboptimal) = match acquire {
            Ok((index, suboptimal)) => (index, suboptimal),
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                profile::frame_mark();
                return Ok(DrawStatus::OutOfDate);
            }
            Err(err) => return Err(err.into()),
        };
        {
            let _span = profile::span!("streaming", profile::COLOR_RENDER);
            if self.frame_index % 30 == 1 {
                let (limit, heap) = self.device.memory_limit(&self.instance.instance);
                self.streaming.set_limits(limit, heap);
            }
            self.streaming
                .refresh(gpu_mem::device_bytes(), self.bindless.texture_bytes());
            self.textures
                .poll(&mut self.bindless, &self.streaming, self.frame_index)?;
        }

        let mut skin_draws = std::mem::take(&mut self.skin_draws);
        {
            let mut diagnostics = SkinDiagnostics::default();
            skin_draws.clear();
            if draws_scene {
                let mut lookup = std::mem::take(&mut self.skin_lookup);
                lookup.clear();
                lookup.extend(skin.entries.iter().enumerate().map(|(index, entry)| {
                    (entry.entity, index)
                }));
                lookup.sort_unstable_by_key(|(entity, _)| entity.packed());
                let mut palette_cursor = skin::SkinPaletteCursor::new();
                for &draw_index in &self.draw_order {
                    let draw = &draws[draw_index];
                    let mut plan = skin::SkinDraw::static_draw();
                    if let scene::Model::Mesh(id) = draw.model
                        && let Some(joint_count) = self.meshes.skin_joint_count(id)
                    {
                        diagnostics.skinned_draws = diagnostics.skinned_draws.saturating_add(1);
                        let entry = lookup
                            .binary_search_by_key(&draw.entity.packed(), |(entity, _)| {
                                entity.packed()
                            })
                            .ok()
                            .and_then(|position| skin.entries.get(lookup[position].1));
                        let joints = joint_count as usize;
                        let mut base = None;
                        if let Some(entry) = entry
                            && entry.palette.len() >= joints
                        {
                            if let Some(candidate) = palette_cursor.allocate(joints) {
                                if self
                                    .bindless
                                    .write_skin_palette(candidate, &entry.palette[..joints])
                                {
                                    diagnostics.palette_joints = diagnostics
                                        .palette_joints
                                        .saturating_add(joints as u32);
                                    base = Some(candidate);
                                }
                            } else {
                                diagnostics.palette_overflows =
                                    diagnostics.palette_overflows.saturating_add(1);
                            }
                        }
                        plan.base = match base {
                            Some(base) => base,
                            None => {
                                diagnostics.palette_fallbacks =
                                    diagnostics.palette_fallbacks.saturating_add(1);
                                skin::SKIN_NONE
                            }
                        };
                        plan.bounds = base
                            .and_then(|_| entry)
                            .and_then(|entry| entry.bounds)
                            .map(SkinBounds::to_bounds);
                    }
                    skin_draws.push(plan);
                }
                self.skin_lookup = lookup;
            }
            self.skin_diagnostics = diagnostics;
        }

        let index = image_index as usize;
        let swapchain_image = self.swapchain.images[index];
        let swapchain_view = self.swapchain.views[index];
        let signal = self.swapchain.render_finished[index];
        let swapchain_extent = self.swapchain.extent;
        let swapchain_layout = self.swapchain.layouts[index];
        let scene = match kind {
            SceneKind::Swapchain => Some(ScenePass {
                image: swapchain_image,
                view: swapchain_view,
                fxaa_srgb_attachment: is_srgb_format(self.swapchain.format),
                layout: swapchain_layout,
                extent: swapchain_extent,
                offscreen: false,
            }),
            SceneKind::Viewport(scene) => Some(scene),
            SceneKind::None => None,
        };
        let frame_extent = scene
            .as_ref()
            .map(|scene| scene.extent)
            .unwrap_or(swapchain_extent);
        let prepared = {
            let _span = profile::span!("lighting", profile::COLOR_RENDER);
            let prepared = lighting::prepare(lights, camera, frame_extent);
            self.bindless.write_lights(&prepared.lights, prepared.count);
            prepared
        };
        let position = camera.position();
        let mut push = material::FramePush {
            view_proj: camera.view_proj(frame_extent).to_cols_array(),
            material_index: 0,
            instance_base: 0,
            light_count: prepared.count,
            pad2: 0,
            view_position: [position.x, position.y, position.z, 1.0],
        };
        let mut draw_list = std::mem::take(&mut self.draw_list);
        if draws_scene {
            let _span = profile::span!("cull", profile::COLOR_RENDER);
            let bounds = instance_bounds(draws, &self.draw_order, &self.meshes, &skin_draws);
            let layers = shadow_layer_culls(&prepared);
            let index_counts = self.primitives.index_counts();
            instances::fill_draw_list(
                draws,
                &self.draw_order,
                &bounds,
                &culling::frustum_from_matrix(camera.view_proj(frame_extent)),
                &layers,
                |material| {
                    self.bindless
                        .material_index(MaterialId {
                            index: material.index,
                            generation: material.generation,
                        })
                        .ok()
                },
                |model| match model {
                    scene::Model::Primitive(primitive) => index_counts[primitive.kind() as usize],
                    scene::Model::Mesh(id) => self.meshes.index_count(id).unwrap_or(0),
                },
                &mut draw_list,
            );
        } else {
            draw_list.clear();
        }
        {
            let _span = profile::span!("streaming", profile::COLOR_RENDER);
            self.visible_textures.clear();
            for batch in &draw_list.batches {
                let Some((textures, type_id)) = self.bindless.material_textures(batch.material_index)
                else {
                    continue;
                };
                let count = if type_id == material::TYPE_PBR { 3 } else { 1 };
                for slot in textures.iter().take(count) {
                    self.visible_textures.push(*slot);
                }
            }
            self.visible_textures.sort_unstable();
            self.visible_textures.dedup();
            self.textures
                .note_visible(&mut self.bindless, &self.visible_textures, self.frame_index)?;
            self.textures.update_streaming(
                &mut self.bindless,
                &mut self.streaming,
                self.frame_index,
            )?;
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            for value in camera.view_proj(frame_extent).to_cols_array() {
                value.to_bits().hash(&mut hasher);
            }
            frame_extent.width.hash(&mut hasher);
            frame_extent.height.hash(&mut hasher);
            self.visible_textures.hash(&mut hasher);
            draw_list.batches.len().hash(&mut hasher);
            let signature = hasher.finish();
            self.demand_probe = self.view_signature != Some(signature);
            self.view_signature = Some(signature);
        }
        let (meshes, descriptor_set, material_buffers, cutout) = {
            let _span = profile::span!("instances", profile::COLOR_RENDER);
            let primitives = self.primitives.draw_meshes(&self.device.device);
            let mut meshes = Vec::with_capacity(draw_list.batches.len());
            for batch in &draw_list.batches {
                let model = draws[self.draw_order[batch.begin as usize]].model;
                meshes.push(match model {
                    scene::Model::Primitive(primitive) => primitives[primitive.kind() as usize],
                    scene::Model::Mesh(id) => self
                        .meshes
                        .draw_mesh(&self.device.device, id)
                        .expect("a planned mesh is resident"),
                });
            }
            let descriptor_set = self.bindless.descriptor_set();
            let material_buffers = self.bindless.host_buffers();
            let cutout: Vec<bool> = draw_list
                .batches
                .iter()
                .map(|batch| self.bindless.material_cutout(batch.material_index))
                .collect();
            let mut records = vec![
                frame::InstanceData {
                    vertex_address: 0,
                    index_address: 0,
                    skin_address: 0,
                    material_index: 0,
                    index_offset: 0,
                    skin_base: skin::SKIN_NONE,
                    selected: 0,
                };
                self.draw_order.len()
            ];
            for (slot, &draw_index) in self.draw_order.iter().enumerate() {
                let draw = &draws[draw_index];
                let mesh = match draw.model {
                    scene::Model::Primitive(primitive) => primitives[primitive.kind() as usize],
                    scene::Model::Mesh(id) => self
                        .meshes
                        .draw_mesh(&self.device.device, id)
                        .expect("a planned mesh is resident"),
                };
                let material_index = self
                    .bindless
                    .material_index(MaterialId {
                        index: draw.material.index,
                        generation: draw.material.generation,
                    })
                    .unwrap_or(0);
                let skin_base = skin_draws
                    .get(slot)
                    .map_or(skin::SKIN_NONE, |draw| draw.base);
                let skin_address = if skin_base == skin::SKIN_NONE {
                    0
                } else {
                    mesh.skin_address
                };
                records[slot] = frame::InstanceData {
                    vertex_address: mesh.vertex_address,
                    index_address: mesh.index_address,
                    skin_address,
                    material_index,
                    index_offset: 0,
                    skin_base,
                    selected: u32::from(selection.contains(&draw.entity)),
                };
            }
            if scene.is_some() {
                self.frame.write_frame(
                    camera,
                    frame_extent,
                    &prepared,
                    self.current_msaa.as_raw(),
                    environment,
                    skybox_texture,
                );
                self.frame.write_instances(&records);
            }
            self.skin_draws = skin_draws;
            (meshes, descriptor_set, material_buffers, cutout)
        };
        let selection_active = !selection.is_empty();
        let drawn = if scene.is_some() {
            Some(FrameShaders {
                cull: self.shaders.compute("cull")?,
                shade: if self.current_msaa == vk::SampleCountFlags::TYPE_1 {
                    self.shaders.compute("shade")?
                } else {
                    self.shaders.compute("shade_msaa")?
                },
                visibility: self.shaders.pipeline("visibility", &[])?,
                visibility_skinned: self.shaders.pipeline("visibility_skinned", &[])?,
                visibility_cutout: self.shaders.pipeline("visibility_cutout", &[])?,
                visibility_cutout_skinned: self
                    .shaders
                    .pipeline("visibility_cutout_skinned", &[])?,
                shadow: self.shaders.pipeline("shadow", &[])?,
                shadow_skinned: self.shaders.pipeline("shadow_skinned", &[])?,
                silhouette: self.shaders.pipeline("silhouette", &[])?,
                silhouette_skinned: self.shaders.pipeline("silhouette_skinned", &[])?,
                shadow_cutout: self.shaders.pipeline("shadow_cutout", &[])?,
                shadow_cutout_skinned: self.shaders.pipeline("shadow_cutout_skinned", &[])?,
                bloom_down: self.shaders.pipeline("bloom_down", &[])?,
                bloom_up: self.shaders.pipeline("bloom_up", &[])?,
                post: self.shaders.pipeline("post", &[])?,
                fxaa: self.shaders.pipeline("fxaa", &[])?,
                particle: if self.particle_supported {
                    Some(particle::ParticleShaders::load(&mut self.shaders)?)
                } else {
                    None
                },
            })
        } else {
            None
        };
        let image_available = self.sync.image_available;
        let in_flight = self.sync.in_flight;
        let queue = self.device.graphics.handle;
        let offscreen = scene.as_ref().is_some_and(|scene| scene.offscreen);
        let upload = {
            let _span = profile::span!("upload", profile::COLOR_RENDER);
            if scene.is_some() {
                self.meshes.upload(
                    &self.instance.instance,
                    self.device.physical_device,
                    &self.device.device,
                )?
            } else {
                None
            }
        };
        let capture = if self.swapchain.transfer_src {
            tracy_gpu::CaptureSource::Swapchain
        } else if offscreen
            && self
                .viewport
                .as_ref()
                .is_some_and(|viewport| viewport.transfer_src)
        {
            tracy_gpu::CaptureSource::Scene
        } else {
            tracy_gpu::CaptureSource::None
        };
        let source_format = self.swapchain.format;

        let settings = self.settings.clone();
        if settings.grain_enabled {
            self.grain_time += 1.0 / 60.0;
        }
        let grain_time = self.grain_time;
        if scene.is_some() {
            let error_texture = self.error_texture();
            let fallback_texture = self.texture_index(error_texture)?;
            self.particles.prepare(particles, fallback_texture)?;
            if self.particles.is_active() {
                let depth_view = depth.map(|pass| pass.view).ok_or(Error::NoDepthFormat)?;
                self.particles.ensure_targets(frame_extent, depth_view)?;
            }
        } else {
            self.particles.deactivate();
        }
        let particle_msaa = self.current_msaa != vk::SampleCountFlags::TYPE_1;
        let ui_pipelines = if scene_ui.is_some() || screen_ui.is_some() {
            let encode_srgb = u32::from(!is_srgb_format(self.swapchain.format));
            let spec = [(0u32, encode_srgb)];
            Some(ui::UiPipelines {
                rect: self.shaders.pipeline("ui_rect", &spec)?,
                image: self.shaders.pipeline("ui_image", &spec)?,
            })
        } else {
            None
        };
        let scene_ui_extent = scene
            .as_ref()
            .map(|pass| [pass.extent.width, pass.extent.height])
            .unwrap_or([swapchain_extent.width, swapchain_extent.height]);
        let viewport_view = self.viewport.as_ref().map(|viewport| viewport.view());
        self.ui.prepare_frame(
            &mut self.bindless,
            scene_ui,
            screen_ui,
            scene_ui_extent,
            [swapchain_extent.width, swapchain_extent.height],
            viewport_view,
        )?;
        let targets = &mut self.frame;
        let recorded = {
            let _span = profile::span!("record", profile::COLOR_RENDER);
            self.commands.record(|device, command_buffer| {
                self.gpu.begin_commands(device, command_buffer);
                let mut uploads = profile::gpu_zone!(self.gpu, device, command_buffer, "uploads");
                self.bindless.record_upload(device, command_buffer);
                if let Some(upload) = upload.as_ref() {
                    meshes::record(device, command_buffer, upload);
                }
                self.gpu.end(&mut uploads, device, command_buffer);
                {
                    let mut ui_uploads =
                        profile::gpu_zone!(self.gpu, device, command_buffer, "ui.upload");
                    self.ui.record_uploads(device, command_buffer);
                    self.gpu.end(&mut ui_uploads, device, command_buffer);
                }
                record_material_visibility(device, command_buffer, &material_buffers);
                record_frame(
                    device,
                    command_buffer,
                    swapchain_image,
                    swapchain_view,
                    swapchain_extent,
                    swapchain_layout,
                    scene,
                    depth,
                    drawn,
                    descriptor_set,
                    targets,
                    &prepared,
                    &draw_list,
                    &cutout,
                    &meshes,
                    &mut push,
                    &settings,
                    frame_extent,
                    &mut self.particles,
                    particle_msaa,
                    selection_active,
                    &mut self.outline,
                    grain_time,
                    &mut self.gpu,
                    capture,
                    source_format,
                    &self.ui,
                    ui_pipelines,
                    overlay,
                )
            })
        };
        self.draw_list = draw_list;
        if recorded.is_ok() {
            self.bindless.finish_upload_deferred()?;
            if let Some(upload) = upload {
                self.meshes.finish(upload.staging);
            }
        }
        if recorded.is_err() {
            self.gpu.discard();
        }
        recorded?;
        self.bindless.flush();
        // The overlay rebinds the scene view before sampling it. The previous image can go now.
        self.retired_viewports.clear();

        {
            let _span = profile::span!("submit", profile::COLOR_RENDER);
            unsafe { self.device.device.reset_fences(&[in_flight])? };
            if let Err(err) = self
                .commands
                .submit_frame(queue, image_available, signal, in_flight)
            {
                self.gpu.discard();
                return Err(err);
            }
            self.gpu.mark_submitted();
        }
        self.bindless.arm_texture_inflight();
        self.swapchain.layouts[index] = vk::ImageLayout::PRESENT_SRC_KHR;
        if offscreen && let Some(viewport) = self.viewport.as_mut() {
            viewport.layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        }
        if draws_scene && let Some(depth) = self.depth.as_mut() {
            depth.layout = vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL;
        }

        let wait_semaphores = [signal];
        let swapchains = [self.swapchain.swapchain];
        let image_indices = [image_index];
        let present_info = vk::PresentInfoKHR::default()
            .wait_semaphores(&wait_semaphores)
            .swapchains(&swapchains)
            .image_indices(&image_indices);
        let present_suboptimal = {
            let _span = profile::span!("present", profile::COLOR_RENDER);
            match unsafe { self.swapchain.loader.queue_present(queue, &present_info) } {
                Ok(suboptimal) => suboptimal,
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    profile::frame_mark();
                    return Ok(DrawStatus::OutOfDate);
                }
                Err(err) => return Err(err.into()),
            }
        };

        profile::plot_batches(self.draw_list.batches.len() as f64);
        profile::plot_textures_resident(self.textures.resident_count() as f64);
        profile::plot_textures_inflight(f64::from(self.textures.inflight_count()));
        profile::plot_gpu_memory();
        profile::frame_mark();
        if suboptimal || present_suboptimal {
            Ok(DrawStatus::OutOfDate)
        } else {
            Ok(DrawStatus::Ok)
        }
    }

    pub fn device(&self) -> &ash::Device {
        &self.device.device
    }

    pub fn instance(&self) -> &ash::Instance {
        &self.instance.instance
    }

    pub fn color_format(&self) -> vk::Format {
        self.swapchain.format
    }

    pub fn ui_stats(&self) -> UiStats {
        self.ui.stats()
    }

    pub fn physical_device(&self) -> vk::PhysicalDevice {
        self.device.physical_device
    }

    pub fn graphics_queue_family(&self) -> u32 {
        self.device.graphics.family
    }

    pub fn graphics_queue(&self) -> vk::Queue {
        self.device.graphics.handle
    }

    /// Diagnostics of the most recently prepared frame's skin palettes.
    pub fn skin_diagnostics(&self) -> SkinDiagnostics {
        self.skin_diagnostics
    }

    fn ensure_viewport(&mut self, width: u32, height: u32) -> Result<(), Error> {
        let format = self.swapchain.format;
        let extent = vk::Extent2D { width, height };
        if self
            .viewport
            .as_ref()
            .is_some_and(|target| target.extent == extent && target.format == format)
        {
            return Ok(());
        }
        let next = viewport::ViewportTarget::create(
            &self.instance.instance,
            self.device.physical_device,
            &self.device.device,
            extent,
            format,
            true,
        )?;
        if let Some(previous) = self.viewport.replace(next) {
            self.retired_viewports.push(previous);
        }
        Ok(())
    }

    fn ensure_depth(&mut self, extent: vk::Extent2D) -> Result<(), Error> {
        if self
            .depth
            .as_ref()
            .is_some_and(|depth| depth.extent == extent && depth.samples == self.current_msaa)
        {
            return Ok(());
        }
        let format = self.shaders.depth_format();
        self.depth = create_depth(
            &self.instance.instance,
            self.device.physical_device,
            &self.device.device,
            extent,
            format,
            self.current_msaa,
        )?;
        Ok(())
    }

    fn wait_frame(&self) -> Result<(), Error> {
        unsafe {
            self.device
                .device
                .wait_for_fences(&[self.sync.in_flight], true, u64::MAX)?;
        }
        Ok(())
    }

    pub fn submit(
        &mut self,
        record: impl FnOnce(&ash::Device, vk::CommandBuffer) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.commands.submit(self.device.graphics.handle, record)
    }
}

#[derive(Clone, Copy)]
enum SceneKind {
    Swapchain,
    Viewport(ScenePass),
    None,
}

#[derive(Clone, Copy)]
struct FrameShaders {
    cull: shader::DrawBinding,
    shade: shader::DrawBinding,
    visibility: shader::DrawBinding,
    visibility_skinned: shader::DrawBinding,
    visibility_cutout: shader::DrawBinding,
    visibility_cutout_skinned: shader::DrawBinding,
    shadow: shader::DrawBinding,
    shadow_skinned: shader::DrawBinding,
    silhouette: shader::DrawBinding,
    silhouette_skinned: shader::DrawBinding,
    shadow_cutout: shader::DrawBinding,
    shadow_cutout_skinned: shader::DrawBinding,
    bloom_down: shader::DrawBinding,
    bloom_up: shader::DrawBinding,
    post: shader::DrawBinding,
    fxaa: shader::DrawBinding,
    particle: Option<particle::ParticleShaders>,
}

#[derive(Clone, Copy)]
struct ScenePass {
    image: vk::Image,
    view: vk::ImageView,
    fxaa_srgb_attachment: bool,
    layout: vk::ImageLayout,
    extent: vk::Extent2D,
    offscreen: bool,
}

fn is_srgb_format(format: vk::Format) -> bool {
    matches!(
        format,
        vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB
    )
}

#[derive(Clone, Copy)]
struct DepthPass {
    image: vk::Image,
    view: vk::ImageView,
    layout: vk::ImageLayout,
}

fn query_sample_support(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    depth_format: vk::Format,
) -> vk::SampleCountFlags {
    let limits = unsafe { instance.get_physical_device_properties(physical_device) }.limits;
    let mut mask = limits.framebuffer_color_sample_counts & limits.framebuffer_depth_sample_counts;
    mask &= format_sample_counts(
        instance,
        physical_device,
        vk::Format::R32G32_UINT,
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
    );
    mask &= format_sample_counts(
        instance,
        physical_device,
        depth_format,
        vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
    );
    mask | vk::SampleCountFlags::TYPE_1
}

fn format_sample_counts(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
) -> vk::SampleCountFlags {
    match unsafe {
        instance.get_physical_device_image_format_properties(
            physical_device,
            format,
            vk::ImageType::TYPE_2D,
            vk::ImageTiling::OPTIMAL,
            usage,
            vk::ImageCreateFlags::empty(),
        )
    } {
        Ok(properties) => properties.sample_counts,
        Err(_) => vk::SampleCountFlags::TYPE_1,
    }
}

fn create_depth(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    device: &ash::Device,
    extent: vk::Extent2D,
    format: vk::Format,
    samples: vk::SampleCountFlags,
) -> Result<Option<depth::DepthBuffer>, Error> {
    if extent.width == 0 || extent.height == 0 {
        return Ok(None);
    }
    depth::create(instance, physical_device, device, extent, format, samples).map(Some)
}

fn record_geometry_visibility(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    meshes: &[primitive::DrawMesh],
) {
    if meshes.is_empty() {
        return;
    }
    let mut buffers = Vec::with_capacity(meshes.len() * 2);
    for mesh in meshes.iter().filter(|mesh| mesh.host) {
        if !buffers.contains(&mesh.vertex) {
            buffers.push(mesh.vertex);
        }
        if !buffers.contains(&mesh.index) {
            buffers.push(mesh.index);
        }
    }
    if buffers.is_empty() {
        return;
    }
    let barriers: Vec<_> = buffers
        .iter()
        .map(|buffer| {
            vk::BufferMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::HOST)
                .src_access_mask(vk::AccessFlags2::HOST_WRITE)
                .dst_stage_mask(
                    vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT
                        | vk::PipelineStageFlags2::INDEX_INPUT
                        | vk::PipelineStageFlags2::COMPUTE_SHADER,
                )
                .dst_access_mask(
                    vk::AccessFlags2::VERTEX_ATTRIBUTE_READ
                        | vk::AccessFlags2::INDEX_READ
                        | vk::AccessFlags2::SHADER_READ,
                )
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .buffer(*buffer)
                .offset(0)
                .size(vk::WHOLE_SIZE)
        })
        .collect();
    let dependency = vk::DependencyInfo::default().buffer_memory_barriers(&barriers);
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
}

fn record_material_visibility(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    buffers: &[vk::Buffer],
) {
    let barriers: Vec<_> = buffers
        .iter()
        .map(|buffer| {
            vk::BufferMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::HOST)
                .src_access_mask(vk::AccessFlags2::HOST_WRITE)
                .dst_stage_mask(
                    vk::PipelineStageFlags2::VERTEX_SHADER
                        | vk::PipelineStageFlags2::FRAGMENT_SHADER
                        | vk::PipelineStageFlags2::COMPUTE_SHADER,
                )
                .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .buffer(*buffer)
                .offset(0)
                .size(vk::WHOLE_SIZE)
        })
        .collect();
    let dependency = vk::DependencyInfo::default().buffer_memory_barriers(&barriers);
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
}

fn instance_bounds(
    draws: &[scene::Draw],
    order: &[usize],
    meshes: &meshes::MeshCache,
    skin_draws: &[skin::SkinDraw],
) -> Vec<culling::Bounds> {
    order
        .iter()
        .enumerate()
        .map(|(slot, &index)| {
            let draw = &draws[index];
            let local = skin_draws
                .get(slot)
                .and_then(|skin| skin.bounds)
                .unwrap_or_else(|| match draw.model {
                    scene::Model::Primitive(primitive) => primitive::bounds(primitive),
                    scene::Model::Mesh(id) => {
                        meshes.bounds(id).unwrap_or_else(culling::Bounds::infinite)
                    }
                });
            culling::transform_bounds(local, draw.world)
        })
        .collect()
}

fn shadow_layer_culls(
    prepared: &lighting::PreparedLights,
) -> [culling::LayerCull; culling::SHADOW_LAYERS] {
    let mut layers = [culling::LayerCull::none(); culling::SHADOW_LAYERS];
    for light in prepared.lights.iter().take(prepared.count as usize) {
        if light.shadow_index < 0 {
            continue;
        }
        let index = light.shadow_index as usize;
        match light.light_type {
            material::LIGHT_DIRECTIONAL => {
                for cascade in 0..lighting::CASCADE_COUNT {
                    layers[cascade].matrix = Some(prepared.csm[cascade]);
                }
            }
            material::LIGHT_SPOT => {
                if index < lighting::SPOT_CAPACITY {
                    layers[lighting::CASCADE_COUNT + index].matrix = Some(prepared.spots[index]);
                }
            }
            material::LIGHT_POINT => {
                if index < lighting::POINT_CAPACITY {
                    let position = glam::Vec3::from(light.position);
                    for face in 0..6 {
                        let slot =
                            lighting::CASCADE_COUNT + lighting::SPOT_CAPACITY + index * 6 + face;
                        layers[slot].matrix = Some(prepared.point_faces[index * 6 + face]);
                        layers[slot].sphere = Some((position, light.range));
                    }
                }
            }
            _ => {}
        }
    }
    layers
}

fn list_range<'a>(
    list: &'a instances::DrawList,
    cutout: &'a [bool],
    meshes: &'a [primitive::DrawMesh],
    index: usize,
) -> (
    &'a [instances::Batch],
    &'a [bool],
    &'a [primitive::DrawMesh],
) {
    let Some(range) = list.ranges.get(index) else {
        return (&[], &[], &[]);
    };
    let start = range.start as usize;
    let end = range.end as usize;
    if start > end || end > list.batches.len() || end > cutout.len() || end > meshes.len() {
        return (&[], &[], &[]);
    }
    (
        &list.batches[start..end],
        &cutout[start..end],
        &meshes[start..end],
    )
}

fn record_frame(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    swapchain_image: vk::Image,
    swapchain_view: vk::ImageView,
    swapchain_extent: vk::Extent2D,
    swapchain_layout: vk::ImageLayout,
    scene: Option<ScenePass>,
    depth: Option<DepthPass>,
    drawn: Option<FrameShaders>,
    descriptor_set: vk::DescriptorSet,
    targets: &mut frame::FrameTargets,
    prepared: &lighting::PreparedLights,
    list: &instances::DrawList,
    cutout: &[bool],
    meshes: &[primitive::DrawMesh],
    frame: &mut material::FramePush,
    settings: &RenderSettings,
    extent: vk::Extent2D,
    particles: &mut particle::Particles,
    particle_msaa: bool,
    selection_active: bool,
    outline: &Outline,
    grain_time: f32,
    gpu: &mut tracy_gpu::GpuProfiler,
    capture: tracy_gpu::CaptureSource,
    source_format: vk::Format,
    ui: &ui::UiRenderer,
    ui_pipelines: Option<ui::UiPipelines>,
    overlay: impl FnOnce(Overlay<'_>) -> Result<(), Error>,
) -> Result<(), Error> {
    let color_range = color_range();
    let scene_ui = ui.scene_pass();
    let screen_ui = ui.screen_pass();
    if let Some(scene) = scene {
        let Some(depth) = depth else {
            return Err(Error::NoDepthFormat);
        };
        let Some(drawn) = drawn else {
            return Err(Error::UnknownShader("shade".to_string()));
        };
        record_passes(
            device,
            command_buffer,
            scene,
            depth,
            drawn,
            descriptor_set,
            targets,
            prepared,
            list,
            cutout,
            meshes,
            frame,
            settings,
            extent,
            particles,
            particle_msaa,
            selection_active,
            outline,
            grain_time,
            gpu,
        )?;
        let mut scene_layout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        if capture == tracy_gpu::CaptureSource::Scene
            && gpu.record_capture(
                device,
                command_buffer,
                scene.image,
                scene.extent,
                source_format,
                scene_layout,
            )
        {
            scene_layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        }
        if let (Some(pass), Some(pipelines)) = (scene_ui, ui_pipelines) {
            let (src_stage, src_access) = if scene_layout == vk::ImageLayout::TRANSFER_SRC_OPTIMAL {
                (
                    vk::PipelineStageFlags2::BLIT,
                    vk::AccessFlags2::TRANSFER_READ,
                )
            } else {
                (
                    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                    vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                )
            };
            let to_ui = image_barrier(
                scene.image,
                color_range,
                src_stage,
                src_access,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                scene_layout,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            );
            cmd_barriers(device, command_buffer, &[to_ui]);
            scene_layout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
            let mut ui_zone = profile::gpu_zone!(gpu, device, command_buffer, "ui.scene");
            ui.record_pass(
                device,
                command_buffer,
                pass,
                scene.view,
                scene.extent,
                pipelines,
            );
            gpu.end(&mut ui_zone, device, command_buffer);
        }
        if scene.offscreen {
            let (src_stage, src_access) = if scene_layout == vk::ImageLayout::TRANSFER_SRC_OPTIMAL {
                (
                    vk::PipelineStageFlags2::BLIT,
                    vk::AccessFlags2::TRANSFER_READ,
                )
            } else {
                (
                    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                    vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                )
            };
            let to_sample = image_barrier(
                scene.image,
                color_range,
                src_stage,
                src_access,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
                scene_layout,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            let to_overlay =
                swapchain_color_barrier(swapchain_image, color_range, swapchain_layout);
            cmd_barriers(device, command_buffer, &[to_sample, to_overlay]);
        } else {
            let between = image_barrier(
                swapchain_image,
                color_range,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            );
            cmd_barriers(device, command_buffer, &[between]);
        }
    } else {
        cmd_barriers(
            device,
            command_buffer,
            &[swapchain_color_barrier(
                swapchain_image,
                color_range,
                swapchain_layout,
            )],
        );
    }

    let screen_ui_ran = if let (Some(pass), Some(pipelines)) = (screen_ui, ui_pipelines) {
        let mut ui_zone = profile::gpu_zone!(gpu, device, command_buffer, "ui.screen");
        ui.record_pass(
            device,
            command_buffer,
            pass,
            swapchain_view,
            swapchain_extent,
            pipelines,
        );
        gpu.end(&mut ui_zone, device, command_buffer);
        let between = image_barrier(
            swapchain_image,
            color_range,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        );
        cmd_barriers(device, command_buffer, &[between]);
        true
    } else {
        false
    };

    let offscreen = scene.is_some_and(|scene| scene.offscreen);
    let mut overlay_zone = profile::gpu_zone!(gpu, device, command_buffer, "overlay");
    let painted = overlay(Overlay {
        device,
        command_buffer,
        color_view: swapchain_view,
        extent: swapchain_extent,
        load_op: if screen_ui_ran {
            vk::AttachmentLoadOp::LOAD
        } else if offscreen || scene.is_none() {
            vk::AttachmentLoadOp::CLEAR
        } else {
            vk::AttachmentLoadOp::LOAD
        },
        scene_view: scene
            .filter(|scene| scene.offscreen)
            .map(|scene| scene.view),
    });
    gpu.end(&mut overlay_zone, device, command_buffer);
    painted?;

    let mut present_layout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
    let mut present_stage = vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT;
    let mut present_access = vk::AccessFlags2::COLOR_ATTACHMENT_WRITE;
    if capture == tracy_gpu::CaptureSource::Swapchain
        && gpu.record_capture(
            device,
            command_buffer,
            swapchain_image,
            swapchain_extent,
            source_format,
            present_layout,
        )
    {
        present_layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        present_stage = vk::PipelineStageFlags2::BLIT;
        present_access = vk::AccessFlags2::TRANSFER_READ;
    }
    let to_present = image_barrier(
        swapchain_image,
        color_range,
        present_stage,
        present_access,
        vk::PipelineStageFlags2::NONE,
        vk::AccessFlags2::NONE,
        present_layout,
        vk::ImageLayout::PRESENT_SRC_KHR,
    );
    cmd_barriers(device, command_buffer, &[to_present]);
    Ok(())
}

fn record_passes(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    scene: ScenePass,
    depth: DepthPass,
    drawn: FrameShaders,
    descriptor_set: vk::DescriptorSet,
    targets: &mut frame::FrameTargets,
    prepared: &lighting::PreparedLights,
    list: &instances::DrawList,
    cutout: &[bool],
    meshes: &[primitive::DrawMesh],
    frame: &mut material::FramePush,
    settings: &RenderSettings,
    extent: vk::Extent2D,
    particles: &mut particle::Particles,
    particle_msaa: bool,
    selection_active: bool,
    outline: &Outline,
    grain_time: f32,
    gpu: &mut tracy_gpu::GpuProfiler,
) -> Result<(), Error> {
    record_geometry_visibility(device, command_buffer, meshes);
    let mut host = Vec::new();
    host.push(targets.frame_buffer());
    host.push(targets.instance_buffer());
    record_material_visibility(device, command_buffer, &host);
    let mut shadows = profile::gpu_zone!(gpu, device, command_buffer, "shadows");
    record_shadows(
        device,
        command_buffer,
        targets,
        prepared,
        drawn,
        descriptor_set,
        list,
        cutout,
        meshes,
        frame,
    );
    gpu.end(&mut shadows, device, command_buffer);
    let mut visibility = profile::gpu_zone!(gpu, device, command_buffer, "visibility");
    record_visibility(
        device,
        command_buffer,
        scene.extent,
        depth,
        targets,
        drawn,
        descriptor_set,
        list,
        cutout,
        meshes,
        frame,
    );
    gpu.end(&mut visibility, device, command_buffer);
    let mut shade = profile::gpu_zone!(gpu, device, command_buffer, "shade");
    record_shade(
        device,
        command_buffer,
        scene.extent,
        targets,
        drawn,
        descriptor_set,
    );
    gpu.end(&mut shade, device, command_buffer);
    if selection_active {
        let mut silhouette = profile::gpu_zone!(gpu, device, command_buffer, "silhouette");
        record_silhouette(
            device,
            command_buffer,
            scene.extent,
            targets,
            drawn,
            descriptor_set,
            list,
            cutout,
            meshes,
            frame,
        );
        gpu.end(&mut silhouette, device, command_buffer);
    }
    record_particles(
        device,
        command_buffer,
        particles,
        drawn,
        targets,
        descriptor_set,
        extent,
        if particle_msaa {
            vk::SampleCountFlags::TYPE_4
        } else {
            vk::SampleCountFlags::TYPE_1
        },
        gpu,
    );
    let mut bloom = profile::gpu_zone!(gpu, device, command_buffer, "bloom");
    let bloomed = record_bloom(
        device,
        command_buffer,
        scene,
        targets,
        drawn,
        settings,
        extent,
        outline,
        grain_time,
    );
    gpu.end(&mut bloom, device, command_buffer);
    bloomed
}

fn record_shadows(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    targets: &mut frame::FrameTargets,
    prepared: &lighting::PreparedLights,
    drawn: FrameShaders,
    descriptor_set: vk::DescriptorSet,
    list: &instances::DrawList,
    cutout: &[bool],
    meshes: &[primitive::DrawMesh],
    frame: &mut material::FramePush,
) {
    let mut csm_active = [false; lighting::CASCADE_COUNT];
    let mut spot_active = [false; lighting::SPOT_CAPACITY];
    let mut point_active = [false; lighting::POINT_CAPACITY * 6];
    for light in prepared.lights.iter().take(prepared.count as usize) {
        if light.shadow_index < 0 {
            continue;
        }
        let index = light.shadow_index as usize;
        match light.light_type {
            material::LIGHT_DIRECTIONAL => csm_active.fill(true),
            material::LIGHT_SPOT if index < lighting::SPOT_CAPACITY => spot_active[index] = true,
            material::LIGHT_POINT if index < lighting::POINT_CAPACITY => {
                point_active[index * 6..index * 6 + 6].fill(true);
            }
            _ => {}
        }
    }
    let csm_used = csm_active.contains(&true);
    let spot_used = spot_active.contains(&true);
    let point_used = point_active.contains(&true);
    if !csm_used && !spot_used && !point_used {
        return;
    }
    let (csm_image, csm_layers, csm_layout) = targets.csm_target();
    let (spot_image, spot_layers, spot_layout) = targets.spot_target();
    let (point_image, point_layers, point_layout) = targets.point_target();
    let csm_count = csm_layers.len() as u32;
    let spot_count = spot_layers.len() as u32;
    let point_count = point_layers.len() as u32;
    let to_depth = |image, layers: u32, layout| {
        let (stage, access) = depth_source(layout);
        image_barrier(
            image,
            depth_range_layers(layers),
            stage,
            access,
            vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
                | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
            layout,
            vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
        )
    };
    let mut to_attachment = Vec::with_capacity(3);
    if csm_used {
        to_attachment.push(to_depth(csm_image, csm_count, csm_layout));
    }
    if spot_used {
        to_attachment.push(to_depth(spot_image, spot_count, spot_layout));
    }
    if point_used {
        to_attachment.push(to_depth(point_image, point_count, point_layout));
    }
    cmd_barriers(device, command_buffer, &to_attachment);
    let frame_set = targets.descriptor_set();
    let mut draw_layer = |view: vk::ImageView, extent: u32, matrix: u32, ordinal: usize| {
        frame.pad2 = matrix;
        let attachment = vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 1.0,
                    stencil: 0,
                },
            });
        let rendering = vk::RenderingInfo::default()
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: vk::Extent2D {
                    width: extent,
                    height: extent,
                },
            })
            .layer_count(1)
            .depth_attachment(&attachment);
        unsafe { device.cmd_begin_rendering(command_buffer, &rendering) };
        let (layer_batches, layer_cutout, layer_meshes) =
            list_range(list, cutout, meshes, 1 + ordinal);
        if !layer_batches.is_empty() {
            draw_geometry(
                device,
                command_buffer,
                GeometrySet {
                    opaque: drawn.shadow,
                    opaque_skinned: drawn.shadow_skinned,
                    cutout: drawn.shadow_cutout,
                    cutout_skinned: drawn.shadow_cutout_skinned,
                },
                descriptor_set,
                frame_set,
                layer_batches,
                layer_cutout,
                layer_meshes,
                frame,
                vk::Extent2D {
                    width: extent,
                    height: extent,
                },
                true,
            );
        }
        unsafe { device.cmd_end_rendering(command_buffer) };
    };
    for (layer, &active) in csm_active.iter().enumerate() {
        if active {
            draw_layer(
                csm_layers[layer],
                lighting::CSM_SIZE as u32,
                layer as u32,
                layer,
            );
        }
    }
    for (layer, &active) in spot_active.iter().enumerate() {
        if active {
            let ordinal = lighting::CASCADE_COUNT + layer;
            draw_layer(
                spot_layers[layer],
                lighting::SPOT_SIZE as u32,
                ordinal as u32,
                ordinal,
            );
        }
    }
    for (layer, &active) in point_active.iter().enumerate() {
        if active {
            let ordinal = lighting::CASCADE_COUNT + lighting::SPOT_CAPACITY + layer;
            draw_layer(
                point_layers[layer],
                lighting::POINT_SIZE as u32,
                ordinal as u32,
                ordinal,
            );
        }
    }
    let to_sample = |image, layers: u32| {
        image_barrier(
            image,
            depth_range_layers(layers),
            vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
            vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL,
        )
    };
    let mut to_sample_barriers = Vec::with_capacity(3);
    if csm_used {
        to_sample_barriers.push(to_sample(csm_image, csm_count));
    }
    if spot_used {
        to_sample_barriers.push(to_sample(spot_image, spot_count));
    }
    if point_used {
        to_sample_barriers.push(to_sample(point_image, point_count));
    }
    cmd_barriers(device, command_buffer, &to_sample_barriers);
    if csm_used {
        targets.set_csm_layout(vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL);
    }
    if spot_used {
        targets.set_spot_layout(vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL);
    }
    if point_used {
        targets.set_point_layout(vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL);
    }
}

fn record_visibility(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    extent: vk::Extent2D,
    depth: DepthPass,
    targets: &mut frame::FrameTargets,
    drawn: FrameShaders,
    descriptor_set: vk::DescriptorSet,
    list: &instances::DrawList,
    cutout: &[bool],
    meshes: &[primitive::DrawMesh],
    frame: &mut material::FramePush,
) {
    let (image, view, layout, _) = targets.visibility();
    let (src_stage, src_access) = if layout == vk::ImageLayout::UNDEFINED {
        (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE)
    } else {
        (
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        )
    };
    let to_color = image_barrier(
        image,
        color_range(),
        src_stage,
        src_access,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        layout,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    );
    let (depth_stage, depth_access) = depth_source(depth.layout);
    let to_depth = image_barrier(
        depth.image,
        depth_range(),
        depth_stage,
        depth_access,
        vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
        vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
            | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
        depth.layout,
        vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
    );
    cmd_barriers(device, command_buffer, &[to_color, to_depth]);
    let color = vk::RenderingAttachmentInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue {
                uint32: [u32::MAX, u32::MAX, 0, 0],
            },
        });
    let depth_attachment = vk::RenderingAttachmentInfo::default()
        .image_view(depth.view)
        .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            depth_stencil: vk::ClearDepthStencilValue {
                depth: 1.0,
                stencil: 0,
            },
        });
    let rendering = vk::RenderingInfo::default()
        .render_area(vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent,
        })
        .layer_count(1)
        .color_attachments(std::slice::from_ref(&color))
        .depth_attachment(&depth_attachment);
    unsafe { device.cmd_begin_rendering(command_buffer, &rendering) };
    let (visible, visible_cutout, visible_meshes) = list_range(list, cutout, meshes, 0);
    if !visible.is_empty() {
        draw_geometry(
            device,
            command_buffer,
            GeometrySet {
                opaque: drawn.visibility,
                opaque_skinned: drawn.visibility_skinned,
                cutout: drawn.visibility_cutout,
                cutout_skinned: drawn.visibility_cutout_skinned,
            },
            descriptor_set,
            targets.descriptor_set(),
            visible,
            visible_cutout,
            visible_meshes,
            frame,
            extent,
            true,
        );
    }
    unsafe { device.cmd_end_rendering(command_buffer) };
    let to_read = image_barrier(
        image,
        color_range(),
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::SHADER_SAMPLED_READ,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
    );
    let depth_done = image_barrier(
        depth.image,
        depth_range(),
        vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
        vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::SHADER_SAMPLED_READ,
        vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL,
    );
    cmd_barriers(device, command_buffer, &[to_read, depth_done]);
    targets.set_visibility_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
}

fn record_shade(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    extent: vk::Extent2D,
    targets: &mut frame::FrameTargets,
    drawn: FrameShaders,
    descriptor_set: vk::DescriptorSet,
) {
    let (gx, gy, gz) = targets.grid;
    let clusters = targets.cluster_buffers();
    let cluster_barriers = clusters.map(|buffer| {
        vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(buffer)
            .offset(0)
            .size(vk::WHOLE_SIZE)
    });
    unsafe {
        device.cmd_bind_pipeline(
            command_buffer,
            vk::PipelineBindPoint::COMPUTE,
            drawn.cull.pipeline,
        );
        device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::COMPUTE,
            drawn.cull.layout,
            0,
            &[descriptor_set, targets.descriptor_set()],
            &[],
        );
        device.cmd_dispatch(command_buffer, gx.div_ceil(8), gy.div_ceil(8), gz);
        let dependency = vk::DependencyInfo::default().buffer_memory_barriers(&cluster_barriers);
        device.cmd_pipeline_barrier2(command_buffer, &dependency);
    }
    let (image, _, layout) = targets.hdr();
    let (src_stage, src_access) = if layout == vk::ImageLayout::UNDEFINED {
        (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE)
    } else {
        (
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        )
    };
    let to_clear = image_barrier(
        image,
        color_range(),
        src_stage,
        src_access,
        vk::PipelineStageFlags2::TRANSFER,
        vk::AccessFlags2::TRANSFER_WRITE,
        layout,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
    );
    cmd_barriers(device, command_buffer, &[to_clear]);
    unsafe {
        device.cmd_clear_color_image(
            command_buffer,
            image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &vk::ClearColorValue {
                float32: [0.02, 0.02, 0.02, 1.0],
            },
            &[color_range()],
        );
    }
    let to_general = image_barrier(
        image,
        color_range(),
        vk::PipelineStageFlags2::TRANSFER,
        vk::AccessFlags2::TRANSFER_WRITE,
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::SHADER_STORAGE_WRITE,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::ImageLayout::GENERAL,
    );
    cmd_barriers(device, command_buffer, &[to_general]);
    unsafe {
        device.cmd_bind_pipeline(
            command_buffer,
            vk::PipelineBindPoint::COMPUTE,
            drawn.shade.pipeline,
        );
        device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::COMPUTE,
            drawn.shade.layout,
            0,
            &[descriptor_set, targets.descriptor_set()],
            &[],
        );
        device.cmd_dispatch(
            command_buffer,
            extent.width.div_ceil(8),
            extent.height.div_ceil(8),
            1,
        );
    }
    let to_sample = image_barrier(
        image,
        color_range(),
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::SHADER_STORAGE_WRITE,
        vk::PipelineStageFlags2::FRAGMENT_SHADER,
        vk::AccessFlags2::SHADER_SAMPLED_READ,
        vk::ImageLayout::GENERAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
    );
    cmd_barriers(device, command_buffer, &[to_sample]);
    targets.set_hdr_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
}

fn record_silhouette(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    extent: vk::Extent2D,
    targets: &mut frame::FrameTargets,
    drawn: FrameShaders,
    descriptor_set: vk::DescriptorSet,
    list: &instances::DrawList,
    cutout: &[bool],
    meshes: &[primitive::DrawMesh],
    frame: &mut material::FramePush,
) {
    let (image, view, layout) = targets.hdr();
    let (src_stage, src_access) = color_source(layout);
    let to_attachment = image_barrier(
        image,
        color_range(),
        src_stage,
        src_access,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        layout,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    );
    cmd_barriers(device, command_buffer, &[to_attachment]);
    targets.set_hdr_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
    let color = vk::RenderingAttachmentInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::LOAD)
        .store_op(vk::AttachmentStoreOp::STORE);
    let rendering = vk::RenderingInfo::default()
        .render_area(vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent,
        })
        .layer_count(1)
        .color_attachments(std::slice::from_ref(&color));
    unsafe { device.cmd_begin_rendering(command_buffer, &rendering) };
    let (visible, visible_cutout, visible_meshes) = list_range(list, cutout, meshes, 0);
    if !visible.is_empty() {
        draw_geometry(
            device,
            command_buffer,
            GeometrySet::single(drawn.silhouette, drawn.silhouette_skinned),
            descriptor_set,
            targets.descriptor_set(),
            visible,
            visible_cutout,
            visible_meshes,
            frame,
            extent,
            false,
        );
    }
    unsafe { device.cmd_end_rendering(command_buffer) };
    let to_sample = image_barrier(
        image,
        color_range(),
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        vk::PipelineStageFlags2::FRAGMENT_SHADER,
        vk::AccessFlags2::SHADER_SAMPLED_READ,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
    );
    cmd_barriers(device, command_buffer, &[to_sample]);
    targets.set_hdr_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn record_particles(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    particles: &mut particle::Particles,
    drawn: FrameShaders,
    targets: &mut frame::FrameTargets,
    bindless_set: vk::DescriptorSet,
    extent: vk::Extent2D,
    msaa_samples: vk::SampleCountFlags,
    gpu: &mut tracy_gpu::GpuProfiler,
) {
    if !particles.is_active() {
        return;
    }
    let Some(particle_shaders) = drawn.particle else {
        return;
    };
    let frame_set = targets.descriptor_set();
    particles.record_compute(
        device,
        command_buffer,
        &particle_shaders,
        bindless_set,
        frame_set,
        gpu,
    );
    let mut render_zone = profile::gpu_zone!(gpu, device, command_buffer, "particles.gpu.render");
    particles.record_depth_resolve(
        device,
        command_buffer,
        &particle_shaders,
        bindless_set,
        frame_set,
        msaa_samples,
        extent,
    );
    let (hdr_image, hdr_view, hdr_layout) = targets.hdr();
    let (src_stage, src_access) = if hdr_layout == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
        (
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        )
    } else {
        (
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::NONE,
        )
    };
    let to_attachment = image_barrier(
        hdr_image,
        color_range(),
        src_stage,
        src_access,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        hdr_layout,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    );
    cmd_barriers(device, command_buffer, &[to_attachment]);
    targets.set_hdr_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
    particles.record_draw(
        device,
        command_buffer,
        &particle_shaders,
        bindless_set,
        frame_set,
        hdr_view,
        extent,
    );
    let to_sample = image_barrier(
        hdr_image,
        color_range(),
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        vk::PipelineStageFlags2::FRAGMENT_SHADER,
        vk::AccessFlags2::SHADER_SAMPLED_READ,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
    );
    cmd_barriers(device, command_buffer, &[to_sample]);
    targets.set_hdr_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
    gpu.end(&mut render_zone, device, command_buffer);
}

fn record_bloom(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    scene: ScenePass,
    targets: &mut frame::FrameTargets,
    drawn: FrameShaders,
    settings: &RenderSettings,
    extent: vk::Extent2D,
    outline: &Outline,
    grain_time: f32,
) -> Result<(), Error> {
    // `post` skips sampling the bloom texture when the intensity is zero, so the whole chain can be skipped.
    if settings.bloom_enabled {
        let mips = targets.bloom_views().len();
        for index in 0..mips {
            let source_extent = if index == 0 {
                scene.extent
            } else {
                targets.bloom_extent(index - 1)
            };
            let dest = targets.bloom_extent(index);
            let layout = targets.bloom_layout(index);
            transition_mip(
                device,
                command_buffer,
                targets.bloom_image(),
                index as u32,
                layout,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            );
            targets.set_bloom_layout(index, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
            let mut push = bloom_push(source_extent, index == 0, settings, grain_time);
            draw_fullscreen(
                device,
                command_buffer,
                drawn.bloom_down,
                targets.down_set(index),
                dest,
                &mut push,
                targets.bloom_views()[index],
                vk::AttachmentLoadOp::DONT_CARE,
            )?;
            transition_mip(
                device,
                command_buffer,
                targets.bloom_image(),
                index as u32,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            targets.set_bloom_layout(index, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        }
        if mips > 1 {
            for index in (0..mips - 1).rev() {
                let source = targets.bloom_extent(index + 1);
                let dest = targets.bloom_extent(index);
                transition_mip(
                    device,
                    command_buffer,
                    targets.bloom_image(),
                    index as u32,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                );
                targets.set_bloom_layout(index, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
                let mut push = bloom_push(source, false, settings, grain_time);
                draw_fullscreen(
                    device,
                    command_buffer,
                    drawn.bloom_up,
                    targets.up_set(index),
                    dest,
                    &mut push,
                    targets.bloom_views()[index],
                    vk::AttachmentLoadOp::LOAD,
                )?;
                transition_mip(
                    device,
                    command_buffer,
                    targets.bloom_image(),
                    index as u32,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                );
                targets.set_bloom_layout(index, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
            }
        }
    }
    let mut push = bloom_push(scene.extent, false, settings, grain_time);
    push.flags = settings.post_flags();
    set_outline(&mut push, settings, extent, outline);
    if settings.fxaa_enabled {
        let (ldr_image, ldr_view, _, ldr_layout) = targets.ldr();
        let (src_stage, src_access) = color_source(ldr_layout);
        let to_ldr = image_barrier(
            ldr_image,
            color_range(),
            src_stage,
            src_access,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            ldr_layout,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        );
        cmd_barriers(device, command_buffer, &[to_ldr]);
        draw_fullscreen(
            device,
            command_buffer,
            drawn.post,
            targets.post_set(),
            scene.extent,
            &mut push,
            ldr_view,
            vk::AttachmentLoadOp::CLEAR,
        )?;
        let to_sample = image_barrier(
            ldr_image,
            color_range(),
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        );
        cmd_barriers(device, command_buffer, &[to_sample]);
        targets.set_ldr_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
    }
    let (src_stage, src_access) = color_source(scene.layout);
    let to_color = image_barrier(
        scene.image,
        color_range(),
        src_stage,
        src_access,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        scene.layout,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    );
    cmd_barriers(device, command_buffer, &[to_color]);
    if settings.fxaa_enabled {
        let mut fxaa_push = bloom_push(scene.extent, false, settings, grain_time);
        if scene.fxaa_srgb_attachment {
            fxaa_push.flags |= 8;
        }
        draw_fullscreen(
            device,
            command_buffer,
            drawn.fxaa,
            targets.fxaa_set(),
            scene.extent,
            &mut fxaa_push,
            scene.view,
            vk::AttachmentLoadOp::CLEAR,
        )?;
    } else {
        draw_fullscreen(
            device,
            command_buffer,
            drawn.post,
            targets.post_set(),
            scene.extent,
            &mut push,
            scene.view,
            vk::AttachmentLoadOp::CLEAR,
        )?;
    }
    Ok(())
}

fn set_outline(
    push: &mut frame::BloomPush,
    settings: &RenderSettings,
    extent: vk::Extent2D,
    outline: &Outline,
) {
    push.flags |= settings.outline_flags(outline.width);
    push.outline_color = outline.color;
    push.outline_extent = [extent.width.max(1), extent.height.max(1)];
    push.outline_width = outline.width;
}

fn bloom_push(
    extent: vk::Extent2D,
    first: bool,
    settings: &RenderSettings,
    grain_time: f32,
) -> frame::BloomPush {
    frame::BloomPush {
        texel: [
            1.0 / extent.width.max(1) as f32,
            1.0 / extent.height.max(1) as f32,
        ],
        threshold: settings.bloom_threshold,
        knee: settings.bloom_knee,
        first: u32::from(first),
        radius: settings.bloom_radius,
        exposure: settings.exposure,
        contrast: settings.contrast,
        saturation: settings.saturation,
        bloom_intensity: settings.effective_bloom_intensity(),
        vignette_intensity: settings.vignette_intensity,
        vignette_radius: settings.vignette_radius,
        vignette_smoothness: settings.vignette_smoothness,
        grain_intensity: settings.grain_intensity,
        grain_time,
        tonemap_mode: settings.tonemap.as_u32(),
        flags: settings.flags(),
        outline_color: [0.0; 4],
        outline_extent: [extent.width.max(1), extent.height.max(1)],
        outline_width: 0,
    }
}

fn transition_mip(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    image: vk::Image,
    mip: u32,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
) {
    let (src_stage, src_access) = if old == vk::ImageLayout::UNDEFINED {
        (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE)
    } else if old == vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL {
        (
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        )
    } else {
        (
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        )
    };
    let (dst_stage, dst_access) = if new == vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL {
        (
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        )
    } else {
        (
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        )
    };
    let range = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: mip,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    };
    cmd_barriers(
        device,
        command_buffer,
        &[image_barrier(
            image, range, src_stage, src_access, dst_stage, dst_access, old, new,
        )],
    );
}

fn draw_fullscreen(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    drawn: shader::DrawBinding,
    set: vk::DescriptorSet,
    extent: vk::Extent2D,
    push: &frame::BloomPush,
    view: vk::ImageView,
    load: vk::AttachmentLoadOp,
) -> Result<(), Error> {
    let bytes = unsafe {
        std::slice::from_raw_parts(
            (push as *const frame::BloomPush).cast::<u8>(),
            std::mem::size_of::<frame::BloomPush>(),
        )
    };
    let attachment = vk::RenderingAttachmentInfo::default()
        .image_view(view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(load)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue {
                float32: [0.0, 0.0, 0.0, 1.0],
            },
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
        device.cmd_bind_pipeline(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            drawn.pipeline,
        );
        device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            drawn.layout,
            0,
            &[set],
            &[],
        );
        device.cmd_push_constants(
            command_buffer,
            drawn.layout,
            drawn.push_stages,
            drawn.push_offset,
            bytes,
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
        device.cmd_draw(command_buffer, 3, 1, 0, 0);
        device.cmd_end_rendering(command_buffer);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct GeometrySet {
    opaque: shader::DrawBinding,
    opaque_skinned: shader::DrawBinding,
    cutout: shader::DrawBinding,
    cutout_skinned: shader::DrawBinding,
}

impl GeometrySet {
    fn single(opaque: shader::DrawBinding, opaque_skinned: shader::DrawBinding) -> Self {
        Self {
            opaque,
            opaque_skinned,
            cutout: opaque,
            cutout_skinned: opaque_skinned,
        }
    }

    fn pick(&self, cutout: bool, skinned: bool) -> shader::DrawBinding {
        match (cutout, skinned) {
            (false, false) => self.opaque,
            (false, true) => self.opaque_skinned,
            (true, false) => self.cutout,
            (true, true) => self.cutout_skinned,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_geometry(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    geometry: GeometrySet,
    bindless: vk::DescriptorSet,
    frame_set: vk::DescriptorSet,
    batches: &[instances::Batch],
    cutout: &[bool],
    meshes: &[primitive::DrawMesh],
    frame: &mut material::FramePush,
    extent: vk::Extent2D,
    split: bool,
) {
    let bytes = unsafe {
        std::slice::from_raw_parts(
            (frame as *const material::FramePush).cast::<u8>(),
            std::mem::size_of::<material::FramePush>(),
        )
    };
    let opaque = geometry.opaque;
    unsafe {
        device.cmd_bind_pipeline(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            opaque.pipeline,
        );
        device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            opaque.layout,
            0,
            &[bindless, frame_set],
            &[],
        );
        device.cmd_push_constants(
            command_buffer,
            opaque.layout,
            opaque.push_stages,
            opaque.push_offset,
            bytes,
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
    }
    let mut bound = (false, false);
    for (index, batch) in batches.iter().enumerate() {
        let mesh = meshes[index];
        let is_cutout = split && cutout.get(index).copied().unwrap_or(false);
        let key = (is_cutout, mesh.skinned);
        if key != bound {
            let pipeline = geometry.pick(key.0, key.1);
            unsafe {
                device.cmd_bind_pipeline(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.pipeline,
                )
            };
            bound = key;
        }
        frame.material_index = batch.material_index;
        frame.instance_base = batch.begin;
        let tail = unsafe {
            std::slice::from_raw_parts((&frame.material_index as *const u32).cast::<u8>(), 8)
        };
        unsafe {
            if mesh.skinned {
                device.cmd_bind_vertex_buffers(
                    command_buffer,
                    0,
                    &[mesh.vertex, mesh.skin],
                    &[mesh.vertex_offset, mesh.skin_offset],
                );
            } else {
                device.cmd_bind_vertex_buffers(
                    command_buffer,
                    0,
                    &[mesh.vertex],
                    &[mesh.vertex_offset],
                );
            }
            device.cmd_bind_index_buffer(
                command_buffer,
                mesh.index,
                mesh.index_offset,
                vk::IndexType::UINT32,
            );
            device.cmd_push_constants(
                command_buffer,
                opaque.layout,
                opaque.push_stages,
                opaque.push_offset + 64,
                tail,
            );
            device.cmd_draw_indexed(command_buffer, batch.index_count, batch.count, 0, 0, 0);
        }
    }
}

fn depth_range_layers(layers: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::DEPTH,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: layers,
    }
}

fn swapchain_color_barrier(
    image: vk::Image,
    range: vk::ImageSubresourceRange,
    layout: vk::ImageLayout,
) -> vk::ImageMemoryBarrier2<'static> {
    let (src_stage, src_access) = color_source(layout);
    image_barrier(
        image,
        range,
        src_stage,
        src_access,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        layout,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
    )
}

fn color_source(layout: vk::ImageLayout) -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
    if layout == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
        (
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        )
    } else {
        (
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::NONE,
        )
    }
}

fn depth_source(layout: vk::ImageLayout) -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
    if layout == vk::ImageLayout::UNDEFINED {
        (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE)
    } else if layout == vk::ImageLayout::DEPTH_READ_ONLY_OPTIMAL {
        (
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        )
    } else {
        (
            vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
                | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
        )
    }
}

fn image_barrier(
    image: vk::Image,
    range: vk::ImageSubresourceRange,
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
        .subresource_range(range)
}

fn cmd_barriers(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    barriers: &[vk::ImageMemoryBarrier2],
) {
    let dependency = vk::DependencyInfo::default().image_memory_barriers(barriers);
    unsafe { device.cmd_pipeline_barrier2(command_buffer, &dependency) };
}

fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}

fn depth_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::DEPTH,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}
