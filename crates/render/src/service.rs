use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use crate::abi::*;
use crate::ui::{UiOverlay, overlay_clear};
use crate::{
    Camera, Context, MaterialDesc, MaterialId, RenderSettings, RenderTarget, SamplerId,
    TextureClass, TextureId,
};

#[derive(Default)]
pub struct RenderBackend {
    session: Option<RenderSession>,
    settings: RenderSettings,
    textures: HashMap<scene::AssetId, TextureEntry>,
    meshes: HashMap<scene::AssetId, u64>,
    materials: HashMap<scene::AssetId, MaterialEntry>,
    completions: VecDeque<AnchorRenderResourceResult>,
    draws: Vec<scene::Draw>,
    lights: Vec<scene::ExtractedLight>,
    selection: Vec<scene::Entity>,
    frames: u32,
    last_draws: u32,
    last_batches: u32,
    last_cpu_ms: f32,
}

struct RenderSession {
    ui: Option<UiOverlay>,
    context: Context,
    default_material: MaterialId,
    error_material: MaterialId,
    width: u32,
    height: u32,
    surface_generation: u64,
}

struct TextureEntry {
    #[allow(dead_code)]
    generation: u64,
    texture: TextureId,
    #[allow(dead_code)]
    class: TextureClass,
}

struct MaterialEntry {
    #[allow(dead_code)]
    generation: u64,
    desc: AnchorRenderMaterial,
    dirty: bool,
    id: Option<MaterialId>,
}

impl RenderBackend {
    fn push_completion(&mut self, kind: u32, status: Status, id: scene::AssetId, generation: u64) {
        self.completions.push_back(AnchorRenderResourceResult {
            struct_size: size_of::<AnchorRenderResourceResult>() as u32,
            kind,
            status,
            id: id.into(),
            generation,
        });
    }

    fn open(
        &mut self,
        surface: &AnchorRenderSurface,
        settings: AnchorRenderSettings,
    ) -> Status {
        if surface.struct_size < size_of::<AnchorRenderSurface>() as u32 {
            return INVALID;
        }
        if surface.kind != 1 || surface.window.is_null() {
            return INVALID;
        }
        let settings = match settings.to_settings() {
            Some(settings) => settings,
            None => return INVALID,
        };
        #[cfg(windows)]
        let window = match Win32Surface::new(surface.window, surface.instance) {
            Some(window) => window,
            None => return INVALID,
        };
        #[cfg(not(windows))]
        let window = {
            let _ = surface;
            return UNAVAILABLE;
        };
        let width = surface.width_px.max(1);
        let height = surface.height_px.max(1);
        let mut context = match Context::new(&window, width, height) {
            Ok(context) => context,
            Err(err) => {
                eprintln!("render: context init failed: {err}");
                return ERROR;
            }
        };
        if let Err(err) = context.set_settings(settings.clone()) {
            eprintln!("render: settings rejected: {err}");
            return ERROR;
        }
        let default_material = match context.create_material(MaterialDesc::Pbr {
            color: [0.5, 0.5, 0.5, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            alpha_cutoff: 0.0,
            albedo: context.fallback_texture(TextureClass::Color),
            normal: context.fallback_texture(TextureClass::Normal),
            orm: context.fallback_texture(TextureClass::Orm),
            sampler: SamplerId::LinearRepeat,
        }) {
            Ok(material) => material,
            Err(err) => {
                eprintln!("render: default material failed: {err}");
                return ERROR;
            }
        };
        let error_material = match context.create_material(MaterialDesc::Unlit {
            color: [1.0, 0.0, 1.0, 1.0],
            albedo: context.error_texture(),
            sampler: SamplerId::LinearRepeat,
        }) {
            Ok(material) => material,
            Err(err) => {
                eprintln!("render: error material failed: {err}");
                return ERROR;
            }
        };
        let dpi = if surface.dpi == 0 { 96 } else { surface.dpi };
        let ui = match UiOverlay::new(&context, dpi) {
            Ok(ui) => Some(ui),
            Err(err) => {
                eprintln!("render: UI overlay unavailable: {err}");
                None
            }
        };
        self.settings = settings;
        self.textures.clear();
        self.meshes.clear();
        self.materials.clear();
        self.completions.clear();
        self.session = Some(RenderSession {
            ui,
            context,
            default_material,
            error_material,
            width,
            height,
            surface_generation: surface.generation,
        });
        OK
    }

    fn resize(&mut self, extent: &AnchorRenderExtent) -> Status {
        if extent.struct_size < size_of::<AnchorRenderExtent>() as u32 {
            return INVALID;
        }
        let Some(session) = self.session.as_mut() else {
            return UNAVAILABLE;
        };
        if extent.width_px == 0 || extent.height_px == 0 {
            return OK;
        }
        if extent.generation != 0
            && session.surface_generation != 0
            && extent.generation < session.surface_generation
        {
            return OK;
        }
        match session.context.resize(extent.width_px, extent.height_px) {
            Ok(()) => {
                session.width = extent.width_px;
                session.height = extent.height_px;
                if extent.generation != 0 {
                    session.surface_generation = extent.generation;
                }
                OK
            }
            Err(err) => {
                eprintln!("render: resize failed: {err}");
                ERROR
            }
        }
    }

    fn configure(&mut self, settings: AnchorRenderSettings) -> Status {
        let Some(settings) = settings.to_settings() else {
            return INVALID;
        };
        let Some(session) = self.session.as_mut() else {
            return UNAVAILABLE;
        };
        match session.context.set_settings(settings.clone()) {
            Ok(()) => {
                self.settings = settings;
                OK
            }
            Err(err) => {
                eprintln!("render: configure failed: {err}");
                ERROR
            }
        }
    }

    fn close(&mut self) -> Status {
        self.session = None;
        self.textures.clear();
        self.meshes.clear();
        self.materials.clear();
        self.completions.clear();
        self.draws.clear();
        self.lights.clear();
        self.selection.clear();
        OK
    }

    fn submit_resources(&mut self, resources: &AnchorRenderResources) -> Status {
        if resources.struct_size < size_of::<AnchorRenderResources>() as u32 {
            return INVALID;
        }
        if (resources.mesh_count != 0 && resources.meshes.is_null())
            || (resources.texture_count != 0 && resources.textures.is_null())
            || (resources.material_count != 0 && resources.materials.is_null())
            || (resources.removal_count != 0 && resources.removals.is_null())
        {
            return INVALID;
        }
        if self.session.is_none() {
            return UNAVAILABLE;
        }

        let mut accepted = true;
        for index in 0..resources.mesh_count as usize {
            // SAFETY: the caller supplied mesh_count descriptors for this call.
            let mesh = unsafe { &*resources.meshes.add(index) };
            if mesh.struct_size < size_of::<AnchorRenderMesh>() as u32 {
                accepted = false;
                continue;
            }
            let id = scene::AssetId(mesh.id.bytes);
            let status = match slice(mesh.data, mesh.len) {
                Some(bytes) => match asset::parse_mesh(bytes) {
                    Ok(parsed) => {
                        let Some(session) = self.session.as_mut() else {
                            return UNAVAILABLE;
                        };
                        session.context.queue_mesh(id, &parsed);
                        self.meshes.insert(id, mesh.generation);
                        OK
                    }
                    Err(_) => ERROR,
                },
                None => INVALID,
            };
            self.push_completion(RESOURCE_MESH, status, id, mesh.generation);
        }
        for index in 0..resources.texture_count as usize {
            // SAFETY: the caller supplied texture_count descriptors for this call.
            let texture = unsafe { &*resources.textures.add(index) };
            if texture.struct_size < size_of::<AnchorRenderTexture>() as u32 {
                accepted = false;
                continue;
            }
            let id = scene::AssetId(texture.id.bytes);
            let class = match texture_class(texture.class_id) {
                Some(class) => class,
                None => {
                    self.push_completion(
                        RESOURCE_TEXTURE,
                        INVALID,
                        id,
                        texture.generation,
                    );
                    accepted = false;
                    continue;
                }
            };
            let status = match slice(texture.data, texture.len) {
                Some(bytes) => {
                    let Some(session) = self.session.as_mut() else {
                        return UNAVAILABLE;
                    };
                    match session.context.upload_texture(id, class, bytes) {
                        Ok(uploaded) => {
                            self.textures.insert(
                                id,
                                TextureEntry {
                                    generation: texture.generation,
                                    texture: uploaded,
                                    class,
                                },
                            );
                            for entry in self.materials.values_mut() {
                                entry.dirty = true;
                            }
                            OK
                        }
                        Err(err) => {
                            eprintln!("render: texture upload failed: {err}");
                            ERROR
                        }
                    }
                }
                None => INVALID,
            };
            self.push_completion(RESOURCE_TEXTURE, status, id, texture.generation);
        }
        for index in 0..resources.material_count as usize {
            // SAFETY: the caller supplied material_count descriptors for this call.
            let material = unsafe { &*resources.materials.add(index) };
            if material.struct_size < size_of::<AnchorRenderMaterial>() as u32 {
                accepted = false;
                continue;
            }
            let id = scene::AssetId(material.id.bytes);
            let existing = self.materials.get(&id).and_then(|entry| entry.id);
            self.materials.insert(
                id,
                MaterialEntry {
                    generation: material.generation,
                    desc: *material,
                    dirty: true,
                    id: existing,
                },
            );
            self.push_completion(RESOURCE_MATERIAL, OK, id, material.generation);
        }
        for index in 0..resources.removal_count as usize {
            // SAFETY: the caller supplied removal_count ids for this call.
            let raw = unsafe { &*resources.removals.add(index) };
            let id = scene::AssetId(raw.bytes);
            if let Some(entry) = self.materials.remove(&id) {
                if let (Some(session), Some(material)) = (self.session.as_mut(), entry.id) {
                    let _ = session.context.free_material(material);
                }
            }
            self.textures.remove(&id);
            if self.meshes.remove(&id).is_some() {
                if let Some(session) = self.session.as_mut() {
                    let _ = session.context.release_texture(id);
                    session.context.free_mesh(id);
                }
            }
        }
        if accepted { OK } else { INVALID }
    }

    fn sync_materials(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let textures = &self.textures;
        for entry in self.materials.values_mut() {
            if !entry.dirty {
                continue;
            }
            let desc = entry.desc;
            let sampler = sampler(desc.sampler);
            let lookup = |mask: u32, bit: u32, class: TextureClass, id: AnchorAssetId| {
                if mask & bit != 0 {
                    textures
                        .get(&scene::AssetId(id.bytes))
                        .map(|entry| entry.texture)
                        .unwrap_or_else(|| session.context.fallback_texture(class))
                } else {
                    session.context.fallback_texture(class)
                }
            };
            let material = MaterialDesc::Pbr {
                color: desc.color,
                metallic: desc.metallic,
                roughness: desc.roughness,
                alpha_cutoff: desc.alpha_cutoff,
                albedo: lookup(
                    desc.texture_mask,
                    MATERIAL_ALBEDO,
                    TextureClass::Color,
                    desc.albedo,
                ),
                normal: lookup(
                    desc.texture_mask,
                    MATERIAL_NORMAL,
                    TextureClass::Normal,
                    desc.normal,
                ),
                orm: lookup(
                    desc.texture_mask,
                    MATERIAL_ORM,
                    TextureClass::Orm,
                    desc.orm,
                ),
                sampler,
            };
            let result = match entry.id {
                Some(current) => session.context.update_material(current, material),
                None => session
                    .context
                    .create_material(material)
                    .map(|id| entry.id = Some(id)),
            };
            if let Err(err) = result {
                eprintln!("render: material sync failed: {err}");
            }
            entry.dirty = false;
        }
    }

    fn draw_frame(
        &mut self,
        frame: &AnchorRenderFrame,
        ui: *const AnchorRenderUiPacket,
        out: &mut AnchorRenderResult,
    ) -> Status {
        if frame.struct_size < size_of::<AnchorRenderFrame>() as u32
            || frame.camera.struct_size < size_of::<AnchorRenderCamera>() as u32
        {
            return INVALID;
        }
        if !ui.is_null() {
            // SAFETY: the caller may pass an optional UI packet for this call.
            let ui = unsafe { &*ui };
            if ui.struct_size < size_of::<AnchorRenderUiPacket>() as u32 {
                return INVALID;
            }
        }
        if (frame.draw_count != 0 && frame.draws.is_null())
            || (frame.light_count != 0 && frame.lights.is_null())
            || (frame.selection_count != 0 && frame.selection.is_null())
            || (frame.debug_line_count != 0 && frame.debug_lines.is_null())
        {
            return INVALID;
        }
        let Some(session) = self.session.as_ref() else {
            return UNAVAILABLE;
        };
        if session.width == 0 || session.height == 0 {
            out.struct_size = size_of::<AnchorRenderResult>() as u32;
            out.status = DRAW_MINIMIZED;
            return OK;
        }
        self.sync_materials();

        let Some(session) = self.session.as_ref() else {
            return UNAVAILABLE;
        };
        let default_id = session.default_material;
        let default_material = scene::MaterialRef {
            index: default_id.index,
            generation: default_id.generation,
        };
        let error_id = session.error_material;
        let error_material = scene::MaterialRef {
            index: error_id.index,
            generation: error_id.generation,
        };
        self.draws.clear();
        self.draws.reserve(frame.draw_count as usize);
        for index in 0..frame.draw_count as usize {
            // SAFETY: the caller supplied draw_count descriptors for this call.
            let draw = unsafe { &*frame.draws.add(index) };
            if draw.struct_size < size_of::<AnchorRenderDraw>() as u32 {
                continue;
            }
            let model = match draw.model_kind {
                MODEL_PRIMITIVE => match scene::Primitive::from_kind(draw.model) {
                    Some(primitive) => scene::Model::Primitive(primitive),
                    None => continue,
                },
                MODEL_MESH => scene::Model::Mesh(scene::AssetId(draw.mesh.bytes)),
                _ => continue,
            };
            let asset = scene::AssetId(draw.material.bytes);
            let material = if asset == scene::DEFAULT_MATERIAL {
                default_material
            } else {
                self.materials
                    .get(&asset)
                    .and_then(|entry| entry.id)
                    .map(|id| scene::MaterialRef {
                        index: id.index,
                        generation: id.generation,
                    })
                    .unwrap_or(error_material)
            };
            let entity =
                scene::Entity::unpacked(draw.entity).unwrap_or_else(|| scene::Entity::from_saved(0));
            self.draws.push(scene::Draw {
                entity,
                world: glam::Mat4::from_cols_array(&draw.world),
                model,
                material,
            });
        }
        self.lights.clear();
        self.lights.reserve(frame.light_count as usize);
        for index in 0..frame.light_count as usize {
            // SAFETY: the caller supplied light_count descriptors for this call.
            let light = unsafe { &*frame.lights.add(index) };
            if light.struct_size < size_of::<AnchorRenderLight>() as u32 {
                continue;
            }
            let entity = scene::Entity::unpacked(light.entity)
                .unwrap_or_else(|| scene::Entity::from_saved(0));
            self.lights.push(scene::ExtractedLight {
                entity,
                position: scene::Vec3::from_array(light.position),
                direction: scene::Vec3::from_array(light.direction),
                color: scene::Vec3::from_array(light.color),
                intensity: light.intensity,
                light_type: light.light_type,
                range: light.range,
                inner_cone_cos: light.inner_cone_cos,
                outer_cone_cos: light.outer_cone_cos,
            });
        }
        let mut environment = None;
        let mut skybox = u32::MAX;
        if !frame.environment.is_null() {
            // SAFETY: the pointer is non-null and borrowed for this call.
            let raw = unsafe { &*frame.environment };
            if raw.struct_size < size_of::<AnchorRenderEnvironment>() as u32 {
                return INVALID;
            }
            if raw.present != 0 {
                let skybox_id = (raw.skybox_present != 0).then_some(scene::AssetId(raw.skybox.bytes));
                if let Some(id) = skybox_id
                    && let Some(entry) = self.textures.get(&id)
                    && let Some(session) = self.session.as_ref()
                {
                    skybox = session
                        .context
                        .texture_index(entry.texture)
                        .unwrap_or(u32::MAX);
                }
                environment = Some(scene::ExtractedEnvironment {
                    entity: scene::Entity::from_saved(0),
                    sky: scene::Vec3::from_array(raw.sky),
                    ground: scene::Vec3::from_array(raw.ground),
                    ambient_intensity: raw.ambient_intensity,
                    skybox: skybox_id,
                    skybox_intensity: raw.skybox_intensity,
                    skybox_rotation: raw.skybox_rotation,
                });
            }
        }
        self.selection.clear();
        self.selection.reserve(frame.selection_count as usize);
        for index in 0..frame.selection_count as usize {
            // SAFETY: the caller supplied selection_count packed entities.
            let packed = unsafe { *frame.selection.add(index) };
            if let Some(entity) = scene::Entity::unpacked(packed) {
                self.selection.push(entity);
            }
        }

        let mut camera = Camera::new();
        let cam = frame.camera;
        camera.set_pose(
            glam::Vec3::from_array(cam.position),
            cam.yaw,
            cam.pitch,
        );
        camera.set_lens(cam.fov_y, cam.near, cam.far);
        let target = match frame.target {
            TARGET_SWAPCHAIN => RenderTarget::Swapchain,
            TARGET_VIEWPORT => {
                if frame.viewport_width > 0 && frame.viewport_height > 0 {
                    RenderTarget::Viewport([frame.viewport_width, frame.viewport_height])
                } else {
                    RenderTarget::Viewport([1, 1])
                }
            }
            _ => return INVALID,
        };
        let outline = crate::Outline {
            color: frame.outline_color,
            width: frame.outline_width,
        };
        let ui_packet = if ui.is_null() {
            None
        } else {
            // SAFETY: the caller borrows an optional UI packet for this call; its header was
            // validated above.
            Some(unsafe { &*ui })
        };
        let result = {
            let some_session = self.session.as_mut().expect("session");
            let RenderSession {
                ui: ui_overlay,
                context,
                ..
            } = some_session;
            context.set_outline(outline);
            if let RenderTarget::Viewport([width, height]) = target
                && ui_overlay.is_some()
            {
                match context.scene_target(width.max(1), height.max(1)) {
                    Ok(view) => {
                        if let Some(overlay) = ui_overlay.as_mut()
                            && let Err(err) = overlay.ensure_viewport(view)
                        {
                            eprintln!("render: UI viewport texture failed: {err}");
                        }
                    }
                    Err(err) => {
                        eprintln!("render: scene viewport failed: {err}");
                    }
                }
            }
            if let Some(overlay) = ui_overlay.as_mut() {
                let submitted = match ui_packet {
                    Some(packet) => overlay.submit_packet(packet),
                    None => {
                        overlay.clear_packet();
                        Ok(())
                    }
                };
                if let Err(err) = submitted {
                    eprintln!("render: UI packet rejected: {err}");
                }
            }
            let ui_cell = std::cell::RefCell::new(ui_overlay.as_mut());
            let is_viewport = matches!(target, RenderTarget::Viewport(_));
            context.draw(
                &camera,
                &self.draws,
                &self.selection,
                &self.lights,
                environment,
                skybox,
                target,
                |queue| {
                    let mut guard = ui_cell.borrow_mut();
                    if let Some(overlay) = guard.as_deref_mut() {
                        overlay.prepare(queue)?;
                    }
                    Ok(())
                },
                |overlay| {
                    let mut guard = ui_cell.borrow_mut();
                    if let Some(ui) = guard.as_deref_mut() {
                        ui.paint(overlay)
                    } else if is_viewport {
                        overlay_clear(overlay)
                    } else {
                        Ok(())
                    }
                },
            )
        };
        let status = match result {
            Ok(crate::DrawStatus::Ok) => DRAW_OK,
            Ok(crate::DrawStatus::OutOfDate) => DRAW_OUT_OF_DATE,
            Err(err) => {
                eprintln!("render: draw failed: {err}");
                return ERROR;
            }
        };
        let session = self.session.as_ref().expect("session");
        let batches = session.context.last_batch_count();
        let gpu_ms = session.context.last_gpu_ms();
        let cpu_ms = session.context.last_cpu_ms();
        let draw_count = self.draws.len() as u32;
        self.frames = self.frames.saturating_add(1);
        self.last_draws = draw_count;
        self.last_batches = batches;
        self.last_cpu_ms = cpu_ms;
        out.struct_size = size_of::<AnchorRenderResult>() as u32;
        out.status = status;
        out.width_px = session.width;
        out.height_px = session.height;
        out.draw_count = draw_count;
        out.batch_count = batches;
        out.streaming = u32::from(session.context.streaming());
        out.gpu_ms_valid = u32::from(gpu_ms.is_some());
        out.gpu_ms = gpu_ms.unwrap_or(0.0);
        out.wait_ms = session.context.last_wait_ms();
        out.frame_index = frame.frame_index;
        out.cpu_ms = cpu_ms;
        out.reserved5 = 0;
        OK
    }

    fn get_caps(&self, out: &mut AnchorRenderCaps) -> Status {
        let Some(session) = self.session.as_ref() else {
            return UNAVAILABLE;
        };
        let samples = session.context.supported_msaa();
        let mut mask = 0u32;
        if samples.contains(crate::ash::vk::SampleCountFlags::TYPE_1) {
            mask |= 1 << 0;
        }
        if samples.contains(crate::ash::vk::SampleCountFlags::TYPE_2) {
            mask |= 1 << 1;
        }
        if samples.contains(crate::ash::vk::SampleCountFlags::TYPE_4) {
            mask |= 1 << 2;
        }
        if samples.contains(crate::ash::vk::SampleCountFlags::TYPE_8) {
            mask |= 1 << 3;
        }
        out.struct_size = size_of::<AnchorRenderCaps>() as u32;
        out.msaa_mask = mask;
        out.color_format = session.context.color_format().as_raw() as u32;
        out.max_texture_size = session.context.max_texture_size();
        OK
    }

    fn get_stats(&self, out: &mut AnchorRenderStats) -> Status {
        let Some(session) = self.session.as_ref() else {
            return UNAVAILABLE;
        };
        let gpu_ms = session.context.last_gpu_ms();
        out.struct_size = size_of::<AnchorRenderStats>() as u32;
        out.frames = self.frames;
        out.draws = self.last_draws;
        out.batches = self.last_batches;
        out.streaming = u32::from(session.context.streaming());
        out.textures = self.textures.len() as u32;
        out.meshes = self.meshes.len() as u32;
        out.materials = self.materials.len() as u32;
        out.queued_completions = self.completions.len() as u32;
        out.reserved = 0;
        out.last_wait_ms = session.context.last_wait_ms();
        out.last_gpu_ms = gpu_ms.unwrap_or(0.0);
        out.last_gpu_ms_valid = u32::from(gpu_ms.is_some());
        out.reserved2 = 0;
        out.last_cpu_ms = self.last_cpu_ms;
        out.reserved3 = 0;
        OK
    }

    fn poll_completions(
        &mut self,
        out: *mut AnchorRenderResourceResult,
        capacity: u32,
        out_count: *mut u32,
    ) -> Status {
        if out_count.is_null() || (capacity != 0 && out.is_null()) {
            return INVALID;
        }
        let mut written = 0u32;
        while written < capacity {
            let Some(item) = self.completions.pop_front() else {
                break;
            };
            // SAFETY: written < capacity and out is a writable caller slice.
            unsafe { *out.add(written as usize) = item };
            written += 1;
        }
        // SAFETY: out_count validated non-null above.
        unsafe { *out_count = written };
        OK
    }
}

fn slice<'a>(data: *const u8, len: u64) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if data.is_null() || len > isize::MAX as u64 {
        return None;
    }
    // SAFETY: the caller borrowed the bytes for this call and validated the length.
    Some(unsafe { std::slice::from_raw_parts(data, len as usize) })
}

fn texture_class(value: u32) -> Option<TextureClass> {
    match value {
        TEXTURE_COLOR => Some(TextureClass::Color),
        TEXTURE_NORMAL => Some(TextureClass::Normal),
        TEXTURE_LINEAR => Some(TextureClass::Linear),
        TEXTURE_ORM => Some(TextureClass::Orm),
        _ => None,
    }
}

fn sampler(value: u32) -> SamplerId {
    match value {
        SAMPLER_LINEAR_REPEAT => SamplerId::LinearRepeat,
        SAMPLER_LINEAR_CLAMP => SamplerId::LinearClamp,
        SAMPLER_NEAREST_REPEAT => SamplerId::NearestRepeat,
        SAMPLER_NEAREST_CLAMP => SamplerId::NearestClamp,
        _ => SamplerId::LinearRepeat,
    }
}

fn guard(run: impl FnOnce() -> Status) -> Status {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(status) => status,
        Err(_) => ERROR,
    }
}

unsafe fn root_from<'a>(state: *mut c_void) -> Result<&'a mut RenderServiceRoot, Status> {
    if state.is_null() {
        return Err(INVALID);
    }
    // SAFETY: state is the provider root (first field of PluginState) or a standalone root.
    Ok(unsafe { &mut *state.cast::<RenderServiceRoot>() })
}

unsafe fn backend_from<'a>(root: &mut RenderServiceRoot) -> Result<&'a mut RenderBackend, Status> {
    if root.backend.is_null() {
        return Err(UNAVAILABLE);
    }
    // SAFETY: root owns this heap backend for the session; only the engine thread calls it.
    Ok(unsafe { &mut *root.backend.cast::<RenderBackend>() })
}

unsafe extern "C" fn render_open(
    state: *mut c_void,
    surface: *const AnchorRenderSurface,
    settings: *const AnchorRenderSettings,
) -> Status {
    guard(|| {
        if surface.is_null() || settings.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        // SAFETY: surface/settings are borrowed for this call.
        let surface = unsafe { &*surface };
        let settings = unsafe { &*settings };
        backend.open(surface, *settings)
    })
}

unsafe extern "C" fn render_resize(
    state: *mut c_void,
    extent: *const AnchorRenderExtent,
) -> Status {
    guard(|| {
        if extent.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        // SAFETY: extent is borrowed for this call.
        backend.resize(unsafe { &*extent })
    })
}

unsafe extern "C" fn render_configure(
    state: *mut c_void,
    settings: *const AnchorRenderSettings,
) -> Status {
    guard(|| {
        if settings.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        // SAFETY: settings is borrowed for this call.
        backend.configure(unsafe { *settings })
    })
}

unsafe extern "C" fn render_close(state: *mut c_void) -> Status {
    guard(|| {
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        backend.close()
    })
}

unsafe extern "C" fn render_submit_resources(
    state: *mut c_void,
    resources: *const AnchorRenderResources,
) -> Status {
    guard(|| {
        if resources.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        // SAFETY: resources is borrowed for this call.
        backend.submit_resources(unsafe { &*resources })
    })
}

unsafe extern "C" fn render_draw_frame(
    state: *mut c_void,
    frame: *const AnchorRenderFrame,
    ui: *const AnchorRenderUiPacket,
    out: *mut AnchorRenderResult,
) -> Status {
    guard(|| {
        if frame.is_null() || out.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        // SAFETY: frame/out are borrowed for this call; ui is optional.
        let frame = unsafe { &*frame };
        let out = unsafe { &mut *out };
        backend.draw_frame(frame, ui, out)
    })
}

unsafe extern "C" fn render_get_caps(
    state: *mut c_void,
    out: *mut AnchorRenderCaps,
) -> Status {
    guard(|| {
        if out.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        // SAFETY: out is caller-writable.
        backend.get_caps(unsafe { &mut *out })
    })
}

unsafe extern "C" fn render_get_stats(
    state: *mut c_void,
    out: *mut AnchorRenderStats,
) -> Status {
    guard(|| {
        if out.is_null() {
            return INVALID;
        }
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        // SAFETY: out is caller-writable.
        backend.get_stats(unsafe { &mut *out })
    })
}

unsafe extern "C" fn render_poll_completions(
    state: *mut c_void,
    out: *mut AnchorRenderResourceResult,
    capacity: u32,
    out_count: *mut u32,
) -> Status {
    guard(|| {
        let Ok(root) = (unsafe { root_from(state) }) else {
            return INVALID;
        };
        let Ok(backend) = (unsafe { backend_from(root) }) else {
            return UNAVAILABLE;
        };
        backend.poll_completions(out, capacity, out_count)
    })
}

pub static ANCHOR_RENDER_VTABLE: AnchorRender = AnchorRender {
    struct_size: size_of::<AnchorRender>() as u32,
    version: VERSION,
    open: render_open,
    resize: render_resize,
    configure: render_configure,
    close: render_close,
    submit_resources: render_submit_resources,
    draw_frame: render_draw_frame,
    get_caps: render_get_caps,
    get_stats: render_get_stats,
    poll_resource_completions: render_poll_completions,
};

/// Rust facade over the `anchor.render/v1` vtable, used by `runtime` and tests.
pub struct RenderService {
    ops: *const AnchorRender,
    state: *mut c_void,
    owned_root: Option<*mut RenderServiceRoot>,
}

impl RenderService {
    /// Opens a scoped service from a resolved launcher provider. The caller keeps the provider
    /// loaded for the whole service lifetime.
    pub unsafe fn open_service(ops: *const c_void, state: *mut c_void) -> Result<Self, Status> {
        if ops.is_null() || state.is_null() {
            return Err(INVALID);
        }
        // SAFETY: ops points to an immutable provider table for the session.
        let table = unsafe { &*ops.cast::<AnchorRender>() };
        if table.struct_size < size_of::<AnchorRender>() as u32 || table.version != VERSION {
            return Err(INVALID);
        }
        Ok(Self {
            ops: ops.cast::<AnchorRender>(),
            state,
            owned_root: None,
        })
    }

    /// Builds an in-process provider with the same vtable layout as the plugin.
    pub fn open_in_process() -> Self {
        let backend = Box::into_raw(Box::new(RenderBackend::default()));
        let root = Box::into_raw(Box::new(RenderServiceRoot {
            backend: backend.cast(),
            resolver: ptr::null(),
            scope: ptr::null_mut(),
            jobs_binding: 0,
            reserved: 0,
        }));
        Self {
            ops: ptr::from_ref(&ANCHOR_RENDER_VTABLE),
            state: root.cast(),
            owned_root: Some(root),
        }
    }

    fn table(&self) -> &AnchorRender {
        // SAFETY: the provider table is immutable and live while this facade is used.
        unsafe { &*self.ops }
    }

    pub fn open(
        &self,
        surface: &AnchorRenderSurface,
        settings: &AnchorRenderSettings,
    ) -> Result<(), Status> {
        // SAFETY: state is live and surface/settings are borrowed for the call.
        let status = unsafe { (self.table().open)(self.state, surface, settings) };
        if status == OK { Ok(()) } else { Err(status) }
    }

    pub fn resize(&self, extent: &AnchorRenderExtent) -> Result<(), Status> {
        // SAFETY: state is live and extent is borrowed for the call.
        let status = unsafe { (self.table().resize)(self.state, extent) };
        if status == OK { Ok(()) } else { Err(status) }
    }

    pub fn configure(&self, settings: &AnchorRenderSettings) -> Result<(), Status> {
        // SAFETY: state is live and settings are borrowed for the call.
        let status = unsafe { (self.table().configure)(self.state, settings) };
        if status == OK { Ok(()) } else { Err(status) }
    }

    pub fn close(&self) -> Result<(), Status> {
        // SAFETY: state is live for the session.
        let status = unsafe { (self.table().close)(self.state) };
        if status == OK { Ok(()) } else { Err(status) }
    }

    pub fn submit_resources(&self, resources: &AnchorRenderResources) -> Result<(), Status> {
        // SAFETY: state is live and resources are borrowed for the call.
        let status = unsafe { (self.table().submit_resources)(self.state, resources) };
        if status == OK { Ok(()) } else { Err(status) }
    }

    pub fn draw_frame(
        &self,
        frame: &AnchorRenderFrame,
        ui: *const AnchorRenderUiPacket,
        out: &mut AnchorRenderResult,
    ) -> Result<(), Status> {
        // SAFETY: state is live and frame/out are borrowed for the call.
        let status = unsafe { (self.table().draw_frame)(self.state, frame, ui, out) };
        if status == OK { Ok(()) } else { Err(status) }
    }

    pub fn caps(&self) -> Result<AnchorRenderCaps, Status> {
        let mut out = AnchorRenderCaps {
            struct_size: size_of::<AnchorRenderCaps>() as u32,
            ..Default::default()
        };
        // SAFETY: out is writable for this call.
        let status = unsafe { (self.table().get_caps)(self.state, &mut out) };
        if status == OK { Ok(out) } else { Err(status) }
    }

    pub fn stats(&self) -> Result<AnchorRenderStats, Status> {
        let mut out = AnchorRenderStats {
            struct_size: size_of::<AnchorRenderStats>() as u32,
            ..Default::default()
        };
        // SAFETY: out is writable for this call.
        let status = unsafe { (self.table().get_stats)(self.state, &mut out) };
        if status == OK { Ok(out) } else { Err(status) }
    }

    pub fn poll_completions(
        &self,
        out: &mut [AnchorRenderResourceResult],
    ) -> Result<u32, Status> {
        let mut count = 0u32;
        // SAFETY: out is writable for out.len() items and count is writable.
        let status = unsafe {
            (self.table().poll_resource_completions)(
                self.state,
                out.as_mut_ptr(),
                out.len() as u32,
                &mut count,
            )
        };
        if status == OK { Ok(count) } else { Err(status) }
    }
}

impl Drop for RenderService {
    fn drop(&mut self) {
        let Some(root) = self.owned_root.take() else {
            return;
        };
        // SAFETY: owned_root implies this facade allocated root and backend in process.
        unsafe {
            let root_ref = &mut *root;
            if !root_ref.backend.is_null() {
                let backend = Box::from_raw(root_ref.backend.cast::<RenderBackend>());
                drop(backend);
                root_ref.backend = ptr::null_mut();
            }
            drop(Box::from_raw(root));
        }
    }
}

#[cfg(windows)]
struct Win32Surface {
    window: isize,
    instance: Option<isize>,
}

#[cfg(windows)]
impl Win32Surface {
    fn new(window: *mut c_void, instance: *mut c_void) -> Option<Self> {
        let window = std::num::NonZeroIsize::new(window as isize)?;
        let instance = std::num::NonZeroIsize::new(instance as isize);
        Some(Self {
            window: window.get(),
            instance: instance.map(|value| value.get()),
        })
    }
}

#[cfg(windows)]
impl raw_window_handle::HasWindowHandle for Win32Surface {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let mut handle = raw_window_handle::Win32WindowHandle::new(
            std::num::NonZeroIsize::new(self.window).expect("non-zero hwnd"),
        );
        handle.hinstance = self.instance.and_then(std::num::NonZeroIsize::new);
        // SAFETY: the HWND and HINSTANCE belong to the live window supplied by the platform.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(handle.into()) })
    }
}

#[cfg(windows)]
impl raw_window_handle::HasDisplayHandle for Win32Surface {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        let handle = raw_window_handle::WindowsDisplayHandle::new();
        // SAFETY: the display handle borrows no resources.
        Ok(unsafe { raw_window_handle::DisplayHandle::borrow_raw(handle.into()) })
    }
}
