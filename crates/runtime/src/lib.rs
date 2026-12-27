#[cfg(feature = "alloc-metrics")]
#[global_allocator]
static ANCHOR_ALLOC: profile::TrackingAllocator<std::alloc::System> =
    profile::TrackingAllocator::new(std::alloc::System);

#[cfg(feature = "render")]
pub mod client;
pub mod clock;
pub mod edit;
pub mod editor_abi;
pub mod engine_settings;
#[cfg(feature = "render")]
pub mod frame_packet;
pub mod diagnostics;
pub mod input;
pub mod jobs;
pub mod metrics;
pub mod playback;
pub mod replay;
#[doc(hidden)]
pub mod plugin;
pub mod prep;
pub mod scene_abi;
pub mod scene_io;
pub mod shell;
pub mod window;
pub mod workspace;

pub use clock::{MAX_FRAME_DT_NS, TICK_HZ, TICK_INTERVAL_NS, TickClock};
pub use playback::{Playback, PlaybackState};

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use scene::AssetId;

pub use input::{InputEvent, ingest_batch};

/// Result of one simulated frame for the hosting loop.
#[derive(Debug, Default)]
pub struct FrameReport {
    pub ticks: u32,
    pub messages: Vec<String>,
}

/// Side data produced when a scene is installed, for consumers that still own GPU or editor state.
pub struct InstalledScene {
    pub game_camera: Option<scene::Entity>,
}

/// Descriptor activation result for a headless or tooling caller.
pub struct ActivatedProject {
    pub name: String,
    pub session: workspace::Session,
}

/// Owns the session state shared by the windowed launch and the headless runtime plugin:
/// the scene, project layer, script host, physics world, input and the single fixed-tick
/// accumulator. Rendering, windowing and editor state stay with their hosts.
pub struct Runtime<P: game::Project> {
    pub project: P,
    pub scene: scene::Scene,
    pub physics: Option<physics::Physics>,
    pub game: game::Game,
    pub input: ::input::Input,
    pub playback: Playback,
    pub resources: game::Resources,
    pub workspace: Option<workspace::Session>,
    pub scene_path: Option<PathBuf>,
    pub loaded_document: Option<asset::Document>,
    pub scene_guid: String,
    pub skyboxes: HashMap<AssetId, PathBuf>,
    pub calls: Vec<script::BridgeCall>,
    pub project_debug_lines: Vec<game::DebugLine>,
    pub game_camera: Option<scene::Entity>,
    pub project_initialized: bool,
    pub game_mode: bool,
    /// Frames simulated by this runtime; incremented at the start of each `simulate_frame`.
    pub frame: u64,
    pub clock: TickClock,
    /// Scoped `anchor.asset/v1` provider when the launcher manifest binds the `asset` role.
    pub asset: Option<asset::runtime::AssetService>,
    pub asset_ready: u64,
    pub asset_failed: u64,
    asset_mounted: Vec<PathBuf>,
    asset_pending: VecDeque<AssetId>,
    asset_ready_items: Vec<asset::AnchorAssetReady>,
    /// Scoped `anchor.render/v1` provider when the manifest binds the `render` role.
    #[cfg(feature = "render")]
    pub render: Option<render::runtime::RenderService>,
    #[cfg(feature = "render")]
    pub client: Option<client::ClientState>,
    pub jobs: Option<jobs::JobsService>,
    #[cfg(feature = "render")]
    pub frame_prep_mode: crate::prep::FramePrepMode,
    #[cfg(feature = "render")]
    pub pending_window: Option<crate::window::WindowRequest>,
    pub edit_state: edit::EditState,
    pub material_paths: HashMap<AssetId, PathBuf>,
    pub mesh_paths: HashMap<AssetId, PathBuf>,
    pub mesh_cache: HashMap<AssetId, scene::MeshData>,
    pub asset_generations: HashMap<AssetId, u64>,
    pub metrics: metrics::Metrics,
}

impl<P: game::Project> Runtime<P> {
    /// Builds a runtime around an already opened physics backend (for example the `physics`
    /// plugin's scoped service). The backend is required and injected explicitly; this path
    /// never creates an in-process world on its own.
    pub fn with_resolved_physics(project: P, game_mode: bool, physics: physics::Physics) -> Self {
        Self::build(project, game_mode, Some(physics))
    }

    /// Builds a runtime with the in-process Rust physics adapter. Tests and the legacy in-process
    /// host use this explicitly; launcher profiles resolve the scoped `anchor.physics` service.
    pub fn in_process(project: P, game_mode: bool) -> Result<Self, String> {
        let physics = physics::Physics::new(&physics::PhysicsSettings::default())
            .map_err(|err| format!("failed to initialize physics: {err}"))?;
        Ok(Self::with_resolved_physics(project, game_mode, physics))
    }

    /// Builds a runtime without a physics backend. Only callers that explicitly permit the
    /// absence of simulation should use this; the launcher requires a physics role.
    pub fn without_physics(project: P, game_mode: bool) -> Self {
        Self::build(project, game_mode, None)
    }

    fn build(project: P, game_mode: bool, physics: Option<physics::Physics>) -> Self {
        let settings = project.settings();
        scene::with_registry_mut(|registry| project.register_components(registry));
        let scene = scene::Scene::new();
        let game = game::Game::new(&settings).expect("game host init");
        Self {
            project,
            scene,
            physics,
            game,
            input: ::input::Input::default(),
            playback: Playback::new(),
            resources: game::Resources::new(),
            workspace: None,
            scene_path: None,
            loaded_document: None,
            scene_guid: asset::new_guid(),
            skyboxes: HashMap::new(),
            calls: Vec::new(),
            project_debug_lines: Vec::new(),
            game_camera: None,
            project_initialized: false,
            game_mode,
            frame: 0,
            clock: TickClock::new(physics::PhysicsSettings::default().max_steps_per_frame),
            asset: None,
            asset_ready: 0,
            asset_failed: 0,
            asset_mounted: Vec::new(),
            asset_pending: VecDeque::new(),
            asset_ready_items: Vec::new(),
            #[cfg(feature = "render")]
            render: None,
            #[cfg(feature = "render")]
            client: None,
            jobs: None,
            #[cfg(feature = "render")]
            frame_prep_mode: crate::prep::FramePrepMode::Auto,
            #[cfg(feature = "render")]
            pending_window: None,
            edit_state: edit::EditState::new(),
            material_paths: HashMap::new(),
            mesh_paths: HashMap::new(),
            mesh_cache: HashMap::new(),
            asset_generations: HashMap::new(),
            metrics: metrics::Metrics::new(),
        }
    }

    pub fn enable_metrics(&mut self, warmup_frames: u64) {
        self.metrics.enable(warmup_frames);
    }

    pub fn game_mode(mut self, game_mode: bool) -> Self {
        self.game_mode = game_mode;
        self
    }

    pub fn with_asset(mut self, asset: Option<asset::runtime::AssetService>) -> Self {
        self.asset = asset;
        self
    }

    pub fn with_jobs(mut self, jobs: Option<jobs::JobsService>) -> Self {
        self.jobs = jobs;
        self
    }

    pub fn init_project(&mut self) -> Result<(), String> {
        if self.project_initialized {
            return Ok(());
        }
        self.project_initialized = true;
        let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
        let mut ctx = game::Context {
            scene: &mut self.scene,
            physics: self.physics.as_mut(),
            input: &self.input,
            capture: game::Capture::default(),
            game_mode: self.game_mode,
            scripts: &mut self.game,
            resources: &mut self.resources,
            calls: &[],
            tick,
            alpha: 1.0,
            playing: false,
        };
        self.project.init(&mut ctx).map_err(|err| err.to_string())
    }

    pub fn apply_physics_settings(
        &mut self,
        settings: &physics::PhysicsSettings,
    ) -> Result<(), physics::Error> {
        self.clock.set_max_steps(settings.max_steps_per_frame.max(1));
        if let Some(physics) = self.physics.as_mut() {
            physics.apply_settings(settings)?;
        }
        Ok(())
    }

    pub fn script_root(&self, scene_directory: &Path) -> PathBuf {
        match self.workspace.as_ref() {
            Some(session) => session.scripts.clone(),
            None => scene_directory.join(workspace::DEFAULT_SCRIPTS),
        }
    }

    pub fn asset_roots(&self, scene_directory: &Path) -> Vec<PathBuf> {
        let mut roots = vec![scene_directory.to_path_buf()];
        if let Some(session) = self.workspace.as_ref() {
            roots.push(session.assets.clone());
        }
        roots
    }

    /// Installs loaded scene side data into the session. Asset tables and GPU caches stay with the
    /// caller; scene swap, playback reset, script stop and physics clear happen here once.
    pub fn install_loaded_scene(
        &mut self,
        path: PathBuf,
        loaded: scene_io::Loaded,
    ) -> InstalledScene {
        let directory = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        self.skyboxes = loaded.skyboxes;
        self.scene = loaded.scene;
        self.scene_guid = loaded.guid;
        self.scene_path = Some(path);
        self.loaded_document = Some(loaded.document);
        self.game_camera = loaded.game_camera;
        self.playback.reset();
        let script_root = self.script_root(&directory);
        self.game.set_script_root(&script_root);
        self.game.stop(&mut self.scene);
        if let Some(physics) = self.physics.as_mut() {
            physics.clear();
        }
        self.clock.reset();
        self.scene.update();
        self.mesh_cache.clear();
        self.reset_scene_revision_world();
        InstalledScene {
            game_camera: self.game_camera,
        }
    }

    pub fn open_scene_at(&mut self, path: PathBuf) -> Result<InstalledScene, String> {
        let loaded = scene_io::read(&path)?;
        let mut ids = Vec::new();
        for guid in loaded.materials.keys().chain(loaded.meshes.keys()) {
            if let Some(id) = AssetId::parse(guid)
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
        for id in loaded.skyboxes.keys() {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        let directory = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let mut material_paths = HashMap::new();
        let mut mesh_paths = HashMap::new();
        let mut roots = vec![directory.clone()];
        if let Some(session) = self.workspace.as_ref() {
            roots.push(session.assets.clone());
        }
        let roots_ref: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        for (guid, stored) in &loaded.materials {
            if let Some(id) = AssetId::parse(guid) {
                material_paths.insert(id, asset::resolve_stored_in(stored, &roots_ref));
            }
        }
        for (guid, stored) in &loaded.meshes {
            if let Some(id) = AssetId::parse(guid) {
                mesh_paths.insert(id, asset::resolve_stored_in(stored, &roots_ref));
            }
        }
        self.material_paths = material_paths;
        self.mesh_paths = mesh_paths;
        #[cfg(feature = "render")]
        let materials = loaded.materials.clone();
        #[cfg(feature = "render")]
        let skyboxes = loaded.skyboxes.clone();
        let installed = self.install_loaded_scene(path, loaded);
        #[cfg(feature = "render")]
        self.begin_scene_client(&directory, &materials, &skyboxes);
        if self.asset.is_some() {
            self.mount_asset_root(directory);
            if let Some(assets) = self.workspace.as_ref().map(|session| session.assets.clone()) {
                self.mount_asset_root(assets);
            }
            for id in ids {
                self.asset_pending.push_back(id);
            }
        }
        Ok(installed)
    }

    fn mount_asset_root(&mut self, root: PathBuf) {
        if !root.is_dir() {
            return;
        }
        let canonical = asset::absolute_path(&root);
        if self.asset_mounted.iter().any(|existing| *existing == canonical) {
            return;
        }
        let Some(service) = self.asset.as_ref() else {
            return;
        };
        if service.mount(&root).is_ok() {
            self.asset_mounted.push(canonical);
        }
    }

    /// Submits queued asset ids without blocking and collects ready generations on the frame
    /// boundary. A full background queue leaves the remaining ids for the next frame.
    pub fn pump_assets(&mut self) {
        self.asset_ready_items.clear();
        if let Some(service) = self.asset.as_ref() {
            while let Some(id) = self.asset_pending.front().copied() {
                match service.request_one(id) {
                    asset::abi::OK => {
                        self.asset_pending.pop_front();
                    }
                    asset::abi::QUEUE_FULL => {
                        self.metrics.note_asset_queue_full();
                        break;
                    }
                    asset::abi::UNAVAILABLE => {
                        self.metrics.note_asset_unavailable();
                        break;
                    }
                    _ => {
                        self.asset_pending.pop_front();
                    }
                }
            }
            let mut ready = [asset::AnchorAssetReady::default(); 32];
            loop {
                let (status, count) = service.poll_ready(&mut ready);
                if status != asset::abi::OK && status != asset::abi::OVERFLOW {
                    break;
                }
                self.asset_ready_items
                    .extend_from_slice(&ready[..count as usize]);
                if count == 0 {
                    break;
                }
            }
        }
        for index in 0..self.asset_ready_items.len() {
            let item = self.asset_ready_items[index];
            if item.status == asset::abi::OK {
                self.asset_ready = self.asset_ready.saturating_add(1);
                let id = AssetId(item.id.bytes);
                let previous = self.asset_generations.insert(id, item.generation);
                if previous != Some(item.generation) {
                    self.mesh_cache.remove(&id);
                }
                #[cfg(feature = "render")]
                if self.render.is_some() {
                    self.handle_ready_asset(id, item.kind, item.generation);
                }
            } else {
                self.asset_failed = self.asset_failed.saturating_add(1);
            }
        }
        self.asset_ready_items.clear();
        self.metrics
            .set_asset_totals(self.asset_ready, self.asset_failed);
        #[cfg(feature = "render")]
        self.poll_render_completions();
    }

    /// Loads a `project.ron`, applies its gameplay settings, starts its scene and remembers the
    /// session paths. Used directly by the headless entry; the windowed launch layers editor
    /// settings around the same descriptor parser and scene install.
    pub fn open_project_file(&mut self, path: &Path) -> Result<ActivatedProject, String> {
        let path = workspace::locate(path).unwrap_or_else(|| path.to_path_buf());
        let project = workspace::load(&path)?;
        if P::CONTENT_ONLY && !project.rust.package.trim().is_empty() {
            return Err(format!(
                "project '{}' declares rust.package '{}'; a project-linked runtime is required (content-only Empty runtime cannot run it)",
                path.display(),
                project.rust.package
            ));
        }
        let editor_path = workspace::editor_path(&path, &project.editor);
        let engine_path = workspace::engine_path(&path, &project.engine);
        let scripts = workspace::resolve_path(&path, &project.scripts);
        let assets = workspace::resolve_path(&path, &project.assets);
        if engine_path.is_file() {
            match engine_settings::load(&engine_path) {
                Ok(settings) => {
                    if let Some(physics) = settings.physics.as_ref() {
                        let _ = self.apply_physics_settings(physics);
                    }
                    if let Some(game) = settings.game.as_ref() {
                        let _ = self.game.apply_settings(game);
                    }
                    #[cfg(feature = "render")]
                    if let Some(render) = settings.render.as_ref() {
                        self.configure_render(render);
                    }
                }
                Err(err) => eprintln!("runtime: engine settings ignored: {err}"),
            }
        }
        if let Some(settings) = project.game.as_ref() {
            self.game
                .apply_settings(settings)
                .map_err(|err| err.to_string())?;
        }
        let session = workspace::Session {
            project_path: path.clone(),
            editor_path,
            engine_path,
            scripts,
            assets,
            persist_editor: false,
            persist_engine: false,
        };
        self.workspace = Some(session.clone());
        let start_scene = project.start_scene.trim().to_string();
        if !start_scene.is_empty() {
            let scene = workspace::start_scene_path(&path, &start_scene);
            self.open_scene_at(scene)?;
        }
        Ok(ActivatedProject {
            name: project.name,
            session,
        })
    }

    /// Enters, pauses or stops the simulation. The caller owns editor history and console
    /// clearing around this transition; scripts, snapshot and physics rebuild live here.
    pub fn set_playback(
        &mut self,
        next: PlaybackState,
        capture: game::Capture,
    ) -> Option<String> {
        let entering =
            self.playback.state == PlaybackState::Stopped && next == PlaybackState::Playing;
        let stopping =
            self.playback.state != PlaybackState::Stopped && next == PlaybackState::Stopped;
        let mut status = None;
        if next == PlaybackState::Stopped && self.playback.state != next {
            self.game.stop(&mut self.scene);
            let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
            let mut ctx = game::Context {
                scene: &mut self.scene,
                physics: self.physics.as_mut(),
                input: &self.input,
                capture: game::Capture::default(),
                game_mode: self.game_mode,
                scripts: &mut self.game,
                resources: &mut self.resources,
                calls: &[],
                tick,
                alpha: 1.0,
                playing: false,
            };
            self.project.stop(&mut ctx);
        }
        if self.playback.set(&mut self.scene, next) {
            if let Some(physics) = self.physics.as_mut() {
                physics.clear();
                physics.sync(&self.scene);
            }
            self.clock.reset();
        }
        if entering {
            let api = self.project.bridge();
            if let Err(err) =
                self.game
                    .start_with(&mut self.scene, self.physics.as_ref(), api)
            {
                status = Some(err.to_string());
            }
            let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
            let mut ctx = game::Context {
                scene: &mut self.scene,
                physics: self.physics.as_mut(),
                input: &self.input,
                capture,
                game_mode: self.game_mode,
                scripts: &mut self.game,
                resources: &mut self.resources,
                calls: &[],
                tick,
                alpha: 1.0,
                playing: true,
            };
            self.project.play(&mut ctx);
        }
        self.game.set_playing(next == PlaybackState::Playing);
        if stopping {
            self.scene.update();
            self.reset_scene_revision_world();
        }
        status
    }

    /// Runs one frame of the simulation phase: project update, scripts and their commands,
    /// whole fixed ticks on the runtime accumulator, interpolated write-back and `post_physics`.
    pub fn simulate_frame(&mut self, dt_ns: u64, capture: game::Capture) -> FrameReport {
        self.simulate_frame_limited(dt_ns, capture, None, |_, _| {})
    }

    /// [`Self::simulate_frame`] with an optional tick cap and a callback sampled on every fixed
    /// tick boundary after the tick has been simulated, before interpolated write-back.
    pub fn simulate_frame_limited<F>(
        &mut self,
        dt_ns: u64,
        capture: game::Capture,
        tick_limit: Option<u64>,
        mut on_tick: F,
    ) -> FrameReport
    where
        F: FnMut(&Runtime<P>, u64),
    {
        let dt_ns = dt_ns.min(MAX_FRAME_DT_NS);
        let dt = (dt_ns as f64 / 1_000_000_000.0) as f32;
        self.frame = self.frame.saturating_add(1);
        let mut report = FrameReport::default();
        {
            let _span = profile::span!("scene", profile::COLOR_FRAME);
            let started = std::time::Instant::now();
            self.scene.update();
            self.metrics
                .add_phase(crate::metrics::Phase::Scene, started.elapsed());
        }
        {
            let _span = profile::span!("game", profile::COLOR_GAME);
            let started = std::time::Instant::now();
            #[cfg(debug_assertions)]
            if self.playback.playing()
                && let Some(status) = self.game.poll_reload(&mut self.scene)
            {
                report.messages.push(status);
            }
            self.game.drain_calls_into(&mut self.calls);
            self.project_debug_lines.clear();
            self.scene.begin_epoch();
            self.metrics
                .add_phase(crate::metrics::Phase::Scripts, started.elapsed());
            if self.playback.playing() {
                let project_started = std::time::Instant::now();
                let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
                let alpha = if self.physics.is_some() {
                    self.clock.fraction_after(dt_ns)
                } else {
                    1.0
                };
                let mut ctx = game::Context {
                    scene: &mut self.scene,
                    physics: self.physics.as_mut(),
                    input: &self.input,
                    capture,
                    game_mode: self.game_mode,
                    scripts: &mut self.game,
                    resources: &mut self.resources,
                    calls: &self.calls,
                    tick,
                    alpha,
                    playing: true,
                };
                self.project.update(&mut ctx, dt);
                self.project.debug_draw(&mut self.project_debug_lines);
                self.metrics.add_phase(
                    crate::metrics::Phase::ProjectUpdate,
                    project_started.elapsed(),
                );
            }
            let scripts_started = std::time::Instant::now();
            let api = self.project.bridge();
            if let Err(err) = self.game.update_with_bridge(
                &mut self.scene,
                self.physics.as_ref(),
                &self.input,
                capture,
                dt,
                api,
            ) {
                report.messages.push(err.to_string());
            }
            if let Some(status) = self.game.take_status() {
                report.messages.push(status);
            }
            self.metrics.add_phase(
                crate::metrics::Phase::Scripts,
                scripts_started.elapsed(),
            );
        }
        let mut physics_ok = true;
        if self.physics.is_some() {
            let _span = profile::span!("physics", profile::COLOR_PHYSICS);
            let sync_started = std::time::Instant::now();
            let playing = self.playback.playing();
            let enabled = self
                .physics
                .as_ref()
                .is_some_and(physics::Physics::is_enabled);
            if let Some(physics) = self.physics.as_mut() {
                physics.sync(&self.scene);
            }
            self.metrics.add_phase(
                crate::metrics::Phase::PhysicsSync,
                sync_started.elapsed(),
            );
            if playing && enabled {
                let ticks_started = std::time::Instant::now();
                if let Some(physics) = self.physics.as_mut() {
                    physics.queue_body_commands(self.game.body_commands());
                }
                self.clock.accumulate(dt_ns);
                while report.ticks < self.clock.max_steps()
                    && tick_limit.is_none_or(|limit| u64::from(report.ticks) < limit)
                    && self.clock.consume()
                {
                    let alpha = self.clock.fraction();
                    let step_result = {
                        let Some(physics) = self.physics.as_mut() else {
                            break;
                        };
                        let mut hook = game::ProjectHook {
                            project: &mut self.project,
                            resources: &mut self.resources,
                        };
                        physics.step_with_alpha(&mut self.scene, &mut hook, alpha)
                    };
                    match step_result {
                        Ok(()) => {
                            report.ticks += 1;
                            let completed_tick = self
                                .physics
                                .as_ref()
                                .map_or(0, |physics| physics.tick().0.saturating_sub(1));
                            on_tick(&*self, completed_tick);
                        }
                        Err(err) => {
                            report.messages.push(format!("Physics: {err}"));
                            physics_ok = false;
                            break;
                        }
                    }
                }
                self.metrics.add_phase(
                    crate::metrics::Phase::PhysicsTick,
                    ticks_started.elapsed(),
                );
                if report.ticks == self.clock.max_steps() {
                    self.clock.drop_backlog();
                }
            }
        }
        if let Some(physics) = self.physics.as_mut()
            && self.playback.playing()
            && physics_ok
        {
            // Every playing frame writes a pose, even one that ran no tick: the blend toward
            // the previous tick keeps motion continuous between 64 Hz steps.
            let started = std::time::Instant::now();
            physics.write_back_interpolated(&mut self.scene, self.clock.fraction());
            self.scene.update();
            self.metrics.add_phase(
                crate::metrics::Phase::PhysicsWriteback,
                started.elapsed(),
            );
        }
        let post_started = std::time::Instant::now();
        let playing = self.playback.state != PlaybackState::Stopped;
        if playing {
            let alpha = if self.physics.is_some() {
                self.clock.fraction()
            } else {
                1.0
            };
            let tick = self.physics.as_ref().map_or(0, |physics| physics.tick().0);
            let mut ctx = game::Context {
                scene: &mut self.scene,
                physics: self.physics.as_mut(),
                input: &self.input,
                capture,
                game_mode: self.game_mode,
                scripts: &mut self.game,
                resources: &mut self.resources,
                calls: &[],
                tick,
                alpha,
                playing: true,
            };
            self.project.post_physics(&mut ctx);
        }
        self.scene.update();
        if self.playback.state != PlaybackState::Stopped {
            self.remember_scene_change();
        }
        self.metrics
            .add_phase(crate::metrics::Phase::PostPhysics, post_started.elapsed());
        let assets_started = std::time::Instant::now();
        self.pump_assets();
        self.metrics
            .add_phase(crate::metrics::Phase::Assets, assets_started.elapsed());
        self.metrics.set_ticks(report.ticks);
        report
    }

    pub fn end_input_frame(&mut self) {
        self.input.end_frame();
    }

    /// True while any dynamic body is awake, a kinematic body still moves, or a tick is owed.
    pub fn is_active(&self) -> bool {
        self.clock.pending()
            || self
                .physics
                .as_ref()
                .is_some_and(physics::Physics::is_active)
    }
}

impl<P: game::Project> Drop for Runtime<P> {
    fn drop(&mut self) {
        #[cfg(feature = "render")]
        self.release_client_resources();
        let Some(service) = self.asset.as_ref() else {
            return;
        };
        for root in self.asset_mounted.drain(..) {
            let _ = service.unmount(&root);
        }
    }
}
