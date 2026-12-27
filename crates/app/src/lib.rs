mod baseline;
mod camera;
mod map;
mod materials;
mod meshes;
mod playback;
pub mod scaffold;
mod scene_io;
mod session;
mod workspace;

use std::collections::HashMap;
use std::path::PathBuf;

use camera::Viewer;
use runtime::{PlaybackState, Runtime};
use window::winit::application::ApplicationHandler;
use window::winit::event::{DeviceEvent, DeviceId, WindowEvent};
use window::winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use window::winit::keyboard::PhysicalKey;
use window::winit::window::{Window, WindowId};

/// How long a status-bar line stays readable before it clears itself.
const NOTICE_SECONDS: f32 = 5.0;

/// One status-bar line with a deadline.
///
/// Each source owns a line so a long-lived notice cannot swallow another source's message; lines
/// expire instead of blocking the others.
#[derive(Default)]
struct Notice {
    text: String,
    shown: Option<std::time::Instant>,
}

impl Notice {
    fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.shown = Some(std::time::Instant::now());
    }

    fn deadline(&self) -> Option<std::time::Instant> {
        self.shown
            .map(|at| at + std::time::Duration::from_secs_f32(NOTICE_SECONDS))
    }

    fn text(&self) -> &str {
        match self.shown {
            Some(at) if at.elapsed().as_secs_f32() < NOTICE_SECONDS => &self.text,
            _ => "",
        }
    }
}

use scene::DEFAULT_MATERIAL as DEFAULT;

/// How the binary was started.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    /// Project file or folder passed on the command line.
    pub project: Option<PathBuf>,
    /// Deterministic replay file; runs the headless old-host simulation core without a window.
    pub replay: Option<PathBuf>,
    /// Structured metrics JSON output path (benchmark/diagnostics only).
    pub metrics: Option<PathBuf>,
    /// Number of leading frames treated as warmup before the warmup lifecycle marker.
    pub metrics_warmup: u64,
    /// Fixed frame delta override for benchmark traces.
    pub fixed_dt_ns: Option<u64>,
    pub mode: Mode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Editor,
    /// Runs the project without the editor UI, for a shipped game build.
    Game,
}

impl Launch {
    /// `--project <path>` names a project; `--game` starts without the editor. A bare first
    /// argument is accepted as the project, which keeps `engine path/to/project` working.
    pub fn from_args() -> Self {
        let mut launch = Self::default();
        let mut args = std::env::args_os().skip(1);
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--game") => launch.mode = Mode::Game,
                Some("--project") => launch.project = args.next().map(PathBuf::from),
                Some("--replay") => launch.replay = args.next().map(PathBuf::from),
                Some("--metrics") => launch.metrics = args.next().map(PathBuf::from),
                Some("--metrics-warmup") => {
                    launch.metrics_warmup = args
                        .next()
                        .and_then(|value| value.to_str().and_then(|text| text.parse().ok()))
                        .unwrap_or(0);
                }
                Some("--fixed-dt-ns") => {
                    launch.fixed_dt_ns = args
                        .next()
                        .and_then(|value| value.to_str().and_then(|text| text.parse().ok()));
                }
                Some(text) if text.starts_with('-') => {}
                _ => launch.project = Some(PathBuf::from(arg)),
            }
        }
        launch
    }
}

pub struct App<P: game::Project> {
    /// Scene, project layer, scripts, physics, input and fixed-tick accumulator shared with the
    /// headless runtime.
    core: Runtime<P>,
    editor: Option<editor::Editor>,
    render: Option<render::Context>,
    window: Option<Window>,
    view: Viewer,
    default_material: scene::MaterialRef,
    error_material: scene::MaterialRef,
    materials: materials::MaterialTable,
    meshes: meshes::MeshTable,
    gpu: HashMap<scene::AssetId, materials::GpuSlot>,
    skybox_gpu: Option<(scene::AssetId, render::TextureId)>,
    extract: scene::Extract,
    refs: HashMap<scene::AssetId, scene::MaterialRef>,
    last_frame: Option<std::time::Instant>,
    looking: bool,
    /// Session and document notices: opened, saved, asset failures.
    file_status: Notice,
    /// Script prints, script failures, reloads and physics errors.
    game_status: Notice,
    /// Both notices joined, rebuilt once per frame so the editor borrows one line.
    status_line: String,
    /// Failed scripts as `(name, error)`, sorted; reused every frame.
    script_failures: Vec<(String, String)>,
    /// Script console history, oldest first; the Console tab shows it.
    console: Vec<String>,
    pending_workspace: Option<PathBuf>,
    metrics_path: Option<PathBuf>,
    fixed_dt_ns: Option<u64>,
    mode: Mode,
    baseline: Option<baseline::Recorder>,
}

impl<P: game::Project> App<P> {
    fn request_redraw(&self) {
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }

    /// Captures or releases the cursor, for first-person mouse look in game mode.
    fn grab_cursor(&self, grabbed: bool) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if grabbed {
            window::grab_cursor(window);
        } else {
            window::release_cursor(window);
        }
    }

    /// Runs `Project::init` once, after the window and renderer exist and before the project's
    /// scene loads, so a project can register components or load data it owns.
    fn init_project(&mut self) {
        if let Err(err) = self.core.init_project() {
            self.file_status.set(err);
        }
    }

    fn refresh_status_line(&mut self) {
        let file = self.file_status.text();
        let game = self.game_status.text();
        self.status_line.clear();
        self.status_line.push_str(file);
        if !game.is_empty() {
            if !self.status_line.is_empty() {
                self.status_line.push_str("  |  ");
            }
            self.status_line.push_str(game);
        }
        self.script_failures.clear();
        for (entity, error) in self.core.game.failed_scripts() {
            let name = self
                .core
                .scene
                .get::<scene::Name>(*entity)
                .ok()
                .flatten()
                .map(|name| name.as_str().to_string())
                .unwrap_or_else(|| format!("entity {}", entity.index()));
            self.script_failures.push((name, error.clone()));
        }
        self.script_failures.sort_unstable();
    }

    /// Earliest time a notice on screen expires, so `about_to_wait` can wake the loop for it.
    fn status_deadline(&self) -> Option<std::time::Instant> {
        let file = self
            .file_status
            .deadline()
            .filter(|_| !self.file_status.text().is_empty());
        let game = self
            .game_status
            .deadline()
            .filter(|_| !self.game_status.text().is_empty());
        match (file, game) {
            (Some(file), Some(game)) => Some(file.min(game)),
            (file, game) => file.or(game),
        }
    }

    /// The line on screen outlived every notice that fed it; one more frame clears it.
    fn status_expired(&self) -> bool {
        !self.status_line.is_empty()
            && self.file_status.text().is_empty()
            && self.game_status.text().is_empty()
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
                editor::EditorAction::Play => self.set_playback(PlaybackState::Playing),
                editor::EditorAction::Pause => self.set_playback(PlaybackState::Paused),
                editor::EditorAction::Stop => self.set_playback(PlaybackState::Stopped),
                editor::EditorAction::SetGameCamera(entity) => self.view.game = entity,
                editor::EditorAction::AssignMaterial { path, .. } => {
                    if let Err(err) = self.materials.load(&path) {
                        self.materials.note(err);
                    }
                }
                editor::EditorAction::AssignSkybox { id, path } => {
                    self.core.skyboxes.insert(id, path);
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
                editor::EditorAction::NewProject => self.new_project(),
                editor::EditorAction::OpenProject => self.open_project(),
                editor::EditorAction::ScaffoldProject => self.scaffold_project(),
                editor::EditorAction::Status(message) => self.file_status.set(message),
                editor::EditorAction::OpenAsset { path, kind } => {
                    self.open_asset(path, kind);
                }
                editor::EditorAction::RecookTexture { path } => {
                    self.recook_texture(&path);
                }
                editor::EditorAction::AssignMesh {
                    entity,
                    asset,
                    path,
                } => self.assign_mesh(entity, asset, path),
                editor::EditorAction::ImportFiles { paths, folder } => {
                    self.import_files(&paths, &folder);
                }
                editor::EditorAction::Reveal { path } => {
                    if let Err(err) = editor::shell::reveal(&path) {
                        self.file_status.set(err);
                    }
                }
                editor::EditorAction::RefreshAssets => {
                    if let Some(editor) = self.editor.as_mut() {
                        editor.refresh_assets();
                    }
                }
                editor::EditorAction::OpenProjectFile(path) => self.open_project_at(path),
                editor::EditorAction::OpenSceneFile(path) => self.open_scene_at(path),
                editor::EditorAction::SaveSceneAsFile(path) => self.save_scene_to(path),
                editor::EditorAction::ImportModelAt { source, output } => {
                    self.import_model_at(&source, &output)
                }
                editor::EditorAction::EngineSettings(settings) => {
                    if let Some(editor) = self.editor.as_mut() {
                        editor.apply_engine_settings(settings);
                    }
                    self.sync_engine_settings();
                }
            }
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
        if let Some(settings) = physics_settings
            && let Err(err) = self.core.apply_physics_settings(&settings)
        {
            eprintln!("failed to apply physics settings: {err}");
        }
        let game_settings = self
            .editor
            .as_ref()
            .map(|editor| editor.game_settings().clone());
        if let Some(settings) = game_settings
            && let Err(err) = self.core.game.apply_settings(&settings)
        {
            eprintln!("failed to apply game settings: {err}");
        }
    }

    /// Enters, pauses or stops the simulation.
    ///
    /// Play drops the undo history: Stop restores the snapshot taken at Play, so steps recorded
    /// during the session would no longer apply.
    fn set_playback(&mut self, next: PlaybackState) {
        let entering = self.core.playback.state == PlaybackState::Stopped
            && next == PlaybackState::Playing;
        if entering
            && let Some(editor) = self.editor.as_mut()
        {
            editor.clear_history();
        }
        if entering {
            self.console.clear();
        }
        if let Some(status) = self
            .core
            .set_playback(next, game::Capture::default())
        {
            self.game_status.set(status);
        }
        self.request_redraw();
    }

    /// The directories the asset browser indexes, or `None` without a project.
    fn project_roots(&self) -> Option<editor::browser::Roots> {
        let session = self.core.workspace.as_ref()?;
        Some(editor::browser::Roots {
            project: session
                .project_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .to_path_buf(),
            assets: session.assets.clone(),
            scripts: session.scripts.clone(),
            scene: self.core.scene_path.clone(),
        })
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
        if let Some((resident, texture)) = self.skybox_gpu {
            if resident == id {
                let Some(render) = self.render.as_ref() else {
                    return u32::MAX;
                };
                return render.texture_index(texture).unwrap_or(u32::MAX);
            }
            self.release_skybox();
        }
        let Some(path) = self.core.skyboxes.get(&id).cloned() else {
            self.release_skybox();
            return u32::MAX;
        };
        let Some(render) = self.render.as_mut() else {
            return u32::MAX;
        };
        if self.skybox_gpu.is_none() {
            let cooked = match asset::tools::ensure_cooked(&path) {
                Ok(cooked) => cooked,
                Err(err) => {
                    self.file_status.set(err.to_string());
                    return u32::MAX;
                }
            };
            match render.request_texture(id, render::TextureClass::Linear, &cooked.ktx2) {
                Ok(texture) => self.skybox_gpu = Some((id, texture)),
                Err(err) => {
                    self.file_status.set(err.to_string());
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

impl<P: game::Project> ApplicationHandler for App<P> {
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

        let editor = if self.mode == Mode::Game {
            None
        } else {
            match editor::Editor::new(&mut render, &window) {
                Ok(editor) => Some(editor),
                Err(err) => {
                    eprintln!("failed to create editor: {err}");
                    event_loop.exit();
                    return;
                }
            }
        };

        let material = scene::MaterialRef {
            index: material.index,
            generation: material.generation,
        };
        self.default_material = material;
        self.error_material = scene::MaterialRef {
            index: error.index,
            generation: error.generation,
        };
        window.request_redraw();
        self.editor = editor;
        self.render = Some(render);
        self.window = Some(window);
        self.init_project();
        if let Some(path) = self.pending_workspace.take() {
            self.open_project_at(path);
        }
        if self.mode == Mode::Game && self.core.workspace.is_none() {
            self.file_status.set("game mode needs a project");
        }
        if self.mode == Mode::Game {
            self.set_playback(PlaybackState::Playing);
            // Game mode has no dock to click back into, so the cursor is captured from the start:
            // mouse look only works while it cannot leave the window.
            self.grab_cursor(true);
        }
        self.core.metrics.mark_entry_initialized();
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
                let baseline_start = self.baseline.as_ref().map(|_| std::time::Instant::now());
                let now = std::time::Instant::now();
                let dt_ns = self
                    .fixed_dt_ns
                    .unwrap_or_else(|| {
                        self.last_frame
                            .map(|then| {
                                (now - then)
                                    .as_nanos()
                                    .min(runtime::MAX_FRAME_DT_NS as u128) as u64
                            })
                            .unwrap_or(0)
                    });
                let dt = dt_ns as f32 / 1_000_000_000.0;
                self.last_frame = Some(now);
                self.core.metrics.begin_frame(dt_ns);
                let keyboard_captured = self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.wants_keyboard());
                if self.mode == Mode::Editor && !keyboard_captured {
                    if self.core.input.key_pressed(input::Key::P) {
                        let next = if self.core.playback.playing() {
                            PlaybackState::Paused
                        } else {
                            PlaybackState::Playing
                        };
                        self.set_playback(next);
                    } else if self.core.input.key_pressed(input::Key::Escape) {
                        self.set_playback(PlaybackState::Stopped);
                    }
                }
                if self.mode == Mode::Game && self.core.input.key_pressed(input::Key::Escape) {
                    // Give the cursor back so the player can reach the desktop; clicking the
                    // window again recaptures it.
                    self.grab_cursor(false);
                }
                if self.core.playback.state == PlaybackState::Stopped {
                    let _span = profile::span!("camera", profile::COLOR_FRAME);
                    self.view
                        .drive(&self.core.input, dt, self.looking, keyboard_captured);
                }
                let extent = self
                    .window
                    .as_ref()
                    .map(|window| window.inner_size())
                    .unwrap_or_default();
                self.core.game.take_console(&mut self.console);
                self.refresh_status_line();
                let have_editor = self.editor.is_some();
                let views = if have_editor {
                    material_bindings(&self.materials)
                } else {
                    Vec::new()
                };
                let asset_roots = if have_editor {
                    self.project_roots()
                } else {
                    None
                };
                let mut debug_lines: Vec<game::DebugLine> = Vec::new();
                if have_editor {
                    debug_lines.extend_from_slice(self.core.game.debug_lines());
                    debug_lines.extend_from_slice(&self.core.project_debug_lines);
                }
                let editor_started = std::time::Instant::now();
                let actions = {
                    let _span = profile::span!("editor", profile::COLOR_FRAME);
                    let App {
                        editor,
                        view,
                        window,
                        status_line,
                        script_failures,
                        console,
                        meshes,
                        core,
                        ..
                    } = self;
                    if let (Some(editor), Some(window)) = (editor.as_mut(), window.as_ref()) {
                        editor.begin_frame(
                            window,
                            editor::FrameView {
                                camera: &view.free,
                                scene: &mut core.scene,
                                default_material: DEFAULT,
                                materials: &views,
                                dt,
                                extent: [extent.width, extent.height],
                                status: status_line,
                                meshes: meshes,
                                playback: editor_playback(core.playback.state),
                                game_camera: view.game,
                                debug_lines: &debug_lines,
                                failed_scripts: &script_failures,
                                console,
                                roots: asset_roots,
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
                    let requests = self
                        .editor
                        .as_mut()
                        .map(|editor| editor.take_browser_requests())
                        .unwrap_or_default();
                    if !requests.is_empty() {
                        self.apply_browser_requests(requests);
                        self.request_redraw();
                    }
                }
                self.core.metrics.add_phase(
                    runtime::metrics::Phase::Editor,
                    editor_started.elapsed(),
                );
                self.sync_engine_settings();
                let capture = game::Capture {
                    keyboard: keyboard_captured,
                    pointer: self
                        .editor
                        .as_ref()
                        .is_some_and(|editor| editor.egui_is_using_pointer()),
                };
                let report = self.core.simulate_frame(dt_ns, capture);
                self.core.metrics.mark_frame_submitted();
                let ticks_this_frame = report.ticks;
                for message in report.messages {
                    self.game_status.set(message);
                }
                let playing = self.core.playback.state != PlaybackState::Stopped;
                self.view.apply_game(&self.core.scene, playing);
                let extract_started = std::time::Instant::now();
                {
                    let _span = profile::span!("materials", profile::COLOR_FRAME);
                    self.sync_materials();
                }
                {
                    let _span = profile::span!("meshes", profile::COLOR_FRAME);
                    self.sync_meshes();
                }
                let error_material = self.error_material;
                self.refs.clear();
                self.refs.insert(DEFAULT, self.default_material);
                for (id, slot) in &self.gpu {
                    if self
                        .materials
                        .get(*id)
                        .is_some_and(|entry| entry.error.is_none())
                    {
                        self.refs.insert(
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
                    let refs = &self.refs;
                    self.core.scene.extract_into(&mut self.extract, |asset| {
                        Some(refs.get(&asset).copied().unwrap_or(error_material))
                    });
                }
                self.core.metrics.add_phase(
                    runtime::metrics::Phase::Extract,
                    extract_started.elapsed(),
                );
                profile::plot_frame_ms(f64::from(dt) * 1000.0);
                profile::plot_entities(self.core.scene.len() as f64);
                profile::plot_draws(self.extract.draws.len() as f64);
                profile::plot_lights(self.extract.lights.len() as f64);
                profile::plot_physics_bodies(
                    self.core.physics
                        .as_ref()
                        .map_or(0, |physics| physics.body_count()) as f64,
                );
                let skybox_texture = self.skybox_texture_index();
                // Without the editor the scene fills the window: game mode has no dock, so there is
                // no viewport rectangle to render into.
                let target = match self.mode {
                    Mode::Game => render::RenderTarget::Swapchain,
                    Mode::Editor => self
                        .editor
                        .as_ref()
                        .and_then(|editor| editor.viewport_pixels())
                        .map(render::RenderTarget::Viewport)
                        .unwrap_or(render::RenderTarget::Viewport([1, 1])),
                };
                let editor = std::cell::RefCell::new(self.editor.take());
                let draw_started = std::time::Instant::now();
                let draw = {
                    let _span = profile::span!("draw", profile::COLOR_FRAME);
                    let Some(render) = self.render.as_mut() else {
                        self.editor = editor.into_inner();
                        profile::frame_mark();
                        return;
                    };
                    let selection = editor
                        .borrow()
                        .as_ref()
                        .map(|editor| editor.selected_entities())
                        .unwrap_or_default();
                    render.draw(
                        &self.view.free,
                        &self.extract.draws,
                        &selection,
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
                self.core.metrics.add_phase(
                    runtime::metrics::Phase::RenderService,
                    draw_started.elapsed(),
                );
                if let Some(render) = self.render.as_ref() {
                    self.core.metrics.add_phase(
                        runtime::metrics::Phase::RenderCpu,
                        std::time::Duration::from_secs_f64(
                            f64::from(render.last_cpu_ms()) / 1000.0,
                        ),
                    );
                    self.core.metrics.add_phase(
                        runtime::metrics::Phase::RenderWait,
                        std::time::Duration::from_secs_f64(
                            f64::from(render.last_wait_ms()) / 1000.0,
                        ),
                    );
                    self.core
                        .metrics
                        .set_gpu_ms(render.last_gpu_ms().map(f64::from));
                    self.core.metrics.set_render_counts(
                        self.extract.draws.len() as u32,
                        render.last_batch_count(),
                        render.streaming(),
                        0,
                        0,
                        0,
                        0,
                    );
                }
                let mut presented = false;
                let mut failed = false;
                match draw {
                    Ok(render::DrawStatus::Ok) => presented = true,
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
                if presented {
                    self.core.metrics.mark_frame_presented();
                }
                let ctrl = self.core.input.key(input::Key::ControlLeft)
                    || self.core.input.key(input::Key::ControlRight);
                let save_shortcut = ctrl
                    && self.core.input.key_pressed(input::Key::S)
                    && !self
                        .editor
                        .as_ref()
                        .is_some_and(|editor| editor.wants_keyboard());
                if save_shortcut {
                    self.save_scene(false);
                    self.request_redraw();
                }
                self.core.input.end_frame();
                self.core.metrics.end_frame();
                let baseline_done = if let (Some(recorder), Some(start)) =
                    (self.baseline.as_mut(), baseline_start)
                {
                    let frame_ms = start.elapsed().as_secs_f32() * 1000.0;
                    let wait_ms = self
                        .render
                        .as_ref()
                        .map_or(0.0, |render| render.last_wait_ms());
                    let gpu_ms = self.render.as_ref().and_then(|render| render.last_gpu_ms());
                    recorder.on_frame(frame_ms, wait_ms, gpu_ms, ticks_this_frame)
                } else {
                    false
                };
                if baseline_done {
                    event_loop.exit();
                    return;
                }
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
                    || self.core.input.any_down()
                    || self.looking
                    || streaming
                    || self.baseline.is_some()
                    || (self.core.playback.playing() && self.core.is_active())
                    || (self.core.playback.playing() && self.core.game.active())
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
                self.core.input
                    .set_key(key, event.state.is_pressed(), event.repeat);
                self.request_redraw();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let Some(button) = map::mouse_button(button) else {
                    return;
                };
                let pressed = state.is_pressed();
                if button == input::MouseButton::Left && self.mode == Mode::Game && pressed {
                    // A click anywhere in the window recaptures a cursor Escape released.
                    self.grab_cursor(true);
                }
                if button == input::MouseButton::Right {
                    if pressed {
                        let cursor = self.core.input.cursor();
                        // Game mode has no viewport rectangle: the whole window looks.
                        self.looking = match (self.mode, self.editor.as_ref()) {
                            (Mode::Game, _) => true,
                            (Mode::Editor, Some(editor)) => {
                                editor.pointer_in_viewport(cursor) && !editor.egui_is_using_pointer()
                            }
                            (Mode::Editor, None) => false,
                        };
                    } else {
                        self.looking = false;
                    }
                }
                self.core.input.set_mouse_button(button, pressed);
                self.request_redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.core.input.set_cursor(position.x as f32, position.y as f32);
                self.request_redraw();
            }
            WindowEvent::CursorEntered { .. } => {
                self.core.input.set_cursor_inside(true);
                self.request_redraw();
            }
            WindowEvent::CursorLeft { .. } => {
                self.core.input.set_cursor_inside(false);
                self.request_redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = map::scroll(delta);
                let cursor = self.core.input.cursor();
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.pointer_in_viewport(cursor))
                {
                    self.core.input.add_scroll(x, y);
                }
                self.request_redraw();
            }
            WindowEvent::Focused(focused) => {
                self.core.input.set_focused(focused);
                // Losing focus drops the grab; regaining it in game mode takes it back.
                if self.mode == Mode::Game {
                    self.grab_cursor(focused);
                }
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
        if self.core.input.focused() && self.core.input.cursor_inside() {
            self.core.input.add_mouse_delta(delta.0 as f32, delta.1 as f32);
            self.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // The loop sleeps in `Wait`; a notice that expires while idle still needs the frame that
        // clears it, so wake on its deadline rather than keeping a redraw queued every frame.
        if self.status_expired() {
            self.request_redraw();
        }
        let flow = match self.status_deadline() {
            Some(deadline) => ControlFlow::WaitUntil(deadline),
            None => ControlFlow::Wait,
        };
        event_loop.set_control_flow(flow);
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.grab_cursor(false);
        self.persist_editor_settings();
        self.persist_engine_settings();
        self.persist_project_game_settings();
        if let Some(path) = self.metrics_path.as_deref()
            && let Err(err) = self.core.metrics.write_json(path)
        {
            eprintln!("runtime: metrics report: {err}");
        }
    }
}

fn run_replay<P: game::Project>(
    project: P,
    path: &std::path::Path,
    launch: &Launch,
) -> Result<(), String> {
    let mut session = runtime::replay::ReplaySession::load(path)?;
    let mut core = Runtime::in_process(project, true)?;
    if launch.metrics.is_some() {
        core.enable_metrics(launch.metrics_warmup);
    }
    core.init_project()?;
    core.open_project_file(session.project_path())?;
    session.prepare(&mut core)?;
    core.metrics.mark_entry_initialized();
    while !session.is_done() {
        let output = session.run_frame(&mut core)?;
        let done = output.done;
        output.emit();
        if done {
            break;
        }
    }
    if let Some(path) = launch.metrics.as_deref() {
        core.metrics.write_json(path)?;
    }
    Ok(())
}

pub fn run<P: game::Project>(project: P, launch: Launch) -> Result<(), window::winit::error::EventLoopError> {
    if let Some(replay) = launch.replay.clone() {
        if let Err(message) = run_replay(project, &replay, &launch) {
            eprintln!("runtime: replay: {message}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let started = std::time::Instant::now();
    let baseline = baseline::Recorder::from_env(started);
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
    let pending_workspace = launch.project.clone();
    let mode = launch.mode;
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut core = match Runtime::in_process(project, mode == Mode::Game) {
        Ok(core) => core,
        Err(message) => {
            eprintln!("runtime: {message}");
            return Ok(());
        }
    };
    if launch.metrics.is_some() {
        core.enable_metrics(launch.metrics_warmup);
    }
    event_loop.run_app(&mut App {
        core,
        editor: None,
        render: None,
        window: None,
        view: Viewer::new(),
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
        skybox_gpu: None,
        extract: scene::Extract::default(),
        refs: HashMap::new(),
        last_frame: None,
        looking: false,
        file_status: Notice::default(),
        game_status: Notice::default(),
        status_line: String::new(),
        script_failures: Vec::new(),
        console: Vec::new(),
        pending_workspace,
        metrics_path: launch.metrics,
        fixed_dt_ns: launch.fixed_dt_ns,
        mode,
        baseline,
    })
}

fn editor_playback(state: PlaybackState) -> editor::PlaybackState {
    match state {
        PlaybackState::Stopped => editor::PlaybackState::Stopped,
        PlaybackState::Playing => editor::PlaybackState::Playing,
        PlaybackState::Paused => editor::PlaybackState::Paused,
    }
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

fn sync_materials_of<P: game::Project>(app: &mut App<P>) {
    let App {
        render,
        materials,
        gpu,
        core,
        file_status,
        ..
    } = app;
    if let Some(render) = render.as_mut() {
        materials::sync(materials, render, gpu);
    }
    for (_, mesh) in core.scene.iter::<scene::MeshRenderer>() {
        if mesh.material != DEFAULT {
            materials.mark_missing(mesh.material);
        }
    }
    if let Some(status) = materials.take_status() {
        file_status.set(status);
    }
}
