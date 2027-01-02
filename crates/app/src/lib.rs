mod animations;
mod camera;
mod hud;
mod hud_images;
mod jobs;
mod map;
mod materials;
mod meshes;
mod particles;
mod playback;
mod refs;
pub mod online;
pub mod scaffold;
pub mod scene_io;
mod server;
mod session;
mod sounds;
mod ui_events;
pub mod workspace;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use camera::Viewer;
use playback::Playback;
use window::winit::application::ApplicationHandler;
use window::winit::event::{DeviceEvent, DeviceId, WindowEvent};
use window::winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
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
    pub mode: Mode,
    /// Optional finite tick budget for `--server`, used by smoke tests.
    pub ticks: Option<u64>,
    /// `--connect <ip>:<port>` for the app's online client mode.
    pub connect: Option<std::net::SocketAddr>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Editor,
    /// Runs the project without the editor UI, for a shipped game build.
    Game,
    /// Runs the project as a headless authoritative server without a window or frame loop.
    Server,
}

impl Launch {
    /// `--project <path>` names a project; `--game` starts without the editor; `--server` starts
    /// headless at the fixed 64 Hz tick. A bare first argument is accepted as the project, which
    /// keeps `engine path/to/project` working.
    pub fn from_args() -> Self {
        let mut launch = Self::default();
        let mut args = std::env::args_os().skip(1);
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--game") => launch.mode = Mode::Game,
                Some("--server") => launch.mode = Mode::Server,
                Some("--ticks") => {
                    launch.ticks = args
                        .next()
                        .and_then(|value| value.to_str().and_then(|text| text.parse().ok()));
                }
                Some("--project") => launch.project = args.next().map(PathBuf::from),
                Some("--connect") => {
                    launch.connect = args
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

#[derive(Debug)]
pub enum RunError {
    EventLoop(window::winit::error::EventLoopError),
    Server(server::ServerError),
    Online(String),
}

impl fmt::Display for RunError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EventLoop(err) => write!(formatter, "app: {err}"),
            Self::Server(err) => write!(formatter, "{err}"),
            Self::Online(message) => write!(formatter, "app online: {message}"),
        }
    }
}

impl std::error::Error for RunError {}

impl From<window::winit::error::EventLoopError> for RunError {
    fn from(err: window::winit::error::EventLoopError) -> Self {
        Self::EventLoop(err)
    }
}

impl From<server::ServerError> for RunError {
    fn from(err: server::ServerError) -> Self {
        Self::Server(err)
    }
}

pub struct App<P: game::Project> {
    project: P,
    editor: Option<editor::Editor>,
    render: Option<render::Context>,
    window: Option<Window>,
    input: input::Input,
    view: Viewer,
    scene: scene::Scene,
    default_material: scene::MaterialRef,
    error_material: scene::MaterialRef,
    materials: materials::MaterialTable,
    meshes: meshes::MeshTable,
    sounds: sounds::AudioRuntime,
    particles: particles::ParticleTable,
    particle_frame: ::particles::ParticleFrame,
    animations: animations::AnimationTable,
    animation_runtime: animation::Runtime,
    animation_sync: game::AnimationSync,
    animation_driver: animations::AnimationDriver,
    animation_commands: scene::CommandBuffer,
    animation_out: Vec<physics::BodyCommand>,
    animation_restart_required: bool,
    gpu: HashMap<scene::AssetId, materials::GpuSlot>,
    skyboxes: HashMap<scene::AssetId, PathBuf>,
    skybox_gpu: Option<(scene::AssetId, render::TextureId)>,
    extract: scene::Extract,
    physics: Option<physics::Physics>,
    game: game::Game,
    playback: Playback,
    last_frame: Option<std::time::Instant>,
    looking: bool,
    scene_path: Option<PathBuf>,
    /// The document the scene was last loaded from, for carrying unknown component text through
    /// a save.
    loaded_document: Option<asset::Document>,
    /// Prefab instance bindings of the open scene or prefab document.
    prefabs: editor::PrefabInstances,
    /// Whether the open document is a `.prefab.ron` prefab asset instead of a scene.
    prefab_editing: bool,
    /// Stable source node ids of the prefab document being edited.
    prefab_node_ids: HashMap<scene::Entity, u32>,
    scene_guid: String,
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
    workspace: Option<workspace::Session>,
    pending_workspace: Option<PathBuf>,
    mode: Mode,
    /// Bridge calls scripts made last frame, drained by the project's next `update`.
    calls: Vec<script::BridgeCall>,
    /// Debug lines the project emitted this frame, drawn with the scripts' lines.
    project_debug_lines: Vec<game::DebugLine>,
    /// Set once `Project::init` ran for this window.
    project_initialized: bool,
    /// Deterministic project state read and written by the tick phase.
    resources: game::Resources,
    proxy: EventLoopProxy<()>,
    jobs: jobs::Jobs,
    session_generation: u64,
    hud: hud::GameHud,
    ui_events: ui_events::UiEvents,
    ui_repaint_deadline: Option<std::time::Instant>,
    cursor_grabbed: bool,
    cursor_escape_released: bool,
    ime_allowed: bool,
    online: Option<online::OnlineRuntime>,
    online_title: String,
    online_init: Option<Box<online::OnlineInit>>,
    online_sound_next: u32,
}

impl<P: game::Project> App<P> {
    fn request_redraw(&self) {
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }

    /// Captures or releases the cursor, for first-person mouse look in game mode.
    fn grab_cursor(&mut self, grabbed: bool) {
        if self.cursor_grabbed == grabbed {
            return;
        }
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if grabbed {
            self.cursor_grabbed = window::grab_cursor(window);
        } else {
            self.cursor_grabbed = false;
            window::release_cursor(window);
        }
    }

    /// Runs `Project::init` once, after the window and renderer exist and before the project's
    /// scene loads, so a project can register components or load data it owns.
    fn init_project(&mut self) {
        if self.project_initialized {
            return;
        }
        self.project_initialized = true;
        let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
        let size = self
            .window
            .as_ref()
            .map(|window| window.inner_size())
            .unwrap_or_default();
        let mut discard = ui::Context::new();
        discard.set_surface([size.width.max(1), size.height.max(1)], 1.0);
        let mut ctx = game::Context {
            scene: &mut self.scene,
            physics: self.physics.as_mut(),
            input: &self.input,
            capture: game::Capture::default(),
            game_mode: self.mode == Mode::Game,
            ui: discard.ui(),
            scripts: &mut self.game,
            audio: self.sounds.audio_mut(),
            resources: &mut self.resources,
            calls: &[],
            tick,
            alpha: 1.0,
            playing: false,
            animation: game::AnimationFrame::new(&self.animation_runtime),
        };
        if let Err(err) = self.project.init(&mut ctx) {
            self.file_status.set(err.to_string());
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
        for (entity, error) in self.game.failed_scripts() {
            let name = self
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
                editor::EditorAction::Play => self.set_playback(editor::PlaybackState::Playing),
                editor::EditorAction::Pause => self.set_playback(editor::PlaybackState::Paused),
                editor::EditorAction::Stop => self.set_playback(editor::PlaybackState::Stopped),
                editor::EditorAction::RestartPlay => {
                    self.set_playback(editor::PlaybackState::Stopped);
                    self.set_playback(editor::PlaybackState::Playing);
                }
                editor::EditorAction::SetGameCamera(entity) => self.view.game = entity,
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
                editor::EditorAction::NewProject => self.new_project(),
                editor::EditorAction::OpenProject => self.open_project(),
                editor::EditorAction::ScaffoldProject => self.scaffold_project(),
                editor::EditorAction::Status(message) => self.file_status.set(message),
                editor::EditorAction::OpenAsset { path, kind } => {
                    self.open_asset(path, kind);
                }
                editor::EditorAction::CreatePrefab { entity } => {
                    self.create_prefab_from_selection(entity);
                }
                editor::EditorAction::RecookTexture { path } => {
                    self.recook_texture(&path);
                }
                editor::EditorAction::AssignMesh {
                    entity,
                    asset,
                    path,
                } => self.assign_mesh(entity, asset, path),
                editor::EditorAction::AssignAudio { id, path } => {
                    self.sounds.register_source(id, path);
                }
                editor::EditorAction::AssignParticle { id, path } => {
                    self.particles.register_source(id, path);
                }
                editor::EditorAction::ParticleEdited {
                    path,
                    document,
                    write_disk,
                } => {
                    if write_disk {
                        let saved = {
                            let _guard = asset::lock_file_ops();
                            asset::particle::save_effect(&path, &document)
                        };
                        match saved {
                            Ok(()) => {
                                let runtime = self.game.particles_mut();
                                match self.particles.hot_reload(
                                    &path,
                                    runtime,
                                    self.render.as_mut(),
                                ) {
                                    Ok(_) => self.file_status.set(format!(
                                        "Saved {} (restart Play to apply)",
                                        path.display()
                                    )),
                                    Err(err) => self.file_status.set(err),
                                }
                            }
                            Err(err) => self.file_status.set(err.to_string()),
                        }
                    }
                }
                editor::EditorAction::AnimationEdited {
                    path,
                    document,
                    write_disk,
                } => {
                    if write_disk {
                        match animations::save_animation_document(&path, &document) {
                            Ok(()) => {
                                let generation = self.session_generation;
                                self.file_status
                                    .set(format!("Saved {}; cooking…", path.display()));
                                self.submit_asset_job(crate::jobs::Job::Recook {
                                    generation,
                                    path,
                                });
                            }
                            Err(err) => self
                                .file_status
                                .set(format!("Animation save failed: {err}")),
                        }
                    }
                }
                editor::EditorAction::AudioPreviewPlay { path, volume } => {
                    let generation = self.session_generation;
                    self.sounds
                        .play_preview(&path, volume, &self.jobs, generation);
                    self.request_redraw();
                }
                editor::EditorAction::AudioPreviewStop => {
                    self.sounds.stop_preview();
                    self.request_redraw();
                }
                editor::EditorAction::AudioPreviewVolume { volume } => {
                    self.sounds.set_preview_volume(volume);
                }
                editor::EditorAction::ImportFiles { paths, folder } => {
                    self.import_files(&paths, &folder);
                }
                editor::EditorAction::Reveal { path } => {
                    if let Err(err) = editor::shell::reveal(&path) {
                        self.file_status.set(err);
                    }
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
        if let (Some(physics), Some(settings)) = (self.physics.as_mut(), physics_settings)
            && let Err(err) = physics.apply_settings(&settings)
        {
            eprintln!("failed to apply physics settings: {err}");
        }
        let game_settings = self
            .editor
            .as_ref()
            .map(|editor| editor.game_settings().clone());
        if let Some(settings) = game_settings
            && let Err(err) = self.game.apply_settings(&settings)
        {
            eprintln!("failed to apply game settings: {err}");
        }
        let audio_settings = self
            .editor
            .as_ref()
            .map(|editor| editor.audio_settings().clone());
        if let Some(settings) = audio_settings {
            self.sounds.apply_settings(&settings);
        }
    }

    fn refresh_prefab_library(&mut self) {
        let Some(session) = self.workspace.as_ref() else {
            return;
        };
        let roots = prefab_scan_roots(session);
        let mut prefabs = HashMap::new();
        for (key, path) in scan_prefab_files(&roots.0, &roots.1) {
            match asset::compile_prefab_file(&path) {
                Ok(template) => {
                    prefabs.insert(key, template);
                }
                Err(err) => {
                    eprintln!("prefab {}: {err}", path.display());
                }
            }
        }
        self.game.set_prefabs(prefabs);
    }

    /// Enters, pauses or stops the simulation.
    ///
    /// Play drops the undo history: Stop restores the snapshot taken at Play, so steps recorded
    /// during the session would no longer apply.
    fn set_playback(&mut self, next: editor::PlaybackState) {
        let previous = self.playback.state;
        let entering =
            previous == editor::PlaybackState::Stopped && next == editor::PlaybackState::Playing;
        if entering && let Some(editor) = self.editor.as_mut() {
            editor.clear_history();
        }
        if entering || next == editor::PlaybackState::Stopped {
            self.hud.reset();
        }
        if entering {
            self.console.clear();
            self.animation_restart_required = false;
            self.game.reset_particles();
            self.game.particles_mut().clear_effects();
            self.animation_sync.commit_pending();
            self.animation_sync.clear_commands();
            self.animation_runtime.reset();
            self.animation_driver.reset();
            self.animation_commands.clear();
            self.animation_out.clear();
            self.particles.clear_instances(self.render.as_mut());
            let roots = self.particle_search_roots();
            self.particles.set_search_roots(roots);
            self.particles.preload_effects(
                &self.scene,
                self.game.particles_mut(),
                self.render.as_mut(),
            );
        }
        if next == editor::PlaybackState::Stopped && previous != next {
            self.game.stop(&mut self.scene);
            self.animation_sync.commit_pending();
            self.animation_sync.clear_commands();
            self.animation_runtime.reset();
            self.animation_driver.reset();
            self.animation_restart_required = false;
            self.particles.clear_instances(self.render.as_mut());
            let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
            let mut discard = ui::Context::new();
            discard.set_surface([1, 1], 1.0);
            let mut ctx = game::Context {
                scene: &mut self.scene,
                physics: self.physics.as_mut(),
                input: &self.input,
                capture: game::Capture::default(),
                game_mode: self.mode == Mode::Game,
                ui: discard.ui(),
                scripts: &mut self.game,
                audio: self.sounds.audio_mut(),
                resources: &mut self.resources,
                calls: &[],
                tick,
                alpha: 1.0,
                playing: false,
                animation: game::AnimationFrame::new(&self.animation_runtime),
            };
            self.project.stop(&mut ctx);
        }
        if self.playback.set(&mut self.scene, next) {
            if let Some(physics) = self.physics.as_mut() {
                physics.clear();
                physics.sync(&self.scene);
            }
        }
        match (previous, next) {
            (editor::PlaybackState::Stopped, editor::PlaybackState::Playing) => {
                self.sounds
                    .begin_play(&self.scene, &self.jobs, self.session_generation);
            }
            (editor::PlaybackState::Paused, editor::PlaybackState::Playing) => {
                self.sounds.set_paused(false);
            }
            (_, editor::PlaybackState::Paused) if previous != editor::PlaybackState::Paused => {
                self.sounds.set_paused(true);
            }
            (_, editor::PlaybackState::Stopped) if previous != editor::PlaybackState::Stopped => {
                self.sounds.stop_game();
            }
            _ => {}
        }
        if entering {
            let camera = self.view.active_game(&self.scene);
            self.game.set_active_camera(camera);
            self.refresh_prefab_library();
            let api = self.project.bridge();
            if let Err(err) = self
                .game
                .start_with(&mut self.scene, self.physics.as_ref(), api)
            {
                self.game_status.set(err.to_string());
            }
            let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
            let mut discard = ui::Context::new();
            discard.set_surface([1, 1], 1.0);
            let mut ctx = game::Context {
                scene: &mut self.scene,
                physics: self.physics.as_mut(),
                input: &self.input,
                capture: game::Capture::default(),
                game_mode: self.mode == Mode::Game,
                ui: discard.ui(),
                scripts: &mut self.game,
                audio: self.sounds.audio_mut(),
                resources: &mut self.resources,
                calls: &[],
                tick,
                alpha: 1.0,
                playing: true,
                animation: game::AnimationFrame::new(&self.animation_runtime),
            };
            self.project.play(&mut ctx);
        }
        self.game
            .set_playing(next == editor::PlaybackState::Playing);
        self.request_redraw();
    }

    fn animator_status_views(&self) -> Vec<editor::AnimatorStatusView> {
        let mut views = Vec::new();
        for (entity, animator) in self.scene.iter::<scene::Animator>() {
            let instance = self.animation_runtime.instance_for_entity(entity.packed());
            let status = match instance {
                None => scene::AnimatorStatus::Inert,
                Some(instance)
                    if instance.stopped() || instance.active_normal_layers() == 0 =>
                {
                    scene::AnimatorStatus::RestPose
                }
                Some(_) => scene::AnimatorStatus::Ok,
            };
            let message = self
                .animations
                .compatibility(animator.rig, animator.clip)
                .err();
            views.push(editor::AnimatorStatusView {
                entity,
                status,
                message,
            });
        }
        views
    }

    fn particle_search_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(path) = self.scene_path.as_ref()
            && let Some(parent) = path.parent()
        {
            roots.push(parent.to_path_buf());
        }
        if let Some(session) = self.workspace.as_ref() {
            roots.push(session.assets.clone());
            if let Some(parent) = session.project_path.parent() {
                roots.push(parent.to_path_buf());
            }
        }
        roots.sort();
        roots.dedup();
        roots
    }

    /// The directories the asset browser indexes, or `None` without a project.
    fn project_roots(&self) -> Option<editor::browser::Roots> {
        let session = self.workspace.as_ref()?;
        Some(editor::browser::Roots {
            project: session
                .project_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .to_path_buf(),
            assets: session.assets.clone(),
            scripts: session.scripts.clone(),
        })
    }

    fn online_frame(&mut self, event_loop: &ActiveEventLoop, dt: f32) {
        if self.input.key_pressed(input::Key::Escape) {
            self.cursor_escape_released = true;
            self.grab_cursor(false);
        }
        let window_scale = self
            .window
            .as_ref()
            .map(|window| window.scale_factor() as f32)
            .unwrap_or(1.0);
        self.ui_events.set_scale(window_scale);
        self.ui_events.tick_time();
        self.hud.set_asset_roots(self.particle_search_roots());
        let window_size = self
            .window
            .as_ref()
            .map(|window| window.inner_size())
            .unwrap_or_default();
        let ppp = window_scale.max(f32::MIN_POSITIVE);
        if window_size.width > 0 && window_size.height > 0 {
            let mut hud_input = self.ui_events.input().clone();
            hud_input.apply_view([0.0, 0.0], ppp);
            self.hud
                .begin_frame(&hud_input, [window_size.width, window_size.height], ppp);
        }
        self.ui_events.end_frame();
        let now_ms = self.online.as_ref().map_or(0, |rt| rt.now_ms());
        let pump = {
            let Some(rt) = self.online.as_mut() else {
                return;
            };
            rt.pump(now_ms, &self.input)
        };
        if let Err(err) = pump {
            eprintln!("online: {err}");
        }
        let title = self.online.as_ref().and_then(|rt| rt.title());
        if let Some(title) = title
            && title != self.online_title
        {
            if let Some(window) = self.window.as_ref() {
                window::set_title(window, &title);
            }
            self.online_title = title;
        }
        if self.hud.frame_active() {
            if let Some(rt) = self.online.as_mut() {
                let mut ui = self.hud.ui();
                rt.draw_hud(&mut ui);
            }
            let _ = self.hud.finish_frame(None);
        }
        self.poll_jobs();
        let sound_requests = self
            .online
            .as_mut()
            .map(|rt| rt.take_sounds())
            .unwrap_or_default();
        {
            let Some(rt) = self.online.as_mut() else {
                return;
            };
            std::mem::swap(&mut self.scene, rt.scene_mut());
            rt.apply_camera(&mut self.view.free, now_ms);
        }
        self.scene.update();
        let game_seed = self.game.settings().seed;
        self.particles.sync(
            &self.scene,
            &mut self.game,
            self.render.as_mut(),
            true,
            game_seed,
        );
        let animation_commands = self
            .online
            .as_mut()
            .map(|rt| rt.take_animation_commands())
            .unwrap_or_default();
        if !animation_commands.is_empty() {
            self.animation_sync.queue_commands(animation_commands);
        }
        step_animation_fallback(self, dt);
        if let Some(err) = self.animation_sync.take_error() {
            self.game_status.set(format!("Animation: {err}"));
        }
        let alpha = self.animation_driver.fraction();
        self.animation_runtime.prepare_render(alpha);
        let attachment = animations::update_joint_attachments(&mut self.scene, &self.animation_runtime);
        if attachment.changed {
            self.scene.update();
        }
        if let Some(warning) = attachment.warning {
            self.game_status.set(warning);
        }
        let audio_commands: Vec<script::AudioCommand> = sound_requests
            .into_iter()
            .map(|request| {
                let index = self.online_sound_next;
                self.online_sound_next = self.online_sound_next.wrapping_add(1).max(1);
                script::AudioCommand::Play {
                    sound: script::SoundId::new(index, 1),
                    clip: request.clip,
                    bus: scene::AudioBus::Sfx,
                    volume: request.volume,
                    pitch: request.pitch,
                    looping: false,
                    spatial: request.spatial,
                    position: request.position,
                    parent: None,
                    min_distance: request.min_distance,
                    max_distance: request.max_distance,
                    priority: 1,
                }
            })
            .collect();
        self.sounds.sync(
            editor::PlaybackState::Playing,
            &self.scene,
            None,
            &self.jobs,
            self.session_generation,
            dt,
            &audio_commands,
            |_| None,
        );
        self.sounds.audio_mut().pump();
        self.sounds.handle_events();
        let _ = self.sounds.take_finished_sounds();
        let _ = self.sounds.take_status();
        self.sync_materials();
        self.sync_meshes();
        let default_material = self.default_material;
        let mut refs = HashMap::new();
        refs.insert(DEFAULT, default_material);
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
        self.scene.extract_into(&mut self.extract, |asset| {
            Some(refs.get(&asset).copied().unwrap_or(default_material))
        });
        let skybox_texture = self.skybox_texture_index();
        let skin_entries = animations::build_skin_frame_with_preview(
            &self.scene,
            &self.meshes,
            &self.animation_runtime,
            &self.extract.draws,
            None,
        );
        self.particles.build_frame_into(
            &mut self.particle_frame,
            &self.scene,
            self.game.particles_mut(),
            alpha,
            false,
            dt,
        );
        {
            let Some(rt) = self.online.as_mut() else {
                return;
            };
            std::mem::swap(&mut self.scene, rt.scene_mut());
        }
        let scene_ui = if self.hud.frame_active() {
            let out = self.hud.output();
            Some(render::UiFrame {
                paint: &out.paint,
                textures: &out.textures,
                externals: self.hud.externals(),
                clear_color: None,
            })
        } else {
            None
        };
        let skin = render::SkinFrame::new(&skin_entries);
        let target = render::RenderTarget::Swapchain;
        let draw = match self.render.as_mut() {
            Some(render) => render.draw(
                &self.view.free,
                &self.extract.draws,
                &skin,
                &[],
                &self.extract.lights,
                self.extract.environment,
                skybox_texture,
                &self.particle_frame,
                target,
                scene_ui,
                None,
                |_| Ok(()),
                |_| Ok(()),
            ),
            None => return,
        };
        match draw {
            Ok(render::DrawStatus::Ok) => {}
            Ok(render::DrawStatus::OutOfDate) => {
                let size = self
                    .window
                    .as_ref()
                    .map(|window| window.inner_size())
                    .unwrap_or_default();
                if self.resize_surface(size.width, size.height).is_err() {
                    event_loop.exit();
                }
            }
            Err(err) => {
                eprintln!("online draw: {err}");
                event_loop.exit();
            }
        }
        self.input.end_frame();
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
        profile::frame_mark();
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
            let cooked = {
                let _guard = asset::lock_file_ops();
                asset::ensure_cooked(&path)
            };
            let cooked = match cooked {
                Ok(cooked) => cooked,
                Err(err) => {
                    self.file_status.set(err.to_string());
                    return u32::MAX;
                }
            };
            match render.request_texture(
                id,
                render::TextureClass::Linear,
                &cooked.ktx2,
                render::TexturePolicy::Pinned,
            ) {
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
                Ok(mut editor) => {
                    let proxy = self.proxy.clone();
                    editor.set_wake(std::sync::Arc::new(move || {
                        let _ = proxy.send_event(());
                    }));
                    Some(editor)
                }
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
        if std::env::var_os("ANCHOR_PARTICLE_DIAGNOSTICS").is_some() {
            render.set_particle_diagnostics(true);
            eprintln!("particle GPU diagnostics enabled (opt-in readback)");
        }
        window.request_redraw();
        self.editor = editor;
        self.render = Some(render);
        self.window = Some(window);
        if self.online.is_some() {
            self.init_online_assets();
            self.playback.state = editor::PlaybackState::Playing;
            self.grab_cursor(true);
            return;
        }
        self.init_project();
        if let Some(path) = self.pending_workspace.take() {
            self.open_project_at(path);
        }
        if self.mode == Mode::Game && self.workspace.is_none() {
            self.file_status.set("game mode needs a project");
        }
        if self.mode == Mode::Game {
            self.set_playback(editor::PlaybackState::Playing);
            // Game mode has no dock to click back into, so the cursor is captured from the start:
            // mouse look only works while it cannot leave the window.
            self.grab_cursor(true);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let Some(window) = self.window.as_ref() {
            self.ui_events.set_scale(window.scale_factor() as f32);
        }
        self.ui_events.on_window_event(&event);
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
                if self.online.is_some() {
                    self.online_frame(event_loop, dt);
                    return;
                }
                let window_scale = self
                    .window
                    .as_ref()
                    .map(|window| window.scale_factor() as f32)
                    .unwrap_or(1.0);
                if self.window.is_some() {
                    self.ui_events.set_scale(window_scale);
                    self.ui_events.tick_time();
                }
                self.hud.set_asset_roots(self.particle_search_roots());
                let ui_scale = self.game.settings().effective_ui_scale();
                let playback_state = self.playback.state;
                let mut hud_capture = ui::Capture::default();
                if playback_state != editor::PlaybackState::Stopped {
                    let target = match self.mode {
                        Mode::Game | Mode::Server => {
                            let size = self
                                .window
                                .as_ref()
                                .map(|window| window.inner_size())
                                .unwrap_or_default();
                            Some((
                                [size.width, size.height],
                                [0.0, 0.0, size.width as f32, size.height as f32],
                            ))
                        }
                        Mode::Editor => self.editor.as_ref().and_then(|editor| {
                            let size = editor.viewport_pixels()?;
                            let rect = editor.viewport_rect_pixels()?;
                            Some((size, rect))
                        }),
                    };
                    if let Some((size, rect)) = target
                        && size[0] > 0
                        && size[1] > 0
                    {
                        let ppp = (window_scale * ui_scale).max(f32::MIN_POSITIVE);
                        let mut input = self.ui_events.input().clone();
                        input.apply_view([rect[0], rect[1]], ppp);
                        if self.mode == Mode::Editor {
                            let cursor_px = self.ui_events.input().cursor_px();
                            let blocks_pointer = self.editor.as_ref().is_some_and(|editor| {
                                editor.egui_is_using_pointer()
                                    || !editor.pointer_in_viewport(cursor_px)
                            });
                            if blocks_pointer {
                                input.suppress_pointer();
                            }
                            if self
                                .editor
                                .as_ref()
                                .is_some_and(|editor| editor.wants_keyboard())
                            {
                                input.suppress_keyboard();
                            }
                        }
                        match playback_state {
                            editor::PlaybackState::Playing => {
                                if self.hud.begin_frame(&input, size, ppp) {
                                    hud_capture = self.hud.capture();
                                }
                            }
                            editor::PlaybackState::Paused => {
                                self.hud.pause_frame(size, ppp);
                                hud_capture = self.hud.capture();
                            }
                            editor::PlaybackState::Stopped => {}
                        }
                    }
                }
                self.ui_events.end_frame();
                let editor_keyboard_captured = self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.wants_keyboard());
                let keyboard_captured = editor_keyboard_captured || hud_capture.keyboard;
                if self.mode == Mode::Editor && !keyboard_captured {
                    if self.input.key_pressed(input::Key::P) {
                        let next = if self.playback.playing() {
                            editor::PlaybackState::Paused
                        } else {
                            editor::PlaybackState::Playing
                        };
                        self.set_playback(next);
                    } else if self.input.key_pressed(input::Key::Escape) {
                        self.set_playback(editor::PlaybackState::Stopped);
                    }
                }
                if self.mode == Mode::Game && self.input.key_pressed(input::Key::Escape) {
                    // Give the cursor back so the player can reach the desktop; clicking the
                    // window again recaptures it when the HUD is not asking for a free cursor.
                    self.cursor_escape_released = true;
                    self.grab_cursor(false);
                }
                if self.playback.state == editor::PlaybackState::Stopped {
                    let _span = profile::span!("camera", profile::COLOR_FRAME);
                    self.view
                        .drive(&self.input, dt, self.looking, keyboard_captured);
                }
                let extent = self
                    .window
                    .as_ref()
                    .map(|window| window.inner_size())
                    .unwrap_or_default();
                self.game.take_console(&mut self.console);
                self.refresh_status_line();
                let views = material_bindings(&self.materials);
                let asset_roots = self.project_roots();
                let mut debug_lines: Vec<game::DebugLine> = Vec::new();
                debug_lines.extend_from_slice(self.game.debug_lines());
                debug_lines.extend_from_slice(&self.project_debug_lines);
                let preview_available = self.sounds.preview_available();
                let preview_reason = self
                    .sounds
                    .preview_unavailable_reason()
                    .unwrap_or("")
                    .to_string();
                let preview_path = self
                    .sounds
                    .preview_active_path()
                    .map(|path| path.to_path_buf());
                let particle_statuses = self.particles.entity_statuses().to_vec();
                let particle_instances = self.particles.entity_instances(self.game.particles());
                let animator_statuses = self.animator_status_views();
                let texture_stats = self
                    .render
                    .as_ref()
                    .map(|render| render.texture_stats())
                    .unwrap_or_default();
                let particle_budget = {
                    let budget = self.game.particles().cpu.budget();
                    let metrics = self.game.particles().metrics();
                    let (gpu_available, gpu_capacity, gpu_status, gpu_pool_bytes) =
                        match self.render.as_ref() {
                            Some(render) => (
                                render.particle_gpu_available(),
                                render.particle_gpu_capacity(),
                                render.particle_gpu_status(),
                                render.particle_pool_memory(),
                            ),
                            None => (false, 0, "no render device", 0),
                        };
                    editor::ParticleBudgetView {
                        cpu_capacity: budget.cpu_capacity(),
                        cpu_used: budget.cpu_used(),
                        gpu_capacity,
                        gpu_used: budget.gpu_used(),
                        gpu_available,
                        gpu_status,
                        gpu_pool_bytes,
                        active_instances: metrics.active_instances,
                        deterministic_instances: metrics.deterministic_instances,
                        cpu_visual_instances: metrics.cpu_visual_instances,
                        gpu_instances: metrics.gpu_instances,
                        budget_rejections: metrics.budget_rejections,
                        spawn_drops: metrics.spawn_drops,
                        cooked_version: ::particles::PTCL_VERSION,
                    }
                };
                let actions = {
                    let _span = profile::span!("editor", profile::COLOR_FRAME);
                    let App {
                        editor,
                        view,
                        scene,
                        window,
                        status_line,
                        script_failures,
                        console,
                        meshes,
                        playback,
                        ..
                    } = self;
                    if let (Some(editor), Some(window)) = (editor.as_mut(), window.as_ref()) {
                        editor.begin_frame(
                            window,
                            editor::FrameView {
                                camera: &view.free,
                                scene,
                                default_material: DEFAULT,
                                materials: &views,
                                dt,
                                extent: [extent.width, extent.height],
                                status: status_line,
                                meshes: meshes,
                                playback: playback.state,
                                game_camera: view.game,
                                debug_lines: &debug_lines,
                                failed_scripts: &script_failures,
                                console,
                                roots: asset_roots,
                                audio_preview: editor::AudioPreviewView {
                                    available: preview_available,
                                    reason: &preview_reason,
                                    active_path: preview_path.as_deref(),
                                },
                                particle_statuses: &particle_statuses,
                                particle_instances: &particle_instances,
                                particle_budget,
                                texture_stats,
                                animator_statuses: &animator_statuses,
                                animation_restart_required: self.animation_restart_required,
                                prefabs: &mut self.prefabs,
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
                self.poll_jobs();
                self.sync_engine_settings();
                {
                    let _span = profile::span!("scene", profile::COLOR_FRAME);
                    self.scene.update();
                }
                {
                    let _span = profile::span!("game", profile::COLOR_GAME);
                    #[cfg(debug_assertions)]
                    if self.playback.playing()
                        && let Some(status) = self.game.poll_reload(&mut self.scene)
                    {
                        self.game_status.set(status);
                    }
                    self.calls = self.game.take_calls();
                    self.project_debug_lines.clear();
                    self.scene.begin_epoch();
                    let capture = game::Capture {
                        keyboard: keyboard_captured,
                        pointer: self
                            .editor
                            .as_ref()
                            .is_some_and(|editor| editor.egui_is_using_pointer())
                            || hud_capture.pointer,
                    };
                    if self.playback.playing() {
                        self.game
                            .set_ui_snapshot_ref(self.hud.script_snapshot());
                        let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
                        // The weight this frame's write-back will use, so a camera the project
                        // places now matches the bodies physics writes after its update.
                        let alpha = self
                            .physics
                            .as_ref()
                            .map_or(1.0, |physics| physics.interpolation_alpha_after(dt));
                        if self.hud.frame_active() {
                            let mut ctx = game::Context {
                                scene: &mut self.scene,
                                physics: self.physics.as_mut(),
                                input: &self.input,
                                capture,
                                game_mode: self.mode == Mode::Game,
                                ui: self.hud.ui(),
                                scripts: &mut self.game,
                                audio: self.sounds.audio_mut(),
                                resources: &mut self.resources,
                                calls: &self.calls,
                                tick,
                                alpha,
                                playing: true,
                                animation: game::AnimationFrame::new(&self.animation_runtime),
                            };
                            self.project.update(&mut ctx, dt);
                        } else {
                            let mut discard = ui::Context::new();
                            discard.set_surface([1, 1], 1.0);
                            let mut ctx = game::Context {
                                scene: &mut self.scene,
                                physics: self.physics.as_mut(),
                                input: &self.input,
                                capture,
                                game_mode: self.mode == Mode::Game,
                                ui: discard.ui(),
                                scripts: &mut self.game,
                                audio: self.sounds.audio_mut(),
                                resources: &mut self.resources,
                                calls: &self.calls,
                                tick,
                                alpha,
                                playing: true,
                                animation: game::AnimationFrame::new(&self.animation_runtime),
                            };
                            self.project.update(&mut ctx, dt);
                        }
                        self.project.debug_draw(&mut self.project_debug_lines);
                    }
                    let camera = self.view.active_game(&self.scene);
                    self.game.set_active_camera(camera);
                    let api = self.project.bridge();
                    if let Err(err) = self.game.update_with_bridge(
                        &mut self.scene,
                        self.physics.as_ref(),
                        &self.input,
                        capture,
                        dt,
                        api,
                        Some(&self.animation_runtime),
                    ) {
                        self.game_status.set(err.to_string());
                    }
                    if let Some(status) = self.game.take_status() {
                        self.game_status.set(status);
                    }
                    if self.playback.playing() {
                        let frame = self.game.take_ui_commands();
                        if self.hud.frame_active() {
                            self.hud.replay_frame(&frame, self.render.as_mut());
                            if let Some(status) = self.hud.take_status() {
                                self.game_status.set(status);
                            }
                        }
                        self.game.recycle_ui_commands(frame);
                    }
                }
                let animation_commands = self.game.take_animation_commands();
                if !animation_commands.is_empty() {
                    game::queue_script_animation_commands(
                        &mut self.animation_sync,
                        animation_commands,
                    );
                }
                self.scene.update();
                if self.playback.playing() {
                    let commands = self.game.take_particle_commands();
                    if !commands.is_empty() {
                        self.particles.apply_script_commands(
                            commands,
                            &mut self.game,
                            &self.scene,
                            self.render.as_mut(),
                        );
                    }
                    let game_seed = self.game.settings().seed;
                    self.particles.sync(
                        &self.scene,
                        &mut self.game,
                        self.render.as_mut(),
                        true,
                        game_seed,
                    );
                    if let Some(status) = self.particles.take_status() {
                        self.file_status.set(status);
                    }
                }
                let physics_stepped = self
                    .physics
                    .as_ref()
                    .is_some_and(|physics| physics.enabled());
                if physics_stepped {
                    let physics = self.physics.as_mut().expect("checked above");
                    let _span = profile::span!("physics", profile::COLOR_PHYSICS);
                    physics.sync(&self.scene);
                    if self.playback.playing() {
                        physics.queue_body_commands(self.game.body_commands());
                        let mut hook = game::ProjectHook {
                            project: &mut self.project,
                            resources: &mut self.resources,
                            particles: self.game.particles_mut(),
                            animation: &mut self.animation_runtime,
                            animation_sync: &mut self.animation_sync,
                        };
                        match physics.advance_with(dt, Some(&mut self.scene), Some(&mut hook)) {
                            Ok(_) => {
                                // Every frame writes a pose, even one that ran no tick: the blend
                                // toward the previous tick is what makes motion continuous
                                // between 64 Hz steps instead of stepping with them.
                                physics.write_back_interpolated(
                                    &mut self.scene,
                                    physics.interpolation_alpha(),
                                );
                                self.scene.update();
                            }
                            Err(err) => {
                                // One report per frame at the boundary, never inside the tick loop.
                                self.game_status.set(format!("Physics: {err}"));
                            }
                        }
                    }
                } else if self.playback.playing() {
                    step_animation_fallback(self, dt);
                }
                if let Some(err) = self.animation_sync.take_error() {
                    self.game_status.set(format!("Animation: {err}"));
                }
                {
                    let alpha = if self.playback.state != editor::PlaybackState::Playing {
                        1.0
                    } else if physics_stepped {
                        self.physics
                            .as_ref()
                            .map_or(1.0, |physics| physics.interpolation_alpha())
                    } else {
                        self.animation_driver.fraction()
                    };
                    self.animation_runtime.prepare_render(alpha);
                    if self.playback.state != editor::PlaybackState::Stopped {
                        let update = animations::update_joint_attachments(
                            &mut self.scene,
                            &self.animation_runtime,
                        );
                        if update.changed {
                            self.scene.update();
                        }
                        if let Some(warning) = update.warning {
                            self.game_status.set(warning);
                        }
                    }
                }
                let playing = self.playback.state != editor::PlaybackState::Stopped;
                // The project places its game camera from the poses this frame draws, which only
                // exist after the step and its write-back.
                if playing {
                    let alpha = self
                        .physics
                        .as_ref()
                        .map_or(1.0, |physics| physics.interpolation_alpha());
                    let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
                    let capture = game::Capture {
                        keyboard: keyboard_captured,
                        pointer: self
                            .editor
                            .as_ref()
                            .is_some_and(|editor| editor.egui_is_using_pointer())
                            || hud_capture.pointer,
                    };
                    let hud_building =
                        self.playback.playing() && self.hud.frame_active();
                    if hud_building {
                        let mut ctx = game::Context {
                            scene: &mut self.scene,
                            physics: self.physics.as_mut(),
                            input: &self.input,
                            capture,
                            game_mode: self.mode == Mode::Game,
                            ui: self.hud.ui(),
                            scripts: &mut self.game,
                            audio: self.sounds.audio_mut(),
                            resources: &mut self.resources,
                            calls: &[],
                            tick,
                            alpha,
                            playing: true,
                            animation: game::AnimationFrame::new(&self.animation_runtime),
                        };
                        self.project.post_physics(&mut ctx);
                    } else {
                        let mut discard = ui::Context::new();
                        discard.set_surface([1, 1], 1.0);
                        let mut ctx = game::Context {
                            scene: &mut self.scene,
                            physics: self.physics.as_mut(),
                            input: &self.input,
                            capture,
                            game_mode: self.mode == Mode::Game,
                            ui: discard.ui(),
                            scripts: &mut self.game,
                            audio: self.sounds.audio_mut(),
                            resources: &mut self.resources,
                            calls: &[],
                            tick,
                            alpha,
                            playing: true,
                            animation: game::AnimationFrame::new(&self.animation_runtime),
                        };
                        self.project.post_physics(&mut ctx);
                    }
                }
                self.scene.update();
                self.view.apply_game(&self.scene, playing);
                if self.playback.playing() && self.hud.frame_active() {
                    let size_px = self.hud.surface_px();
                    let ppp = self.hud.pixels_per_point();
                    let view_proj = self.view.free.view_proj_cols(size_px[0], size_px[1]);
                    let position = self.view.free.position();
                    let projection = ui::WorldProjection::new(
                        view_proj,
                        [position.x, position.y, position.z],
                        size_px,
                        ppp,
                    );
                    let _ = self.hud.finish_frame(Some(projection));
                }
                {
                    let _span = profile::span!("audio", profile::COLOR_FRAME);
                    let camera = self.view.active_game(&self.scene);
                    let commands = self.game.take_audio_commands();
                    let game = &self.game;
                    self.sounds.sync(
                        self.playback.state,
                        &self.scene,
                        camera,
                        &self.jobs,
                        self.session_generation,
                        dt,
                        &commands,
                        |target| game.resolve_target(target),
                    );
                    self.sounds.audio_mut().pump();
                    self.sounds.handle_events();
                    for sound in self.sounds.take_finished_sounds() {
                        self.game.audio_finished(sound);
                    }
                    if let Some(status) = self.sounds.take_status() {
                        self.file_status.set(status);
                    }
                    if self.sounds.take_preview_dirty() {
                        self.request_redraw();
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
                let audio_stats = self.sounds.stats();
                profile::plot_audio_voices(f64::from(audio_stats.active_voices));
                profile::plot_audio_streams(f64::from(audio_stats.active_streams));
                profile::plot_audio_dropped_commands(audio_stats.dropped_commands as f64);
                profile::plot_audio_dropped_events(audio_stats.dropped_events as f64);
                profile::plot_audio_mix_ms(f64::from(audio_stats.last_mix_ms));
                let particle_metrics = self.game.particles().metrics();
                profile::plot_particles_active_instances(f64::from(
                    particle_metrics.active_instances,
                ));
                profile::plot_particles_cpu_slots(f64::from(particle_metrics.cpu_slots_used));
                profile::plot_particles_gpu_slots(f64::from(particle_metrics.gpu_slots_used));
                profile::plot_particles_budget_rejections(
                    particle_metrics.budget_rejections as f64,
                );
                profile::plot_particles_spawn_drops(particle_metrics.spawn_drops as f64);
                let skybox_texture = self.skybox_texture_index();
                let paused = self.playback.state == editor::PlaybackState::Paused;
                let frame_alpha = if paused {
                    1.0
                } else {
                    self.physics
                        .as_ref()
                        .map_or(1.0, |physics| physics.interpolation_alpha())
                };
                self.particles.build_frame_into(
                    &mut self.particle_frame,
                    &self.scene,
                    self.game.particles_mut(),
                    frame_alpha,
                    paused,
                    dt,
                );
                // Without the editor the scene fills the window: game mode has no dock, so there is
                // no viewport rectangle to render into.
                let target = match self.mode {
                    Mode::Game | Mode::Server => render::RenderTarget::Swapchain,
                    Mode::Editor => self
                        .editor
                        .as_ref()
                        .and_then(|editor| editor.viewport_pixels())
                        .map(render::RenderTarget::Viewport)
                        .unwrap_or(render::RenderTarget::Viewport([1, 1])),
                };
                let draw_hud = self.playback.state != editor::PlaybackState::Stopped
                    && self.hud.frame_active();
                let mut hud_cursor_icon = None;
                let mut hud_clipboard = None;
                let mut hud_pointer_mode = ui::PointerMode::Captured;
                let mut hud_repaint = None;
                let mut hud_ime = false;
                let mut hud_reason = 0u32;
                if draw_hud {
                    let out = self.hud.output();
                    hud_cursor_icon = out.cursor_icon;
                    hud_clipboard = out.clipboard.clone();
                    hud_pointer_mode = out.pointer_mode;
                    hud_repaint = out.wants_repaint_after;
                    hud_ime = out.ime_allowed;
                    hud_reason = out.repaint_reason;
                    profile::plot_ui_vertices(
                        (out.stats.rect_vertices + out.stats.image_vertices) as f64,
                    );
                    profile::plot_ui_batches(out.stats.batches as f64);
                }
                let editor = std::cell::RefCell::new(self.editor.take());
                let preview = if self.playback.state == editor::PlaybackState::Stopped {
                    editor
                        .borrow()
                        .as_ref()
                        .and_then(|editor| editor.preview_animation_data())
                } else {
                    None
                };
                let draw = {
                    let _span = profile::span!("draw", profile::COLOR_FRAME);
                    let skin_entries = animations::build_skin_frame_with_preview(
                        &self.scene,
                        &self.meshes,
                        &self.animation_runtime,
                        &self.extract.draws,
                        preview.as_ref(),
                    );
                    let skin_frame = render::SkinFrame::new(&skin_entries);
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
                    let scene_ui = if draw_hud {
                        let out = self.hud.output();
                        Some(render::UiFrame {
                            paint: &out.paint,
                            textures: &out.textures,
                            externals: self.hud.externals(),
                            clear_color: None,
                        })
                    } else {
                        None
                    };
                    let draw = render.draw(
                        &self.view.free,
                        &self.extract.draws,
                        &skin_frame,
                        &selection,
                        &self.extract.lights,
                        self.extract.environment,
                        skybox_texture,
                        &self.particle_frame,
                        target,
                        scene_ui,
                        None,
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
                    );
                    if draw.is_ok()
                        && render.particle_diagnostics_enabled()
                        && let Err(err) = render.particle_diagnostics()
                    {
                        eprintln!("particle diagnostics: {err}");
                    }
                    draw
                };
                self.editor = editor.into_inner();
                if self.mode == Mode::Game {
                    if let Some(icon) = hud_cursor_icon
                        && let Some(window) = self.window.as_ref()
                    {
                        window::set_cursor_icon(window, map_ui_cursor_icon(icon));
                    }
                    self.ui_events.apply_clipboard(hud_clipboard);
                    if hud_ime != self.ime_allowed
                        && let Some(window) = self.window.as_ref()
                    {
                        window::set_ime_allowed(window, hud_ime);
                        self.ime_allowed = hud_ime;
                    }
                    if hud_pointer_mode == ui::PointerMode::Free {
                        self.grab_cursor(false);
                    } else if !self.cursor_escape_released && self.input.focused() {
                        self.cursor_escape_released = false;
                        self.grab_cursor(true);
                    }
                    self.ui_repaint_deadline = hud_repaint.map(|delay| {
                        profile::plot_ui_repaint_reasons(hud_reason as f64);
                        std::time::Instant::now() + delay
                    });
                    if hud_repaint.is_none() {
                        profile::plot_ui_repaint_reasons(0.0);
                    }
                } else if draw_hud {
                    self.ui_events.apply_clipboard(hud_clipboard);
                    self.ui_repaint_deadline = hud_repaint.map(|delay| {
                        profile::plot_ui_repaint_reasons(hud_reason as f64);
                        std::time::Instant::now() + delay
                    });
                    if hud_repaint.is_none() {
                        profile::plot_ui_repaint_reasons(0.0);
                    }
                }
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
                    || (self.playback.playing()
                        && self
                            .physics
                            .as_ref()
                            .is_some_and(|physics| physics.is_active()))
                    || (self.playback.playing() && self.game.active())
                    || self.sounds.preview_active()
                    || self.sounds.busy()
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
                let hud_active = self.playback.state != editor::PlaybackState::Stopped
                    && self.hud.frame_active();
                let hud_free = hud_active
                    && self.mode == Mode::Game
                    && self.hud.pointer_mode() == ui::PointerMode::Free;
                if button == input::MouseButton::Left
                    && self.mode == Mode::Game
                    && pressed
                    && !hud_free
                {
                    // A click anywhere in the window recaptures a cursor Escape released.
                    self.cursor_escape_released = false;
                    self.grab_cursor(true);
                }
                if button == input::MouseButton::Right {
                    if pressed {
                        let cursor = self.input.cursor();
                        let hud_captures = hud_active
                            && (self.hud.capture().pointer
                                || (self.mode == Mode::Game
                                    && self.hud.pointer_mode() == ui::PointerMode::Free));
                        // Game mode has no viewport rectangle: the whole window looks.
                        self.looking = match (self.mode, self.editor.as_ref()) {
                            (Mode::Game | Mode::Server, _) => !hud_captures,
                            (Mode::Editor, Some(editor)) => {
                                editor.pointer_in_viewport(cursor)
                                    && !editor.egui_is_using_pointer()
                                    && !hud_captures
                            }
                            (Mode::Editor, None) => false,
                        };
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
                // Losing focus drops the grab; regaining it in game mode takes it back unless
                // the HUD owns a free cursor or Escape released the grab.
                if self.mode == Mode::Game {
                    if focused {
                        let hud_free = self.hud.pointer_mode() == ui::PointerMode::Free;
                        if !hud_free && !self.cursor_escape_released {
                            self.grab_cursor(true);
                        }
                    } else {
                        self.grab_cursor(false);
                    }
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
        if self.input.focused() && self.input.cursor_inside() {
            self.input.add_mouse_delta(delta.0 as f32, delta.1 as f32);
            self.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.online.is_some() {
            event_loop.set_control_flow(ControlFlow::Poll);
            return;
        }
        // The loop sleeps in `Wait`; a notice or UI repaint deadline that expires while idle
        // still needs one wake-up frame, so wait until the earliest deadline instead of keeping
        // a redraw queued every frame.
        if self.status_expired() {
            self.request_redraw();
        }
        let now = std::time::Instant::now();
        if self.ui_repaint_deadline.is_some_and(|deadline| deadline <= now) {
            self.ui_repaint_deadline = None;
            self.request_redraw();
        }
        let deadline = match (self.status_deadline(), self.ui_repaint_deadline) {
            (Some(status), Some(ui)) => Some(status.min(ui)),
            (status, ui) => status.or(ui),
        };
        let flow = match deadline {
            Some(deadline) => ControlFlow::WaitUntil(deadline),
            None => ControlFlow::Wait,
        };
        event_loop.set_control_flow(flow);
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: ()) {
        self.request_redraw();
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.grab_cursor(false);
        self.sounds.stop_preview();
        self.persist_editor_settings();
        self.persist_engine_settings();
        self.persist_project_game_settings();
    }
}

pub fn run<P: game::Project>(project: P, launch: Launch) -> Result<(), RunError> {
    run_impl(project, launch, None, None)
}

/// Runs the windowed client in online mode: the project setup creates the network client,
/// archetypes, local map, prediction world and camera; the app renders the client mirror scene.
pub fn run_online<S: online::OnlineSetup>(setup: S, mut launch: Launch) -> Result<(), RunError> {
    let server = launch
        .connect
        .ok_or_else(|| RunError::Online("--connect <ip>:<port> is required".to_string()))?;
    let project_arg = launch
        .project
        .clone()
        .ok_or_else(|| RunError::Online("--project <path> is required".to_string()))?;
    let project_file = workspace::locate(&project_arg).ok_or_else(|| {
        RunError::Online(format!(
            "{} is not a project file or folder with project.ron",
            project_arg.display()
        ))
    })?;
    let descriptor = workspace::load(&project_file).map_err(RunError::Online)?;
    let scene_path = workspace::start_scene_path(&project_file, &descriptor.start_scene);
    scene::with_registry_mut(|registry| setup.register_components(registry));
    let read_scene = |path: &Path| -> Result<scene_io::Loaded, RunError> {
        let _guard = asset::lock_file_ops();
        scene_io::read(path).map_err(RunError::Online)
    };
    let local_scene = read_scene(&scene_path)?.scene;
    let loaded = read_scene(&scene_path)?;
    let session = workspace::Session {
        project_path: project_file.clone(),
        editor_path: workspace::editor_path(&project_file, &descriptor.editor),
        engine_path: workspace::engine_path(&project_file, &descriptor.engine),
        scripts: workspace::resolve_path(&project_file, &descriptor.scripts),
        assets: workspace::resolve_path(&project_file, &descriptor.assets),
        persist_editor: false,
        persist_engine: false,
    };
    launch.mode = Mode::Game;
    let runtime = online::OnlineRuntime::new_with_scene(server, setup, Some(local_scene))
        .map_err(|err| RunError::Online(err.to_string()))?;
    let init = Box::new(online::OnlineInit {
        session,
        loaded,
        scene_path,
    });
    run_impl(game::Empty, launch, Some(runtime), Some(init))
}

fn run_impl<P: game::Project>(
    project: P,
    launch: Launch,
    online: Option<online::OnlineRuntime>,
    online_init: Option<Box<online::OnlineInit>>,
) -> Result<(), RunError> {
    let _ = rayon::ThreadPoolBuilder::new()
        .thread_name(|index| format!("rayon-{index}"))
        .start_handler(|_| {
            let name = std::thread::current().name().unwrap_or("rayon").to_owned();
            profile::set_thread_name(&name);
        })
        .build_global();
    if launch.mode == Mode::Server && online.is_none() {
        return server::run(project, launch).map_err(RunError::Server);
    }
    let pending_workspace = launch.project.clone();
    let mode = launch.mode;
    let event_loop = EventLoop::builder().build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let wake: editor::Wake = {
        let proxy = proxy.clone();
        std::sync::Arc::new(move || {
            let _ = proxy.send_event(());
        })
    };
    let jobs = jobs::Jobs::new(std::sync::Arc::clone(&wake));
    let physics = match physics::Physics::new(&physics::PhysicsSettings::default()) {
        Ok(physics) => Some(physics),
        Err(err) => {
            eprintln!("failed to initialize physics: {err}");
            None
        }
    };
    scene::with_registry_mut(|registry| project.register_components(registry));
    let scene = scene::Scene::new();
    let settings = project.settings();
    let game = game::Game::new(&settings).expect("game host init");
    let animations = animations::AnimationTable::with_catalog(game.animation_catalog());
    let mut app = Box::new(App {
        project,
        editor: None,
        render: None,
        window: None,
        input: input::Input::default(),
        view: Viewer::new(),
        scene,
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
        sounds: sounds::AudioRuntime::new(&audio::AudioSettings::default()),
        particles: particles::ParticleTable::default(),
        particle_frame: ::particles::ParticleFrame::default(),
        animations,
        animation_runtime: animation::Runtime::new(),
        animation_sync: game::AnimationSync::new(),
        animation_driver: animations::AnimationDriver::default(),
        animation_commands: scene::CommandBuffer::new(),
        animation_out: Vec::new(),
        animation_restart_required: false,
        gpu: HashMap::new(),
        skyboxes: HashMap::new(),
        skybox_gpu: None,
        extract: scene::Extract::default(),
        physics,
        game,
        playback: Playback::new(),
        last_frame: None,
        looking: false,
        scene_path: None,
        loaded_document: None,
        prefabs: editor::PrefabInstances::default(),
        prefab_editing: false,
        prefab_node_ids: HashMap::new(),
        scene_guid: asset::new_guid(),
        file_status: Notice::default(),
        game_status: Notice::default(),
        status_line: String::new(),
        script_failures: Vec::new(),
        console: Vec::new(),
        workspace: None,
        pending_workspace,
        mode,
        calls: Vec::new(),
        project_debug_lines: Vec::new(),
        project_initialized: false,
        resources: game::Resources::new(),
        proxy,
        jobs,
        session_generation: 0,
        hud: hud::GameHud::new(mode),
        ui_events: ui_events::UiEvents::new(1.0),
        ui_repaint_deadline: None,
        cursor_grabbed: false,
        cursor_escape_released: false,
        ime_allowed: false,
        online,
        online_title: String::new(),
        online_init,
        online_sound_next: 1,
    });
    event_loop.run_app(app.as_mut()).map_err(RunError::EventLoop)
}

fn prefab_scan_roots(session: &workspace::Session) -> (PathBuf, PathBuf) {
    let project = session
        .project_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| session.assets.clone());
    (project, session.assets.clone())
}

fn scan_prefab_files(project: &Path, assets: &Path) -> Vec<(String, PathBuf)> {
    fn walk(directory: &Path, project: &Path, assets: &Path, out: &mut Vec<(String, PathBuf)>) {
        let Ok(listing) = std::fs::read_dir(directory) else {
            return;
        };
        let mut children: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
        children.sort();
        for path in children {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            if meta.is_dir() {
                if matches!(
                    name.as_str(),
                    "target" | "src" | "cooked" | ".git" | ".idea" | ".vscode" | "node_modules"
                ) || name.starts_with('.')
                {
                    continue;
                }
                walk(&path, project, assets, out);
            } else if meta.is_file() && name.ends_with(".prefab.ron") {
                if let Ok(relative) = path.strip_prefix(project) {
                    let key = relative.to_string_lossy().replace('\\', "/");
                    out.push((key, path.clone()));
                }
                if let Ok(relative) = path.strip_prefix(assets) {
                    let key = relative.to_string_lossy().replace('\\', "/");
                    if out.last().is_none_or(|(existing, _)| existing != &key) {
                        out.push((key, path.clone()));
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(project, project, assets, &mut out);
    out
}

fn map_ui_cursor_icon(icon: ui::CursorIcon) -> window::winit::window::CursorIcon {
    use window::winit::window::CursorIcon;
    match icon {
        ui::CursorIcon::Default => CursorIcon::Default,
        ui::CursorIcon::Pointer => CursorIcon::Pointer,
        ui::CursorIcon::Text => CursorIcon::Text,
        ui::CursorIcon::Grabbing => CursorIcon::Grabbing,
        ui::CursorIcon::ResizeHorizontal => CursorIcon::EwResize,
        ui::CursorIcon::ResizeVertical => CursorIcon::NsResize,
        ui::CursorIcon::NotAllowed => CursorIcon::NotAllowed,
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

fn step_animation_fallback<P: game::Project>(app: &mut App<P>, dt: f32) {
    app.animation_driver.accumulate(dt);
    let max_steps = app.animation_driver.max_steps();
    let mut steps = 0;
    while steps < max_steps && app.animation_driver.consume() {
        let has_physics = app.physics.as_ref().is_some_and(|physics| physics.enabled());
        if has_physics {
            let App {
                project,
                resources,
                scene,
                game,
                animation_runtime,
                animation_sync,
                animation_driver,
                animation_commands,
                animation_out,
                physics,
                ..
            } = app;
            let physics_ref = physics.as_ref().expect("checked enabled");
            let tick = animation_driver.tick();
            let sim = physics::SimView {
                tick: physics::Tick(tick),
                physics: physics_ref,
                alpha: animation_driver.fraction(),
            };
            let mut hook = game::ProjectHook {
                project: &mut *project,
                resources: &mut *resources,
                particles: game.particles_mut(),
                animation: &mut *animation_runtime,
                animation_sync: &mut *animation_sync,
            };
            animation_commands.clear();
            animation_out.clear();
            physics::TickHook::tick(
                &mut hook,
                &sim,
                scene.tick_access(),
                animation_commands,
                animation_out,
            );
            if !animation_commands.is_empty() {
                animation_commands.apply(scene);
                scene.update();
            }
            animation_driver.advance_tick();
        } else {
            let App {
                scene,
                animation_runtime,
                animation_sync,
                animation_driver,
                ..
            } = app;
            let tick = animation_driver.tick();
            let access = scene.tick_access();
            animation_sync.sync_scene_and_step(tick, &access, None, animation_runtime);
            animation_driver.advance_tick();
        }
        steps += 1;
    }
    if steps == max_steps {
        app.animation_driver.drop_backlog();
    }
}

fn sync_materials_of<P: game::Project>(app: &mut App<P>) {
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
        app.file_status.set(status);
    }
}

