use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use mlua::chunk::Compiler;
use mlua::{Lua, LuaOptions, RegistryKey, StdLib, Table, VmState};
use scene::{Entity, Scene};

use crate::{Command, InputState, api, bridge::Bridge};

/// Folder under the scene (or workspace) that `Script.module` is resolved against.
pub const DEFAULT_ROOT: &str = "scripts";
/// Module that receives every-frame callbacks regardless of entity bindings.
pub const GLOBAL_MODULE: &str = "game.luau";

const BUDGET: &str = "script step budget exhausted";
/// Lines one frame may queue for the console before further `print` calls are dropped. The step
/// budget bounds the work, this bounds the memory a runaway loop can hold between drains.
const MAX_PRINT_LINES: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct SandboxConfig {
    pub memory_limit_mb: u32,
    /// Interrupt callbacks allowed per instance call before it is aborted.
    pub max_steps: u64,
    pub seed: u64,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            memory_limit_mb: 64,
            max_steps: 250_000,
            seed: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub dt: f32,
    pub tick: u64,
    pub time: f32,
    /// Local input sampled for this frame; empty before the first update or while scripts start.
    pub input: InputState,
    /// Entity of the scene camera the frame renders from, when one is active.
    pub active_camera: Option<scene::Entity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Io(String),
    Parse(String),
    Runtime(String),
    Limit(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "script io: {message}"),
            Self::Parse(message) => write!(f, "script parse: {message}"),
            Self::Runtime(message) => write!(f, "script: {message}"),
            Self::Limit(message) => write!(f, "script limit: {message}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<mlua::Error> for Error {
    fn from(err: mlua::Error) -> Self {
        match err {
            mlua::Error::MemoryError(message) => Self::Limit(message),
            mlua::Error::RuntimeError(message) if message.starts_with(BUDGET) => {
                Self::Limit(message)
            }
            mlua::Error::SyntaxError { .. } => Self::Parse(err.to_string()),
            other => Self::Runtime(other.to_string()),
        }
    }
}

/// The Luau VM, its module cache and per-instance state.
///
/// One host owns one `Lua` and is `!Send`. A future job system gives each worker its own host and
/// shards entities by `entity.index()`; everything mutable from Lua goes through [`Command`]s, so
/// script code only ever borrows the scene immutably.
pub struct ScriptHost {
    lua: Lua,
    root: PathBuf,
    modules: Vec<Module>,
    global: Option<Table>,
    budget: Rc<Cell<u64>>,
    queue: Rc<RefCell<Vec<Command>>>,
    bridge: Option<Bridge>,
    tokens: Rc<Cell<u64>>,
    /// Spawn tokens resolved by `game` when a `Spawn` command applies. Handles carry the same
    /// table, so a handle kept across frames reads the entity instead of raising forever.
    resolved: Rc<RefCell<HashMap<u64, Entity>>>,
    audio: Rc<crate::audio::AudioShared>,
    prefabs: Rc<RefCell<HashSet<String>>>,
    animation: Rc<crate::animation::AnimationShared>,
    particles: Rc<crate::particles::ParticleShared>,
    ui: Rc<crate::ui::UiShared>,
    printed: Rc<RefCell<Vec<String>>>,
    status: Option<String>,
}

struct Module {
    path: String,
    chunk: RegistryKey,
}

/// One running script instance: the module table and callbacks resolved at `start`.
#[derive(Debug)]
pub struct Instance {
    state: RegistryKey,
    update: Option<RegistryKey>,
    stop: Option<RegistryKey>,
    handle: mlua::AnyUserData,
}

impl Instance {
    pub fn has_update(&self) -> bool {
        self.update.is_some()
    }
}

impl ScriptHost {
    pub fn new(root: &Path, config: &SandboxConfig) -> Result<Self, Error> {
        Self::with_bridge(root, config, None)
    }

    /// [`Self::new`] with a project's Rust → Lua bridge, installed as the global `game` table.
    pub fn with_bridge(
        root: &Path,
        config: &SandboxConfig,
        api: Option<&dyn crate::GameApi>,
    ) -> Result<Self, Error> {
        let lua = Lua::new_with(StdLib::ALL_SAFE & !StdLib::OS, LuaOptions::default())
            .map_err(Error::from)?;
        lua.set_compiler(Compiler::new().set_type_info_level(0));
        let limit = (config.memory_limit_mb as usize).saturating_mul(1024 * 1024);
        lua.set_memory_limit(limit).map_err(Error::from)?;
        // Seed and install `print` before `sandbox`: it freezes the globals, and the base library's
        // `print` writes to stdout, which the editor never shows.
        lua.load(format!(
            "math.randomseed({}); math.randomseed = nil",
            config.seed
        ))
        .exec()
        .map_err(Error::from)?;
        let printed = Rc::new(RefCell::new(Vec::new()));
        install_print(&lua, &printed)?;
        let queue_seed = Rc::new(RefCell::new(Vec::new()));
        let resolved_seed = Rc::new(RefCell::new(HashMap::new()));
        let audio = crate::audio::AudioShared::new();
        let prefabs = Rc::new(RefCell::new(HashSet::new()));
        let animation = crate::animation::AnimationShared::new();
        let particles = crate::particles::ParticleShared::new();
        let ui = crate::ui::UiShared::new();
        let bridge =
            api.map(|api| crate::bridge::Bridge::new(api, &queue_seed, &resolved_seed, &audio));
        if let Some(bridge) = bridge.as_ref() {
            let table = bridge.install(&lua).map_err(Error::from)?;
            lua.globals().set("game", table).map_err(Error::from)?;
        }
        crate::audio::install(&lua, &audio).map_err(Error::from)?;
        crate::animation::install(&lua, &animation).map_err(Error::from)?;
        crate::particles::install(&lua, &particles).map_err(Error::from)?;
        crate::ui::install(&lua, &ui).map_err(Error::from)?;
        lua.sandbox(true).map_err(Error::from)?;
        // `sandbox` removes `require`; scripts still need sibling modules, so it is reinstalled
        // here and reads only under `root`.
        let require_root = root.to_path_buf();
        lua.globals()
            .set(
                "require",
                lua.create_function(move |lua, module: String| {
                    require(lua, &require_root, module)
                })?,
            )
            .map_err(Error::from)?;

        let budget = Rc::new(Cell::new(0_u64));
        let counted = Rc::clone(&budget);
        let max = config.max_steps.max(1);
        lua.set_interrupt(move |_| {
            let steps = counted.get() + 1;
            counted.set(steps);
            if steps > max {
                Err(mlua::Error::runtime(BUDGET))
            } else {
                Ok(VmState::Continue)
            }
        });

        Ok(Self {
            lua,
            root: root.to_path_buf(),
            modules: Vec::new(),
            global: None,
            budget,
            queue: queue_seed,
            bridge,
            tokens: Rc::new(Cell::new(0)),
            resolved: resolved_seed,
            audio,
            prefabs,
            animation,
            particles,
            ui,
            printed,
            status: None,
        })
    }

    /// Resets the spawn-token counter and drops every resolved token. A new play session must
    /// not hand out numbers that old handles still carry.
    pub fn reset_tokens(&self) {
        self.tokens.set(0);
        self.resolved.borrow_mut().clear();
        self.audio.reset();
        self.animation.reset();
        self.particles.reset();
        self.ui.reset();
    }

    /// Shares the loaded rig/clip catalog so `animation.set_ik_goal` can resolve joint names.
    pub fn set_animation_catalog(&self, catalog: crate::AnimationCatalog) {
        self.animation.set_catalog(catalog);
    }

    /// Collects the animation commands scripts queued since the last drain.
    pub fn drain_animation_commands(&self, out: &mut Vec<crate::AnimationCommand>) {
        self.animation.drain_commands(out);
    }

    /// Whether the animation command queue dropped commands since the last call.
    pub fn take_animation_overflow(&self) -> bool {
        self.animation.take_overflow()
    }

    /// Invalidates one `Sound` handle when its voice finishes or is stopped. A later Lua call on
    /// the same handle raises a stale-handle error instead of targeting a new voice.
    pub fn invalidate_sound(&self, sound: crate::SoundId) {
        self.audio.invalidate(sound);
    }

    /// Collects the audio commands scripts queued since the last drain.
    pub fn drain_audio_commands(&self, out: &mut Vec<crate::AudioCommand>) {
        self.audio.drain_commands(out);
    }

    /// Whether the audio command queue dropped commands since the last call.
    pub fn take_audio_overflow(&self) -> bool {
        self.audio.take_overflow()
    }

    /// Shares the project's prefab source names so `world:spawn_prefab` rejects unknown paths.
    pub fn set_prefab_catalog(&self, names: Vec<String>) {
        let mut catalog = self.prefabs.borrow_mut();
        catalog.clear();
        catalog.extend(names);
    }

    /// Shares the deterministic effect catalog with scripts so `particles.play` can reject a
    /// deterministic effect before queueing anything.
    pub fn set_particle_catalog(&self, catalog: Rc<RefCell<HashSet<scene::AssetId>>>) {
        self.particles.set_catalog(catalog);
    }

    /// Marks one effect deterministic for `particles.play` rejection.
    pub fn mark_deterministic_effect(&self, asset: scene::AssetId) {
        self.particles.mark_deterministic(asset);
    }

    /// Invalidates one `ParticleEffect` handle when its instance stops or finishes naturally.
    pub fn invalidate_particle_effect(&self, effect: crate::ParticleEffectId) {
        self.particles.invalidate(effect);
    }

    /// Collects the particle presentation commands scripts queued since the last drain.
    pub fn drain_particle_commands(&self, out: &mut Vec<crate::ParticleCommand>) {
        self.particles.drain_commands(out);
    }

    /// Whether the particle command queue dropped commands since the last call.
    pub fn take_particle_overflow(&self) -> bool {
        self.particles.take_overflow()
    }

    /// Installs this frame's UI interaction snapshot and clears the pending UI command queue.
    pub fn set_ui_snapshot(&self, snapshot: crate::UiSnapshot) {
        self.ui.begin_frame(snapshot);
    }

    /// Installs this frame's snapshot without allocating a new record vector.
    pub fn set_ui_snapshot_ref(&self, snapshot: &crate::UiSnapshot) {
        self.ui.begin_frame_from(snapshot);
    }

    /// Collects the UI commands scripts queued since the last drain into out.
    pub fn drain_ui_commands(&self, out: &mut crate::UiCommandFrame) {
        self.ui.drain_into(out);
    }

    /// Whether the UI command queue dropped commands since the last call.
    pub fn take_ui_overflow(&self) -> bool {
        self.ui.take_overflow()
    }

    /// Records that spawn `token` became `entity`. `game` calls this when a `Spawn` applies.
    pub fn resolve_token(&self, token: u64, entity: Entity) {
        self.resolved.borrow_mut().insert(token, entity);
    }

    /// Drops a token that named an entity since despawned.
    pub fn forget_token(&self, token: u64) {
        self.resolved.borrow_mut().remove(&token);
    }

    /// Compiles `text` as a module once, so a reload can replace it without touching the scene.
    pub fn reload_module(&mut self, module: &str, text: &str) -> Result<(), Error> {
        self.modules.retain(|entry| entry.path != module);
        let function = api::compile(&self.lua, text, module)?;
        let chunk = self.lua.create_registry_value(function)?;
        self.modules.push(Module {
            path: module.to_string(),
            chunk,
        });
        Ok(())
    }

    /// Points the host at a new script folder and drops every cached module.
    /// Loads `scripts/game.luau` if it exists and calls its `start`.
    ///
    /// A missing file is not an error: the global module is optional.
    pub fn start_global(
        &mut self,
        scene: &Scene,
        queries: &dyn crate::Query,
        frame: Frame,
    ) -> Result<(), Error> {
        let path = self.root.join(GLOBAL_MODULE);
        if !path.is_file() {
            self.global = None;
            return Ok(());
        }
        let text = std::fs::read_to_string(&path).map_err(|err| Error::Io(err.to_string()))?;
        let module: Table = self
            .lua
            .load(&text)
            .set_name(GLOBAL_MODULE)
            .eval()
            .map_err(Error::from)?;
        let start = module.get::<Option<mlua::Function>>("start").ok().flatten();
        self.global = Some(module);
        if let Some(start) = start {
            self.scoped(scene, queries, frame, |_host, world| {
                start.call::<()>((world,))
            })?;
        }
        Ok(())
    }

    /// Runs the module factory for one instance, then its `start` callback.
    ///
    /// The compiled chunk is shared, but calling it again per instance gives every instance fresh
    /// upvalues.
    pub fn start_instance(
        &mut self,
        scene: &Scene,
        queries: &dyn crate::Query,
        entity: Entity,
        module: &str,
        frame: Frame,
    ) -> Result<Instance, Error> {
        let index = self.module_index(module)?;
        let factory: mlua::Function = self.lua.registry_value(&self.modules[index].chunk)?;
        let table: Table = factory.call(())?;
        let state = self.lua.create_registry_value(&table)?;
        let start = table.get::<Option<mlua::Function>>("start").ok().flatten();
        let update = table.get::<Option<mlua::Function>>("update").ok().flatten();
        let stop = table.get::<Option<mlua::Function>>("stop").ok().flatten();
        // `instance` is handed to the callbacks so a script can address its own entity without a
        // name lookup; it is the same `EntityRef` userdata scripts get from `world:find`.
        let instance_ref =
            crate::api::entity_ref(&self.lua, entity, &self.queue, &self.resolved, &self.audio)?;
        let outcome = match start {
            Some(start) => self.scoped(scene, queries, frame, |host, world| {
                let state: Table = host.lua.registry_value(&state)?;
                start.call::<()>((world.clone(), state, instance_ref.clone()))
            }),
            None => Ok(()),
        };
        let handle = instance_ref;
        if let Err(err) = outcome {
            let _ = self.lua.remove_registry_value(state);
            return Err(err);
        }
        let update = update
            .map(|function| self.lua.create_registry_value(function))
            .transpose()?;
        let stop = stop
            .map(|function| self.lua.create_registry_value(function))
            .transpose()?;
        Ok(Instance {
            state,
            update,
            stop,
            handle,
        })
    }

    pub fn update_instance(
        &mut self,
        instance: &Instance,
        scene: &Scene,
        queries: &dyn crate::Query,
        frame: Frame,
    ) -> Result<(), Error> {
        let Some(update) = instance.update.as_ref() else {
            return Ok(());
        };
        let update = self.lua.registry_value::<mlua::Function>(update)?;
        self.scoped(scene, queries, frame, |host, world| {
            let state: Table = host.lua.registry_value(&instance.state)?;
            update.call::<()>((world.clone(), state, frame.dt, instance.handle.clone()))
        })
    }

    pub fn update_global(
        &mut self,
        scene: &Scene,
        queries: &dyn crate::Query,
        frame: Frame,
    ) -> Result<(), Error> {
        let Some(module) = self.global.as_ref() else {
            return Ok(());
        };
        let update = module
            .get::<Option<mlua::Function>>("update")
            .ok()
            .flatten();
        let Some(update) = update else {
            return Ok(());
        };
        self.scoped(scene, queries, frame, |_host, world| {
            update.call::<()>((world, frame.dt))
        })
    }

    /// Calls `stop(self, me)` and releases the instance's registry keys.
    ///
    /// `stop` must not run commands: the world is not borrowed for this call, and the instance is
    /// being dropped. It receives the instance table and the bound entity handle, matching the
    /// `M.stop(self)` contract in `Docs/scripting/modules.md`.
    pub fn drop_instance(&mut self, instance: Instance) {
        let Instance {
            state,
            update,
            stop,
            handle,
        } = instance;
        if let Some(stop) = stop {
            if let Ok(stop) = self.lua.registry_value::<mlua::Function>(&stop) {
                if let Ok(state) = self.lua.registry_value::<Table>(&state) {
                    let _ = stop.call::<()>((state, handle));
                }
            }
            let _ = self.lua.remove_registry_value(stop);
        }
        let _ = self.lua.remove_registry_value(state);
        if let Some(update) = update {
            let _ = self.lua.remove_registry_value(update);
        }
    }

    /// Stops the global module; cached chunks survive so a restart recompiles nothing.
    pub fn stop_global(&mut self) {
        let Some(module) = self.global.as_ref() else {
            return;
        };
        if let Ok(Some(stop)) = module.get::<Option<mlua::Function>>("stop") {
            let _ = stop.call::<()>(());
        }
    }

    /// Drops cached modules and script-side state, so Play always begins from a fixed start.
    pub fn reset(&mut self) {
        self.modules.clear();
        self.global = None;
        self.queue.borrow_mut().clear();
        self.audio.reset();
        self.animation.reset();
        self.particles.reset();
        self.ui.reset();
    }

    /// Collects commands scripts emitted this frame into `out`, then empties the queue.
    pub fn drain_commands(&self, out: &mut Vec<Command>) {
        out.append(&mut self.queue.borrow_mut());
    }

    /// Refreshes the `game` table's snapshot from the project. Called once per frame before the
    /// scripts run, so they read this frame's state.
    pub fn refresh_bridge(&self, api: &dyn crate::GameApi, scene: &scene::Scene) {
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.refresh(api, scene);
        }
    }

    /// Collects the bridge calls scripts queued since the last drain into `out`.
    pub fn drain_calls(&self, out: &mut Vec<crate::BridgeCall>) {
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.drain(out);
        }
    }

    /// One line describing the most recent failure, for the status bar.
    pub fn take_status(&mut self) -> Option<String> {
        self.status.take()
    }

    /// Moves every `print` line queued since the last call into `out`.
    pub fn take_prints(&self, out: &mut Vec<String>) {
        out.append(&mut self.printed.borrow_mut());
    }

    /// Queues a line from the engine side, so a project's Rust layer writes to the same console
    /// `print` does. Subject to the same per-frame cap.
    pub fn log(&self, line: String) {
        let mut lines = self.printed.borrow_mut();
        if lines.len() < MAX_PRINT_LINES {
            lines.push(line);
        }
    }

    pub fn note_failure(&mut self, err: &Error) {
        if self.status.is_none() {
            self.status = Some(err.to_string());
        }
    }

    fn scoped<R>(
        &mut self,
        scene: &Scene,
        queries: &dyn crate::Query,
        frame: Frame,
        run: impl FnOnce(&ScriptHost, &mlua::AnyUserData) -> mlua::Result<R>,
    ) -> Result<R, Error> {
        self.budget.set(0);
        self.animation.sync_scene(scene);
        let lua = self.lua.clone();
        let queue = Rc::clone(&self.queue);
        let tokens = Rc::clone(&self.tokens);
        let resolved = Rc::clone(&self.resolved);
        let audio = Rc::clone(&self.audio);
        let prefabs = Rc::clone(&self.prefabs);
        let host = &*self;
        lua.scope(|scope| {
            let world = api::install(
                scope, scene, queries, &queue, &tokens, &resolved, &audio, &prefabs, frame,
            )?;
            run(host, &world)
        })
        .map_err(Error::from)
    }

    fn module_index(&mut self, module: &str) -> Result<usize, Error> {
        if let Some(index) = self.modules.iter().position(|entry| entry.path == module) {
            return Ok(index);
        }
        let path = api::resolve_module(&self.root, module)?;
        let text = std::fs::read_to_string(&path).map_err(|err| Error::Io(err.to_string()))?;
        let function = api::compile(&self.lua, &text, module)?;
        let chunk = self.lua.create_registry_value(function)?;
        self.modules.push(Module {
            path: module.to_string(),
            chunk,
        });
        Ok(self.modules.len() - 1)
    }
}

/// Replaces the base library's `print`, which writes to stdout where the editor never shows it.
///
/// Lines accumulate until the console drains them; past [`MAX_PRINT_LINES`] per frame the rest are
/// dropped, so a print loop cannot grow the queue faster than the console can show it.
fn install_print(lua: &Lua, printed: &Rc<RefCell<Vec<String>>>) -> Result<(), Error> {
    let tostring: mlua::Function = lua.globals().get("tostring").map_err(Error::from)?;
    let tostring = lua.create_registry_value(tostring).map_err(Error::from)?;
    let printed = Rc::clone(printed);
    lua.globals()
        .set(
            "print",
            lua.create_function(move |lua, args: mlua::MultiValue| {
                let Ok(tostring) = lua.registry_value::<mlua::Function>(&tostring) else {
                    return Ok(());
                };
                let mut line = String::new();
                for value in args {
                    if !line.is_empty() {
                        line.push('\t');
                    }
                    match tostring.call::<mlua::LuaString>(value) {
                        Ok(text) => line.push_str(&text.to_string_lossy()),
                        Err(_) => line.push_str("<value>"),
                    }
                }
                let mut lines = printed.borrow_mut();
                if lines.len() < MAX_PRINT_LINES {
                    lines.push(line);
                }
                Ok(())
            })?,
        )
        .map_err(Error::from)?;
    Ok(())
}

/// Resolves `require("sibling")` against the script root, compiling it on first use.
///
/// This is the only file access scripts get: the path is validated like a `Script.module`, and the
/// loaded chunks live in the same cache the host owns.
fn require(lua: &Lua, root: &Path, module: String) -> mlua::Result<mlua::Value> {
    let path = resolve_require(root, &module)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|err| mlua::Error::runtime(format!("require: {err}")))?;
    let function: mlua::Function = lua
        .load(&text)
        .set_name(&module)
        .into_function()
        .map_err(|err| mlua::Error::runtime(format!("require: {err}")))?;
    function.call(()).map(|value: mlua::Value| value)
}

fn resolve_require(root: &Path, module: &str) -> mlua::Result<PathBuf> {
    let named = if module.ends_with(".luau") {
        module.to_string()
    } else {
        format!("{module}.luau")
    };
    crate::api::resolve_module(root, &named)
        .map_err(|err| mlua::Error::runtime(format!("require: {err}")))
}
