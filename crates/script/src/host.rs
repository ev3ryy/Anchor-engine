use std::cell::{Cell, RefCell};
use std::collections::HashMap;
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
        let bridge = api.map(|api| crate::bridge::Bridge::new(api, &queue_seed, &resolved_seed));
        if let Some(bridge) = bridge.as_ref() {
            let table = bridge.install(&lua).map_err(Error::from)?;
            lua.globals().set("game", table).map_err(Error::from)?;
        }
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
            printed,
            status: None,
        })
    }

    /// Resets the spawn-token counter and drops every resolved token. A new play session must
    /// not hand out numbers that old handles still carry.
    pub fn reset_tokens(&self) {
        self.tokens.set(0);
        self.resolved.borrow_mut().clear();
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
        let instance_ref = crate::api::entity_ref(&self.lua, entity, &self.queue, &self.resolved)?;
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
        let lua = self.lua.clone();
        let queue = Rc::clone(&self.queue);
        let tokens = Rc::clone(&self.tokens);
        let resolved = Rc::clone(&self.resolved);
        let host = &*self;
        lua.scope(|scope| {
            let world = api::install(scope, scene, queries, &queue, &tokens, &resolved, frame)?;
            run(host, &world)
        })
        .map_err(Error::from)
    }

    /// Canonical diagnostics for the Lua host's supported state: the global module, every
    /// instance state table (sorted by entity packed handle) and resolved spawn tokens.
    /// Unsupported values are tagged and reported in the returned reason list instead of being
    /// skipped silently. Not scriptable: this inspects VM internals from Rust.
    pub fn write_state(&self, instances: &HashMap<Entity, Instance>, out: &mut Vec<u8>) -> Vec<String> {
        let mut reasons = Vec::new();
        push_u32(out, 1);
        match self.global.as_ref() {
            Some(table) => {
                out.push(1);
                let mut active = Vec::new();
                encode_table(table, out, &mut active, 0, &mut reasons);
            }
            None => out.push(0),
        }
        let mut list: Vec<(u64, &Instance)> = instances
            .iter()
            .map(|(entity, instance)| (entity.packed(), instance))
            .collect();
        list.sort_unstable_by_key(|(packed, _)| *packed);
        push_u64(out, list.len() as u64);
        for (packed, instance) in list {
            push_u64(out, packed);
            match self.lua.registry_value::<Table>(&instance.state) {
                Ok(table) => {
                    let mut active = Vec::new();
                    encode_table(&table, out, &mut active, 0, &mut reasons);
                }
                Err(_) => {
                    out.push(LUA_UNSUPPORTED);
                    reasons.push("lua instance state table is unreadable".to_string());
                }
            }
        }
        push_u64(out, self.tokens.get());
        let resolved = self.resolved.borrow();
        let mut entries: Vec<(u64, u64)> = resolved
            .iter()
            .map(|(token, entity)| (*token, entity.packed()))
            .collect();
        entries.sort_unstable();
        push_u64(out, entries.len() as u64);
        for (token, entity) in entries {
            push_u64(out, token);
            push_u64(out, entity);
        }
        reasons.sort();
        reasons.dedup();
        reasons
    }

    fn module_index(&mut self, module: &str) -> Result<usize, Error> {
        if let Some(index) = self.modules.iter().position(|entry| entry.path == module) {
            return Ok(index);
        }
        let path = api::resolve(&self.root, module)?;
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

const LUA_TABLE: u8 = 7;
const LUA_FUNCTION: u8 = 8;
const LUA_CYCLE: u8 = 9;
const LUA_UNSUPPORTED: u8 = 10;

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn encode_lua_value(
    value: &mlua::Value,
    out: &mut Vec<u8>,
    active: &mut Vec<*const std::ffi::c_void>,
    depth: usize,
    reasons: &mut Vec<String>,
) {
    match value {
        mlua::Value::Nil => out.push(0),
        mlua::Value::Boolean(false) => out.push(1),
        mlua::Value::Boolean(true) => out.push(2),
        mlua::Value::Integer(inner) => {
            out.push(3);
            push_u64(out, *inner as u64);
        }
        mlua::Value::Number(inner) => {
            out.push(4);
            push_u64(out, (*inner as f64).to_bits());
        }
        mlua::Value::String(inner) => {
            out.push(6);
            let bytes = inner.as_bytes();
            push_u64(out, bytes.len() as u64);
            out.extend_from_slice(&bytes);
        }
        mlua::Value::Table(table) => encode_table(table, out, active, depth, reasons),
        mlua::Value::Function(function) => {
            let info = function.info();
            if info.num_upvalues != 0 {
                out.push(LUA_UNSUPPORTED);
                reasons.push("lua function with upvalues is not covered".to_string());
            } else {
                out.push(LUA_FUNCTION);
                push_u64(out, info.what.as_bytes().len() as u64);
                out.extend_from_slice(info.what.as_bytes());
                match info.line_defined {
                    Some(line) => {
                        out.push(1);
                        push_u64(out, line as u64);
                    }
                    None => out.push(0),
                }
                push_u64(out, u64::from(info.num_params));
                push_u64(out, u64::from(info.is_vararg));
            }
        }
        mlua::Value::Vector(vector) => {
            out.push(5);
            for component in [vector.x(), vector.y(), vector.z()] {
                push_u32(out, component.to_bits());
            }
        }
        other => {
            out.push(LUA_UNSUPPORTED);
            let kind = other.type_name();
            push_u64(out, kind.len() as u64);
            out.extend_from_slice(kind.as_bytes());
            reasons.push(format!("lua {kind} value is not covered"));
        }
    }
}

fn encode_table(
    table: &Table,
    out: &mut Vec<u8>,
    active: &mut Vec<*const std::ffi::c_void>,
    depth: usize,
    reasons: &mut Vec<String>,
) {
    let pointer = table.to_pointer();
    if active.contains(&pointer) {
        out.push(LUA_CYCLE);
        return;
    }
    if depth >= 64 {
        out.push(LUA_UNSUPPORTED);
        reasons.push("lua table nesting exceeds 64 levels".to_string());
        return;
    }
    out.push(LUA_TABLE);
    active.push(pointer);
    let pairs: Vec<(mlua::Value, mlua::Value)> = table
        .pairs::<mlua::Value, mlua::Value>()
        .filter_map(Result::ok)
        .collect();
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(pairs.len());
    for (key, value) in pairs {
        let mut key_bytes = Vec::new();
        encode_lua_value(&key, &mut key_bytes, active, depth + 1, reasons);
        let mut value_bytes = Vec::new();
        encode_lua_value(&value, &mut value_bytes, active, depth + 1, reasons);
        entries.push((key_bytes, value_bytes));
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    push_u64(out, entries.len() as u64);
    for (key, value) in entries {
        push_u64(out, key.len() as u64);
        out.extend_from_slice(&key);
        push_u64(out, value.len() as u64);
        out.extend_from_slice(&value);
    }
    active.pop();
}

/// Replaces the base library's `print`, which writes to stdout where the editor never shows it.
///
/// Lines accumulate until the console drains them; past [`MAX_PRINT_LINES`] per frame the rest are
/// dropped, so a print loop cannot grow the queue faster than the console can show it.
fn install_print(lua: &Lua, printed: &Rc<RefCell<Vec<String>>>) -> Result<(), Error> {
    let tostring: mlua::Function = lua
        .globals()
        .get("tostring")
        .map_err(Error::from)?;
    let tostring = lua
        .create_registry_value(tostring)
        .map_err(Error::from)?;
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
    crate::api::resolve(root, &named)
        .map_err(|err| mlua::Error::runtime(format!("require: {err}")))
}
