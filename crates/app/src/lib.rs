mod map;
mod materials;
mod meshes;
mod workspace;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use window::winit::application::ApplicationHandler;
use window::winit::event::{DeviceEvent, DeviceId, WindowEvent};
use window::winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use window::winit::keyboard::PhysicalKey;
use window::winit::window::{Window, WindowId};

const DEFAULT: scene::AssetId = scene::AssetId([
    0xc0, 0xff, 0xee, 0x00, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
]);

const SCENE_GUID: &str = "c0ffee00-0000-4000-8000-000000000002";

/// Mouse radians per pixel in play mode. Matches `render::Camera`'s free-fly sensitivity.
const LOOK_SENSITIVITY: f32 = 0.002;
const MAX_PITCH: f32 = 89_f32.to_radians();

pub struct App {
    editor: Option<editor::Editor>,
    render: Option<render::Context>,
    window: Option<Window>,
    input: input::Input,
    camera: render::Camera,
    scene: scene::Scene,
    default_material: scene::MaterialRef,
    error_material: scene::MaterialRef,
    materials: materials::MaterialTable,
    meshes: meshes::MeshTable,
    gpu: HashMap<scene::AssetId, materials::GpuSlot>,
    skyboxes: HashMap<scene::AssetId, PathBuf>,
    skybox_gpu: Option<(scene::AssetId, render::TextureId)>,
    extract: scene::Extract,
    physics: Option<physics::Physics>,
    /// Entity whose eyes the camera sits behind while playing, set by `P`.
    play: Option<scene::Entity>,
    view_yaw: f32,
    view_pitch: f32,
    last_frame: Option<std::time::Instant>,
    looking: bool,
    scene_path: Option<PathBuf>,
    scene_guid: String,
    file_status: String,
    workspace: Option<workspace::Session>,
    pending_workspace: Option<PathBuf>,
}

impl App {
    fn request_redraw(&self) {
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }

    fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), ()> {
        let format = {
            let Some(render) = self.render.as_mut() else {
                return Ok(());
            };
            if let Err(err) = render.resize(width, height) {
                eprintln!("failed to resize swapchain: {err}");
                return Err(());
            }
            render.color_format()
        };
        if let Some(editor) = self.editor.as_mut()
            && let Err(err) = editor.sync_format(format)
        {
            eprintln!("failed to resize editor: {err}");
            return Err(());
        }
        Ok(())
    }

    fn apply_actions(&mut self, actions: Vec<editor::EditorAction>) {
        for action in actions {
            match action {
                editor::EditorAction::Open => self.open_scene(),
                editor::EditorAction::ImportModel => self.import_model(),
                editor::EditorAction::Save => self.save_scene(false),
                editor::EditorAction::SaveAs => self.save_scene(true),
                editor::EditorAction::AssignMaterial { path, .. } => {
                    if let Err(err) = self.materials.load(&path) {
                        self.materials.note(err);
                    }
                }
                editor::EditorAction::AssignSkybox { id, path } => {
                    self.skyboxes.insert(id, path);
                }
                editor::EditorAction::MaterialEdited {
                    path,
                    document,
                    write_disk,
                } => {
                    if let Err(err) = self.materials.edit(&path, &document, write_disk) {
                        self.materials.note(err);
                    }
                }
                editor::EditorAction::RestoreMaterials { entries } => {
                    for (path, document) in entries {
                        if let Err(err) = self.materials.edit(&path, &document, true) {
                            self.materials.note(err);
                        }
                    }
                }
                editor::EditorAction::NewWorkspace => self.new_workspace(),
                editor::EditorAction::OpenWorkspace => self.open_workspace(),
                editor::EditorAction::Status(message) => self.file_status = message,
            }
        }
    }

    fn new_workspace(&mut self) {
        let Some(path) = workspace_dialog(self.window.as_ref())
            .save_file()
            .map(workspace::ensure_anchor)
        else {
            return;
        };
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("workspace")
            .to_string();
        let anchor = workspace::Anchor {
            name,
            version: workspace::VERSION,
            editor: workspace::DEFAULT_EDITOR.to_string(),
            engine: workspace::DEFAULT_ENGINE.to_string(),
            start_scene: String::new(),
        };
        self.persist_editor_settings();
        self.persist_engine_settings();
        if let Err(err) = workspace::save(&path, &anchor) {
            eprintln!("failed to create workspace: {err}");
            self.file_status = format!("Workspace failed: {err}");
            return;
        }
        self.activate_workspace(path, anchor);
    }

    fn open_workspace(&mut self) {
        let Some(path) = workspace_dialog(self.window.as_ref()).pick_file() else {
            return;
        };
        self.open_workspace_at(path);
    }

    fn open_workspace_at(&mut self, path: PathBuf) {
        self.persist_editor_settings();
        self.persist_engine_settings();
        match workspace::load(&path) {
            Ok(anchor) => self.activate_workspace(path, anchor),
            Err(err) => {
                eprintln!("failed to open workspace: {err}");
                self.file_status = format!("Workspace failed: {err}");
            }
        }
    }

    fn activate_workspace(&mut self, anchor_path: PathBuf, anchor: workspace::Anchor) {
        let editor_path = workspace::editor_path(&anchor_path, &anchor.editor);
        let engine_path = workspace::engine_path(&anchor_path, &anchor.engine);
        let name = anchor.name;
        let mut persist_editor = true;
        let mut persist_engine = true;
        let mut note = None;
        match editor::load_settings(&editor_path) {
            Ok(settings) => {
                if let Some(editor) = self.editor.as_mut() {
                    editor.apply_settings(settings);
                }
            }
            Err(editor::SettingsError::Missing) => {
                let Some(settings) = self.editor.as_ref().map(|editor| editor.export_settings())
                else {
                    self.file_status = "Workspace failed: editor is not ready".to_string();
                    return;
                };
                if let Err(err) = editor::save_settings(&editor_path, &settings) {
                    eprintln!("failed to create editor settings: {err}");
                    note = Some(err);
                }
            }
            Err(editor::SettingsError::Invalid(err)) => {
                eprintln!("failed to read editor settings: {err}");
                if let Some(editor) = self.editor.as_mut() {
                    editor.apply_settings(editor::EditorSettings::fallback());
                }
                persist_editor = false;
                note = Some(err);
            }
        }
        match editor::load_engine_settings(&engine_path) {
            Ok(settings) => {
                if let Some(editor) = self.editor.as_mut() {
                    editor.apply_engine_settings(settings);
                }
            }
            Err(editor::EngineSettingsError::Missing) => {
                let Some(settings) = self
                    .editor
                    .as_ref()
                    .map(|editor| editor.export_engine_settings())
                else {
                    self.file_status = "Workspace failed: editor is not ready".to_string();
                    return;
                };
                if let Err(err) = editor::save_engine_settings(&engine_path, &settings) {
                    eprintln!("failed to create engine settings: {err}");
                    note = Some(err);
                }
            }
            Err(editor::EngineSettingsError::Invalid(err)) => {
                eprintln!("failed to read engine settings: {err}");
                if let Some(editor) = self.editor.as_mut() {
                    editor.apply_engine_settings(editor::EngineSettings::fallback());
                }
                persist_engine = false;
                note = Some(err);
            }
        }
        self.sync_engine_settings();
        let start_scene = anchor.start_scene.trim().to_string();
        self.workspace = Some(workspace::Session {
            anchor_path: anchor_path.clone(),
            editor_path,
            engine_path,
            persist_editor,
            persist_engine,
        });
        let opened = self
            .workspace
            .as_ref()
            .map(|session| session.anchor_path.display().to_string())
            .unwrap_or_default();
        self.file_status = match note {
            Some(err) if persist_editor && persist_engine => format!("Workspace failed: {err}"),
            Some(err) => format!("Workspace {name} ({err})"),
            None => format!("Workspace {name} ({opened})"),
        };
        if !start_scene.is_empty() {
            let scene = workspace::start_scene_path(&anchor_path, &start_scene);
            self.open_scene_at(scene);
        }
    }

    fn persist_editor_settings(&mut self) {
        let Some(session) = self.workspace.as_ref() else {
            return;
        };
        if !session.persist_editor {
            return;
        }
        let path = session.editor_path.clone();
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let settings = editor.export_settings();
        if let Err(err) = editor::save_settings(&path, &settings) {
            eprintln!("failed to save editor settings: {err}");
        }
    }

    fn persist_engine_settings(&mut self) {
        let Some(session) = self.workspace.as_ref() else {
            return;
        };
        if !session.persist_engine {
            return;
        }
        let path = session.engine_path.clone();
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let settings = editor.export_engine_settings();
        if let Err(err) = editor::save_engine_settings(&path, &settings) {
            eprintln!("failed to save engine settings: {err}");
        }
    }

    fn sync_engine_settings(&mut self) {
        let supported = self.render.as_ref().map(|render| render.supported_msaa());
        if let (Some(editor), Some(supported)) = (self.editor.as_mut(), supported) {
            editor.set_msaa_supported(supported);
        }
        let Some(settings) = self
            .editor
            .as_ref()
            .map(|editor| editor.render_settings().clone())
        else {
            return;
        };
        if let Some(render) = self.render.as_mut()
            && let Err(err) = render.set_settings(settings)
        {
            eprintln!("failed to apply engine settings: {err}");
        }
        let physics_settings = self
            .editor
            .as_ref()
            .map(|editor| editor.physics_settings().clone());
        if let (Some(physics), Some(settings)) = (self.physics.as_mut(), physics_settings)
            && let Err(err) = physics.apply_settings(&settings)
        {
            eprintln!("failed to apply physics settings: {err}");
        }
    }

    fn save_scene(&mut self, save_as: bool) {
        let Some(path) = self.pick_save_path(save_as) else {
            return;
        };
        match write_scene(
            &self.scene,
            &self.scene_guid,
            &path,
            &self.materials,
            &self.meshes,
            &self.skyboxes,
        ) {
            Ok(warning) => {
                self.file_status = match warning {
                    Some(warning) => format!("Saved {} ({warning})", path.display()),
                    None => format!("Saved {}", path.display()),
                };
                self.scene_path = Some(path);
            }
            Err(err) => {
                eprintln!("failed to save scene: {err}");
                self.file_status = format!("Save failed: {err}");
            }
        }
    }

    fn import_model(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let Some(source) = model_dialog(window).pick_file() else {
            return;
        };
        let Some(output) = rfd::FileDialog::new()
            .set_parent(window)
            .set_title("Import into folder")
            .pick_folder()
        else {
            return;
        };
        match asset::import_model(&source, &output) {
            Ok(report) => {
                let warnings = report.warnings.join("; ");
                self.open_scene_at(report.scene);
                if !warnings.is_empty() {
                    self.file_status = format!("{} ({warnings})", self.file_status);
                }
            }
            Err(err) => {
                eprintln!("failed to import model: {err}");
                self.file_status = format!("Import failed: {err}");
            }
        }
    }

    fn open_scene(&mut self) {
        let Some(path) = self.pick_open_path() else {
            return;
        };
        self.open_scene_at(path);
    }

    fn open_scene_at(&mut self, path: PathBuf) {
        let _frame = profile::frame!("open scene");
        profile::message(&path.display().to_string());
        let started = std::time::Instant::now();
        match read_scene(&path) {
            Ok(loaded) => {
                let parsed = started.elapsed();
                self.release_skybox();
                let directory = path.parent().unwrap_or_else(|| Path::new("."));
                let mut wanted_materials = HashMap::new();
                for (guid, stored) in &loaded.materials {
                    let Some(id) = scene::AssetId::parse(guid) else {
                        self.materials.note(format!("asset guid: {guid}"));
                        continue;
                    };
                    wanted_materials.insert(id, asset::resolve_stored(stored, directory));
                }
                let mut wanted_meshes = HashMap::new();
                for (guid, stored) in &loaded.meshes {
                    let Some(id) = scene::AssetId::parse(guid) else {
                        self.file_status = format!("mesh guid: {guid}");
                        continue;
                    };
                    wanted_meshes.insert(id, asset::resolve_stored(stored, directory));
                }

                let dropped_materials = self.materials.retain(|id, entry| {
                    wanted_materials
                        .get(&id)
                        .is_some_and(|path| entry.path == *path)
                });
                for id in dropped_materials {
                    materials::release_slot_for(self.render.as_mut(), self.gpu.remove(&id));
                }
                let dropped_meshes = self.meshes.retain(|id, entry| {
                    wanted_meshes
                        .get(&id)
                        .is_some_and(|path| entry.path == *path)
                });
                if let Some(render) = self.render.as_mut() {
                    for id in dropped_meshes {
                        render.free_mesh(id);
                    }
                }

                let material_jobs: Vec<_> = wanted_materials
                    .into_iter()
                    .filter(|(id, path)| !self.materials.path_matches(*id, path))
                    .collect();
                let material_results: Vec<_> = material_jobs
                    .into_par_iter()
                    .map(|(id, absolute)| {
                        let _fiber = profile::enter_fiber();
                        let _span = profile::span!("load_material", profile::COLOR_ASSET);
                        match asset::load_material(&absolute) {
                            Ok(document) => Ok((id, absolute, document)),
                            Err(err) => Err((id, absolute, err.to_string())),
                        }
                    })
                    .collect();
                for result in material_results {
                    match result {
                        Ok((id, absolute, document)) => {
                            self.materials.insert_loaded_doc(id, &absolute, document);
                        }
                        Err((id, absolute, err)) => {
                            self.materials.insert_failed(id, &absolute, err);
                        }
                    }
                }

                let mesh_jobs: Vec<_> = wanted_meshes
                    .into_iter()
                    .filter(|(id, path)| !self.meshes.path_matches(*id, path))
                    .collect();
                let mesh_results: Vec<_> = mesh_jobs
                    .into_par_iter()
                    .map(|(id, absolute)| {
                        let _fiber = profile::enter_fiber();
                        let _span = profile::span!("read_mesh", profile::COLOR_ASSET);
                        match asset::read_mesh(&absolute) {
                            Ok(data) => Ok((id, absolute, data)),
                            Err(err) => Err((id, err.to_string())),
                        }
                    })
                    .collect();
                for result in mesh_results {
                    match result {
                        Ok((id, absolute, data)) => self.meshes.insert_loaded(id, &absolute, data),
                        Err((id, err)) => {
                            self.file_status = format!("mesh {}: {err}", id.canonical());
                        }
                    }
                }

                let assets = started.elapsed().saturating_sub(parsed);
                let textures = self.materials.texture_sources();
                let texture_count = textures.len();
                let recooked = textures
                    .par_iter()
                    .filter(|source| {
                        let _fiber = profile::enter_fiber();
                        let _span = profile::span!("cook", profile::COLOR_ASSET);
                        asset::ensure_cooked(source)
                            .map(|cooked| cooked.rebuilt)
                            .unwrap_or(false)
                    })
                    .count();
                self.skyboxes = loaded.skyboxes;
                self.scene = loaded.scene;
                self.scene_guid = loaded.guid;
                self.scene_path = Some(path.clone());
                if let Some(physics) = self.physics.as_mut() {
                    physics.clear();
                }
                if let Some(editor) = self.editor.as_mut() {
                    editor.clear_selection();
                    editor.clear_history();
                }
                self.scene.update();
                let elapsed = started.elapsed();
                eprintln!(
                    "open {} in {elapsed:?} (parse {parsed:?}, assets {assets:?}, {texture_count} textures, {recooked} recooked)",
                    path.display()
                );
                self.file_status = format!("Opened {} ({elapsed:.1?})", path.display());
            }
            Err(err) => {
                eprintln!("failed to open scene: {err}");
                self.file_status = format!("Open failed: {err}");
            }
        }
    }

    fn pick_save_path(&self, save_as: bool) -> Option<PathBuf> {
        if !save_as && let Some(path) = self.scene_path.clone() {
            return Some(path);
        }
        file_dialog(self.window.as_ref())
            .save_file()
            .map(ensure_ron)
    }

    fn pick_open_path(&self) -> Option<PathBuf> {
        file_dialog(self.window.as_ref()).pick_file()
    }

    fn sync_materials(&mut self) {
        sync_materials_of(self);
    }

    fn sync_meshes(&mut self) {
        let Some(render) = self.render.as_mut() else {
            return;
        };
        self.meshes.sync(render);
    }

    fn release_skybox(&mut self) {
        let Some((id, _)) = self.skybox_gpu.take() else {
            return;
        };
        if let Some(render) = self.render.as_mut() {
            let _ = render.release_texture(id);
        }
    }

    fn skybox_texture_index(&mut self) -> u32 {
        let Some(id) = self
            .extract
            .environment
            .as_ref()
            .and_then(|environment| environment.skybox)
        else {
            self.release_skybox();
            return u32::MAX;
        };
        let Some(path) = self.skyboxes.get(&id).cloned() else {
            self.release_skybox();
            return u32::MAX;
        };
        if self
            .skybox_gpu
            .as_ref()
            .is_some_and(|(resident, _)| *resident != id)
        {
            self.release_skybox();
        }
        let Some(render) = self.render.as_mut() else {
            return u32::MAX;
        };
        if self.skybox_gpu.is_none() {
            let cooked = match asset::ensure_cooked(&path) {
                Ok(cooked) => cooked,
                Err(err) => {
                    self.file_status = err.to_string();
                    return u32::MAX;
                }
            };
            match render.request_texture(id, render::TextureClass::Linear, &cooked.ktx2) {
                Ok(texture) => self.skybox_gpu = Some((id, texture)),
                Err(err) => {
                    self.file_status = err.to_string();
                    return u32::MAX;
                }
            }
        }
        let Some((_, texture)) = self.skybox_gpu else {
            return u32::MAX;
        };
        render.texture_index(texture).unwrap_or(u32::MAX)
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let window = match window::create(event_loop) {
            Ok(window) => window,
            Err(err) => {
                eprintln!("failed to create window: {err}");
                event_loop.exit();
                return;
            }
        };
        let size = window.inner_size();
        let mut render = match render::Context::new(&window, size.width, size.height) {
            Ok(render) => render,
            Err(err) => {
                eprintln!("failed to initialize Vulkan: {err}");
                event_loop.exit();
                return;
            }
        };
        let material = match render.create_material(render::MaterialDesc::Pbr {
            color: [0.5, 0.5, 0.5, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            alpha_cutoff: 0.0,
            albedo: render.fallback_texture(render::TextureClass::Color),
            normal: render.fallback_texture(render::TextureClass::Normal),
            orm: render.fallback_texture(render::TextureClass::Orm),
            sampler: render::SamplerId::LinearRepeat,
        }) {
            Ok(material) => material,
            Err(err) => {
                eprintln!("failed to create material: {err}");
                event_loop.exit();
                return;
            }
        };
        let error = match render.create_material(render::MaterialDesc::Unlit {
            color: [1.0, 0.0, 1.0, 1.0],
            albedo: render.error_texture(),
            sampler: render::SamplerId::LinearRepeat,
        }) {
            Ok(material) => material,
            Err(err) => {
                eprintln!("failed to create material: {err}");
                event_loop.exit();
                return;
            }
        };

        let editor = match editor::Editor::new(&mut render, &window) {
            Ok(editor) => editor,
            Err(err) => {
                eprintln!("failed to create editor: {err}");
                event_loop.exit();
                return;
            }
        };

        let material = scene::MaterialRef {
            index: material.index,
            generation: material.generation,
        };
        attach_child_mesh(&mut self.scene, DEFAULT);
        self.default_material = material;
        self.error_material = scene::MaterialRef {
            index: error.index,
            generation: error.generation,
        };
        window.request_redraw();
        self.editor = Some(editor);
        self.render = Some(render);
        self.window = Some(window);
        if let Some(path) = self.pending_workspace.take() {
            self.open_workspace_at(path);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let egui_repaint = {
            let App { editor, window, .. } = self;
            match (editor.as_mut(), window.as_ref()) {
                (Some(editor), Some(window)) => editor.on_window_event(window, &event),
                _ => false,
            }
        };
        if egui_repaint {
            self.request_redraw();
        }

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if self.resize_surface(size.width, size.height).is_err() {
                    event_loop.exit();
                    return;
                }
                if size.width > 0 && size.height > 0 {
                    self.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if self.window.is_none() {
                    profile::frame_mark();
                    return;
                }
                let _frame = profile::span!("frame", profile::COLOR_FRAME);
                let now = std::time::Instant::now();
                let dt = self
                    .last_frame
                    .map(|then| (now - then).as_secs_f32())
                    .unwrap_or(0.0)
                    .min(0.1);
                self.last_frame = Some(now);
                let keyboard_captured = self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.wants_keyboard());
                if !keyboard_captured {
                    if self.play.is_none() && self.input.key_pressed(input::Key::P) {
                        self.play = self.scene.iter::<scene::Character>().next().map(|(e, _)| e);
                        if let Some(entity) = self.play {
                            // Yaw from the entity's facing, so play mode starts where the scene put it.
                            self.view_yaw = self
                                .scene
                                .local(entity)
                                .map(|transform| transform.rotation * scene::Vec3::NEG_Z)
                                .map(|forward| forward.x.atan2(-forward.z))
                                .unwrap_or(0.0);
                            self.view_pitch = 0.0;
                        }
                    } else if self.play.is_some() && self.input.key_pressed(input::Key::Escape) {
                        self.play = None;
                    }
                }
                if self.play.is_some() {
                    let delta = self.input.mouse_delta();
                    self.view_yaw += delta[0] * LOOK_SENSITIVITY;
                    self.view_pitch =
                        (self.view_pitch - delta[1] * LOOK_SENSITIVITY).clamp(-MAX_PITCH, MAX_PITCH);
                } else {
                    let _span = profile::span!("camera", profile::COLOR_FRAME);
                    drive_camera(
                        &mut self.camera,
                        &self.input,
                        dt,
                        self.looking,
                        keyboard_captured,
                    );
                }
                let extent = self
                    .window
                    .as_ref()
                    .map(|window| window.inner_size())
                    .unwrap_or_default();
                let views = material_bindings(&self.materials);
                let actions = {
                    let _span = profile::span!("editor", profile::COLOR_FRAME);
                    let App {
                        editor,
                        camera,
                        scene,
                        window,
                        file_status,
                        meshes,
                        ..
                    } = self;
                    if let (Some(editor), Some(window)) = (editor.as_mut(), window.as_ref()) {
                        editor.begin_frame(
                            window,
                            editor::FrameView {
                                camera,
                                scene,
                                default_material: DEFAULT,
                                materials: &views,
                                dt,
                                extent: [extent.width, extent.height],
                                status: file_status,
                                meshes: meshes,
                            },
                        )
                    } else {
                        Vec::new()
                    }
                };
                {
                    let _span = profile::span!("actions", profile::COLOR_FRAME);
                    if !actions.is_empty() {
                        self.apply_actions(actions);
                        self.request_redraw();
                    }
                }
                self.sync_engine_settings();
                {
                    let _span = profile::span!("scene", profile::COLOR_FRAME);
                    self.scene.update();
                }
                // temp hack: physics stepped from the redraw loop until the sim layer exists
                if let Some(physics) = self.physics.as_mut() {
                    let _span = profile::span!("physics", profile::COLOR_PHYSICS);
                    physics.sync(&self.scene);
                    let command = sample_user_cmd(
                        &self.input,
                        physics.tick(),
                        [self.view_yaw, self.view_pitch],
                        keyboard_captured,
                        self.play.is_some(),
                    );
                    match physics.advance(dt, &[command]) {
                        Ok(steps) if steps > 0 => {
                            physics.write_back(&mut self.scene);
                            self.scene.update();
                        }
                        Ok(_) => {}
                        Err(err) => {
                            // One report per frame at the boundary, never inside the tick loop.
                            if self.file_status.is_empty() {
                                self.file_status = format!("Physics: {err}");
                            }
                        }
                    }
                    if let Some(entity) = self.play
                        && let Some(pose) = physics.character_pose(entity)
                    {
                        self.camera.set_pose(pose.eye, pose.yaw, pose.pitch);
                    }
                }
                {
                    let _span = profile::span!("materials", profile::COLOR_FRAME);
                    self.sync_materials();
                }
                {
                    let _span = profile::span!("meshes", profile::COLOR_FRAME);
                    self.sync_meshes();
                }
                let error_material = self.error_material;
                let mut refs = HashMap::new();
                refs.insert(DEFAULT, self.default_material);
                for (id, slot) in &self.gpu {
                    if self
                        .materials
                        .get(*id)
                        .is_some_and(|entry| entry.error.is_none())
                    {
                        refs.insert(
                            *id,
                            scene::MaterialRef {
                                index: slot.id.index,
                                generation: slot.id.generation,
                            },
                        );
                    }
                }
                {
                    let _span = profile::span!("extract", profile::COLOR_FRAME);
                    self.scene.extract_into(&mut self.extract, |asset| {
                        Some(refs.get(&asset).copied().unwrap_or(error_material))
                    });
                }
                profile::plot_frame_ms(f64::from(dt) * 1000.0);
                profile::plot_entities(self.scene.len() as f64);
                profile::plot_draws(self.extract.draws.len() as f64);
                profile::plot_lights(self.extract.lights.len() as f64);
                profile::plot_physics_bodies(
                    self.physics
                        .as_ref()
                        .map_or(0, |physics| physics.body_count()) as f64,
                );
                let skybox_texture = self.skybox_texture_index();
                let target = self
                    .editor
                    .as_ref()
                    .and_then(|editor| editor.viewport_pixels())
                    .map(render::RenderTarget::Viewport)
                    .unwrap_or(render::RenderTarget::Viewport([1, 1]));
                let editor = std::cell::RefCell::new(self.editor.take());
                let draw = {
                    let _span = profile::span!("draw", profile::COLOR_FRAME);
                    let Some(render) = self.render.as_mut() else {
                        self.editor = editor.into_inner();
                        profile::frame_mark();
                        return;
                    };
                    render.draw(
                        &self.camera,
                        &self.extract.draws,
                        &self.extract.lights,
                        self.extract.environment,
                        skybox_texture,
                        target,
                        |queue| {
                            editor
                                .borrow_mut()
                                .as_mut()
                                .map(|editor| editor.prepare(queue))
                                .unwrap_or(Ok(()))
                        },
                        |overlay| {
                            editor
                                .borrow_mut()
                                .as_mut()
                                .map(|editor| editor.paint(overlay))
                                .unwrap_or(Ok(()))
                        },
                    )
                };
                self.editor = editor.into_inner();
                let mut failed = false;
                match draw {
                    Ok(render::DrawStatus::Ok) => {}
                    Ok(render::DrawStatus::OutOfDate) => {
                        let size = self
                            .window
                            .as_ref()
                            .map(|window| window.inner_size())
                            .unwrap_or_default();
                        if self.resize_surface(size.width, size.height).is_err() {
                            failed = true;
                        } else if size.width > 0 && size.height > 0 {
                            self.request_redraw();
                        }
                    }
                    Err(err) => {
                        eprintln!("failed to draw: {err}");
                        failed = true;
                    }
                }
                let ctrl = self.input.key(input::Key::ControlLeft)
                    || self.input.key(input::Key::ControlRight);
                let save_shortcut = ctrl
                    && self.input.key_pressed(input::Key::S)
                    && !self
                        .editor
                        .as_ref()
                        .is_some_and(|editor| editor.wants_keyboard());
                if save_shortcut {
                    self.save_scene(false);
                    self.request_redraw();
                }
                self.input.end_frame();
                if failed {
                    profile::frame_mark();
                    event_loop.exit();
                    return;
                }
                let repaint = self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.wants_repaint());
                let streaming = self
                    .render
                    .as_ref()
                    .is_some_and(|render| render.streaming());
                if repaint
                    || self.input.any_down()
                    || self.looking
                    || streaming
                    || self.play.is_some()
                    || self
                        .physics
                        .as_ref()
                        .is_some_and(|physics| physics.is_active())
                {
                    let size = self
                        .window
                        .as_ref()
                        .map(|window| window.inner_size())
                        .unwrap_or_default();
                    if size.width > 0 && size.height > 0 {
                        self.request_redraw();
                    }
                }
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                if is_synthetic && event.state.is_pressed() {
                    return;
                }
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                let Some(key) = map::key(code) else {
                    return;
                };
                self.input
                    .set_key(key, event.state.is_pressed(), event.repeat);
                self.request_redraw();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let Some(button) = map::mouse_button(button) else {
                    return;
                };
                let pressed = state.is_pressed();
                if button == input::MouseButton::Right {
                    if pressed {
                        let cursor = self.input.cursor();
                        self.looking = self.editor.as_ref().is_some_and(|editor| {
                            editor.pointer_in_viewport(cursor) && !editor.egui_is_using_pointer()
                        });
                    } else {
                        self.looking = false;
                    }
                }
                self.input.set_mouse_button(button, pressed);
                self.request_redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.input.set_cursor(position.x as f32, position.y as f32);
                self.request_redraw();
            }
            WindowEvent::CursorEntered { .. } => {
                self.input.set_cursor_inside(true);
                self.request_redraw();
            }
            WindowEvent::CursorLeft { .. } => {
                self.input.set_cursor_inside(false);
                self.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = map::scroll(delta);
                let cursor = self.input.cursor();
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.pointer_in_viewport(cursor))
                {
                    self.input.add_scroll(x, y);
                }
                self.request_redraw();
            }
            WindowEvent::Focused(focused) => {
                self.input.set_focused(focused);
                self.request_redraw();
            }
            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        let DeviceEvent::MouseMotion { delta } = event else {
            return;
        };
        if self.input.focused() && self.input.cursor_inside() {
            self.input.add_mouse_delta(delta.0 as f32, delta.1 as f32);
            self.request_redraw();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.persist_editor_settings();
        self.persist_engine_settings();
    }
}

pub fn run() -> Result<(), window::winit::error::EventLoopError> {
    let _ = rayon::ThreadPoolBuilder::new()
        .thread_name(|index| format!("rayon-{index}"))
        .start_handler(|_| {
            let name = std::thread::current()
                .name()
                .unwrap_or("rayon")
                .to_owned();
            profile::set_thread_name(&name);
        })
        .build_global();
    let pending_workspace = std::env::args_os().nth(1).map(PathBuf::from);
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let physics = match physics::Physics::new(&physics::PhysicsSettings::default()) {
        Ok(physics) => Some(physics),
        Err(err) => {
            eprintln!("failed to initialize physics: {err}");
            None
        }
    };
    event_loop.run_app(&mut App {
        editor: None,
        render: None,
        window: None,
        input: input::Input::default(),
        camera: render::Camera::new(),
        scene: demo_scene(),
        default_material: scene::MaterialRef {
            index: 0,
            generation: 0,
        },
        error_material: scene::MaterialRef {
            index: 0,
            generation: 0,
        },
        materials: materials::MaterialTable::default(),
        meshes: meshes::MeshTable::default(),
        gpu: HashMap::new(),
        skyboxes: HashMap::new(),
        skybox_gpu: None,
        extract: scene::Extract::default(),
        physics,
        play: None,
        view_yaw: 0.0,
        view_pitch: 0.0,
        last_frame: None,
        looking: false,
        scene_path: None,
        scene_guid: SCENE_GUID.to_string(),
        file_status: String::new(),
        workspace: None,
        pending_workspace,
    })
}

fn file_dialog(window: Option<&Window>) -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new().add_filter("Scene", &["ron"]);
    match window {
        Some(window) => dialog.set_parent(window),
        None => dialog,
    }
}

fn model_dialog(window: &Window) -> rfd::FileDialog {
    rfd::FileDialog::new()
        .set_parent(window)
        .add_filter("glTF", &["gltf", "glb"])
}

fn workspace_dialog(window: Option<&Window>) -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new().add_filter("Workspace", &["anchor"]);
    match window {
        Some(window) => dialog.set_parent(window),
        None => dialog,
    }
}

fn ensure_ron(path: PathBuf) -> PathBuf {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ron"))
    {
        path
    } else {
        path.with_extension("ron")
    }
}

fn write_scene(
    scene: &scene::Scene,
    guid: &str,
    path: &Path,
    materials: &materials::MaterialTable,
    meshes: &meshes::MeshTable,
    skyboxes: &HashMap<scene::AssetId, PathBuf>,
) -> Result<Option<String>, String> {
    let mut document = asset::scene_to_document(scene, guid, &asset::Assets::default())
        .map_err(|err| err.to_string())?;
    let mut outside = false;
    for (id, material_path) in materials.files() {
        if id == DEFAULT {
            continue;
        }
        let referenced = scene
            .iter::<scene::MeshRenderer>()
            .any(|(_, mesh)| mesh.material == id);
        if !referenced {
            continue;
        }
        let (stored, is_outside) = asset::scene_material_path(&material_path, path);
        outside |= is_outside;
        document.materials.insert(id.canonical(), stored);
    }
    for (id, mesh_path) in meshes.files() {
        let referenced = scene
            .iter::<scene::MeshRenderer>()
            .any(|(_, mesh)| matches!(mesh.model, scene::Model::Mesh(source) if source == id));
        if !referenced {
            continue;
        }
        let (stored, is_outside) = asset::scene_material_path(&mesh_path, path);
        outside |= is_outside;
        document.meshes.insert(id.canonical(), stored);
    }
    for node in &mut document.nodes {
        let Some(environment) = node.environment.as_mut() else {
            continue;
        };
        let Some(reference) = environment.skybox.as_deref() else {
            continue;
        };
        let Some(id) = scene::AssetId::parse(reference) else {
            continue;
        };
        let Some(source) = skyboxes.get(&id) else {
            continue;
        };
        let (stored, is_outside) = asset::scene_material_path(source, path);
        outside |= is_outside;
        environment.skybox = Some(stored);
    }
    let text = asset::format_document(&document).map_err(|err| err.to_string())?;
    std::fs::write(path, text).map_err(|err| err.to_string())?;
    Ok(outside.then(|| {
        "an asset is outside the scene folder and was saved with an absolute path".to_string()
    }))
}

struct LoadedScene {
    scene: scene::Scene,
    guid: String,
    materials: std::collections::BTreeMap<String, String>,
    meshes: std::collections::BTreeMap<String, String>,
    skyboxes: HashMap<scene::AssetId, PathBuf>,
}

fn read_scene(path: &Path) -> Result<LoadedScene, String> {
    let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    let document = asset::parse_document(&text).map_err(|err| err.to_string())?;
    if scene::AssetId::parse(&document.guid).is_none() {
        return Err(format!("asset guid: {}", document.guid));
    }
    let guid = document.guid.clone();
    let materials = document.materials.clone();
    let meshes = document.meshes.clone();
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let (assets, skyboxes) = skybox_assets(&document, directory)?;
    let scene = asset::document_to_scene(&document, &assets).map_err(|err| err.to_string())?;
    Ok(LoadedScene {
        scene,
        guid,
        materials,
        meshes,
        skyboxes,
    })
}

fn skybox_assets(
    document: &asset::Document,
    directory: &Path,
) -> Result<(asset::Assets, HashMap<scene::AssetId, PathBuf>), String> {
    let mut assets = asset::Assets::default();
    let mut skyboxes = HashMap::new();
    for node in &document.nodes {
        let Some(reference) = node
            .environment
            .as_ref()
            .and_then(|environment| environment.skybox.clone())
        else {
            continue;
        };
        if scene::AssetId::parse(&reference).is_some() {
            continue;
        }
        let absolute = asset::resolve_stored(&reference, directory);
        let cooked = asset::ensure_cooked(&absolute).map_err(|err| err.to_string())?;
        assets
            .insert_material(&reference, &cooked.id.canonical())
            .map_err(|err| err.to_string())?;
        skyboxes.insert(cooked.id, absolute);
    }
    Ok((assets, skyboxes))
}

fn material_bindings(table: &materials::MaterialTable) -> Vec<editor::MaterialBinding> {
    table
        .views()
        .into_iter()
        .map(|view| editor::MaterialBinding {
            id: view.id,
            path: view.path,
            document: view.document,
            error: view.error,
        })
        .collect()
}

fn sync_materials_of(app: &mut App) {
    if let Some(render) = app.render.as_mut() {
        app.materials.sync(render, &mut app.gpu);
    }
    let ids: Vec<_> = app
        .scene
        .iter::<scene::MeshRenderer>()
        .map(|(_, mesh)| mesh.material)
        .collect();
    for id in ids {
        if id != DEFAULT {
            app.materials.mark_missing(id);
        }
    }
    if let Some(status) = app.materials.take_status() {
        app.file_status = status;
    }
}

fn demo_scene() -> scene::Scene {
    let mut scene = scene::Scene::new();
    let root = scene.spawn();
    scene.insert(root, scene::Name::new("Root")).expect("root");
    let child = scene.spawn_child(root).expect("root");
    scene
        .insert(child, scene::Name::new("Child"))
        .expect("child");
    scene
        .set_local_position(child, scene::Vec3::X)
        .expect("child");
    spawn_physics_demo(&mut scene);
    scene.update();
    scene
}

fn spawn_physics_demo(scene: &mut scene::Scene) {
    let floor = scene.spawn();
    scene
        .insert(floor, scene::Name::new("Floor"))
        .expect("floor");
    scene
        .insert(
            floor,
            scene::MeshRenderer {
                model: scene::Model::Primitive(scene::Primitive::Cube),
                material: DEFAULT,
            },
        )
        .expect("floor");
    scene
        .insert(
            floor,
            scene::Collider {
                shape: scene::ColliderShape::Box {
                    half_extent: scene::Vec3::new(10.0, 0.5, 10.0),
                },
                layer: scene::CollisionLayer::World,
                ..scene::Collider::default()
            },
        )
        .expect("floor");
    scene
        .insert(floor, scene::RigidBody::new(scene::MotionType::Static))
        .expect("floor");
    scene
        .set_local_position(floor, scene::Vec3::new(0.0, -0.5, 0.0))
        .expect("floor");
    scene
        .set_local_scale(floor, scene::Vec3::new(20.0, 1.0, 20.0))
        .expect("floor");

    let player = scene.spawn();
    scene
        .insert(player, scene::Name::new("Player"))
        .expect("player");
    scene
        .insert(
            player,
            scene::MeshRenderer {
                model: scene::Model::Primitive(scene::Primitive::Capsule),
                material: DEFAULT,
            },
        )
        .expect("player");
    scene
        .insert(player, scene::Character::default())
        .expect("player");
    scene
        .set_local_position(player, scene::Vec3::new(0.0, 0.1, 3.0))
        .expect("player");

    for (index, height) in [3.0_f32, 5.0, 7.0].into_iter().enumerate() {
        let cube = scene.spawn();
        scene
            .insert(cube, scene::Name::new(format!("Cube {index}")))
            .expect("cube");
        scene
            .insert(
                cube,
                scene::MeshRenderer {
                    model: scene::Model::Primitive(scene::Primitive::Cube),
                    material: DEFAULT,
                },
            )
            .expect("cube");
        scene
            .insert(cube, scene::Collider::from_primitive(scene::Primitive::Cube))
            .expect("cube");
        scene
            .insert(cube, scene::RigidBody::default())
            .expect("cube");
        scene
            .set_local_position(cube, scene::Vec3::new(index as f32 * 1.5 - 1.5, height, 0.0))
            .expect("cube");
    }
}

fn attach_child_mesh(scene: &mut scene::Scene, material: scene::AssetId) {
    let roots: Vec<_> = scene.roots().collect();
    let mut children = Vec::new();
    for root in roots {
        if let Ok(kids) = scene.children(root) {
            children.extend(kids);
        }
    }
    for child in children {
        if scene
            .get::<scene::Name>(child)
            .ok()
            .flatten()
            .is_some_and(|name| name == "Child")
        {
            scene
                .insert(
                    child,
                    scene::MeshRenderer {
                        model: scene::Model::Primitive(scene::Primitive::Cube),
                        material,
                    },
                )
                .expect("child mesh");
        }
    }
}

/// Samples one frame of input into a command for the next simulated tick.
///
/// The frame's input drives every tick that frame covers; `advance` retargets the tick. While
/// playing, the free-fly camera keys are not read, so WASD moves the character instead.
fn sample_user_cmd(
    input: &input::Input,
    tick: physics::Tick,
    view: [f32; 2],
    keyboard_captured: bool,
    playing: bool,
) -> physics::UserCmd {
    let mut command = physics::UserCmd {
        tick,
        view,
        ..physics::UserCmd::EMPTY
    };
    if keyboard_captured {
        return command;
    }
    let mut axis = [0.0_f32; 2];
    if input.key(input::Key::D) {
        axis[0] += 1.0;
    }
    if input.key(input::Key::A) {
        axis[0] -= 1.0;
    }
    if input.key(input::Key::W) {
        axis[1] += 1.0;
    }
    if input.key(input::Key::S) {
        axis[1] -= 1.0;
    }
    command.move_axis = axis;
    if playing && input.key(input::Key::Space) {
        command.buttons = command.buttons.with(physics::Buttons::JUMP);
    }
    if input.key(input::Key::ShiftLeft) || input.key(input::Key::ShiftRight) {
        command.buttons = command.buttons.with(physics::Buttons::SPRINT);
    }
    command
}

fn drive_camera(
    camera: &mut render::Camera,
    input: &input::Input,
    dt: f32,
    looking: bool,
    keyboard_captured: bool,
) {
    let mut wish = [0.0; 3];
    if !keyboard_captured {
        let ctrl = input.key(input::Key::ControlLeft) || input.key(input::Key::ControlRight);
        if input.key(input::Key::D) && !ctrl {
            wish[0] += 1.0;
        }
        if input.key(input::Key::A) {
            wish[0] -= 1.0;
        }
        if input.key(input::Key::E) {
            wish[1] += 1.0;
        }
        if input.key(input::Key::Q) {
            wish[1] -= 1.0;
        }
        if input.key(input::Key::W) {
            wish[2] += 1.0;
        }
        if input.key(input::Key::S) && !ctrl {
            wish[2] -= 1.0;
        }
    }

    let look = if looking {
        input.mouse_delta()
    } else {
        [0.0, 0.0]
    };
    let boost = if input.key(input::Key::ShiftLeft) || input.key(input::Key::ShiftRight) {
        4.0
    } else {
        1.0
    };
    camera.scroll_speed(input.scroll()[1]);
    camera.fly(wish, look, dt, boost);
}
