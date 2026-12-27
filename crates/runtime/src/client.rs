//! Windowed game client: connects the runtime scene to the `anchor.render/v1` service and the
//! asset service's leased generations. Everything crossing the boundary is a C-layout packet.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::ptr;

use render::{
    AnchorAssetId, AnchorRenderCamera, AnchorRenderDraw, AnchorRenderEnvironment, AnchorRenderExtent,
    AnchorRenderFrame, AnchorRenderLight, AnchorRenderMaterial, AnchorRenderMesh,
    AnchorRenderResourceResult, AnchorRenderResources, AnchorRenderResult, AnchorRenderSettings,
    AnchorRenderSurface, AnchorRenderTexture, runtime::RenderService,
};
use scene::{AssetId, Entity, MaterialRef};

use crate::frame_packet;
use crate::prep::FramePrepMode;
use crate::window::{WindowInfo, WindowRequest};
use crate::Runtime;

struct SubmittedLease {
    kind: u32,
    id: AssetId,
    generation: u64,
    lease: u64,
}

pub struct ClientState {
    pub camera: render::Camera,
    pub material_refs: HashMap<AssetId, MaterialRef>,
    pub material_assets: HashMap<MaterialRef, AssetId>,
    pub next_material_slot: u32,
    pub material_paths: HashMap<AssetId, PathBuf>,
    pub texture_classes: HashMap<AssetId, u32>,
    pub requested_textures: HashSet<AssetId>,
    leases: Vec<SubmittedLease>,
    extract: scene::Extract,
    draws: Vec<AnchorRenderDraw>,
    lights: Vec<AnchorRenderLight>,
    debug_lines: Vec<render::AnchorRenderDebugLine>,
    packed_selection: Vec<u64>,
    environment: AnchorRenderEnvironment,
    frame_index: u64,
    width: u32,
    height: u32,
    surface_generation: u64,
    prep_mode: FramePrepMode,
    frames: u64,
    prep_jobs_frames: u64,
    prep_serial_frames: u64,
    last_focused: Option<bool>,
    cursor_grabbed: bool,
}

impl Default for ClientState {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientState {
    pub fn new() -> Self {
        let mut environment = AnchorRenderEnvironment::default();
        environment.struct_size = std::mem::size_of::<AnchorRenderEnvironment>() as u32;
        Self {
            camera: render::Camera::new(),
            material_refs: HashMap::new(),
            material_assets: HashMap::new(),
            next_material_slot: 1,
            material_paths: HashMap::new(),
            texture_classes: HashMap::new(),
            requested_textures: HashSet::new(),
            leases: Vec::new(),
            extract: scene::Extract::default(),
            draws: Vec::new(),
            lights: Vec::new(),
            debug_lines: Vec::new(),
            packed_selection: Vec::new(),
            environment,
            frame_index: 0,
            width: 0,
            height: 0,
            surface_generation: 0,
            prep_mode: FramePrepMode::Auto,
            frames: 0,
            prep_jobs_frames: 0,
            prep_serial_frames: 0,
            last_focused: None,
            cursor_grabbed: false,
        }
    }

    pub fn set_prep_mode(&mut self, mode: FramePrepMode) {
        self.prep_mode = mode;
    }

    fn begin_scene(
        &mut self,
        directory: &Path,
        assets: Option<&Path>,
        materials: &std::collections::BTreeMap<String, String>,
        skyboxes: &HashMap<AssetId, PathBuf>,
    ) {
        self.material_refs.clear();
        self.material_assets.clear();
        self.material_paths.clear();
        self.texture_classes.clear();
        self.requested_textures.clear();
        self.next_material_slot = 1;
        let default = MaterialRef {
            index: 0,
            generation: 1,
        };
        self.material_refs.insert(scene::DEFAULT_MATERIAL, default);
        self.material_assets
            .insert(default, scene::DEFAULT_MATERIAL);
        for id in skyboxes.keys() {
            self.texture_classes
                .insert(*id, render::abi::TEXTURE_LINEAR);
        }
        let mut roots: Vec<&Path> = vec![directory];
        if let Some(assets) = assets {
            roots.push(assets);
        }
        for (guid, stored) in materials {
            let Some(id) = AssetId::parse(guid) else {
                continue;
            };
            if id == scene::DEFAULT_MATERIAL {
                continue;
            }
            self.material_slot(id);
            let path = asset::resolve_stored_in(stored, &roots);
            self.material_paths.insert(id, path);
        }
    }

    fn material_slot(&mut self, id: AssetId) -> MaterialRef {
        if let Some(existing) = self.material_refs.get(&id) {
            return *existing;
        }
        let slot = MaterialRef {
            index: self.next_material_slot,
            generation: 1,
        };
        self.next_material_slot = self.next_material_slot.saturating_add(1);
        self.material_refs.insert(id, slot);
        self.material_assets.insert(slot, id);
        slot
    }

    fn update_camera(&mut self, scene: &scene::Scene, game_camera: Option<Entity>, active: bool) {
        if !active {
            return;
        }
        let entity = if let Some(entity) = game_camera
            && scene.get::<scene::Camera>(entity).ok().flatten().is_some()
        {
            Some(entity)
        } else {
            scene
                .iter::<scene::Camera>()
                .map(|(entity, _)| entity)
                .min_by_key(|entity| entity.index())
        };
        let Some(entity) = entity else {
            return;
        };
        let Ok(world) = scene.world(entity) else {
            return;
        };
        let Some(camera) = scene.get::<scene::Camera>(entity).ok().flatten().copied() else {
            return;
        };
        let (_, rotation, translation) = world.to_scale_rotation_translation();
        let forward = rotation * scene::Vec3::NEG_Z;
        let yaw = forward.x.atan2(-forward.z);
        let pitch = forward.y.clamp(-1.0, 1.0).asin();
        self.camera.set_pose(translation, yaw, pitch);
        self.camera.set_lens(camera.fov_y, camera.near, camera.far);
    }

    fn extract_scene(&mut self, scene: &scene::Scene) {
        let ClientState {
            extract,
            material_refs,
            material_assets,
            next_material_slot,
            ..
        } = self;
        scene.extract_into(extract, |asset| {
            if let Some(slot) = material_refs.get(&asset) {
                return Some(*slot);
            }
            let slot = MaterialRef {
                index: *next_material_slot,
                generation: 1,
            };
            *next_material_slot = next_material_slot.saturating_add(1);
            material_refs.insert(asset, slot);
            material_assets.insert(slot, asset);
            Some(slot)
        });
    }

    fn release_for_completion(&mut self, kind: u32, id: AssetId, generation: u64) -> Option<u64> {
        let index = self.leases.iter().position(|lease| {
            lease.kind == kind && lease.id == id && lease.generation == generation
        })?;
        Some(self.leases.remove(index).lease)
    }

    fn drain_leases(&mut self) -> Vec<u64> {
        self.leases.drain(..).map(|lease| lease.lease).collect()
    }

    fn request_cursor(&mut self, runtime_request: &mut Option<WindowRequest>, visible: bool, locked: bool) {
        self.cursor_grabbed = !visible && locked;
        *runtime_request = Some(WindowRequest::Cursor { visible, locked });
    }
}

pub struct RenderReport {
    pub frames: u32,
    pub draws: u32,
    pub batches: u32,
    pub streaming: u32,
    pub textures: u32,
    pub meshes: u32,
    pub materials: u32,
    pub prep_jobs_frames: u64,
    pub prep_serial_frames: u64,
    pub queued_completions: u32,
}

impl<P: game::Project> Runtime<P> {
    pub fn with_render(mut self, render: Option<RenderService>) -> Self {
        self.render = render;
        self
    }

    pub fn set_frame_prep_mode(&mut self, mode: FramePrepMode) {
        if let Some(client) = self.client.as_mut() {
            client.set_prep_mode(mode);
        }
        self.frame_prep_mode = mode;
    }

    pub fn open_render(
        &mut self,
        surface: &AnchorRenderSurface,
        settings: &render::RenderSettings,
    ) -> Result<(), String> {
        let Some(service) = self.render.as_ref() else {
            return Ok(());
        };
        let abi = AnchorRenderSettings::from(settings);
        service
            .open(surface, &abi)
            .map_err(|status| format!("render open failed (status {status})"))?;
        let mut client = ClientState::new();
        client.width = surface.width_px;
        client.height = surface.height_px;
        client.surface_generation = surface.generation;
        client.set_prep_mode(self.frame_prep_mode);
        self.client = Some(client);
        Ok(())
    }

    pub fn configure_render(&mut self, settings: &render::RenderSettings) {
        let Some(service) = self.render.as_ref() else {
            return;
        };
        let abi = AnchorRenderSettings::from(settings);
        if let Err(status) = service.configure(&abi) {
            eprintln!("runtime: render configure failed (status {status})");
        }
    }

    pub fn request_cursor_grab(&mut self) {
        if !self.game_mode {
            return;
        }
        if let Some(client) = self.client.as_mut() {
            client.request_cursor(&mut self.pending_window, false, true);
        }
    }

    pub fn take_window_request(&mut self) -> Option<WindowRequest> {
        self.pending_window.take()
    }

    /// Applies game-mode focus and cursor rules after this frame's input batch was ingested.
    pub fn game_input(&mut self, focused: bool) {
        if !self.game_mode {
            return;
        }
        let Some(client) = self.client.as_mut() else {
            return;
        };
        if client.last_focused != Some(focused) {
            client.last_focused = Some(focused);
            if focused {
                if !client.cursor_grabbed {
                    client.request_cursor(&mut self.pending_window, false, true);
                }
            } else {
                client.request_cursor(&mut self.pending_window, true, false);
            }
        }
        if !focused {
            return;
        }
        let escape = self.input.key_pressed(input::Key::Escape);
        let click = self.input.mouse_button_pressed(input::MouseButton::Left);
        if escape && client.cursor_grabbed {
            client.request_cursor(&mut self.pending_window, true, false);
        }
        if click && !client.cursor_grabbed {
            client.request_cursor(&mut self.pending_window, false, true);
        }
    }

    /// Converts the extracted scene into the render packet and draws one frame.
    pub fn render_frame(&mut self, window: &WindowInfo) -> Result<(), String> {
        self.render_frame_packet(window, ptr::null(), None, None, &[])
    }

    /// Draws one frame with an optional editor UI packet, offscreen viewport target, camera
    /// override and selected entities.
    pub fn render_frame_packet(
        &mut self,
        window: &WindowInfo,
        ui: *const render::AnchorRenderUiPacket,
        viewport: Option<[u32; 2]>,
        camera_override: Option<render::Camera>,
        selection_entities: &[scene::Entity],
    ) -> Result<(), String> {
        let Runtime {
            render,
            client,
            scene,
            jobs,
            game,
            project_debug_lines,
            game_camera,
            playback,
            metrics,
            ..
        } = self;
        let Some(service) = render.as_ref() else {
            return Ok(());
        };
        let Some(client) = client.as_mut() else {
            return Ok(());
        };
        if !window.has_surface() || window.closed() {
            return Ok(());
        }
        if !window.minimized()
            && (window.width_px != client.width
                || window.height_px != client.height
                || window.generation != client.surface_generation)
        {
            let extent = AnchorRenderExtent {
                struct_size: std::mem::size_of::<AnchorRenderExtent>() as u32,
                width_px: window.width_px,
                height_px: window.height_px,
                reserved: 0,
                generation: window.generation,
            };
            service
                .resize(&extent)
                .map_err(|status| format!("render resize failed (status {status})"))?;
            client.width = window.width_px;
            client.height = window.height_px;
            client.surface_generation = window.generation;
        }
        if window.minimized() {
            return Ok(());
        }
        if let Some(camera) = camera_override {
            client.camera = camera;
        } else if playback.state != crate::PlaybackState::Stopped {
            client.update_camera(scene, *game_camera, true);
        }
        let extract_started = std::time::Instant::now();
        client.extract_scene(scene);
        metrics.add_phase(crate::metrics::Phase::Extract, extract_started.elapsed());
        let prep_started = std::time::Instant::now();
        let prep = frame_packet::pack_draws(
            &client.extract.draws,
            &client.material_assets,
            &mut client.draws,
            client.prep_mode,
            jobs.as_ref(),
        );
        if prep.jobs_used {
            client.prep_jobs_frames = client.prep_jobs_frames.saturating_add(1);
        } else {
            client.prep_serial_frames = client.prep_serial_frames.saturating_add(1);
        }
        frame_packet::pack_lights(&client.extract.lights, &mut client.lights);
        frame_packet::pack_environment(client.extract.environment, &mut client.environment);
        frame_packet::pack_debug_lines(
            game.debug_lines()
                .iter()
                .chain(project_debug_lines.iter())
                .copied(),
            &mut client.debug_lines,
        );
        client.packed_selection.clear();
        client
            .packed_selection
            .extend(selection_entities.iter().map(|entity| entity.packed()));
        metrics.add_phase(crate::metrics::Phase::Prep, prep_started.elapsed());
        let prep_mode = match client.prep_mode {
            FramePrepMode::Auto => "auto",
            FramePrepMode::Serial => "serial",
            FramePrepMode::Jobs => "jobs",
        };
        metrics.note_prep(
            prep.jobs_used,
            prep.fallback,
            std::time::Duration::from_secs_f64(prep.jobs_wait_ms / 1000.0),
            prep_mode,
        );

        let camera = &client.camera;
        let frame = AnchorRenderFrame {
            struct_size: std::mem::size_of::<AnchorRenderFrame>() as u32,
            target: if viewport.is_some() {
                render::abi::TARGET_VIEWPORT
            } else {
                render::abi::TARGET_SWAPCHAIN
            },
            viewport_width: viewport.map_or(0, |size| size[0]),
            viewport_height: viewport.map_or(0, |size| size[1]),
            camera: AnchorRenderCamera {
                struct_size: std::mem::size_of::<AnchorRenderCamera>() as u32,
                reserved: 0,
                position: camera.position().to_array(),
                yaw: camera.yaw(),
                pitch: camera.pitch(),
                fov_y: camera.fov_y(),
                near: camera.near(),
                far: camera.far(),
            },
            draws: client.draws.as_ptr(),
            draw_count: client.draws.len() as u32,
            reserved0: 0,
            lights: client.lights.as_ptr(),
            light_count: client.lights.len() as u32,
            reserved1: 0,
            environment: &client.environment,
            selection: if client.packed_selection.is_empty() {
                ptr::null()
            } else {
                client.packed_selection.as_ptr()
            },
            selection_count: client.packed_selection.len() as u32,
            reserved2: 0,
            debug_lines: client.debug_lines.as_ptr(),
            debug_line_count: client.debug_lines.len() as u32,
            reserved3: 0,
            outline_color: [1.0, 0.62, 0.1, 1.0],
            outline_width: 2,
            reserved4: 0,
            frame_index: client.frame_index,
        };
        client.frame_index = client.frame_index.saturating_add(1);
        let mut result = AnchorRenderResult {
            struct_size: std::mem::size_of::<AnchorRenderResult>() as u32,
            ..Default::default()
        };
        let render_started = std::time::Instant::now();
        service
            .draw_frame(&frame, ui, &mut result)
            .map_err(|status| format!("render draw failed (status {status})"))?;
        metrics.add_phase(
            crate::metrics::Phase::RenderService,
            render_started.elapsed(),
        );
        metrics.add_phase(
            crate::metrics::Phase::RenderCpu,
            std::time::Duration::from_secs_f64(f64::from(result.cpu_ms) / 1000.0),
        );
        metrics.add_phase(
            crate::metrics::Phase::RenderWait,
            std::time::Duration::from_secs_f64(f64::from(result.wait_ms) / 1000.0),
        );
        metrics.set_gpu_ms(
            (result.gpu_ms_valid != 0).then_some(f64::from(result.gpu_ms)),
        );
        let stats = if metrics.is_enabled() {
            service.stats().ok()
        } else {
            None
        };
        metrics.set_render_counts(
            result.draw_count,
            result.batch_count,
            result.streaming != 0,
            stats.map_or(0, |stats| stats.textures),
            stats.map_or(0, |stats| stats.meshes),
            stats.map_or(0, |stats| stats.materials),
            stats.map_or(0, |stats| stats.queued_completions),
        );
        if result.status == render::abi::DRAW_OK
            || result.status == render::abi::DRAW_OUT_OF_DATE
        {
            metrics.mark_frame_presented();
        }
        client.frames = client.frames.saturating_add(1);
        if result.status == render::abi::DRAW_OUT_OF_DATE {
            let extent = AnchorRenderExtent {
                struct_size: std::mem::size_of::<AnchorRenderExtent>() as u32,
                width_px: window.width_px,
                height_px: window.height_px,
                reserved: 0,
                generation: window.generation,
            };
            let _ = service.resize(&extent);
        }
        Ok(())
    }

    pub fn render_report(&self) -> Option<RenderReport> {
        let service = self.render.as_ref()?;
        let stats = service.stats().ok()?;
        let client = self.client.as_ref()?;
        Some(RenderReport {
            frames: stats.frames,
            draws: stats.draws,
            batches: stats.batches,
            streaming: stats.streaming,
            textures: stats.textures,
            meshes: stats.meshes,
            materials: stats.materials,
            prep_jobs_frames: client.prep_jobs_frames,
            prep_serial_frames: client.prep_serial_frames,
            queued_completions: stats.queued_completions,
        })
    }

    pub(crate) fn begin_scene_client(
        &mut self,
        directory: &Path,
        materials: &std::collections::BTreeMap<String, String>,
        skyboxes: &HashMap<AssetId, PathBuf>,
    ) {
        let assets = self.workspace.as_ref().map(|session| session.assets.clone());
        if let Some(client) = self.client.as_mut() {
            client.begin_scene(directory, assets.as_deref(), materials, skyboxes);
        }
    }

    pub(crate) fn handle_ready_asset(&mut self, id: AssetId, kind: u32, generation: u64) {
        if self.render.is_none() || self.client.is_none() {
            return;
        }
        let acquired = match self.asset.as_ref() {
            Some(service) => service.acquire_raw(id, generation),
            None => return,
        };
        let Ok((lease, data, len)) = acquired else {
            return;
        };
        let bytes: &[u8] = if len == 0 {
            &[]
        } else if data.is_null() || len > isize::MAX as usize {
            let _ = self.release_lease(lease);
            return;
        } else {
            // SAFETY: the lease keeps the generation alive until the completion is collected.
            unsafe { std::slice::from_raw_parts(data, len) }
        };
        let mut new_textures = [(AssetId([0; 16]), 0u32); 3];
        let mut new_texture_count = 0usize;
        let submit = match kind {
            asset::abi::KIND_MESH => {
                let packet = AnchorRenderMesh {
                    struct_size: std::mem::size_of::<AnchorRenderMesh>() as u32,
                    reserved: 0,
                    id: AnchorAssetId { bytes: id.0 },
                    generation,
                    data: bytes.as_ptr(),
                    len: bytes.len() as u64,
                };
                self.submit_resource_packet(
                    render::abi::RESOURCE_MESH,
                    id,
                    generation,
                    lease,
                    AnchorRenderResources {
                        struct_size: std::mem::size_of::<AnchorRenderResources>() as u32,
                        reserved: 0,
                        meshes: &packet,
                        mesh_count: 1,
                        reserved0: 0,
                        textures: ptr::null(),
                        texture_count: 0,
                        reserved1: 0,
                        materials: ptr::null(),
                        material_count: 0,
                        reserved2: 0,
                        removals: ptr::null(),
                        removal_count: 0,
                        reserved3: 0,
                    },
                )
            }
            asset::abi::KIND_TEXTURE => {
                let class_id = self
                    .client
                    .as_ref()
                    .and_then(|client| client.texture_classes.get(&id).copied())
                    .unwrap_or(render::abi::TEXTURE_COLOR);
                let packet = AnchorRenderTexture {
                    struct_size: std::mem::size_of::<AnchorRenderTexture>() as u32,
                    class_id,
                    id: AnchorAssetId { bytes: id.0 },
                    generation,
                    data: bytes.as_ptr(),
                    len: bytes.len() as u64,
                };
                self.submit_resource_packet(
                    render::abi::RESOURCE_TEXTURE,
                    id,
                    generation,
                    lease,
                    AnchorRenderResources {
                        struct_size: std::mem::size_of::<AnchorRenderResources>() as u32,
                        reserved: 0,
                        meshes: ptr::null(),
                        mesh_count: 0,
                        reserved0: 0,
                        textures: &packet,
                        texture_count: 1,
                        reserved1: 0,
                        materials: ptr::null(),
                        material_count: 0,
                        reserved2: 0,
                        removals: ptr::null(),
                        removal_count: 0,
                        reserved3: 0,
                    },
                )
            }
            asset::abi::KIND_MATERIAL => {
                let text = std::str::from_utf8(bytes).ok();
                let material = text.and_then(|text| asset::parse_material(text).ok());
                let Some(material) = material else {
                    let _ = self.release_lease(lease);
                    return;
                };
                let material_path = self
                    .client
                    .as_ref()
                    .and_then(|client| client.material_paths.get(&id).cloned());
                let directory = material_path
                    .as_deref()
                    .and_then(Path::parent)
                    .unwrap_or_else(|| Path::new("."));
                let mut texture_mask = 0u32;
                let mut resolved = [AssetId([0; 16]); 3];
                for (index, (path, class)) in [
                    (&material.albedo, render::abi::TEXTURE_COLOR),
                    (&material.normal, render::abi::TEXTURE_NORMAL),
                    (&material.orm, render::abi::TEXTURE_ORM),
                ]
                .into_iter()
                .enumerate()
                {
                    let Some(relative) = path else {
                        continue;
                    };
                    let source = asset::resolve_stored(relative, directory);
                    let Ok(cooked) = asset::runtime::locate_cooked_texture(&source) else {
                        continue;
                    };
                    resolved[index] = cooked.id;
                    texture_mask |= 1 << index;
                    if new_texture_count < new_textures.len() {
                        new_textures[new_texture_count] = (cooked.id, class);
                        new_texture_count += 1;
                    }
                }
                let packet = AnchorRenderMaterial {
                    struct_size: std::mem::size_of::<AnchorRenderMaterial>() as u32,
                    sampler: match material.sampler {
                        asset::MaterialSampler::LinearRepeat => {
                            render::abi::SAMPLER_LINEAR_REPEAT
                        }
                        asset::MaterialSampler::LinearClamp => render::abi::SAMPLER_LINEAR_CLAMP,
                        asset::MaterialSampler::NearestRepeat => {
                            render::abi::SAMPLER_NEAREST_REPEAT
                        }
                        asset::MaterialSampler::NearestClamp => {
                            render::abi::SAMPLER_NEAREST_CLAMP
                        }
                    },
                    id: AnchorAssetId { bytes: id.0 },
                    generation,
                    color: material.color,
                    metallic: material.metallic,
                    roughness: material.roughness,
                    alpha_cutoff: material.alpha_cutoff,
                    reserved: 0,
                    albedo: AnchorAssetId {
                        bytes: resolved[0].0,
                    },
                    normal: AnchorAssetId {
                        bytes: resolved[1].0,
                    },
                    orm: AnchorAssetId {
                        bytes: resolved[2].0,
                    },
                    texture_mask,
                    reserved2: 0,
                };
                self.submit_resource_packet(
                    render::abi::RESOURCE_MATERIAL,
                    id,
                    generation,
                    lease,
                    AnchorRenderResources {
                        struct_size: std::mem::size_of::<AnchorRenderResources>() as u32,
                        reserved: 0,
                        meshes: ptr::null(),
                        mesh_count: 0,
                        reserved0: 0,
                        textures: ptr::null(),
                        texture_count: 0,
                        reserved1: 0,
                        materials: &packet,
                        material_count: 1,
                        reserved2: 0,
                        removals: ptr::null(),
                        removal_count: 0,
                        reserved3: 0,
                    },
                )
            }
            _ => {
                let _ = self.release_lease(lease);
                return;
            }
        };
        let _ = submit;
        if new_texture_count != 0 {
            let Some(client) = self.client.as_mut() else {
                return;
            };
            for &(texture_id, class) in &new_textures[..new_texture_count] {
                client.texture_classes.entry(texture_id).or_insert(class);
                if client.requested_textures.insert(texture_id) {
                    self.asset_pending.push_back(texture_id);
                }
            }
        }
    }

    fn submit_resource_packet(
        &mut self,
        resource_kind: u32,
        id: AssetId,
        generation: u64,
        lease: u64,
        resources: AnchorRenderResources,
    ) -> bool {
        let Some(service) = self.render.as_ref() else {
            let _ = self.release_lease(lease);
            return false;
        };
        match service.submit_resources(&resources) {
            Ok(()) => {
                if let Some(client) = self.client.as_mut() {
                    client.leases.push(SubmittedLease {
                        kind: resource_kind,
                        id,
                        generation,
                        lease,
                    });
                }
                true
            }
            Err(status) => {
                eprintln!("runtime: render submit failed (status {status})");
                let _ = self.release_lease(lease);
                false
            }
        }
    }

    fn release_lease(&self, lease: u64) -> Result<(), asset::abi::Status> {
        let Some(service) = self.asset.as_ref() else {
            return Ok(());
        };
        service.release_raw(lease)
    }

    pub(crate) fn poll_render_completions(&mut self) {
        if self.render.is_none() || self.client.is_none() {
            return;
        }
        let Some(service) = self.render.as_ref() else {
            return;
        };
        let mut buffer = [AnchorRenderResourceResult::default(); 32];
        loop {
            let Ok(count) = service.poll_completions(&mut buffer) else {
                break;
            };
            for item in &buffer[..count as usize] {
                let lease = self.client.as_mut().and_then(|client| {
                    client.release_for_completion(
                        item.kind,
                        AssetId(item.id.bytes),
                        item.generation,
                    )
                });
                if let Some(lease) = lease {
                    let _ = self.release_lease(lease);
                }
            }
            if count < buffer.len() as u32 {
                break;
            }
        }
    }

    pub(crate) fn release_client_resources(&mut self) {
        let leases = self
            .client
            .as_mut()
            .map(ClientState::drain_leases)
            .unwrap_or_default();
        for lease in leases {
            let _ = self.release_lease(lease);
        }
        if let Some(service) = self.render.as_ref() {
            let _ = service.close();
        }
        self.client = None;
    }
}
