mod animation;
mod project;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use scene::{Character, Collider, Entity, Light, Scene};
use script::{
    CharacterDescriptor, ColliderDescriptor, Command, Frame, LightDescriptor, SandboxConfig,
    ScriptHost, Target,
};

pub use ::particles::{
    ContactReason, CpuInstance, DeathReason, InstanceParams, ParticleCommand,
    ParticleCommandBuffer, ParticleEvent, ParticleEventKind,
};
pub use ::animation::RootMotionDelta;
pub use animation::queue_script_animation_commands;
pub use project::{ClientGame, Context, DebugLine, Empty, Project, ProjectHook};
pub use script::resolve_module;
pub use sim::{
    AnimationCommand, AnimationFrame, AnimationIkGoal, AnimationSync, AnimationTick, Epoch,
    NetId, NetIds, NetState, ParticleRuntime, ParticleTick, Resources, RootMotionApplied, Rng,
    Schedule, Simulation, StateHasher, SystemContext, TickAnimationEvent, TickContext, TickPhase,
    apply_root_motion, character_root_motion_velocity, scene_hash, state_hash,
};

/// [`script::Query`] over the current physics state.
///
/// Built per frame from the physics world the app passes in; no physics handle outlives the
/// frame. Without physics (`None`) every query reports nothing, so a scene built without the
/// backend still runs its scripts.
struct QueryView<'a> {
    physics: Option<&'a physics::Physics>,
    animation: Option<&'a ::animation::Runtime>,
}

impl script::Query for QueryView<'_> {
    fn raycast(
        &self,
        origin: scene::Vec3,
        direction: scene::Vec3,
        max_distance: f32,
        layer: Option<scene::CollisionLayer>,
    ) -> Result<Option<scene::RayHit>, script::Error> {
        let Some(physics) = self.physics else {
            return Ok(None);
        };
        physics
            .raycast_including_characters(origin, direction, max_distance, layer)
            .map_err(|err| script::Error::Runtime(err.to_string()))
    }

    fn raycast_all(
        &self,
        origin: scene::Vec3,
        direction: scene::Vec3,
        max_distance: f32,
        layer: Option<scene::CollisionLayer>,
        out: &mut Vec<scene::RayHit>,
    ) -> Result<(), script::Error> {
        let Some(physics) = self.physics else {
            return Ok(());
        };
        physics
            .raycast_all_including_characters(origin, direction, max_distance, layer, out)
            .map_err(|err| script::Error::Runtime(err.to_string()))
    }

    fn overlaps_sphere(
        &self,
        center: scene::Vec3,
        radius: f32,
        layer: Option<scene::CollisionLayer>,
        out: &mut Vec<Entity>,
    ) -> Result<(), script::Error> {
        let Some(physics) = self.physics else {
            return Ok(());
        };
        physics
            .overlaps_sphere_including_characters(center, radius, layer, out)
            .map_err(|err| script::Error::Runtime(err.to_string()))
    }

    fn contacts(&self) -> &[scene::Contact] {
        self.physics.map_or(&[], physics::Physics::contacts)
    }

    fn linear_velocity(&self, entity: Entity) -> Option<scene::Vec3> {
        self.physics?.linear_velocity(entity)
    }

    fn angular_velocity(&self, entity: Entity) -> Option<scene::Vec3> {
        self.physics?.angular_velocity(entity)
    }

    fn character_on_ground(&self, entity: Entity) -> Option<bool> {
        self.physics?.character_on_ground(entity)
    }

    fn animation_finished(&self, entity: Entity) -> Option<bool> {
        let runtime = self.animation?;
        let instance = runtime.instance_for_entity(entity.packed())?;
        Some(instance.is_finished())
    }

    fn animation_events(&self, entity: Entity, out: &mut Vec<String>) {
        let Some(runtime) = self.animation else {
            return;
        };
        let Some(instance) = runtime.instance_for_entity(entity.packed()) else {
            return;
        };
        out.extend(
            instance
                .events()
                .iter()
                .filter_map(|event| runtime.event_name(event).map(str::to_string)),
        );
    }

    fn shape_cast(
        &self,
        shape: &scene::ColliderShape,
        origin: scene::Vec3,
        rotation: scene::Quat,
        direction: scene::Vec3,
        max_distance: f32,
        layer: Option<scene::CollisionLayer>,
    ) -> Result<Option<scene::RayHit>, script::Error> {
        let Some(physics) = self.physics else {
            return Ok(None);
        };
        physics
            .shape_cast(shape, origin, rotation, direction, max_distance, layer)
            .map_err(|err| script::Error::Runtime(err.to_string()))
    }
}

/// Local input the editor is consuming this frame, so scripts never see keys typed into a UI field
/// or a click that is adjusting a gizmo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capture {
    pub keyboard: bool,
    pub pointer: bool,
}

/// Packs one frame's input into the mask layout `script` reads. Keys and buttons are addressed by
/// their declaration discriminants, which `input::Key::ALL`/`MouseButton::ALL` guarantee are dense.
fn snapshot(input: &input::Input, capture: Capture) -> script::InputState {
    let mut state = script::InputState::default();
    if !capture.keyboard {
        for key in input::Key::ALL {
            let bit = 1_u64 << key as u32;
            if input.key(key) {
                state.down |= bit;
            }
            if input.key_pressed(key) {
                state.pressed |= bit;
            }
            if input.key_released(key) {
                state.released |= bit;
            }
        }
    }
    if !capture.pointer {
        for button in input::MouseButton::ALL {
            let bit = 1_u8 << button as u32;
            if input.mouse_button(button) {
                state.mouse_down |= bit;
            }
            if input.mouse_button_pressed(button) {
                state.mouse_pressed |= bit;
            }
            if input.mouse_button_released(button) {
                state.mouse_released |= bit;
            }
        }
        state.mouse_delta = input.mouse_delta();
        state.scroll = input.scroll();
        state.cursor = input.cursor();
        state.cursor_inside = input.cursor_inside();
    }
    state
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GameSettings {
    pub scripts_enabled: bool,
    /// Per-frame budget handed to the Lua host's interrupt handler.
    pub max_step_ms: f32,
    pub memory_limit_mb: u32,
    pub seed: u64,
    /// Multiplier applied on top of the window scale factor for HUD layout, clamped to `0.5..4`.
    pub ui_scale: f32,
}

impl Default for GameSettings {
    fn default() -> Self {
        Self {
            scripts_enabled: true,
            max_step_ms: 8.0,
            memory_limit_mb: 64,
            seed: 1,
            ui_scale: 1.0,
        }
    }
}

impl GameSettings {
    pub fn effective_ui_scale(&self) -> f32 {
        if self.ui_scale.is_finite() {
            self.ui_scale.clamp(0.5, 4.0)
        } else {
            1.0
        }
    }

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

/// The authoritative game layer: it hosts Luau outside the fixed tick and turns what scripts ask
/// for into scene and physics changes.
///
/// The simulation stays in [`physics`]. Input, view, movement and the camera belong to the
/// project; this type runs scripts, applies their [`Command`]s in emission order, and hands the
/// resulting body and character writes to `app` before it advances physics.
pub struct Game {
    settings: GameSettings,
    #[cfg(debug_assertions)]
    watcher: Option<Watcher>,
    debug_lines: Vec<(scene::Vec3, scene::Vec3, [f32; 4])>,
    /// Body writes scripts requested this frame, handed to `physics` before it steps.
    body_commands: Vec<physics::BodyCommand>,
    /// Audio commands scripts queued this frame, applied by the frame loop after physics.
    audio_commands: Vec<script::AudioCommand>,
    /// Audio commands queued by `start` callbacks are kept for the first frame's queue.
    audio_from_start: bool,
    /// Particle presentation commands scripts queued this frame, applied by `app`.
    particle_commands: Vec<script::ParticleCommand>,
    /// Particle commands queued by `start` callbacks are kept for the first frame's queue.
    particle_from_start: bool,
    /// Animation commands scripts queued this frame, applied by `app` on the next tick.
    animation_commands: Vec<script::AnimationCommand>,
    /// Animation commands queued by `start` callbacks are kept for the first frame's queue.
    animation_from_start: bool,
    /// Rig metadata shared with the script host for joint-name lookup.
    animation_catalog: script::AnimationCatalog,
    /// Drained UI command frame reused across frames by `take_ui_commands`.
    ui_frame_pool: script::UiCommandFrame,
    /// Snapshot installed before the host exists (scripts disabled or start not run yet).
    pending_ui_snapshot: Option<script::UiSnapshot>,
    playing: bool,
    script_root: PathBuf,
    host: Option<ScriptHost>,
    instances: HashMap<Entity, script::Instance>,
    failed: HashMap<Entity, String>,
    emitted: Vec<Command>,
    /// Spawn tokens resolved this session. A handle a script keeps across frames keeps pointing at
    /// the same entity; a token reused by a later `Game::start` is replaced there.
    resolved: Vec<(u64, Entity)>,
    /// Calls scripts made into the project this frame, drained by the app after the scripts run.
    calls: Vec<script::BridgeCall>,
    status: Option<String>,
    tick: u64,
    particles: ParticleRuntime,
    /// Scene camera the app renders from this frame, exposed to scripts as `world:active_camera`.
    active_camera: Option<Entity>,
    /// Runtime prefab templates by project-relative or asset-relative path, filled by the app.
    prefabs: HashMap<String, scene::Prefab>,
}

impl Game {
    pub fn new(settings: &GameSettings) -> Result<Self, Error> {
        Ok(Self {
            settings: settings.clone(),
            #[cfg(debug_assertions)]
            watcher: None,
            debug_lines: Vec::new(),
            body_commands: Vec::new(),
            audio_commands: Vec::new(),
            audio_from_start: false,
            particle_commands: Vec::new(),
            particle_from_start: false,
            animation_commands: Vec::new(),
            animation_from_start: false,
            animation_catalog: script::AnimationCatalog::new(),
            ui_frame_pool: script::UiCommandFrame::default(),
            pending_ui_snapshot: None,
            playing: false,
            script_root: PathBuf::from(script::DEFAULT_ROOT),
            host: None,
            instances: HashMap::new(),
            failed: HashMap::new(),
            emitted: Vec::new(),
            resolved: Vec::new(),
            calls: Vec::new(),
            status: None,
            tick: 0,
            particles: ParticleRuntime::new(),
            active_camera: None,
            prefabs: HashMap::new(),
        })
    }

    /// Replaces the prefab templates scripts may spawn through `world:spawn_prefab`.
    pub fn set_prefabs(&mut self, prefabs: HashMap<String, scene::Prefab>) {
        self.prefabs = prefabs;
    }

    pub fn apply_settings(&mut self, settings: &GameSettings) -> Result<(), Error> {
        self.settings = settings.clone();
        Ok(())
    }

    pub fn settings(&self) -> &GameSettings {
        &self.settings
    }

    /// Folder `Script.module` and `require` resolve against. A project passes its own root; without
    /// one the default is `<scene folder>/scripts`, which `app` resolves before calling this.
    ///
    /// In debug builds this also arms the hot-reload watcher over the folder.
    pub fn set_script_root(&mut self, root: &Path) {
        self.script_root = root.to_path_buf();
        #[cfg(debug_assertions)]
        {
            self.watcher = start_watcher(&self.script_root);
        }
    }

    pub fn set_playing(&mut self, playing: bool) {
        self.playing = playing;
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn particles(&self) -> &ParticleRuntime {
        &self.particles
    }

    pub fn particles_mut(&mut self) -> &mut ParticleRuntime {
        &mut self.particles
    }

    /// Clears every particle instance, event and pending command for a new Play session.
    pub fn reset_particles(&mut self) {
        self.particles.reset();
    }

    /// Rig joint metadata shared with the script host.
    pub fn animation_catalog(&self) -> script::AnimationCatalog {
        self.animation_catalog.clone()
    }

    /// Frames of scripts run since Play started.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Starts every script bound to the scene. Play snapshots the scene first, so Stop restores
    /// exactly the state this call saw.
    ///
    /// `physics` is the world scripts query; passing `None` makes every query report nothing.
    pub fn start(
        &mut self,
        scene: &mut Scene,
        physics: Option<&physics::Physics>,
    ) -> Result<(), Error> {
        self.start_with(scene, physics, None)
    }

    /// [`Self::start`] with the project's bridge, installed as the global `game` table.
    pub fn start_with(
        &mut self,
        scene: &mut Scene,
        physics: Option<&physics::Physics>,
        api: Option<&dyn script::GameApi>,
    ) -> Result<(), Error> {
        self.instances.clear();
        self.failed.clear();
        self.emitted.clear();
        self.calls.clear();
        self.resolved.clear();
        self.audio_commands.clear();
        self.audio_from_start = false;
        self.particle_commands.clear();
        self.particle_from_start = false;
        self.animation_commands.clear();
        self.animation_from_start = false;
        self.tick = 0;
        self.status = None;
        self.host = None;
        self.particles.reset();
        self.pending_ui_snapshot = None;
        if !self.settings.scripts_enabled {
            return Ok(());
        }
        // `start` runs before the first frame's `scene.update`; applying commands needs valid
        // world matrices (see `apply`), so make them valid now.
        scene.update();
        let root = self.script_root.clone();
        let mut host = ScriptHost::with_bridge(&root, &self.settings.sandbox(), api)?;
        host.set_animation_catalog(self.animation_catalog.clone());
        host.set_particle_catalog(self.particles.deterministic_catalog());
        host.set_prefab_catalog(self.prefabs.keys().cloned().collect());
        host.reset_tokens();
        let frame = Frame {
            dt: 0.0,
            tick: 0,
            time: 0.0,
            input: script::InputState::default(),
            active_camera: self.active_camera,
        };
        let query = QueryView {
            physics,
            animation: None,
        };
        if let Err(err) = host.start_global(scene, &query, frame) {
            host.note_failure(&err);
        }
        for (entity, module) in bound_scripts(scene) {
            match host.start_instance(scene, &query, entity, &module, frame) {
                Ok(instance) => {
                    self.instances.insert(entity, instance);
                }
                Err(err) => {
                    self.failed.insert(entity, err.to_string());
                }
            }
        }
        host.drain_audio_commands(&mut self.audio_commands);
        if host.take_audio_overflow() {
            note(
                &mut self.status,
                "script: audio command queue limit reached; extra commands dropped",
            );
        }
        self.audio_from_start = !self.audio_commands.is_empty();
        host.drain_particle_commands(&mut self.particle_commands);
        if host.take_particle_overflow() {
            note(
                &mut self.status,
                "script: particle command queue limit reached; extra commands dropped",
            );
        }
        self.particle_from_start = !self.particle_commands.is_empty();
        host.drain_animation_commands(&mut self.animation_commands);
        if host.take_animation_overflow() {
            note(
                &mut self.status,
                "script: animation command queue limit reached; extra commands dropped",
            );
        }
        self.animation_from_start = !self.animation_commands.is_empty();
        let mut out = Vec::new();
        host.drain_commands(&mut out);
        let mut lines = Vec::new();
        apply(
            &mut out,
            &mut self.resolved,
            scene,
            &mut lines,
            &mut self.body_commands,
            &mut self.status,
            &self.prefabs,
            &host,
        );
        self.host = Some(host);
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
        self.calls.clear();
        self.body_commands.clear();
        self.audio_commands.clear();
        self.audio_from_start = false;
        self.particle_commands.clear();
        self.particle_from_start = false;
        self.animation_commands.clear();
        self.animation_from_start = false;
        self.particles.reset();
        self.pending_ui_snapshot = None;
    }

    /// Installs this frame's read-only UI interaction snapshot for scripts. Called by `app`
    /// after the HUD interaction pass and before `Project::update`/scripts run.
    pub fn set_ui_snapshot(&mut self, snapshot: script::UiSnapshot) {
        if let Some(host) = self.host.as_ref() {
            host.set_ui_snapshot(snapshot);
        } else {
            self.pending_ui_snapshot = Some(snapshot);
        }
    }

    /// Borrowed variant of [`Self::set_ui_snapshot`] that reuses the host snapshot buffers.
    pub fn set_ui_snapshot_ref(&mut self, snapshot: &script::UiSnapshot) {
        if let Some(host) = self.host.as_ref() {
            host.set_ui_snapshot_ref(snapshot);
        } else {
            self.pending_ui_snapshot = Some(snapshot.clone());
        }
    }

    /// Sets the scene camera the frame renders from, read by scripts as `world:active_camera`.
    /// Called by `app` before `start` and before every script frame; `None` when no camera exists.
    pub fn set_active_camera(&mut self, entity: Option<Entity>) {
        self.active_camera = entity;
    }

    /// UI commands scripts queued this frame, in emission order. `app` replays them into the HUD
    /// builder and hands the frame back with [`Self::recycle_ui_commands`].
    pub fn take_ui_commands(&mut self) -> script::UiCommandFrame {
        let mut frame = std::mem::take(&mut self.ui_frame_pool);
        if let Some(host) = self.host.as_ref() {
            host.drain_ui_commands(&mut frame);
            if host.take_ui_overflow() {
                note(
                    &mut self.status,
                    "script: ui command queue limit reached; extra commands dropped",
                );
            }
        } else {
            frame.clear();
        }
        frame
    }

    /// Returns a drained command frame to the pool so the next frame reuses its buffers.
    pub fn recycle_ui_commands(&mut self, mut frame: script::UiCommandFrame) {
        frame.clear();
        if self.ui_frame_pool.commands.capacity() < frame.commands.capacity() {
            self.ui_frame_pool = frame;
        }
    }

    /// Runs one frame of scripts. `scene.update()` must have run, so world matrices are valid.
    ///
    /// `physics` is the simulation scripts query and read velocities from; `None` when the app
    /// has no backend, in which case queries report nothing.
    pub fn update(
        &mut self,
        scene: &mut Scene,
        physics: Option<&physics::Physics>,
        input: &input::Input,
        capture: Capture,
        dt: f32,
    ) -> Result<(), Error> {
        self.update_with_bridge(scene, physics, input, capture, dt, None, None)
    }

    /// [`Self::update`] with the project's bridge, refreshed before the scripts run, and the
    /// animation runtime scripts read finished state and clip events from. `None` makes those
    /// queries report nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn update_with_bridge(
        &mut self,
        scene: &mut Scene,
        physics: Option<&physics::Physics>,
        input: &input::Input,
        capture: Capture,
        dt: f32,
        api: Option<&dyn script::GameApi>,
        animation: Option<&::animation::Runtime>,
    ) -> Result<(), Error> {
        if !self.playing {
            return Ok(());
        }
        let state = snapshot(input, capture);
        let query = QueryView { physics, animation };
        let sim_tick = physics.map_or(0, |physics| physics.tick().0);
        self.run_scripts(scene, &query, state, dt, sim_tick, api)?;
        Ok(())
    }

    fn run_scripts(
        &mut self,
        scene: &mut Scene,
        query: &QueryView<'_>,
        input: script::InputState,
        dt: f32,
        sim_tick: u64,
        api: Option<&dyn script::GameApi>,
    ) -> Result<(), Error> {
        let _span = profile::span!("game scripts", profile::COLOR_GAME);
        scene.begin_epoch();
        if self.audio_from_start {
            self.audio_from_start = false;
        } else {
            self.audio_commands.clear();
        }
        if self.particle_from_start {
            self.particle_from_start = false;
        } else {
            self.particle_commands.clear();
        }
        if self.animation_from_start {
            self.animation_from_start = false;
        } else {
            self.animation_commands.clear();
        }
        let pending_ui_snapshot = self.pending_ui_snapshot.take();
        if self.host.is_none() {
            if !self.settings.scripts_enabled {
                return Ok(());
            }
            // A scene loaded or Play entered without an explicit start: bring the host up now.
            self.start_with(scene, query.physics, api)?;
            if self.host.is_none() {
                return Ok(());
            }
        }
        if let (Some(host), Some(snapshot)) = (self.host.as_ref(), pending_ui_snapshot) {
            host.set_ui_snapshot(snapshot);
        }
        if let (Some(host), Some(api)) = (self.host.as_ref(), api) {
            host.refresh_bridge(api, scene);
        }
        let frame = Frame {
            dt,
            tick: self.tick,
            // Script time is simulated time: the fixed rate times the physics tick, so a frame
            // that runs no tick (or drops a backlog) does not drift a gameplay timer.
            time: sim_tick as f32 * physics::TICK_INTERVAL,
            input,
            active_camera: self.active_camera,
        };
        self.emitted.clear();
        self.debug_lines.clear();
        self.body_commands.clear();

        let wanted = bound_scripts(scene);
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
                match host.start_instance(scene, query, *entity, module, frame) {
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
            if let Err(err) = host.update_instance(instance, scene, query, frame) {
                host.note_failure(&err);
                self.failed.insert(*entity, err.to_string());
            }
        }

        // Instance scripts run first, then the global module, as `Docs/scripting/index.md` fixes:
        // the later write wins when both touch the same field.
        if let Some(host) = self.host.as_mut()
            && let Err(err) = host.update_global(scene, query, frame)
        {
            self.status = Some(err.to_string());
        }

        if let Some(host) = self.host.as_ref() {
            host.drain_commands(&mut self.emitted);
            host.drain_calls(&mut self.calls);
            host.drain_audio_commands(&mut self.audio_commands);
            if host.take_audio_overflow() {
                note(
                    &mut self.status,
                    "script: audio command queue limit reached; extra commands dropped",
                );
            }
            host.drain_particle_commands(&mut self.particle_commands);
            if host.take_particle_overflow() {
                note(
                    &mut self.status,
                    "script: particle command queue limit reached; extra commands dropped",
                );
            }
            host.drain_animation_commands(&mut self.animation_commands);
            if host.take_animation_overflow() {
                note(
                    &mut self.status,
                    "script: animation command queue limit reached; extra commands dropped",
                );
            }
        }
        if let Some(host) = self.host.as_ref() {
            apply(
                &mut self.emitted,
                &mut self.resolved,
                scene,
                &mut self.debug_lines,
                &mut self.body_commands,
                &mut self.status,
                &self.prefabs,
                host,
            );
        }
        self.audio_from_start = false;
        self.particle_from_start = false;
        self.animation_from_start = false;
        self.tick += 1;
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
        let root = self.script_root.clone();
        let mut touched = Vec::new();
        for (entity, module) in bound_scripts(scene) {
            let Ok(path) = script::resolve_module(&root, &module) else {
                continue;
            };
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

    /// Calls scripts made into the project this frame, in call order. The project drains them in
    /// its own `update`.
    pub fn take_calls(&mut self) -> Vec<script::BridgeCall> {
        std::mem::take(&mut self.calls)
    }

    /// Body writes scripts requested this frame, in emission order. `app` hands them to
    /// [`physics::Physics::queue_body_commands`] before advancing, so they apply once at the
    /// first tick of the frame.
    pub fn body_commands(&self) -> &[physics::BodyCommand] {
        &self.body_commands
    }

    /// Audio commands scripts queued this frame, in emission order. `app` drains them after the
    /// physics step and translates them into [`audio::Audio`] calls.
    pub fn take_audio_commands(&mut self) -> Vec<script::AudioCommand> {
        std::mem::take(&mut self.audio_commands)
    }

    /// Particle presentation commands scripts queued this frame, in emission order. `app` drains
    /// them and translates them into visual particle instances.
    pub fn take_particle_commands(&mut self) -> Vec<script::ParticleCommand> {
        std::mem::take(&mut self.particle_commands)
    }

    /// Animation commands scripts queued this frame, in emission order, with spawn tokens
    /// resolved to their entities. `app` queues them for the next fixed tick.
    pub fn take_animation_commands(&mut self) -> Vec<script::AnimationCommand> {
        let mut commands = std::mem::take(&mut self.animation_commands);
        for command in &mut commands {
            if let Target::Token(_) = command.target() {
                if let Some(entity) = resolve(command.target(), &self.resolved) {
                    command.set_target(Target::Entity(entity));
                }
            }
        }
        commands.retain(|command| matches!(command.target(), Target::Entity(_)));
        commands
    }

    /// Marks a script `ParticleEffect` handle stale after its instance stopped or finished.
    pub fn particle_finished(&self, effect: script::ParticleEffectId) {
        if let Some(host) = self.host.as_ref() {
            host.invalidate_particle_effect(effect);
        }
    }

    /// Resolves a script target against this session's spawn tokens.
    pub fn resolve_target(&self, target: script::Target) -> Option<Entity> {
        resolve(target, &self.resolved)
    }

    /// Marks a script `Sound` handle finished: a later Lua call raises a stale-handle error.
    pub fn audio_finished(&self, sound: script::SoundId) {
        if let Some(host) = self.host.as_ref() {
            host.invalidate_sound(sound);
        }
    }

    /// Debug lines scripts emitted this frame, in world space. Recomputed every frame.
    pub fn debug_lines(&self) -> &[(scene::Vec3, scene::Vec3, [f32; 4])] {
        &self.debug_lines
    }

    /// Whether the game is running and can still change something, so the app keeps redrawing.
    pub fn active(&self) -> bool {
        self.playing && self.host.is_some()
    }

    /// Moves `print` lines queued since the last call into `out`, in call order. The editor owns
    /// the history; the host only holds the lines nobody has read yet.
    pub fn take_console(&self, out: &mut Vec<String>) {
        if let Some(host) = self.host.as_ref() {
            host.take_prints(out);
        }
    }

    /// Appends one line to the console, next to what `print` writes. A project's Rust layer logs
    /// through this; `eprintln!` goes to stdout, which the editor never shows.
    pub fn log(&self, line: impl Into<String>) {
        if let Some(host) = self.host.as_ref() {
            host.log(line.into());
        }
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

/// Applies emitted commands in two phases, so world-pose writes always see valid matrices.
///
/// Structural commands (spawn, despawn, reparent, component writes) can dirty the dense order and
/// every child's cached world matrix. Pose commands then need `set_world_pose`, which requires the
/// matrices to be valid. One `scene.update()` between the phases satisfies both, and keeps the
/// order between two writes of the same kind.
fn apply(
    commands: &mut Vec<Command>,
    resolved: &mut Vec<(u64, Entity)>,
    scene: &mut Scene,
    lines: &mut Vec<(scene::Vec3, scene::Vec3, [f32; 4])>,
    body_commands: &mut Vec<physics::BodyCommand>,
    status: &mut Option<String>,
    prefabs: &HashMap<String, scene::Prefab>,
    host: &script::ScriptHost,
) {
    let mut structural = false;
    let mut poses = Vec::new();
    for command in commands.drain(..) {
        match command {
            Command::DebugLine { a, b, color } => lines.push((a, b, color)),
            Command::SetPosition { .. }
            | Command::SetRotation { .. }
            | Command::SetScale { .. } => poses.push(command),
            Command::ApplyImpulse { .. }
            | Command::ApplyImpulseAt { .. }
            | Command::SetLinearVelocity { .. } => {
                if let Some(body) = body_command(command, resolved) {
                    body_commands.push(body);
                }
            }
            other => {
                if apply_structural(other, resolved, scene, status, prefabs, host) {
                    structural = true;
                }
            }
        }
    }
    if structural {
        scene.update();
    }
    let mut moved = false;
    for command in poses {
        if apply_pose(command, resolved, scene) {
            moved = true;
        }
    }
    if moved {
        scene.update();
    }
}

/// Translates a body write into the physics command queue. Returns `None` when the target was
/// spawned this frame and has not applied yet; the body does not exist to receive it.
fn body_command(command: Command, resolved: &[(u64, Entity)]) -> Option<physics::BodyCommand> {
    match command {
        Command::ApplyImpulse { target, impulse } => {
            let entity = resolve(target, resolved)?;
            Some(physics::BodyCommand::Impulse { entity, impulse })
        }
        Command::ApplyImpulseAt {
            target,
            impulse,
            point,
        } => {
            let entity = resolve(target, resolved)?;
            Some(physics::BodyCommand::ImpulseAt {
                entity,
                impulse,
                point,
            })
        }
        Command::SetLinearVelocity { target, velocity } => {
            let entity = resolve(target, resolved)?;
            Some(physics::BodyCommand::SetLinearVelocity { entity, velocity })
        }
        _ => None,
    }
}

/// Returns whether the scene structure changed and needs `update()` before pose writes.
fn apply_structural(
    command: Command,
    resolved: &mut Vec<(u64, Entity)>,
    scene: &mut Scene,
    status: &mut Option<String>,
    prefabs: &HashMap<String, scene::Prefab>,
    host: &script::ScriptHost,
) -> bool {
    match command {
        Command::Spawn { token, descriptor } => {
            let parent_unresolved = descriptor
                .parent
                .is_some_and(|parent| resolve(parent, resolved).is_none());
            let Some(entity) = spawn(descriptor, resolved, scene) else {
                note(status, "script: spawn failed (stale parent)");
                return false;
            };
            if parent_unresolved {
                note(
                    status,
                    "script: spawn parent did not resolve; the entity became a root",
                );
            }
            resolved.retain(|(existing, _)| *existing != token);
            resolved.push((token, entity));
            host.resolve_token(token, entity);
            true
        }
        Command::SpawnPrefab {
            token,
            source,
            descriptor,
        } => {
            let Some(prefab) = prefabs.get(&source) else {
                note(status, &format!("script: unknown prefab: {source}"));
                return false;
            };
            let (parent, unresolved) = match descriptor.parent {
                Some(target) => match resolve(target, resolved) {
                    Some(parent) => (Some(parent), false),
                    None => (None, true),
                },
                None => (None, false),
            };
            if unresolved {
                note(
                    status,
                    "script: prefab parent did not resolve; the instance became a root",
                );
            }
            let pose = scene::Transform {
                translation: descriptor.position,
                rotation: descriptor.rotation,
                scale: descriptor.scale,
            };
            let entities = prefab.instantiate(scene, parent, pose);
            let Some(root) = entities.first().copied() else {
                note(status, "script: prefab has no entities");
                return false;
            };
            resolved.retain(|(existing, _)| *existing != token);
            resolved.push((token, root));
            host.resolve_token(token, root);
            true
        }
        Command::Despawn { target } => match resolve(target, resolved) {
            Some(entity) => {
                if let Target::Token(token) = target {
                    host.forget_token(token);
                    resolved.retain(|(existing, _)| *existing != token);
                }
                scene.despawn(entity).is_ok()
            }
            None => {
                note(status, "script: despawn of an unresolved entity");
                false
            }
        },
        Command::SetParent { target, parent } => {
            let Some(entity) = resolve(target, resolved) else {
                return false;
            };
            let parent = match parent {
                Some(parent) => match resolve(parent, resolved) {
                    Some(parent) => Some(parent),
                    None => {
                        note(status, "script: set_parent target is unresolved");
                        return false;
                    }
                },
                None => None,
            };
            scene.set_parent(entity, parent).is_ok()
        }
        Command::SetName { target, value } => resolve(target, resolved)
            .is_some_and(|entity| scene.insert(entity, scene::Name::new(value)).is_ok()),
        Command::SetMesh { target, value } => resolve(target, resolved).is_some_and(|entity| {
            let current = scene
                .get::<scene::MeshRenderer>(entity)
                .ok()
                .flatten()
                .copied();
            let mesh = merge_mesh(current, value);
            scene.insert(entity, mesh).is_ok()
        }),
        Command::SetLight { target, value } => resolve(target, resolved).is_some_and(|entity| {
            let current = scene.get::<Light>(entity).ok().flatten().copied();
            scene.insert(entity, merge_light(current, value)).is_ok()
        }),
        Command::SetCollider { target, value } => resolve(target, resolved).is_some_and(|entity| {
            let current = scene.get::<Collider>(entity).ok().flatten().copied();
            scene.insert(entity, merge_collider(current, value)).is_ok()
        }),
        Command::SetRigidBody { target, value } => {
            resolve(target, resolved).is_some_and(|entity| {
                let current = scene
                    .get::<scene::RigidBody>(entity)
                    .ok()
                    .flatten()
                    .copied();
                scene
                    .insert(entity, merge_rigid_body(current, value))
                    .is_ok()
            })
        }
        Command::SetCharacter { target, value } => {
            resolve(target, resolved).is_some_and(|entity| {
                let current = scene.get::<Character>(entity).ok().flatten().copied();
                scene
                    .insert(entity, merge_character(current, value))
                    .is_ok()
            })
        }
        Command::Remove { target, id } => {
            resolve(target, resolved).is_some_and(|entity| scene.remove_id(entity, id).is_ok())
        }
        Command::SetComponent { target, id, fields } => {
            resolve(target, resolved).is_some_and(|entity| set_component(scene, entity, id, fields))
        }
        Command::SetPosition { .. }
        | Command::SetRotation { .. }
        | Command::SetScale { .. }
        | Command::DebugLine { .. }
        | Command::ApplyImpulse { .. }
        | Command::ApplyImpulseAt { .. }
        | Command::SetLinearVelocity { .. } => false,
    }
}

fn apply_pose(command: Command, resolved: &[(u64, Entity)], scene: &mut Scene) -> bool {
    match command {
        Command::SetPosition { target, value } => {
            let Some(entity) = resolve(target, resolved) else {
                return false;
            };
            let Ok(world) = scene.world(entity) else {
                return false;
            };
            let (_, rotation, _) = world.to_scale_rotation_translation();
            scene.set_world_pose(entity, value, rotation).is_ok()
        }
        Command::SetRotation { target, value } => {
            let Some(entity) = resolve(target, resolved) else {
                return false;
            };
            let Ok(world) = scene.world(entity) else {
                return false;
            };
            let (_, _, translation) = world.to_scale_rotation_translation();
            scene.set_world_pose(entity, translation, value).is_ok()
        }
        Command::SetScale { target, value } => {
            let Some(entity) = resolve(target, resolved) else {
                return false;
            };
            scene.set_local_scale(entity, value).is_ok()
        }
        _ => false,
    }
}

fn resolve(target: Target, resolved: &[(u64, Entity)]) -> Option<Entity> {
    match target {
        Target::Entity(entity) => Some(entity),
        Target::Token(token) => resolved
            .iter()
            .find(|(existing, _)| *existing == token)
            .map(|(_, entity)| *entity),
    }
}

fn note(status: &mut Option<String>, message: &str) {
    if status.is_none() {
        *status = Some(message.to_string());
    }
}

fn spawn(
    descriptor: script::SpawnDescriptor,
    resolved: &[(u64, Entity)],
    scene: &mut Scene,
) -> Option<Entity> {
    let parent = descriptor
        .parent
        .and_then(|parent| resolve(parent, resolved));
    let entity = match parent {
        Some(parent) => scene.spawn_child(parent).ok()?,
        None => scene.spawn(),
    };
    let _ = scene.set_local_position(entity, descriptor.position);
    let _ = scene.set_local_rotation(entity, descriptor.rotation);
    let _ = scene.set_local_scale(entity, descriptor.scale);
    if let Some(name) = descriptor.name {
        let _ = scene.insert(entity, scene::Name::new(name));
    }
    if let Some(mesh) = descriptor.mesh {
        let _ = scene.insert(entity, merge_mesh(None, mesh));
    }
    if let Some(light) = descriptor.light {
        let _ = scene.insert(entity, merge_light(None, light));
    }
    if let Some(collider) = descriptor.collider {
        let _ = scene.insert(entity, merge_collider(None, collider));
    }
    if let Some(rigid) = descriptor.rigid_body {
        let _ = scene.insert(entity, merge_rigid_body(None, rigid));
    }
    if let Some(character) = descriptor.character {
        let _ = scene.insert(entity, merge_character(None, character));
    }
    Some(entity)
}

fn merge_mesh(
    current: Option<scene::MeshRenderer>,
    value: script::MeshDescriptor,
) -> scene::MeshRenderer {
    let current = current.unwrap_or(scene::MeshRenderer {
        model: scene::Model::Primitive(scene::Primitive::Cube),
        material: scene::DEFAULT_MATERIAL,
    });
    let model = match (value.mesh, value.primitive) {
        (Some(mesh), _) => scene::Model::Mesh(mesh),
        (None, Some(primitive)) => scene::Model::Primitive(primitive),
        (None, None) => current.model,
    };
    scene::MeshRenderer {
        model,
        material: value.material.unwrap_or(current.material),
    }
}

fn merge_light(current: Option<Light>, value: LightDescriptor) -> Light {
    let current = current.unwrap_or(Light::Directional {
        color: scene::Vec3::ONE,
        intensity: std::f32::consts::PI,
    });
    let kind = value.kind.unwrap_or_else(|| match current {
        Light::Directional { .. } => script::LightKind::Directional,
        Light::Point { .. } => script::LightKind::Point,
        Light::Spot { .. } => script::LightKind::Spot,
    });
    let (color, intensity, range, inner, outer) = match current {
        Light::Directional { color, intensity } => (color, intensity, 8.0, 0.0, 0.0),
        Light::Point {
            color,
            intensity,
            range,
        } => (color, intensity, range, 0.0, 0.0),
        Light::Spot {
            color,
            intensity,
            range,
            inner_cone_cos,
            outer_cone_cos,
        } => (color, intensity, range, inner_cone_cos, outer_cone_cos),
    };
    let color = value.color.unwrap_or(color);
    let intensity = value.intensity.unwrap_or(intensity);
    let range = value.range.unwrap_or(range);
    let inner = value.inner_cone_cos.unwrap_or(inner);
    let outer = value.outer_cone_cos.unwrap_or(outer);
    match kind {
        script::LightKind::Directional => Light::Directional { color, intensity },
        script::LightKind::Point => Light::Point {
            color,
            intensity,
            range,
        },
        script::LightKind::Spot => Light::Spot {
            color,
            intensity,
            range,
            inner_cone_cos: inner,
            outer_cone_cos: outer,
        },
    }
}

fn merge_collider(current: Option<Collider>, value: ColliderDescriptor) -> Collider {
    let current = current.unwrap_or_default();
    Collider {
        shape: value.shape.unwrap_or(current.shape),
        offset: current.offset,
        rotation: value.rotation.unwrap_or(current.rotation),
        sensor: value.sensor.unwrap_or(current.sensor),
        layer: value.layer.unwrap_or(current.layer),
    }
}

fn merge_rigid_body(
    current: Option<scene::RigidBody>,
    value: script::RigidBodyDescriptor,
) -> scene::RigidBody {
    let current = current.unwrap_or_default();
    scene::RigidBody {
        motion: value.motion.unwrap_or(current.motion),
        mass: value.mass.or(current.mass),
        friction: value.friction.unwrap_or(current.friction),
        restitution: value.restitution.unwrap_or(current.restitution),
        ..current
    }
}

fn merge_character(current: Option<Character>, value: CharacterDescriptor) -> Character {
    let current = current.unwrap_or_default();
    Character {
        height: value.height.unwrap_or(current.height),
        radius: value.radius.unwrap_or(current.radius),
    }
}

/// Creates the component when the entity lacks it and it has a default, then writes each field.
/// A field the schema rejects is left unwritten.
fn set_component(
    scene: &mut Scene,
    entity: Entity,
    id: scene::ComponentId,
    fields: Vec<(&'static scene::FieldSchema, scene::FieldValue)>,
) -> bool {
    let held = scene.contains(entity, id).unwrap_or(false);

    if !held {
        match scene.insert_default(entity, id) {
            Ok(true) => {}
            // A type without a default appears only through its typed `set_*`, not here.
            _ => return false,
        }
    }
    for (field, value) in fields {
        let _ = scene.set_field(entity, id, field, &value);
    }
    true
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
