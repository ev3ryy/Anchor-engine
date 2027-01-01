use std::cell::RefCell;
use std::rc::Rc;

use mlua::{AnyUserData, Lua, Table, UserData, UserDataMethods, Value, Vector};
use scene::{AssetId, AudioBus, Vec3};

use crate::api::EntityRef;
use crate::command::Target;

pub const MAX_AUDIO_COMMANDS: usize = 64;
pub const MAX_LIVE_SOUNDS: usize = 128;
pub const MIN_PITCH: f32 = 0.25;
pub const MAX_PITCH: f32 = 4.0;
pub const MAX_VOLUME: f32 = 4.0;
const MAX_DISTANCE: f32 = 100_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SoundId {
    index: u32,
    generation: u32,
}

impl SoundId {
    pub const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    pub fn index(self) -> u32 {
        self.index
    }

    pub fn generation(self) -> u32 {
        self.generation
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AudioCommand {
    Play {
        sound: SoundId,
        clip: AssetId,
        bus: AudioBus,
        volume: f32,
        pitch: f32,
        looping: bool,
        spatial: bool,
        position: Option<Vec3>,
        parent: Option<Target>,
        min_distance: f32,
        max_distance: f32,
        priority: u32,
    },
    SetBusVolume {
        bus: AudioBus,
        volume: f32,
    },
    StopAll,
    Stop {
        sound: SoundId,
    },
    SetVolume {
        sound: SoundId,
        volume: f32,
    },
    SetPitch {
        sound: SoundId,
        pitch: f32,
    },
    SetPosition {
        sound: SoundId,
        position: Vec3,
    },
    SetParent {
        sound: SoundId,
        parent: Option<Target>,
    },
    EntityPlay {
        target: Target,
    },
    EntityStop {
        target: Target,
    },
}

struct SoundSlot {
    generation: u32,
    live: bool,
}

struct AudioState {
    commands: Vec<AudioCommand>,
    overflow: bool,
    slots: Vec<SoundSlot>,
}

pub(crate) struct AudioShared {
    state: RefCell<AudioState>,
}

impl AudioShared {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(AudioState {
                commands: Vec::new(),
                overflow: false,
                slots: Vec::new(),
            }),
        })
    }

    fn alloc_sound(&self) -> mlua::Result<SoundId> {
        let mut state = self.state.borrow_mut();
        if let Some((index, slot)) = state
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| !slot.live)
        {
            slot.live = true;
            slot.generation = next_generation(slot.generation);
            return Ok(SoundId {
                index: index as u32,
                generation: slot.generation,
            });
        }
        if state.slots.len() >= MAX_LIVE_SOUNDS {
            return Err(mlua::Error::runtime("audio: too many live sounds"));
        }
        let index = state.slots.len() as u32;
        let generation = 1;
        state.slots.push(SoundSlot {
            generation,
            live: true,
        });
        Ok(SoundId { index, generation })
    }

    pub(crate) fn is_live(&self, sound: SoundId) -> bool {
        self.state
            .borrow()
            .slots
            .get(sound.index as usize)
            .is_some_and(|slot| slot.live && slot.generation == sound.generation)
    }

    pub(crate) fn invalidate(&self, sound: SoundId) {
        invalidate_in_state(&mut self.state.borrow_mut(), sound);
    }

    fn clear_live(&self) {
        for slot in &mut self.state.borrow_mut().slots {
            slot.live = false;
        }
    }

    pub(crate) fn push(&self, command: AudioCommand) -> bool {
        let mut state = self.state.borrow_mut();
        if state.commands.len() >= MAX_AUDIO_COMMANDS {
            state.overflow = true;
            return false;
        }
        state.commands.push(command);
        true
    }

    pub(crate) fn push_critical(&self, command: AudioCommand) -> bool {
        let mut state = self.state.borrow_mut();
        if state.commands.len() < MAX_AUDIO_COMMANDS {
            state.commands.push(command);
            return true;
        }
        if matches!(command, AudioCommand::StopAll) {
            state.commands.pop();
            state.commands.push(command);
            state.overflow = true;
            return true;
        }
        let Some(index) = state.commands.iter().rposition(|queued| {
            !matches!(
                queued,
                AudioCommand::Stop { .. } | AudioCommand::StopAll | AudioCommand::EntityStop { .. }
            )
        }) else {
            state.overflow = true;
            return false;
        };
        let removed = state.commands.remove(index);
        if let AudioCommand::Play { sound, .. } = removed {
            invalidate_in_state(&mut state, sound);
        }
        state.commands.push(command);
        state.overflow = true;
        true
    }

    pub(crate) fn drain_commands(&self, out: &mut Vec<AudioCommand>) {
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

fn invalidate_in_state(state: &mut AudioState, sound: SoundId) {
    if let Some(slot) = state.slots.get_mut(sound.index as usize)
        && slot.generation == sound.generation
    {
        slot.live = false;
    }
}

struct SoundRef {
    id: SoundId,
    audio: Rc<AudioShared>,
}

impl SoundRef {
    fn require_live(&self) -> mlua::Result<()> {
        if self.audio.is_live(self.id) {
            Ok(())
        } else {
            Err(mlua::Error::runtime("audio: stale sound handle"))
        }
    }
}

impl UserData for SoundRef {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("stop", |_, this, ()| {
            this.require_live()?;
            if !this
                .audio
                .push_critical(AudioCommand::Stop { sound: this.id })
            {
                return Err(mlua::Error::runtime("audio: command queue is full"));
            }
            this.audio.invalidate(this.id);
            Ok(())
        });

        methods.add_method("set_volume", |_, this, value: Value| {
            this.require_live()?;
            let volume = read_volume_value(value, "volume")?;
            this.audio.push(AudioCommand::SetVolume {
                sound: this.id,
                volume,
            });
            Ok(())
        });

        methods.add_method("set_pitch", |_, this, value: Value| {
            this.require_live()?;
            let pitch = read_pitch_value(value)?;
            this.audio.push(AudioCommand::SetPitch {
                sound: this.id,
                pitch,
            });
            Ok(())
        });

        methods.add_method("set_position", |_, this, value: Vector| {
            this.require_live()?;
            let position = finite_vec3(to_vec3(value), "position")?;
            this.audio.push(AudioCommand::SetPosition {
                sound: this.id,
                position,
            });
            Ok(())
        });

        methods.add_method("set_parent", |_, this, parent: Option<AnyUserData>| {
            this.require_live()?;
            let parent = match parent {
                Some(handle) => Some(entity_target(handle)?),
                None => None,
            };
            this.audio.push(AudioCommand::SetParent {
                sound: this.id,
                parent,
            });
            Ok(())
        });
    }
}

pub(crate) fn install(lua: &Lua, audio: &Rc<AudioShared>) -> mlua::Result<()> {
    let table = lua.create_table()?;
    let play_audio = Rc::clone(audio);
    table.set(
        "play",
        lua.create_function(move |lua, (clip, opts): (String, Option<Table>)| {
            let clip = AssetId::parse(&clip)
                .ok_or_else(|| mlua::Error::runtime("audio: invalid clip id"))?;
            let opts = AudioPlayOptions::read(opts.as_ref())?;
            let sound = play_audio.alloc_sound()?;
            let handle = match lua.create_userdata(SoundRef {
                id: sound,
                audio: Rc::clone(&play_audio),
            }) {
                Ok(handle) => handle,
                Err(err) => {
                    play_audio.invalidate(sound);
                    return Err(err);
                }
            };
            if !play_audio.push(AudioCommand::Play {
                sound,
                clip,
                bus: opts.bus,
                volume: opts.volume,
                pitch: opts.pitch,
                looping: opts.looping,
                spatial: opts.spatial,
                position: opts.position,
                parent: opts.parent,
                min_distance: opts.min_distance,
                max_distance: opts.max_distance,
                priority: opts.priority,
            }) {
                play_audio.invalidate(sound);
                return Err(mlua::Error::runtime("audio: command queue is full"));
            }
            Ok(handle)
        })?,
    )?;

    let bus_audio = Rc::clone(audio);
    table.set(
        "set_bus_volume",
        lua.create_function(move |_, (bus, volume): (String, Value)| {
            let bus = AudioBus::parse(&bus)
                .ok_or_else(|| mlua::Error::runtime(format!("audio: unknown bus: {bus}")))?;
            let volume = read_volume_value(volume, "volume")?;
            bus_audio.push(AudioCommand::SetBusVolume { bus, volume });
            Ok(())
        })?,
    )?;

    let stop_audio = Rc::clone(audio);
    table.set(
        "stop_all",
        lua.create_function(move |_, ()| {
            stop_audio.push_critical(AudioCommand::StopAll);
            stop_audio.clear_live();
            Ok(())
        })?,
    )?;

    lua.globals().set("audio", table)?;
    Ok(())
}

#[derive(Clone, Copy)]
struct AudioPlayOptions {
    bus: AudioBus,
    volume: f32,
    pitch: f32,
    looping: bool,
    spatial: bool,
    position: Option<Vec3>,
    parent: Option<Target>,
    min_distance: f32,
    max_distance: f32,
    priority: u32,
}

impl AudioPlayOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self::default());
        };
        let bus = match table.get::<Option<String>>("bus")? {
            Some(text) => AudioBus::parse(&text)
                .ok_or_else(|| mlua::Error::runtime(format!("audio: unknown bus: {text}")))?,
            None => AudioBus::Sfx,
        };
        let volume = read_volume_field(table, "volume", 1.0)?;
        let pitch = read_pitch_field(table, "pitch", 1.0)?;
        let looping = read_bool_field(table, "loop", false)?;
        let spatial = read_bool_field(table, "spatial", false)?;
        let min_distance = read_distance_field(table, "min_distance", 1.0)?;
        let max_distance = read_distance_field(table, "max_distance", 50.0)?;
        let min_distance = min_distance.clamp(0.0, MAX_DISTANCE);
        let max_distance = max_distance
            .clamp(0.0, MAX_DISTANCE)
            .max(min_distance + 0.001);
        let position = match table.get::<Option<Vector>>("position")? {
            Some(value) => Some(finite_vec3(to_vec3(value), "position")?),
            None => None,
        };
        let parent = match table.get::<Option<AnyUserData>>("parent")? {
            Some(handle) => Some(entity_target(handle)?),
            None => None,
        };
        if position.is_some() && parent.is_some() {
            return Err(mlua::Error::runtime(
                "audio: play takes position or parent, not both",
            ));
        }
        let priority = read_priority_field(table)?;
        Ok(Self {
            bus,
            volume,
            pitch,
            looping,
            spatial,
            position,
            parent,
            min_distance,
            max_distance,
            priority,
        })
    }
}

impl Default for AudioPlayOptions {
    fn default() -> Self {
        Self {
            bus: AudioBus::Sfx,
            volume: 1.0,
            pitch: 1.0,
            looping: false,
            spatial: false,
            position: None,
            parent: None,
            min_distance: 1.0,
            max_distance: 50.0,
            priority: 0,
        }
    }
}

fn entity_target(handle: AnyUserData) -> mlua::Result<Target> {
    let entity = handle
        .borrow::<EntityRef>()
        .map_err(|_| mlua::Error::runtime("audio: parent must be an entity"))?;
    Ok(entity.target())
}

fn to_vec3(value: Vector) -> Vec3 {
    Vec3::new(value.x(), value.y(), value.z())
}

fn finite_vec3(value: Vec3, field: &str) -> mlua::Result<Vec3> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(mlua::Error::runtime(format!(
            "audio: {field} must be finite"
        )))
    }
}

fn number_value(value: Value, field: &str) -> mlua::Result<f32> {
    let number = match value {
        Value::Integer(number) => number as f64,
        Value::Number(number) => number,
        _ => {
            return Err(mlua::Error::runtime(format!(
                "audio: {field} must be a number"
            )));
        }
    };
    if !number.is_finite() {
        return Err(mlua::Error::runtime(format!(
            "audio: {field} must be finite"
        )));
    }
    let number = number as f32;
    if !number.is_finite() {
        return Err(mlua::Error::runtime(format!(
            "audio: {field} must be finite"
        )));
    }
    Ok(number)
}

fn read_number_field(table: &Table, field: &str, default: f32) -> mlua::Result<f32> {
    let value: Value = table.get(field)?;
    if value.is_nil() {
        return Ok(default);
    }
    number_value(value, field)
}

fn read_volume_value(value: Value, field: &str) -> mlua::Result<f32> {
    let volume = number_value(value, field)?;
    Ok(volume.clamp(0.0, MAX_VOLUME))
}

fn read_pitch_value(value: Value) -> mlua::Result<f32> {
    let pitch = number_value(value, "pitch")?;
    Ok(pitch.clamp(MIN_PITCH, MAX_PITCH))
}

fn read_volume_field(table: &Table, field: &str, default: f32) -> mlua::Result<f32> {
    let volume = read_number_field(table, field, default)?;
    Ok(volume.clamp(0.0, MAX_VOLUME))
}

fn read_pitch_field(table: &Table, field: &str, default: f32) -> mlua::Result<f32> {
    let pitch = read_number_field(table, field, default)?;
    Ok(pitch.clamp(MIN_PITCH, MAX_PITCH))
}

fn read_distance_field(table: &Table, field: &str, default: f32) -> mlua::Result<f32> {
    read_number_field(table, field, default)
}

fn read_bool_field(table: &Table, field: &str, default: bool) -> mlua::Result<bool> {
    let value: Value = table.get(field)?;
    match value {
        Value::Nil => Ok(default),
        Value::Boolean(value) => Ok(value),
        _ => Err(mlua::Error::runtime(format!(
            "audio: {field} must be a boolean"
        ))),
    }
}

fn read_priority_field(table: &Table) -> mlua::Result<u32> {
    let value: Value = table.get("priority")?;
    if value.is_nil() {
        return Ok(0);
    }
    let number = match value {
        Value::Integer(number) => number as f64,
        Value::Number(number) => number,
        _ => {
            return Err(mlua::Error::runtime("audio: priority must be a number"));
        }
    };
    if !number.is_finite() || number < 0.0 || number > f64::from(u32::MAX) || number.fract() != 0.0
    {
        return Err(mlua::Error::runtime(
            "audio: priority must be a finite non-negative integer",
        ));
    }
    Ok(number as u32)
}
