use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use mlua::{AnyUserData, Lua, Table, UserData, UserDataMethods, Value, Vector};
use scene::{AssetId, Vec3};

use crate::api::EntityRef;
use crate::command::Target;

pub const MAX_PARTICLE_COMMANDS: usize = 64;
pub const MAX_LIVE_PARTICLE_EFFECTS: usize = 128;
pub const MAX_RATE_SCALE: f32 = 64.0;
pub const MAX_TIME_SCALE: f32 = 4.0;
pub const MAX_SIZE_SCALE: f32 = 1024.0;
pub const MAX_OPACITY: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParticleEffectId {
    index: u32,
    generation: u32,
}

impl ParticleEffectId {
    pub fn index(self) -> u32 {
        self.index
    }

    pub fn generation(self) -> u32 {
        self.generation
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParticleCommand {
    Play {
        effect: ParticleEffectId,
        asset: AssetId,
        tint: [f32; 3],
        opacity: f32,
        rate_scale: f32,
        time_scale: f32,
        size_scale: f32,
        seed: u32,
        position: Option<Vec3>,
        parent: Option<Target>,
    },
    StopAll,
    Stop {
        effect: ParticleEffectId,
    },
    SetParent {
        effect: ParticleEffectId,
        parent: Option<Target>,
    },
    SetPosition {
        effect: ParticleEffectId,
        position: Vec3,
    },
    SetTint {
        effect: ParticleEffectId,
        tint: [f32; 3],
        opacity: f32,
    },
    SetRateScale {
        effect: ParticleEffectId,
        value: f32,
    },
    SetTimeScale {
        effect: ParticleEffectId,
        value: f32,
    },
}

struct EffectSlot {
    generation: u32,
    live: bool,
}

struct ParticleState {
    commands: Vec<ParticleCommand>,
    overflow: bool,
    slots: Vec<EffectSlot>,
}

pub(crate) struct ParticleShared {
    state: RefCell<ParticleState>,
    deterministic: RefCell<Rc<RefCell<HashSet<AssetId>>>>,
}

impl ParticleShared {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(ParticleState {
                commands: Vec::new(),
                overflow: false,
                slots: Vec::new(),
            }),
            deterministic: RefCell::new(Rc::new(RefCell::new(HashSet::new()))),
        })
    }

    pub(crate) fn set_catalog(&self, catalog: Rc<RefCell<HashSet<AssetId>>>) {
        *self.deterministic.borrow_mut() = catalog;
    }

    pub(crate) fn mark_deterministic(&self, asset: AssetId) {
        let catalog = self.deterministic.borrow();
        catalog.borrow_mut().insert(asset);
    }

    fn is_deterministic(&self, asset: AssetId) -> bool {
        let catalog = self.deterministic.borrow();
        catalog.borrow().contains(&asset)
    }

    fn alloc_effect(&self) -> mlua::Result<ParticleEffectId> {
        let mut state = self.state.borrow_mut();
        if let Some((index, slot)) = state
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| !slot.live)
        {
            slot.live = true;
            slot.generation = next_generation(slot.generation);
            return Ok(ParticleEffectId {
                index: index as u32,
                generation: slot.generation,
            });
        }
        if state.slots.len() >= MAX_LIVE_PARTICLE_EFFECTS {
            return Err(mlua::Error::runtime(
                "particles: too many live particle effects",
            ));
        }
        let index = state.slots.len() as u32;
        state.slots.push(EffectSlot {
            generation: 1,
            live: true,
        });
        Ok(ParticleEffectId {
            index,
            generation: 1,
        })
    }

    pub(crate) fn is_live(&self, effect: ParticleEffectId) -> bool {
        self.state
            .borrow()
            .slots
            .get(effect.index as usize)
            .is_some_and(|slot| slot.live && slot.generation == effect.generation)
    }

    pub(crate) fn invalidate(&self, effect: ParticleEffectId) {
        invalidate_in_state(&mut self.state.borrow_mut(), effect);
    }

    fn clear_live(&self) {
        for slot in &mut self.state.borrow_mut().slots {
            slot.live = false;
        }
    }

    fn push(&self, command: ParticleCommand) -> bool {
        let mut state = self.state.borrow_mut();
        if state.commands.len() >= MAX_PARTICLE_COMMANDS {
            state.overflow = true;
            return false;
        }
        state.commands.push(command);
        true
    }

    fn push_critical(&self, command: ParticleCommand) -> bool {
        let mut state = self.state.borrow_mut();
        if state.commands.len() < MAX_PARTICLE_COMMANDS {
            state.commands.push(command);
            return true;
        }
        if matches!(command, ParticleCommand::StopAll) {
            state.commands.pop();
            state.commands.push(command);
            state.overflow = true;
            return true;
        }
        let Some(index) = state.commands.iter().rposition(|queued| {
            !matches!(
                queued,
                ParticleCommand::Stop { .. } | ParticleCommand::StopAll
            )
        }) else {
            state.overflow = true;
            return false;
        };
        let removed = state.commands.remove(index);
        if let ParticleCommand::Play { effect, .. } = removed {
            invalidate_in_state(&mut state, effect);
        }
        state.commands.push(command);
        state.overflow = true;
        true
    }

    pub(crate) fn drain_commands(&self, out: &mut Vec<ParticleCommand>) {
        out.append(&mut self.state.borrow_mut().commands);
    }

    pub(crate) fn take_overflow(&self) -> bool {
        let mut state = self.state.borrow_mut();
        let overflow = state.overflow;
        state.overflow = false;
        overflow
    }

    pub(crate) fn reset(&self) {
        let mut state = self.state.borrow_mut();
        state.commands.clear();
        state.overflow = false;
        state.slots.clear();
    }
}

fn next_generation(generation: u32) -> u32 {
    let next = generation.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

fn invalidate_in_state(state: &mut ParticleState, effect: ParticleEffectId) {
    if let Some(slot) = state.slots.get_mut(effect.index as usize)
        && slot.generation == effect.generation
    {
        slot.live = false;
    }
}

struct ParticleEffectRef {
    id: ParticleEffectId,
    particles: Rc<ParticleShared>,
}

impl ParticleEffectRef {
    fn require_live(&self) -> mlua::Result<()> {
        if self.particles.is_live(self.id) {
            Ok(())
        } else {
            Err(mlua::Error::runtime(
                "particles: stale particle effect handle",
            ))
        }
    }
}

impl UserData for ParticleEffectRef {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("stop", |_, this, ()| {
            this.require_live()?;
            if !this
                .particles
                .push_critical(ParticleCommand::Stop { effect: this.id })
            {
                return Err(mlua::Error::runtime(
                    "particles: command queue is full",
                ));
            }
            this.particles.invalidate(this.id);
            Ok(())
        });

        methods.add_method("set_parent", |_, this, parent: Option<AnyUserData>| {
            this.require_live()?;
            let parent = match parent {
                Some(handle) => Some(entity_target(handle)?),
                None => None,
            };
            this.particles.push(ParticleCommand::SetParent {
                effect: this.id,
                parent,
            });
            Ok(())
        });

        methods.add_method("set_position", |_, this, value: Vector| {
            this.require_live()?;
            let position = finite_vec3(value, "position")?;
            this.particles.push(ParticleCommand::SetPosition {
                effect: this.id,
                position,
            });
            Ok(())
        });

        methods.add_method("set_tint", |_, this, (value, opacity): (Vector, Option<Value>)| {
            this.require_live()?;
            let color = finite_vec3(value, "tint")?;
            let opacity = match opacity {
                Some(value) => read_opacity(value)?,
                None => 1.0,
            };
            this.particles.push(ParticleCommand::SetTint {
                effect: this.id,
                tint: [color.x, color.y, color.z],
                opacity,
            });
            Ok(())
        });

        methods.add_method("set_rate_scale", |_, this, value: Value| {
            this.require_live()?;
            let value = read_scale(value, "rate_scale", MAX_RATE_SCALE)?;
            this.particles.push(ParticleCommand::SetRateScale {
                effect: this.id,
                value,
            });
            Ok(())
        });

        methods.add_method("set_time_scale", |_, this, value: Value| {
            this.require_live()?;
            let value = read_scale(value, "time_scale", MAX_TIME_SCALE)?;
            this.particles.push(ParticleCommand::SetTimeScale {
                effect: this.id,
                value,
            });
            Ok(())
        });
    }
}

pub(crate) fn install(lua: &Lua, particles: &Rc<ParticleShared>) -> mlua::Result<()> {
    let table = lua.create_table()?;
    let play_particles = Rc::clone(particles);
    table.set(
        "play",
        lua.create_function(move |lua, (effect, opts): (String, Option<Table>)| {
            let asset = AssetId::parse(&effect)
                .ok_or_else(|| mlua::Error::runtime("particles: invalid effect id"))?;
            let opts = ParticlePlayOptions::read(opts.as_ref())?;
            if play_particles.is_deterministic(asset) {
                return Err(mlua::Error::runtime(
                    "particles: deterministic effects cannot be played from scripts",
                ));
            }
            let effect_id = play_particles.alloc_effect()?;
            let handle = match lua.create_userdata(ParticleEffectRef {
                id: effect_id,
                particles: Rc::clone(&play_particles),
            }) {
                Ok(handle) => handle,
                Err(err) => {
                    play_particles.invalidate(effect_id);
                    return Err(err);
                }
            };
            if !play_particles.push(ParticleCommand::Play {
                effect: effect_id,
                asset,
                tint: opts.tint,
                opacity: opts.opacity,
                rate_scale: opts.rate_scale,
                time_scale: opts.time_scale,
                size_scale: opts.size_scale,
                seed: opts.seed,
                position: opts.position,
                parent: opts.parent,
            }) {
                play_particles.invalidate(effect_id);
                return Err(mlua::Error::runtime(
                    "particles: command queue is full",
                ));
            }
            Ok(handle)
        })?,
    )?;

    let stop_particles = Rc::clone(particles);
    table.set(
        "stop_all",
        lua.create_function(move |_, ()| {
            stop_particles.push_critical(ParticleCommand::StopAll);
            stop_particles.clear_live();
            Ok(())
        })?,
    )?;

    lua.globals().set("particles", table)?;
    Ok(())
}

#[derive(Clone, Copy)]
struct ParticlePlayOptions {
    tint: [f32; 3],
    opacity: f32,
    rate_scale: f32,
    time_scale: f32,
    size_scale: f32,
    seed: u32,
    position: Option<Vec3>,
    parent: Option<Target>,
}

impl ParticlePlayOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self::default());
        };
        let tint = match table.get::<Option<Vector>>("tint")? {
            Some(value) => {
                let color = finite_vec3(value, "tint")?;
                [color.x, color.y, color.z]
            }
            None => [1.0, 1.0, 1.0],
        };
        let opacity = match table.get::<Value>("opacity")? {
            Value::Nil => 1.0,
            value => read_opacity(value)?,
        };
        let rate_scale = match table.get::<Value>("rate_scale")? {
            Value::Nil => 1.0,
            value => read_scale(value, "rate_scale", MAX_RATE_SCALE)?,
        };
        let time_scale = match table.get::<Value>("time_scale")? {
            Value::Nil => 1.0,
            value => read_scale(value, "time_scale", MAX_TIME_SCALE)?,
        };
        let size_scale = match table.get::<Value>("size_scale")? {
            Value::Nil => 1.0,
            value => read_scale(value, "size_scale", MAX_SIZE_SCALE)?,
        };
        let seed = read_seed(table)?;
        let position = match table.get::<Option<Vector>>("position")? {
            Some(value) => Some(finite_vec3(value, "position")?),
            None => None,
        };
        let parent = match table.get::<Option<AnyUserData>>("parent")? {
            Some(handle) => Some(entity_target(handle)?),
            None => None,
        };
        if position.is_some() && parent.is_some() {
            return Err(mlua::Error::runtime(
                "particles: play takes position or parent, not both",
            ));
        }
        Ok(Self {
            tint,
            opacity,
            rate_scale,
            time_scale,
            size_scale,
            seed,
            position,
            parent,
        })
    }
}

impl Default for ParticlePlayOptions {
    fn default() -> Self {
        Self {
            tint: [1.0, 1.0, 1.0],
            opacity: 1.0,
            rate_scale: 1.0,
            time_scale: 1.0,
            size_scale: 1.0,
            seed: 0,
            position: None,
            parent: None,
        }
    }
}

fn entity_target(handle: AnyUserData) -> mlua::Result<Target> {
    let entity = handle
        .borrow::<EntityRef>()
        .map_err(|_| mlua::Error::runtime("particles: parent must be an entity"))?;
    Ok(entity.target())
}

fn to_vec3(value: Vector) -> Vec3 {
    Vec3::new(value.x(), value.y(), value.z())
}

fn finite_vec3(value: Vector, field: &str) -> mlua::Result<Vec3> {
    let value = to_vec3(value);
    if value.is_finite() {
        Ok(value)
    } else {
        Err(mlua::Error::runtime(format!(
            "particles: {field} must be finite"
        )))
    }
}

fn number_value(value: Value, field: &str) -> mlua::Result<f32> {
    let number = match value {
        Value::Integer(number) => number as f64,
        Value::Number(number) => number,
        _ => {
            return Err(mlua::Error::runtime(format!(
                "particles: {field} must be a number"
            )));
        }
    };
    if !number.is_finite() {
        return Err(mlua::Error::runtime(format!(
            "particles: {field} must be finite"
        )));
    }
    let number = number as f32;
    if !number.is_finite() {
        return Err(mlua::Error::runtime(format!(
            "particles: {field} must be finite"
        )));
    }
    Ok(number)
}

fn read_opacity(value: Value) -> mlua::Result<f32> {
    let opacity = number_value(value, "opacity")?;
    Ok(opacity.clamp(0.0, MAX_OPACITY))
}

fn read_scale(value: Value, field: &str, max: f32) -> mlua::Result<f32> {
    let scale = number_value(value, field)?;
    Ok(scale.clamp(0.0, max))
}

fn read_seed(table: &Table) -> mlua::Result<u32> {
    let value: Value = table.get("seed")?;
    if value.is_nil() {
        return Ok(0);
    }
    let number = match value {
        Value::Integer(number) => number as f64,
        Value::Number(number) => number,
        _ => return Err(mlua::Error::runtime("particles: seed must be a number")),
    };
    if !number.is_finite() || number < 0.0 || number > f64::from(u32::MAX) || number.fract() != 0.0 {
        return Err(mlua::Error::runtime(
            "particles: seed must be a finite non-negative integer",
        ));
    }
    Ok(number as u32)
}
