use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mlua::{AnyUserData, Lua, Table, UserData, Value, Vector};
use scene::{Animator, AnimatorLoop, AssetId, Entity, Scene, Vec3};

use crate::api::EntityRef;
use crate::command::Target;

pub const MAX_ANIMATION_COMMANDS: usize = 64;
pub const MAX_LIVE_ANIMATION_LAYERS: usize = 128;
pub const MAX_ANIMATION_SPEED: f32 = 16.0;
pub const MAX_LAYER_WEIGHT: f32 = 4.0;
pub const MAX_TWIST: f32 = std::f32::consts::TAU;
pub const MAX_FADE_SECONDS: f32 = 3600.0;
const MAX_ADDITIVE_LAYERS_PER_ENTITY: usize = 4;
const TICKS_PER_SECOND: f32 = 64.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnimationLayerId {
    index: u32,
    generation: u32,
}

impl AnimationLayerId {
    pub fn index(self) -> u32 {
        self.index
    }

    pub fn generation(self) -> u32 {
        self.generation
    }

    /// Stable non-zero tag carried to the animation runtime.
    pub fn tag(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.index + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationIkGoal {
    TwoBone {
        start: u16,
        mid: u16,
        end: u16,
        /// World-space target, converted to animator model space on the fixed tick.
        target: Vec3,
        /// World-space pole point, converted on the fixed tick.
        pole: Vec3,
        mid_axis: Vec3,
        soften: f32,
        twist: f32,
        weight: f32,
    },
    Aim {
        joint: u16,
        forward: Vec3,
        offset: Vec3,
        /// World-space target, converted to animator model space on the fixed tick.
        target: Vec3,
        up: Vec3,
        /// World-space pole direction, converted on the fixed tick.
        pole: Vec3,
        twist: f32,
        weight: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationCommand {
    Play {
        target: Target,
        clip: AssetId,
        looping: Option<AnimatorLoop>,
        speed: f32,
    },
    CrossFade {
        target: Target,
        clip: AssetId,
        duration_ticks: u32,
        looping: Option<AnimatorLoop>,
        speed: f32,
    },
    Stop {
        target: Target,
    },
    Pause {
        target: Target,
        paused: bool,
    },
    SetSpeed {
        target: Target,
        speed: f32,
    },
    AddLayer {
        target: Target,
        clip: AssetId,
        layer: AnimationLayerId,
        weight: f32,
        looping: Option<AnimatorLoop>,
        speed: f32,
    },
    RemoveLayer {
        target: Target,
        layer: AnimationLayerId,
    },
    SetIkGoal {
        target: Target,
        goal: AnimationIkGoal,
    },
    ClearIkGoal {
        target: Target,
        joint: u16,
    },
}

impl AnimationCommand {
    pub fn target(&self) -> Target {
        match self {
            Self::Play { target, .. }
            | Self::CrossFade { target, .. }
            | Self::Stop { target }
            | Self::Pause { target, .. }
            | Self::SetSpeed { target, .. }
            | Self::AddLayer { target, .. }
            | Self::RemoveLayer { target, .. }
            | Self::SetIkGoal { target, .. }
            | Self::ClearIkGoal { target, .. } => *target,
        }
    }

    pub fn set_target(&mut self, target: Target) {
        match self {
            Self::Play { target: slot, .. }
            | Self::CrossFade { target: slot, .. }
            | Self::Stop { target: slot }
            | Self::Pause { target: slot, .. }
            | Self::SetSpeed { target: slot, .. }
            | Self::AddLayer { target: slot, .. }
            | Self::RemoveLayer { target: slot, .. }
            | Self::SetIkGoal { target: slot, .. }
            | Self::ClearIkGoal { target: slot, .. } => *slot = target,
        }
    }
}

#[derive(Default)]
struct AnimationCatalogData {
    rigs: HashMap<AssetId, RigInfo>,
    clips: HashMap<AssetId, u64>,
}

struct RigInfo {
    rig_hash: u64,
    joints: Vec<String>,
}

/// Shared read-only rig metadata for the script host: joint names and rig hashes.
///
/// `app` fills it when rigs and clips load, and drops entries on removal.
#[derive(Clone, Default)]
pub struct AnimationCatalog {
    inner: Rc<RefCell<AnimationCatalogData>>,
}

impl AnimationCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        let mut data = self.inner.borrow_mut();
        data.rigs.clear();
        data.clips.clear();
    }

    pub fn set_rig(&self, id: AssetId, rig_hash: u64, joints: Vec<String>) {
        self.inner
            .borrow_mut()
            .rigs
            .insert(id, RigInfo { rig_hash, joints });
    }

    pub fn remove_rig(&self, id: AssetId) {
        self.inner.borrow_mut().rigs.remove(&id);
    }

    pub fn set_clip(&self, id: AssetId, rig_hash: u64) {
        self.inner.borrow_mut().clips.insert(id, rig_hash);
    }

    pub fn remove_clip(&self, id: AssetId) {
        self.inner.borrow_mut().clips.remove(&id);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayerOwner {
    target: Target,
    entity: Option<Entity>,
}

impl LayerOwner {
    fn new(handle: &EntityRef) -> Self {
        Self {
            target: handle.target(),
            entity: handle.entity().ok(),
        }
    }
}

fn owners_match(a: LayerOwner, b: LayerOwner) -> bool {
    if let (Some(left), Some(right)) = (a.entity, b.entity) {
        left == right
    } else {
        a.target == b.target
    }
}

struct LayerSlot {
    generation: u32,
    live: bool,
    owner: LayerOwner,
}

struct AnimationState {
    commands: Vec<AnimationCommand>,
    overflow: bool,
    layers: Vec<LayerSlot>,
}

pub(crate) struct AnimationShared {
    state: RefCell<AnimationState>,
    catalog: RefCell<AnimationCatalog>,
    scene_rigs: RefCell<HashMap<Entity, AssetId>>,
}

impl AnimationShared {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(AnimationState {
                commands: Vec::new(),
                overflow: false,
                layers: Vec::new(),
            }),
            catalog: RefCell::new(AnimationCatalog::new()),
            scene_rigs: RefCell::new(HashMap::new()),
        })
    }

    pub(crate) fn set_catalog(&self, catalog: AnimationCatalog) {
        *self.catalog.borrow_mut() = catalog;
    }

    pub(crate) fn sync_scene(&self, scene: &Scene) {
        let mut rigs = self.scene_rigs.borrow_mut();
        rigs.clear();
        for (entity, animator) in scene.iter::<Animator>() {
            rigs.insert(entity, animator.rig);
        }
    }

    fn rig_for_entity(&self, entity: Entity) -> Option<AssetId> {
        self.scene_rigs.borrow().get(&entity).copied()
    }

    fn joint_index(&self, entity: Entity, joint: &str) -> mlua::Result<u16> {
        let rig_id = self
            .rig_for_entity(entity)
            .ok_or_else(|| mlua::Error::runtime("animation: entity has no animator"))?;
        let catalog = self.catalog.borrow();
        let data = catalog.inner.borrow();
        let rig = data.rigs.get(&rig_id).ok_or_else(|| {
            mlua::Error::runtime("animation: entity rig is missing or failed to load")
        })?;
        let index = rig
            .joints
            .iter()
            .position(|name| name == joint)
            .ok_or_else(|| mlua::Error::runtime(format!("animation: unknown joint: {joint}")))?;
        u16::try_from(index)
            .map_err(|_| mlua::Error::runtime("animation: joint index exceeds rig limit"))
    }

    fn check_clip_compatible(&self, entity: Entity, clip: AssetId) -> mlua::Result<()> {
        let Some(rig_id) = self.rig_for_entity(entity) else {
            return Ok(());
        };
        let catalog = self.catalog.borrow();
        let data = catalog.inner.borrow();
        let Some(rig) = data.rigs.get(&rig_id) else {
            return Ok(());
        };
        let Some(clip_hash) = data.clips.get(&clip) else {
            return Ok(());
        };
        if *clip_hash != rig.rig_hash {
            return Err(mlua::Error::runtime(
                "animation: clip is incompatible with the entity rig",
            ));
        }
        Ok(())
    }

    fn checked_target(&self, handle: &EntityRef) -> mlua::Result<Target> {
        match handle.target() {
            Target::Token(_) => Ok(handle.target()),
            Target::Entity(entity) => {
                if self.rig_for_entity(entity).is_some() {
                    Ok(Target::Entity(entity))
                } else {
                    Err(mlua::Error::runtime("animation: entity has no animator"))
                }
            }
        }
    }

    fn alloc_layer(&self, owner: LayerOwner) -> mlua::Result<AnimationLayerId> {
        let mut state = self.state.borrow_mut();
        let live_for_owner = state
            .layers
            .iter()
            .filter(|slot| slot.live && owners_match(slot.owner, owner))
            .count();
        if live_for_owner >= MAX_ADDITIVE_LAYERS_PER_ENTITY {
            return Err(mlua::Error::runtime(
                "animation: entity already has the maximum number of additive layers",
            ));
        }
        if let Some((index, slot)) = state
            .layers
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| !slot.live)
        {
            slot.live = true;
            slot.owner = owner;
            slot.generation = next_generation(slot.generation);
            return Ok(AnimationLayerId {
                index: index as u32,
                generation: slot.generation,
            });
        }
        if state.layers.len() >= MAX_LIVE_ANIMATION_LAYERS {
            return Err(mlua::Error::runtime(
                "animation: too many live animation layers",
            ));
        }
        let index = state.layers.len() as u32;
        state.layers.push(LayerSlot {
            generation: 1,
            live: true,
            owner,
        });
        Ok(AnimationLayerId {
            index,
            generation: 1,
        })
    }

    fn is_layer_live(&self, layer: AnimationLayerId) -> bool {
        self.state
            .borrow()
            .layers
            .get(layer.index as usize)
            .is_some_and(|slot| slot.live && slot.generation == layer.generation)
    }

    fn layer_owner(&self, layer: AnimationLayerId) -> Option<LayerOwner> {
        self.state
            .borrow()
            .layers
            .get(layer.index as usize)
            .filter(|slot| slot.live && slot.generation == layer.generation)
            .map(|slot| slot.owner)
    }

    fn invalidate_layer(&self, layer: AnimationLayerId) {
        if let Some(slot) = self
            .state
            .borrow_mut()
            .layers
            .get_mut(layer.index as usize)
            && slot.generation == layer.generation
        {
            slot.live = false;
        }
    }

    fn invalidate_layers_for(&self, owner: LayerOwner) {
        for slot in &mut self.state.borrow_mut().layers {
            if slot.live && owners_match(slot.owner, owner) {
                slot.live = false;
            }
        }
    }

    fn push(&self, command: AnimationCommand) -> bool {
        let mut state = self.state.borrow_mut();
        if state.commands.len() >= MAX_ANIMATION_COMMANDS {
            state.overflow = true;
            return false;
        }
        state.commands.push(command);
        true
    }

    pub(crate) fn drain_commands(&self, out: &mut Vec<AnimationCommand>) {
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
        state.layers.clear();
        self.scene_rigs.borrow_mut().clear();
    }
}

fn next_generation(generation: u32) -> u32 {
    let next = generation.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

struct AnimationLayerRef {
    id: AnimationLayerId,
    shared: Rc<AnimationShared>,
}

impl UserData for AnimationLayerRef {}

pub(crate) fn install(lua: &Lua, animation: &Rc<AnimationShared>) -> mlua::Result<()> {
    let table = lua.create_table()?;

    let play_shared = Rc::clone(animation);
    table.set(
        "play",
        lua.create_function(
            move |_, (entity, clip, opts): (AnyUserData, String, Option<Table>)| {
                let clip = parse_clip(&clip)?;
                let handle = entity.borrow::<EntityRef>()?;
                let target = play_shared.checked_target(&handle)?;
                let owner = LayerOwner::new(&handle);
                if let Some(entity) = owner.entity {
                    play_shared.check_clip_compatible(entity, clip)?;
                }
                drop(handle);
                let opts = AnimationPlayOptions::read(opts.as_ref())?;
                if !play_shared.push(AnimationCommand::Play {
                    target,
                    clip,
                    looping: opts.looping,
                    speed: opts.speed,
                }) {
                    return Err(mlua::Error::runtime("animation: command queue is full"));
                }
                play_shared.invalidate_layers_for(owner);
                Ok(())
            },
        )?,
    )?;

    let crossfade_shared = Rc::clone(animation);
    table.set(
        "crossfade",
        lua.create_function(
            move |_, (entity, clip, opts): (AnyUserData, String, Option<Table>)| {
                let clip = parse_clip(&clip)?;
                let handle = entity.borrow::<EntityRef>()?;
                let target = crossfade_shared.checked_target(&handle)?;
                let owner = LayerOwner::new(&handle);
                if let Some(entity) = owner.entity {
                    crossfade_shared.check_clip_compatible(entity, clip)?;
                }
                drop(handle);
                let opts = AnimationCrossFadeOptions::read(opts.as_ref())?;
                if !crossfade_shared.push(AnimationCommand::CrossFade {
                    target,
                    clip,
                    duration_ticks: opts.duration_ticks,
                    looping: opts.looping,
                    speed: opts.speed,
                }) {
                    return Err(mlua::Error::runtime("animation: command queue is full"));
                }
                if opts.duration_ticks == 0 {
                    crossfade_shared.invalidate_layers_for(owner);
                }
                Ok(())
            },
        )?,
    )?;

    let stop_shared = Rc::clone(animation);
    table.set(
        "stop",
        lua.create_function(move |_, entity: AnyUserData| {
            let handle = entity.borrow::<EntityRef>()?;
            let target = stop_shared.checked_target(&handle)?;
            let owner = LayerOwner::new(&handle);
            drop(handle);
            if stop_shared.push(AnimationCommand::Stop { target }) {
                stop_shared.invalidate_layers_for(owner);
            }
            Ok(())
        })?,
    )?;

    let pause_shared = Rc::clone(animation);
    table.set(
        "pause",
        lua.create_function(move |_, (entity, paused): (AnyUserData, Option<bool>)| {
            let handle = entity.borrow::<EntityRef>()?;
            let target = pause_shared.checked_target(&handle)?;
            drop(handle);
            pause_shared.push(AnimationCommand::Pause {
                target,
                paused: paused.unwrap_or(true),
            });
            Ok(())
        })?,
    )?;

    let speed_shared = Rc::clone(animation);
    table.set(
        "set_speed",
        lua.create_function(move |_, (entity, speed): (AnyUserData, Value)| {
            let handle = entity.borrow::<EntityRef>()?;
            let target = speed_shared.checked_target(&handle)?;
            drop(handle);
            let speed = number_value(speed, "speed")?.clamp(-MAX_ANIMATION_SPEED, MAX_ANIMATION_SPEED);
            speed_shared.push(AnimationCommand::SetSpeed { target, speed });
            Ok(())
        })?,
    )?;

    let add_layer_shared = Rc::clone(animation);
    table.set(
        "add_layer",
        lua.create_function(
            move |lua, (entity, clip, opts): (AnyUserData, String, Option<Table>)| {
                let clip = parse_clip(&clip)?;
                let handle = entity.borrow::<EntityRef>()?;
                let target = add_layer_shared.checked_target(&handle)?;
                let owner = LayerOwner::new(&handle);
                if let Some(entity) = owner.entity {
                    add_layer_shared.check_clip_compatible(entity, clip)?;
                }
                drop(handle);
                let opts = AnimationLayerOptions::read(opts.as_ref())?;
                let layer = add_layer_shared.alloc_layer(owner)?;
                let userdata = match lua.create_userdata(AnimationLayerRef {
                    id: layer,
                    shared: Rc::clone(&add_layer_shared),
                }) {
                    Ok(handle) => handle,
                    Err(err) => {
                        add_layer_shared.invalidate_layer(layer);
                        return Err(err);
                    }
                };
                if !add_layer_shared.push(AnimationCommand::AddLayer {
                    target,
                    clip,
                    layer,
                    weight: opts.weight,
                    looping: opts.looping,
                    speed: opts.speed,
                }) {
                    add_layer_shared.invalidate_layer(layer);
                    return Err(mlua::Error::runtime("animation: command queue is full"));
                }
                Ok(userdata)
            },
        )?,
    )?;

    let remove_layer_shared = Rc::clone(animation);
    table.set(
        "remove_layer",
        lua.create_function(move |_, (entity, layer): (AnyUserData, AnyUserData)| {
            let handle = entity.borrow::<EntityRef>()?;
            let target = remove_layer_shared.checked_target(&handle)?;
            let owner = LayerOwner::new(&handle);
            drop(handle);
            let layer = layer
                .borrow::<AnimationLayerRef>()
                .map_err(|_| mlua::Error::runtime("animation: layer must be an animation layer"))?;
            let id = layer.id;
            let shared = Rc::clone(&layer.shared);
            drop(layer);
            if !shared.is_layer_live(id) {
                return Err(mlua::Error::runtime("animation: stale animation layer handle"));
            }
            let layer_owner = shared
                .layer_owner(id)
                .ok_or_else(|| mlua::Error::runtime("animation: stale animation layer handle"))?;
            if !owners_match(layer_owner, owner) {
                return Err(mlua::Error::runtime(
                    "animation: layer does not belong to the entity",
                ));
            }
            if remove_layer_shared.push(AnimationCommand::RemoveLayer { target, layer: id }) {
                remove_layer_shared.invalidate_layer(id);
            }
            Ok(())
        })?,
    )?;

    let ik_shared = Rc::clone(animation);
    table.set(
        "set_ik_goal",
        lua.create_function(
            move |_,
                  (entity, joint, target, opts): (
                AnyUserData,
                String,
                Vector,
                Option<Table>,
            )| {
                let target_vec = finite_vec3(to_vec3(target), "target")?;
                let handle = entity.borrow::<EntityRef>()?;
                let target = ik_shared.checked_target(&handle)?;
                let owner = LayerOwner::new(&handle);
                let owner_entity = owner.entity.ok_or_else(|| {
                    mlua::Error::runtime("animation: entity is not created yet")
                })?;
                let joint_index = ik_shared.joint_index(owner_entity, &joint)?;
                drop(handle);
                let goal = read_ik_goal(&ik_shared, owner_entity, joint_index, target_vec, opts.as_ref())?;
                ik_shared.push(AnimationCommand::SetIkGoal { target, goal });
                Ok(())
            },
        )?,
    )?;

    let clear_ik_shared = Rc::clone(animation);
    table.set(
        "clear_ik_goal",
        lua.create_function(move |_, (entity, joint): (AnyUserData, String)| {
            let handle = entity.borrow::<EntityRef>()?;
            let target = clear_ik_shared.checked_target(&handle)?;
            let owner = LayerOwner::new(&handle);
            let owner_entity = owner
                .entity
                .ok_or_else(|| mlua::Error::runtime("animation: entity is not created yet"))?;
            let joint = clear_ik_shared.joint_index(owner_entity, &joint)?;
            drop(handle);
            clear_ik_shared.push(AnimationCommand::ClearIkGoal { target, joint });
            Ok(())
        })?,
    )?;

    lua.globals().set("animation", table)?;
    Ok(())
}

fn parse_clip(text: &str) -> mlua::Result<AssetId> {
    AssetId::parse(text).ok_or_else(|| mlua::Error::runtime("animation: invalid clip id"))
}

#[derive(Clone, Copy)]
struct AnimationPlayOptions {
    looping: Option<AnimatorLoop>,
    speed: f32,
}

impl AnimationPlayOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self {
                looping: None,
                speed: 1.0,
            });
        };
        Ok(Self {
            looping: read_looping(table)?,
            speed: read_speed(table, 1.0)?,
        })
    }
}

#[derive(Clone, Copy)]
struct AnimationCrossFadeOptions {
    duration_ticks: u32,
    looping: Option<AnimatorLoop>,
    speed: f32,
}

impl AnimationCrossFadeOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self {
                duration_ticks: (0.2_f32 * TICKS_PER_SECOND).round_ties_even() as u32,
                looping: None,
                speed: 1.0,
            });
        };
        let duration = read_number_field(table, "duration", 0.2)?.clamp(0.0, MAX_FADE_SECONDS);
        Ok(Self {
            duration_ticks: (duration * TICKS_PER_SECOND).round_ties_even() as u32,
            looping: read_looping(table)?,
            speed: read_speed(table, 1.0)?,
        })
    }
}

#[derive(Clone, Copy)]
struct AnimationLayerOptions {
    weight: f32,
    looping: Option<AnimatorLoop>,
    speed: f32,
}

impl AnimationLayerOptions {
    fn read(table: Option<&Table>) -> mlua::Result<Self> {
        let Some(table) = table else {
            return Ok(Self {
                weight: 1.0,
                looping: None,
                speed: 1.0,
            });
        };
        Ok(Self {
            weight: read_number_field(table, "weight", 1.0)?
                .clamp(-MAX_LAYER_WEIGHT, MAX_LAYER_WEIGHT),
            looping: read_looping(table)?,
            speed: read_speed(table, 1.0)?,
        })
    }
}

fn read_ik_goal(
    shared: &AnimationShared,
    entity: Entity,
    joint_index: u16,
    target: Vec3,
    table: Option<&Table>,
) -> mlua::Result<AnimationIkGoal> {
    let weight = match table {
        Some(table) => read_number_field(table, "weight", 1.0)?.clamp(0.0, 1.0),
        None => 1.0,
    };
    let twist = match table {
        Some(table) => read_number_field(table, "twist", 0.0)?.clamp(-MAX_TWIST, MAX_TWIST),
        None => 0.0,
    };
    let kind = match table {
        Some(table) => match table.get::<Value>("kind")? {
            Value::Nil => "aim",
            Value::String(text) => {
                let text = text.to_string_lossy();
                match text.as_str() {
                    "aim" => "aim",
                    "two_bone" => "two_bone",
                    _ => {
                        return Err(mlua::Error::runtime(format!(
                            "animation: unknown ik kind: {text}"
                        )));
                    }
                }
            }
            _ => return Err(mlua::Error::runtime("animation: kind must be a string")),
        },
        None => "aim",
    };
    if kind == "two_bone" {
        let start = match table.and_then(|table| table.get::<Value>("start").ok()) {
            Some(Value::String(text)) => text.to_string_lossy(),
            _ => {
                return Err(mlua::Error::runtime(
                    "animation: two_bone ik requires start",
                ));
            }
        };
        let mid = match table.and_then(|table| table.get::<Value>("mid").ok()) {
            Some(Value::String(text)) => text.to_string_lossy(),
            _ => {
                return Err(mlua::Error::runtime(
                    "animation: two_bone ik requires mid",
                ));
            }
        };
        let start = shared.joint_index(entity, &start)?;
        let mid = shared.joint_index(entity, &mid)?;
        let mid_axis = match table {
            Some(table) => read_unit_vec_field(table, "mid_axis", Vec3::X)?,
            None => Vec3::X,
        };
        let pole = match table {
            Some(table) => read_vec_field(table, "pole", Vec3::X)?,
            None => Vec3::X,
        };
        let soften = match table {
            Some(table) => read_number_field(table, "soften", 1.0)?.clamp(0.0, 1.0),
            None => 1.0,
        };
        Ok(AnimationIkGoal::TwoBone {
            start,
            mid,
            end: joint_index,
            target,
            pole,
            mid_axis,
            soften,
            twist,
            weight,
        })
    } else {
        let forward = match table {
            Some(table) => read_unit_vec_field(table, "forward", Vec3::new(0.0, 0.0, -1.0))?,
            None => Vec3::new(0.0, 0.0, -1.0),
        };
        let offset = match table {
            Some(table) => read_vec_field(table, "offset", Vec3::ZERO)?,
            None => Vec3::ZERO,
        };
        let up = match table {
            Some(table) => read_unit_vec_field(table, "up", Vec3::Y)?,
            None => Vec3::Y,
        };
        let pole = match table {
            Some(table) => read_vec_field(table, "pole", Vec3::X)?,
            None => Vec3::X,
        };
        Ok(AnimationIkGoal::Aim {
            joint: joint_index,
            forward,
            offset,
            target,
            up,
            pole,
            twist,
            weight,
        })
    }
}

fn read_looping(table: &Table) -> mlua::Result<Option<AnimatorLoop>> {
    match table.get::<Value>("looping")? {
        Value::Nil => Ok(None),
        Value::String(text) => match text.to_string_lossy().as_str() {
            "once" => Ok(Some(AnimatorLoop::Once)),
            "loop" => Ok(Some(AnimatorLoop::Loop)),
            "ping_pong" => Ok(Some(AnimatorLoop::PingPong)),
            other => Err(mlua::Error::runtime(format!(
                "animation: unknown looping mode: {other}"
            ))),
        },
        _ => Err(mlua::Error::runtime(
            "animation: looping must be a string",
        )),
    }
}

fn read_speed(table: &Table, default: f32) -> mlua::Result<f32> {
    let speed = read_number_field(table, "speed", default)?;
    Ok(speed.clamp(-MAX_ANIMATION_SPEED, MAX_ANIMATION_SPEED))
}

fn read_number_field(table: &Table, field: &str, default: f32) -> mlua::Result<f32> {
    let value: Value = table.get(field)?;
    if value.is_nil() {
        return Ok(default);
    }
    number_value(value, field)
}

fn read_vec_field(table: &Table, field: &str, default: Vec3) -> mlua::Result<Vec3> {
    match table.get::<Value>(field)? {
        Value::Nil => Ok(default),
        Value::Vector(value) => finite_vec3(to_vec3(value), field),
        _ => Err(mlua::Error::runtime(format!(
            "animation: {field} must be a vector"
        ))),
    }
}

fn read_unit_vec_field(table: &Table, field: &str, default: Vec3) -> mlua::Result<Vec3> {
    let value = read_vec_field(table, field, default)?;
    let len = value.length();
    if !(len > 1.0e-6) {
        return Err(mlua::Error::runtime(format!(
            "animation: {field} must be non-zero"
        )));
    }
    let normalized = value / len;
    if normalized.is_finite() {
        Ok(normalized)
    } else {
        Err(mlua::Error::runtime(format!(
            "animation: {field} must be finite"
        )))
    }
}

fn to_vec3(value: Vector) -> Vec3 {
    Vec3::new(value.x(), value.y(), value.z())
}

fn finite_vec3(value: Vec3, field: &str) -> mlua::Result<Vec3> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(mlua::Error::runtime(format!(
            "animation: {field} must be finite"
        )))
    }
}

fn number_value(value: Value, field: &str) -> mlua::Result<f32> {
    let number = match value {
        Value::Integer(number) => number as f64,
        Value::Number(number) => number,
        _ => {
            return Err(mlua::Error::runtime(format!(
                "animation: {field} must be a number"
            )));
        }
    };
    if !number.is_finite() {
        return Err(mlua::Error::runtime(format!(
            "animation: {field} must be finite"
        )));
    }
    let number = number as f32;
    if !number.is_finite() {
        return Err(mlua::Error::runtime(format!(
            "animation: {field} must be finite"
        )));
    }
    Ok(number)
}
