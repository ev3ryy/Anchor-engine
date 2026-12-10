mod player;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use scene::{Entity, Scene};
use script::{Command, Frame, SandboxConfig, ScriptHost};

use player::InputSampler;

/// Radians the view turns per mouse pixel, matching `render::Camera`'s fly speed.
const LOOK_SENSITIVITY: f32 = 0.002;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GameSettings {
    pub scripts_enabled: bool,
    /// Per-frame budget handed to the Lua host's interrupt handler.
    pub max_step_ms: f32,
    pub memory_limit_mb: u32,
    pub seed: u64,
}

impl Default for GameSettings {
    fn default() -> Self {
        Self {
            scripts_enabled: true,
            max_step_ms: 8.0,
            memory_limit_mb: 64,
            seed: 1,
        }
    }
}

impl GameSettings {
    fn sandbox(&self) -> SandboxConfig {
        SandboxConfig {
            memory_limit_mb: self.memory_limit_mb,
            // The interrupt fires per call and per loop back edge; a millisecond of budget buys
            // roughly ten thousand of them, which is generous for one instance's frame.
            max_steps: (self.max_step_ms * 10_000.0) as u64,
            seed: self.seed,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Host(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host(message) => write!(f, "game host: {message}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<script::Error> for Error {
    fn from(err: script::Error) -> Self {
        Self::Host(err.to_string())
    }
}

/// Local-player input and the authoritative game layer.
///
/// The simulation stays in [`physics`]: this type samples one [`physics::UserCmd`] per frame for
/// the local player and runs Luau outside the fixed tick. Scripts only ever read the scene and
/// emit [`Command`]s, which this type applies in emission order.
pub struct Game {
    settings: GameSettings,
    #[cfg(debug_assertions)]
    watcher: Option<Watcher>,
    sampler: InputSampler,
    local_player: Option<Entity>,
    commands: Vec<physics::UserCmd>,
    debug_lines: Vec<(scene::Vec3, scene::Vec3, [f32; 4])>,
    playing: bool,
    scene_root: PathBuf,
    host: Option<ScriptHost>,
    instances: HashMap<Entity, script::Instance>,
    failed: HashMap<Entity, String>,
    emitted: Vec<Command>,
    status: Option<String>,
    tick: u64,
    time: f32,
}

impl Game {
    pub fn new(settings: &GameSettings) -> Result<Self, Error> {
        Ok(Self {
            settings: settings.clone(),
            #[cfg(debug_assertions)]
            watcher: None,
            sampler: InputSampler::new(),
            local_player: None,
            commands: Vec::new(),
            debug_lines: Vec::new(),
            playing: false,
            scene_root: PathBuf::from("."),
            host: None,
            instances: HashMap::new(),
            failed: HashMap::new(),
            emitted: Vec::new(),
            status: None,
            tick: 0,
            time: 0.0,
        })
    }

    pub fn apply_settings(&mut self, settings: &GameSettings) -> Result<(), Error> {
        self.settings = settings.clone();
        Ok(())
    }

    pub fn settings(&self) -> &GameSettings {
        &self.settings
    }

    /// Folder `Script.module` resolves against: the scene's own folder. In debug builds this also
    /// arms the hot-reload watcher over the script folder.
    pub fn set_scene_root(&mut self, folder: &Path) {
        self.scene_root = folder.to_path_buf();
        #[cfg(debug_assertions)]
        {
            self.watcher = start_watcher(&self.scene_root.join(script::DEFAULT_ROOT));
        }
    }

    pub fn set_playing(&mut self, playing: bool) {
        if self.playing == playing {
            return;
        }
        self.playing = playing;
        if !playing {
            self.sampler.reset();
            self.commands.clear();
        }
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    /// Starts every script bound to the scene. Play snapshots the scene first, so Stop restores
    /// exactly the state this call saw.
    pub fn start(&mut self, scene: &mut Scene) -> Result<(), Error> {
        self.instances.clear();
        self.failed.clear();
        self.emitted.clear();
        self.tick = 0;
        self.time = 0.0;
        self.status = None;
        self.host = None;
        if !self.settings.scripts_enabled {
            return Ok(());
        }
        let root = self.scene_root.join(script::DEFAULT_ROOT);
        let mut host = ScriptHost::new(&root, &self.settings.sandbox())?;
        if let Err(err) = host.start_global(scene) {
            host.note_failure(&err);
        }
        for (entity, module) in bound_scripts(scene) {
            match host.start_instance(scene, entity, &module) {
                Ok(instance) => {
                    self.instances.insert(entity, instance);
                }
                Err(err) => {
                    self.failed.insert(entity, err.to_string());
                }
            }
        }
        let mut out = Vec::new();
        host.drain_commands(&mut out);
        let mut lines = Vec::new();
        apply(&mut out, &mut lines, scene);
        self.host = Some(host);
        self.resolve_local_player(scene);
        Ok(())
    }

    /// Stops every script and drops script state. Call before the scene snapshot is restored, so
    /// `stop` callbacks still see the played state.
    pub fn stop(&mut self, _scene: &mut Scene) {
        if let Some(mut host) = self.host.take() {
            host.stop_global();
            for (_, instance) in self.instances.drain() {
                host.drop_instance(instance);
            }
        }
        self.instances.clear();
        self.failed.clear();
        self.emitted.clear();
    }

    /// Runs one frame of scripts. `scene.update()` must have run, so world matrices are valid.
    pub fn update(
        &mut self,
        scene: &mut Scene,
        input: &input::Input,
        look: bool,
        keyboard_captured: bool,
        dt: f32,
    ) -> Result<(), Error> {
        if !self.playing {
            return Ok(());
        }
        self.resolve_local_player(scene);
        self.sampler
            .sample(input, look, keyboard_captured, LOOK_SENSITIVITY);
        self.run_scripts(scene, dt)?;
        Ok(())
    }

    fn run_scripts(&mut self, scene: &mut Scene, dt: f32) -> Result<(), Error> {
        let _span = profile::span!("game scripts", profile::COLOR_GAME);
        if self.host.is_none() {
            if !self.settings.scripts_enabled {
                return Ok(());
            }
            // A scene loaded or Play entered without an explicit start: bring the host up now.
            self.start(scene)?;
            if self.host.is_none() {
                return Ok(());
            }
        }
        let frame = Frame {
            dt,
            tick: self.tick,
            time: self.time,
        };
        self.emitted.clear();
        self.debug_lines.clear();

        let wanted = bound_scripts(scene);
        {
            let Some(host) = self.host.as_mut() else {
                return Ok(());
            };
            if let Err(err) = host.update_global(scene, frame) {
                self.status = Some(err.to_string());
            }
        }

        let stale: Vec<Entity> = self
            .instances
            .keys()
            .copied()
            .filter(|entity| !wanted.iter().any(|(other, _)| other == entity))
            .collect();
        if let Some(host) = self.host.as_mut() {
            for entity in stale {
                if let Some(instance) = self.instances.remove(&entity) {
                    host.drop_instance(instance);
                }
            }
        }

        for (entity, module) in &wanted {
            if self.failed.contains_key(entity) {
                continue;
            }
            let mut fresh = None;
            if !self.instances.contains_key(entity) {
                let Some(host) = self.host.as_mut() else {
                    return Ok(());
                };
                match host.start_instance(scene, *entity, module) {
                    Ok(instance) => {
                        fresh = Some(instance);
                    }
                    Err(err) => {
                        self.failed.insert(*entity, err.to_string());
                        continue;
                    }
                }
            }
            let Some(host) = self.host.as_mut() else {
                return Ok(());
            };
            if let Some(instance) = fresh {
                self.instances.insert(*entity, instance);
            }
            let instance = self.instances.get(entity);
            let Some(instance) = instance else {
                continue;
            };
            if let Err(err) = host.update_instance(instance, scene, frame) {
                host.note_failure(&err);
                self.failed.insert(*entity, err.to_string());
            }
        }

        if let Some(host) = self.host.as_ref() {
            host.drain_commands(&mut self.emitted);
        }
        apply(&mut self.emitted, &mut self.debug_lines, scene);
        self.tick += 1;
        self.time += dt;
        Ok(())
    }

    /// Reloads a changed script without touching the scene: every instance of it gets `stop`, the
    /// chunk is recompiled, and fresh state is created on the next frame. Entities bound to the
    /// module are re-started in place, so scene-owned data (health, positions) survives.
    #[cfg(debug_assertions)]
    pub fn poll_reload(&mut self, scene: &mut Scene) -> Option<String> {
        let dirty = self.watcher.as_ref()?;
        if !dirty.dirty.swap(false, std::sync::atomic::Ordering::AcqRel) {
            return None;
        }
        self.reload_scripts(scene)
    }

    /// Recompiles every bound module from disk and restarts its instances on the next frame.
    pub fn reload_scripts(&mut self, scene: &Scene) -> Option<String> {
        let host = self.host.as_mut()?;
        let root = self.scene_root.join(script::DEFAULT_ROOT);
        let mut touched = Vec::new();
        for (entity, module) in bound_scripts(scene) {
            let path = root.join(&module);
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Err(err) = host.reload_module(&module, &text) {
                return Some(err.to_string());
            }
            touched.push(entity);
        }
        for entity in touched.iter().copied() {
            if let Some(instance) = self.instances.remove(&entity) {
                host.drop_instance(instance);
            }
            self.failed.remove(&entity);
        }
        if !touched.is_empty() {
            self.status = Some(format!("scripts reloaded ({})", touched.len()));
        }
        None
    }

    /// Builds the per-character command slice physics reads: the sampled command sits at the
    /// local player's slot, every other character gets an idle command.
    pub fn write_commands(&mut self, physics: Option<&physics::Physics>) {
        let count = physics.map_or(0, physics::Physics::character_count);
        self.commands.clear();
        self.commands.resize(count, physics::UserCmd::EMPTY);
        let (Some(physics), Some(player)) = (physics, self.local_player) else {
            return;
        };
        if let Some(slot) = physics.character_slot(player)
            && let Some(cmd) = self.commands.get_mut(slot as usize)
        {
            *cmd = self.sampler.command();
        }
    }

    pub fn commands(&self) -> &[physics::UserCmd] {
        &self.commands
    }

    /// First character in entity order: the entity the local input drives.
    pub fn local_player(&self) -> Option<Entity> {
        self.local_player
    }

    /// Debug lines scripts emitted this frame, in world space. Recomputed every frame.
    pub fn debug_lines(&self) -> &[(scene::Vec3, scene::Vec3, [f32; 4])] {
        &self.debug_lines
    }

    /// Accumulated view angles for a first-person camera; `yaw` 0 looks down -Z.
    pub fn view(&self) -> [f32; 2] {
        self.sampler.view()
    }

    /// Whether the game is running and can still change something, so the app keeps redrawing.
    pub fn active(&self) -> bool {
        self.playing && (self.local_player.is_some() || self.host.is_some())
    }

    /// One line describing the most recent script failure, for the status bar.
    pub fn take_status(&mut self) -> Option<String> {
        let host_status = self.host.as_mut().and_then(ScriptHost::take_status);
        self.status.take().or(host_status)
    }

    /// Entities whose script failed and were skipped this session.
    pub fn failed_scripts(&self) -> &HashMap<Entity, String> {
        &self.failed
    }

    fn resolve_local_player(&mut self, scene: &Scene) {
        if let Some(entity) = self.local_player
            && scene
                .get::<scene::Character>(entity)
                .ok()
                .flatten()
                .is_some()
        {
            return;
        }
        self.local_player = scene
            .iter::<scene::Character>()
            .map(|(entity, _)| entity)
            .min_by_key(|entity| entity.index());
    }
}

/// Script bindings in entity order, skipping disabled modules.
fn bound_scripts(scene: &Scene) -> Vec<(Entity, String)> {
    let mut bound: Vec<(Entity, String)> = scene
        .iter::<scene::Script>()
        .filter(|(_, script)| !script.module.trim().is_empty())
        .map(|(entity, script)| (entity, script.module.clone()))
        .collect();
    bound.sort_unstable_by_key(|(entity, _)| entity.index());
    bound
}

/// Applies emitted commands in order. Stale handles are dropped: a script may despawn or lose its
/// entity between frames.
fn apply(
    commands: &mut Vec<Command>,
    lines: &mut Vec<(scene::Vec3, scene::Vec3, [f32; 4])>,
    scene: &mut Scene,
) {
    let mut changed = false;
    for command in commands.drain(..) {
        if let Command::DebugLine { a, b, color } = command {
            lines.push((a, b, color));
            continue;
        }
        if apply_one(command, scene) {
            changed = true;
        }
    }
    if changed {
        scene.update();
    }
}

fn apply_one(command: Command, scene: &mut Scene) -> bool {
    match command {
        Command::SetPosition { entity, value } => {
            scene.set_local_position(entity, value).is_ok()
        }
        Command::SetRotation { entity, value } => {
            scene.set_local_rotation(entity, value).is_ok()
        }
        Command::SetName { entity, value } => {
            scene.insert(entity, scene::Name::new(value)).is_ok()
        }
        Command::Spawn {
            parent,
            position,
            rotation,
        } => {
            let entity = match parent {
                Some(parent) => match scene.spawn_child(parent) {
                    Ok(entity) => entity,
                    Err(_) => return false,
                },
                None => scene.spawn(),
            };
            if scene.set_local_position(entity, position).is_err()
                || scene.set_local_rotation(entity, rotation).is_err()
            {
                return false;
            }
            true
        }
        Command::Despawn { entity } => scene.despawn(entity).is_ok(),
        Command::DebugLine { .. } => false,
    }
}

#[cfg(debug_assertions)]
struct Watcher {
    _watcher: notify::RecommendedWatcher,
    dirty: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(debug_assertions)]
fn start_watcher(root: &Path) -> Option<Watcher> {
    if !root.is_dir() {
        return None;
    }
    let dirty = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&dirty);
    let mut watcher =
        notify::recommended_watcher(move |event: Result<notify::Event, notify::Error>| {
            let Ok(event) = event else {
                return;
            };
            if event
                .paths
                .iter()
                .any(|path| path.extension().is_some_and(|ext| ext == "luau"))
            {
                flag.store(true, std::sync::atomic::Ordering::Release);
            }
        })
        .ok()?;
    notify::Watcher::watch(&mut watcher, root, notify::RecursiveMode::Recursive).ok()?;
    Some(Watcher {
        _watcher: watcher,
        dirty,
    })
}
