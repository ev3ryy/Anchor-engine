use std::cell::RefCell;
use std::rc::Rc;

use mlua::{Lua, Table, Value};
use scene::Entity;

/// A value a script hands to the project through the bridge, or reads back from it.
#[derive(Clone, Debug, PartialEq)]
pub enum BridgeValue {
    Nil,
    Bool(bool),
    Number(f64),
    Text(String),
    Vector([f32; 3]),
    /// An entity handle. Only a live handle converts; a spawn token not yet applied is an error,
    /// because the project cannot name an entity that does not exist.
    Entity(Entity),
}

impl BridgeValue {
    pub(crate) fn to_lua(&self, lua: &Lua) -> mlua::Result<Value> {
        Ok(match self {
            Self::Nil => Value::Nil,
            Self::Bool(value) => Value::Boolean(*value),
            Self::Number(value) => Value::Number(*value),
            Self::Text(value) => Value::String(lua.create_string(value)?),
            Self::Vector(value) => Value::Vector(mlua::Vector::new(value[0], value[1], value[2])),
            // A handle the project published is readable as `world:entity`-style number; scripts
            // that need to write look it up by name.
            Self::Entity(entity) => Value::Number(f64::from(entity.index())),
        })
    }

    pub(crate) fn from_lua(value: &Value) -> mlua::Result<Self> {
        Ok(match value {
            Value::Nil => Self::Nil,
            Value::Boolean(value) => Self::Bool(*value),
            Value::Integer(value) => Self::Number(*value as f64),
            Value::Number(value) => Self::Number(*value),
            Value::String(value) => Self::Text(value.to_string_lossy()),
            Value::Vector(value) => Self::Vector([value.x(), value.y(), value.z()]),
            Value::UserData(handle) => Self::Entity(handle.borrow::<crate::api::EntityRef>()?.entity()?),
            other => {
                return Err(mlua::Error::runtime(format!(
                    "game: unsupported argument type {}",
                    other.type_name()
                )));
            }
        })
    }
}

/// One call a script made into the project. Applied by the project on its next frame, in call
/// order; the script never touches project state directly.
#[derive(Clone, Debug, PartialEq)]
pub struct BridgeCall {
    /// Index into [`GameApi::calls`].
    pub call: u32,
    pub args: Vec<BridgeValue>,
}

/// What a project exposes to Luau. The engine installs a global `game` table whose two members
/// read this trait: `game:call(name, ...)` queues a [`BridgeCall`] and `game:state(entity)` reads
/// the snapshot last refreshed by the engine.
///
/// Without a project there is no `game` table, so an engine-only build cannot call it.
pub trait GameApi {
    /// Call names, addressed from Lua as `game:call("name", ...)`.
    fn calls(&self) -> &'static [&'static str] {
        &[]
    }

    /// Per-entity state for this frame, read by scripts as `game:state(entity)`.
    fn snapshot(&self, out: &mut Vec<(Entity, &'static str, BridgeValue)>) {
        let _ = out;
    }
}

/// The `game` table, one per host: the call names and the snapshot scripts read.
pub(crate) struct Bridge {
    names: &'static [&'static str],
    calls: Rc<RefCell<Vec<BridgeCall>>>,
    snapshot: Rc<RefCell<Vec<(Entity, &'static str, BridgeValue)>>>,
}

impl Bridge {
    pub(crate) fn new(api: &dyn GameApi) -> Self {
        let mut snapshot = Vec::new();
        api.snapshot(&mut snapshot);
        Self {
            names: api.calls(),
            calls: Rc::new(RefCell::new(Vec::new())),
            snapshot: Rc::new(RefCell::new(snapshot)),
        }
    }

    /// Refreshes the snapshot scripts read this frame.
    pub(crate) fn refresh(&self, api: &dyn GameApi) {
        let mut snapshot = self.snapshot.borrow_mut();
        snapshot.clear();
        api.snapshot(&mut snapshot);
    }

    /// Collects the calls scripts queued since the last drain into `out`.
    pub(crate) fn drain(&self, out: &mut Vec<BridgeCall>) {
        out.append(&mut self.calls.borrow_mut());
    }

    pub(crate) fn install(&self, lua: &Lua) -> Result<Table, mlua::Error> {
        let table = lua.create_table()?;
        let names = self.names;
        let calls = Rc::clone(&self.calls);
        // `game:call("name", ...)`: the colon passes the table as the first argument.
        table.set(
            "call",
            lua.create_function(
                move |_, (_table, name, args): (Value, String, mlua::MultiValue)| {
                    let Some(index) = names.iter().position(|candidate| *candidate == name) else {
                        return Err(mlua::Error::runtime(format!("game: unknown call: {name}")));
                    };
                    let mut values = Vec::with_capacity(args.len());
                    for value in args {
                        values.push(BridgeValue::from_lua(&value)?);
                    }
                    calls.borrow_mut().push(BridgeCall {
                        call: index as u32,
                        args: values,
                    });
                    Ok(())
                },
            )?,
        )?;
        let snapshot = Rc::clone(&self.snapshot);
        // `game:state(entity)`: a table of the fields the project published for that entity.
        table.set(
            "state",
            lua.create_function(
                move |lua, (_table, handle): (Value, mlua::AnyUserData)| {
                    let entity = handle.borrow::<crate::api::EntityRef>()?.entity()?;
                    let table = lua.create_table()?;
                    for (owner, field, value) in snapshot.borrow().iter() {
                        if *owner == entity {
                            table.set(*field, value.to_lua(lua)?)?;
                        }
                    }
                    Ok(table)
                },
            )?,
        )?;
        Ok(table)
    }
}
