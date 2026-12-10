use std::cell::{Cell, RefCell};
use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use mlua::chunk::Compiler;
use mlua::{Lua, LuaOptions, RegistryKey, StdLib, Table, VmState};
use scene::{Entity, Scene};

use crate::{Command, api};

/// Folder under the scene (or workspace) that `Script.module` is resolved against.
pub const DEFAULT_ROOT: &str = "scripts";
/// Module that receives every-frame callbacks regardless of entity bindings.
pub const GLOBAL_MODULE: &str = "game.luau";

const BUDGET: &str = "script step budget exhausted";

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
        let lua = Lua::new_with(StdLib::ALL_SAFE & !StdLib::OS, LuaOptions::default())
            .map_err(Error::from)?;
        lua.set_compiler(Compiler::new().set_type_info_level(0));
        let limit = (config.memory_limit_mb as usize).saturating_mul(1024 * 1024);
        lua.set_memory_limit(limit).map_err(Error::from)?;
        // Seed, then drop `randomseed`: `sandbox` freezes the library, so this must precede it.
        lua.load(format!(
            "math.randomseed({}); math.randomseed = nil",
            config.seed
        ))
        .exec()
        .map_err(Error::from)?;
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
            queue: Rc::new(RefCell::new(Vec::new())),
            status: None,
        })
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
    pub fn start_global(&mut self, scene: &Scene) -> Result<(), Error> {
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
            self.scoped(scene, |_host, world| start.call::<()>((world,)))?;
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
        entity: Entity,
        module: &str,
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
        let instance_ref = crate::api::entity_ref(&self.lua, entity, &self.queue)?;
        let outcome = match start {
            Some(start) => self.scoped(scene, |host, world| {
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
        frame: Frame,
    ) -> Result<(), Error> {
        let Some(update) = instance.update.as_ref() else {
            return Ok(());
        };
        let update = self.lua.registry_value::<mlua::Function>(update)?;
        self.scoped(scene, |host, world| {
            let state: Table = host.lua.registry_value(&instance.state)?;
            update.call::<()>((world.clone(), state, frame.dt, instance.handle.clone()))
        })
    }

    pub fn update_global(&mut self, scene: &Scene, frame: Frame) -> Result<(), Error> {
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
        self.scoped(scene, |_host, world| {
            update.call::<()>((world, frame.dt))
        })
    }

    /// Calls `stop` and releases the instance's registry keys.
    pub fn drop_instance(&mut self, instance: Instance) {
        let Instance {
            state,
            update,
            stop,
            ..
        } = instance;
        if let Some(stop) = stop {
            if let Ok(stop) = self.lua.registry_value::<mlua::Function>(&stop) {
                let _ = stop.call::<()>(());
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

    /// One line describing the most recent failure, for the status bar.
    pub fn take_status(&mut self) -> Option<String> {
        self.status.take()
    }

    pub fn note_failure(&mut self, err: &Error) {
        if self.status.is_none() {
            self.status = Some(err.to_string());
        }
    }

    fn scoped<R>(
        &mut self,
        scene: &Scene,
        run: impl FnOnce(&ScriptHost, &mlua::AnyUserData) -> mlua::Result<R>,
    ) -> Result<R, Error> {
        self.budget.set(0);
        let lua = self.lua.clone();
        let queue = Rc::clone(&self.queue);
        let host = &*self;
        lua.scope(|scope| {
            let world = api::install(scope, scene, &queue)?;
            run(host, &world)
        })
        .map_err(Error::from)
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
