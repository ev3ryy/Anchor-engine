//! Headless server mode: runs a project's scene and gameplay at the fixed 64 Hz tick without a
//! window, renderer, event loop or frame accumulator.

use std::fmt;
use std::time::{Duration, Instant};

use physics::Physics;
use scene::Scene;

use crate::{Launch, scene_io, workspace};

#[derive(Debug)]
pub enum ServerError {
    MissingProject,
    Project(String),
    Scene(String),
    Physics(physics::Error),
    Game(game::Error),
    Audio(audio::Error),
}

impl fmt::Display for ServerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingProject => {
                write!(formatter, "server: a project file is required (project.ron)")
            }
            Self::Project(message) => write!(formatter, "server: project: {message}"),
            Self::Scene(message) => write!(formatter, "server: scene: {message}"),
            Self::Physics(err) => write!(formatter, "server: physics: {err}"),
            Self::Game(err) => write!(formatter, "server: game: {err}"),
            Self::Audio(err) => write!(formatter, "server: audio: {err}"),
        }
    }
}

impl std::error::Error for ServerError {}

impl From<physics::Error> for ServerError {
    fn from(err: physics::Error) -> Self {
        Self::Physics(err)
    }
}

impl From<game::Error> for ServerError {
    fn from(err: game::Error) -> Self {
        Self::Game(err)
    }
}

struct ServerState<P: game::Project> {
    project: P,
    scene: Scene,
    physics: Physics,
    host: game::Game,
    audio: audio::Audio,
    resources: game::Resources,
    animation: animation::Runtime,
    animation_sync: game::AnimationSync,
    input: input::Input,
    calls: Vec<script::BridgeCall>,
}

impl<P: game::Project> ServerState<P> {
    fn with_context<R>(
        &mut self,
        playing: bool,
        calls: &[script::BridgeCall],
        run: impl FnOnce(&mut P, &mut game::Context<'_>) -> R,
    ) -> R {
        let Self {
            project,
            scene,
            physics,
            host,
            audio,
            resources,
            animation,
            input,
            ..
        } = self;
        let mut discard = ui::Context::new();
        discard.set_surface([1, 1], 1.0);
        let tick = physics.tick().0;
        let mut ctx = game::Context {
            scene,
            physics: Some(physics),
            input,
            capture: game::Capture::default(),
            game_mode: true,
            ui: discard.ui(),
            scripts: host,
            audio,
            resources,
            calls,
            tick,
            alpha: 1.0,
            playing,
            animation: game::AnimationFrame::new(animation),
        };
        run(project, &mut ctx)
    }

    fn start_play(&mut self) -> Result<(), ServerError> {
        self.host.reset_particles();
        self.host.particles_mut().clear_effects();
        self.animation_sync.clear();
        self.animation.reset();
        self.scene.update();
        self.host
            .start_with(&mut self.scene, Some(&self.physics), self.project.bridge())?;
        self.host.set_playing(true);
        let camera = self.scene.iter::<scene::Camera>().map(|(entity, _)| entity).next();
        self.host.set_active_camera(camera);
        self.with_context(true, &[], |project, ctx| project.play(ctx));
        Ok(())
    }

    fn tick(&mut self) -> Result<(), ServerError> {
        self.scene.begin_epoch();
        self.calls = self.host.take_calls();
        let calls = std::mem::take(&mut self.calls);
        self.with_context(true, &calls, |project, ctx| {
            project.update(ctx, physics::TICK_INTERVAL);
        });
        drop(calls);

        let api = self.project.bridge();
        self.host.update_with_bridge(
            &mut self.scene,
            Some(&self.physics),
            &self.input,
            game::Capture::default(),
            physics::TICK_INTERVAL,
            api,
            Some(&self.animation),
        )?;
        if let Some(status) = self.host.take_status() {
            eprintln!("server: script: {status}");
        }
        let frame = self.host.take_ui_commands();
        self.host.recycle_ui_commands(frame);
        let animation_commands = self.host.take_animation_commands();
        if !animation_commands.is_empty() {
            game::queue_script_animation_commands(&mut self.animation_sync, animation_commands);
        }
        let _ = self.host.take_particle_commands();
        let _ = self.host.take_audio_commands();

        self.scene.update();
        self.physics.queue_body_commands(self.host.body_commands());
        {
            let Self {
                project,
                scene,
                physics,
                host,
                resources,
                animation,
                animation_sync,
                ..
            } = self;
            let mut hook = game::ProjectHook {
                project,
                resources,
                particles: host.particles_mut(),
                animation,
                animation_sync,
            };
            physics.step_with(scene, &mut hook)?;
            // Server writes only exact whole-tick poses; interpolation is client presentation.
            physics.write_back(scene);
            scene.update();
        }
        self.with_context(true, &[], |project, ctx| project.post_physics(ctx));
        Ok(())
    }
}

pub fn run<P: game::Project>(project: P, launch: Launch) -> Result<(), ServerError> {
    let requested = launch.project.ok_or(ServerError::MissingProject)?;
    let project_path = workspace::locate(&requested).ok_or_else(|| {
        ServerError::Project(format!(
            "{} is not a project file or folder with project.ron",
            requested.display()
        ))
    })?;
    let descriptor = workspace::load(&project_path).map_err(ServerError::Project)?;
    let engine_path = workspace::engine_path(&project_path, &descriptor.engine);
    let engine = editor::load_engine_settings(&engine_path)
        .unwrap_or_else(|_| editor::EngineSettings::fallback());
    let game_settings = descriptor
        .game
        .clone()
        .unwrap_or_else(|| project.settings());

    scene::with_registry_mut(|registry| project.register_components(registry));
    let physics = Physics::new(&engine.physics).map_err(ServerError::Physics)?;
    let host = game::Game::new(&game_settings).map_err(ServerError::Game)?;
    let audio = audio::Audio::new_silent(engine.audio.config()).map_err(ServerError::Audio)?;
    let scripts = workspace::resolve_path(&project_path, &descriptor.scripts);
    let mut state = ServerState {
        project,
        scene: Scene::new(),
        physics,
        host,
        audio,
        resources: game::Resources::new(),
        animation: animation::Runtime::new(),
        animation_sync: game::AnimationSync::new(),
        input: input::Input::default(),
        calls: Vec::new(),
    };
    state.host.set_script_root(&scripts);
    if let Err(err) = state.with_context(false, &[], |project, ctx| project.init(ctx)) {
        return Err(ServerError::Project(err.to_string()));
    }

    let start_scene = descriptor.start_scene.trim();
    if start_scene.is_empty() {
        return Err(ServerError::Scene(
            "project start_scene is empty".to_string(),
        ));
    }
    let scene_path = workspace::start_scene_path(&project_path, start_scene);
    let loaded = {
        let _guard = asset::lock_file_ops();
        scene_io::read(&scene_path)
    }
    .map_err(ServerError::Scene)?;
    state.scene = loaded.scene;
    state.scene.update();
    state.physics.clear();
    state.physics.sync(&state.scene);
    state.start_play()?;

    let period = Duration::from_secs_f64(f64::from(physics::TICK_INTERVAL));
    let mut next = Instant::now() + period;
    let mut ticks = 0u64;
    let limit = launch.ticks;
    loop {
        if limit.is_some_and(|limit| ticks >= limit) {
            break;
        }
        let now = Instant::now();
        if now < next {
            std::thread::sleep(next - now);
        }
        let now = Instant::now();
        if let Some(late) = now.checked_duration_since(next)
            && late >= period
        {
            // A late server skips the missed ticks instead of catching up with a burst.
            next = now;
        }
        state.tick()?;
        ticks = ticks.saturating_add(1);
        next += period;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::Mode;

    #[derive(Default)]
    struct Probe {
        play: AtomicU64,
        update: AtomicU64,
        tick: AtomicU64,
        post: AtomicU64,
    }

    struct ProbeProject(Arc<Probe>);

    impl game::Project for ProbeProject {
        fn update(&mut self, _ctx: &mut game::Context<'_>, _dt: f32) {
            self.0.update.fetch_add(1, Ordering::Relaxed);
        }

        fn play(&mut self, _ctx: &mut game::Context<'_>) {
            self.0.play.fetch_add(1, Ordering::Relaxed);
        }

        fn tick(&mut self, _ctx: &mut game::TickContext<'_>) {
            self.0.tick.fetch_add(1, Ordering::Relaxed);
        }

        fn post_physics(&mut self, _ctx: &mut game::Context<'_>) {
            self.0.post.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn server_mode_steps_exact_ticks_without_a_window() {
        let root = std::env::temp_dir().join(format!(
            "anchor-server-mode-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("scenes")).unwrap();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        std::fs::write(
            root.join("project.ron"),
            r#"(
                version: 1,
                name: "probe",
                editor: "editor.ron",
                engine: "engine.ron",
                start_scene: "scenes/main.ron",
                scripts: "scripts",
                assets: "assets",
            )"#,
        )
        .unwrap();
        std::fs::write(
            root.join("scenes/main.ron"),
            r#"(
                guid: "00000000-0000-4000-8000-000000000000",
                nodes: [],
            )"#,
        )
        .unwrap();
        let probe = Arc::new(Probe::default());
        let launch = Launch {
            project: Some(root.join("project.ron")),
            mode: Mode::Server,
            ticks: Some(3),
            connect: None,
        };
        run(ProbeProject(Arc::clone(&probe)), launch).unwrap();
        assert_eq!(probe.play.load(Ordering::Relaxed), 1);
        assert_eq!(probe.update.load(Ordering::Relaxed), 3);
        assert_eq!(probe.tick.load(Ordering::Relaxed), 3);
        assert_eq!(probe.post.load(Ordering::Relaxed), 3);
        let _ = std::fs::remove_dir_all(&root);
    }
}
