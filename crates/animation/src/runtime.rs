//! Fixed-capacity animation runtime: scene synchronization, fixed-tick
//! stepping, render-pose interpolation and deterministic state hash.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::blend::JointMask;
use crate::clip::{Clip, Looping, RootMotionMode};
use crate::controller::{
    AnimationCommand, AnimationInstance, ClipHandle, DEFAULT_MAX_INSTANCES, Fnv1a64, InstanceId,
    MAX_PENDING_COMMANDS, MaskHandle, RigHandle, SPEED_Q_ONE, quantize_speed,
};
use crate::error::{Error, RuntimeError};
use crate::events::{AnimationEvent, EventScratch};
use crate::math::Mat4;
use crate::rig::Rig;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneDescriptor {
    pub entity_key: u64,
    pub rig: Option<RigHandle>,
    pub clip: Option<ClipHandle>,
    pub playing: bool,
    pub looping: Option<Looping>,
    pub speed: f32,
    /// Whether the instance extracts root motion from clips that cooked with `extract`.
    pub root_motion: RootMotionMode,
    /// Deterministic entity world matrix at the start of the tick, used by `joint_world`.
    pub world: Mat4,
}

impl SceneDescriptor {
    pub fn new(entity_key: u64, rig: Option<RigHandle>, clip: Option<ClipHandle>) -> Self {
        Self {
            entity_key,
            rig,
            clip,
            playing: true,
            looping: None,
            speed: 1.0,
            root_motion: RootMotionMode::None,
            world: Mat4::IDENTITY,
        }
    }

    pub fn with_playing(mut self, playing: bool) -> Self {
        self.playing = playing;
        self
    }

    pub fn with_looping(mut self, looping: Option<Looping>) -> Self {
        self.looping = looping;
        self
    }

    pub fn with_speed(mut self, speed: f32) -> Self {
        self.speed = speed;
        self
    }

    pub fn with_root_motion(mut self, root_motion: RootMotionMode) -> Self {
        self.root_motion = root_motion;
        self
    }

    pub fn with_world(mut self, world: Mat4) -> Self {
        self.world = world;
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub created: u32,
    pub updated: u32,
    pub removed: u32,
    pub rejected: u32,
}

#[derive(Default)]
struct Slot {
    active: bool,
    generation: u32,
    seen: u64,
    entity_key: u64,
    world: Mat4,
    descriptor: Option<SceneDescriptor>,
    instance: Option<AnimationInstance>,
}

pub struct Runtime {
    rigs: Vec<Arc<Rig>>,
    clips: Vec<Arc<Clip>>,
    masks: Vec<JointMask>,
    mask_hashes: Vec<u64>,
    slots: Vec<Slot>,
    active_order: Box<[u32]>,
    active_count: usize,
    lookup_slots: Box<[u32]>,
    commands: VecDeque<AnimationCommand>,
    command_rejections: u64,
    scene_rejections: u64,
    budget_exhausted: u64,
    current_tick: u64,
    sync_epoch: u64,
    event_scratch: EventScratch,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MAX_INSTANCES)
    }

    pub fn with_capacity(max_instances: usize) -> Self {
        let max_instances = max_instances.max(1);
        let slots = (0..max_instances).map(|_| Slot::default()).collect();
        let table_size = (max_instances.saturating_mul(2))
            .next_power_of_two()
            .max(2);
        Self {
            rigs: Vec::new(),
            clips: Vec::new(),
            masks: Vec::new(),
            mask_hashes: Vec::new(),
            slots,
            active_order: vec![0u32; max_instances].into_boxed_slice(),
            active_count: 0,
            lookup_slots: vec![u32::MAX; table_size].into_boxed_slice(),
            commands: VecDeque::with_capacity(MAX_PENDING_COMMANDS),
            command_rejections: 0,
            scene_rejections: 0,
            budget_exhausted: 0,
            current_tick: 0,
            sync_epoch: 0,
            event_scratch: EventScratch::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn register_rig(&mut self, rig: Arc<Rig>) -> RigHandle {
        let handle = RigHandle(self.rigs.len() as u32);
        self.rigs.push(rig);
        handle
    }

    pub fn register_clip(&mut self, clip: Arc<Clip>) -> ClipHandle {
        let handle = ClipHandle(self.clips.len() as u32);
        self.clips.push(clip);
        handle
    }

    pub fn register_mask(&mut self, mask: JointMask) -> MaskHandle {
        let handle = MaskHandle(self.masks.len() as u32);
        let mut hash = Fnv1a64::new();
        hash.write_u32(mask.len() as u32);
        for joint in 0..mask.len() {
            hash.write_f32(mask.weight(joint));
        }
        self.mask_hashes.push(hash.finish());
        self.masks.push(mask);
        handle
    }

    pub fn rig(&self, handle: RigHandle) -> Option<&Arc<Rig>> {
        self.rigs.get(handle.0 as usize)
    }

    pub fn clip(&self, handle: ClipHandle) -> Option<&Arc<Clip>> {
        self.clips.get(handle.0 as usize)
    }

    pub fn mask(&self, handle: MaskHandle) -> Option<&JointMask> {
        self.masks.get(handle.0 as usize)
    }

    pub fn queue_command(&mut self, command: AnimationCommand) -> Result<(), RuntimeError> {
        if self.commands.len() >= MAX_PENDING_COMMANDS {
            self.command_rejections = self.command_rejections.saturating_add(1);
            return Err(RuntimeError::QueueFull);
        }
        self.commands.push_back(command);
        Ok(())
    }

    pub fn pending_commands(&self) -> usize {
        self.commands.len()
    }

    pub fn command_rejections(&self) -> u64 {
        self.command_rejections
    }

    pub fn scene_rejections(&self) -> u64 {
        self.scene_rejections
    }

    pub fn budget_exhausted(&self) -> u64 {
        self.budget_exhausted
    }

    pub fn event_name(&self, event: &AnimationEvent) -> Option<&str> {
        self.clips
            .get(event.clip.0 as usize)?
            .events()
            .get(event.event_index as usize)
            .map(|event| event.name.as_str())
    }

    fn lookup_hash(key: u64) -> usize {
        let mixed = (key ^ (key >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd);
        mixed as usize
    }

    fn lookup_clear(&mut self) {
        for slot in self.lookup_slots.iter_mut() {
            *slot = u32::MAX;
        }
    }

    fn lookup_insert(&mut self, key: u64, slot_index: u32) {
        let len = self.lookup_slots.len();
        if len == 0 {
            return;
        }
        let mask = len - 1;
        let mut pos = Self::lookup_hash(key) & mask;
        for _ in 0..len {
            let current = self.lookup_slots[pos];
            if current == u32::MAX
                || current as usize == slot_index as usize
                || self
                    .slots
                    .get(current as usize)
                    .map(|slot| slot.entity_key == key)
                    .unwrap_or(false)
            {
                self.lookup_slots[pos] = slot_index;
                return;
            }
            pos = (pos + 1) & mask;
        }
    }

    fn lookup_find(&self, key: u64) -> Option<usize> {
        let len = self.lookup_slots.len();
        if len == 0 {
            return None;
        }
        let mask = len - 1;
        let mut pos = Self::lookup_hash(key) & mask;
        for _ in 0..len {
            let current = self.lookup_slots[pos];
            if current == u32::MAX {
                return None;
            }
            let index = current as usize;
            if let Some(slot) = self.slots.get(index) {
                if slot.active && slot.entity_key == key {
                    return Some(index);
                }
            }
            pos = (pos + 1) & mask;
        }
        None
    }

    pub fn sync_scene(&mut self, descriptors: &[SceneDescriptor]) -> SyncReport {
        self.sync_epoch = self.sync_epoch.wrapping_add(1);
        self.lookup_clear();
        for index in 0..self.slots.len() {
            if self.slots[index].active {
                let key = self.slots[index].entity_key;
                self.lookup_insert(key, index as u32);
            }
        }
        let epoch = self.sync_epoch;
        let mut report = SyncReport::default();
        let mut active_count = 0usize;
        let mut scene_rejections = 0u64;
        for descriptor in descriptors {
            if !descriptor.speed.is_finite() {
                report.rejected = report.rejected.saturating_add(1);
                continue;
            }
            let Some(rig_handle) = descriptor.rig else {
                continue;
            };
            let Some(rig) = self.rigs.get(rig_handle.0 as usize).cloned() else {
                report.rejected = report.rejected.saturating_add(1);
                continue;
            };
            if let Some(idx) = self.lookup_find(descriptor.entity_key) {
                if self.slots[idx].seen == epoch {
                    report.rejected = report.rejected.saturating_add(1);
                    continue;
                }
                self.slots[idx].seen = epoch;
                self.slots[idx].world = descriptor.world;
                let changed = match self.slots[idx].descriptor {
                    Some(old) => !descriptor_eq(&old, descriptor),
                    None => true,
                };
                if changed {
                    let old = self.slots[idx].descriptor;
                    let rig_changed = old.and_then(|old| old.rig) != descriptor.rig;
                    if rig_changed {
                        let id = InstanceId {
                            index: idx as u32,
                            generation: self.slots[idx].generation,
                        };
                        let mut instance =
                            AnimationInstance::new(id, descriptor.entity_key, rig);
                        initialize_instance(
                            &self.clips,
                            &mut scene_rejections,
                            &mut instance,
                            descriptor,
                        );
                        self.slots[idx].instance = Some(instance);
                        self.slots[idx].descriptor = Some(*descriptor);
                    } else {
                        let old = old.unwrap_or(*descriptor);
                        update_instance(
                            &self.clips,
                            &mut scene_rejections,
                            &mut self.slots[idx],
                            &old,
                            descriptor,
                        );
                        self.slots[idx].descriptor = Some(*descriptor);
                    }
                    report.updated = report.updated.saturating_add(1);
                }
                if active_count < self.active_order.len() {
                    self.active_order[active_count] = idx as u32;
                    active_count += 1;
                }
            } else {
                let Some(idx) = self.slots.iter().position(|slot| !slot.active) else {
                    self.budget_exhausted = self.budget_exhausted.saturating_add(1);
                    report.rejected = report.rejected.saturating_add(1);
                    continue;
                };
                let id = {
                    let slot = &mut self.slots[idx];
                    slot.generation = slot.generation.wrapping_add(1);
                    if slot.generation == 0 {
                        slot.generation = 1;
                    }
                    slot.active = true;
                    slot.seen = epoch;
                    slot.entity_key = descriptor.entity_key;
                    slot.world = descriptor.world;
                    slot.descriptor = Some(*descriptor);
                    InstanceId {
                        index: idx as u32,
                        generation: slot.generation,
                    }
                };
                let mut instance = AnimationInstance::new(id, descriptor.entity_key, rig);
                initialize_instance(
                    &self.clips,
                    &mut scene_rejections,
                    &mut instance,
                    descriptor,
                );
                self.slots[idx].instance = Some(instance);
                self.lookup_insert(descriptor.entity_key, idx as u32);
                if active_count < self.active_order.len() {
                    self.active_order[active_count] = idx as u32;
                    active_count += 1;
                }
                report.created = report.created.saturating_add(1);
            }
        }
        for idx in 0..self.slots.len() {
            let slot = &mut self.slots[idx];
            if slot.active && slot.seen != epoch {
                slot.active = false;
                slot.instance = None;
                slot.descriptor = None;
                slot.world = Mat4::IDENTITY;
                report.removed = report.removed.saturating_add(1);
            }
        }
        self.active_count = active_count;
        self.scene_rejections = self.scene_rejections.saturating_add(scene_rejections);
        report
    }

    fn resolve_instance_slot(&self, id: InstanceId) -> Result<usize, RuntimeError> {
        let index = id.index as usize;
        let slot = self.slots.get(index).ok_or(RuntimeError::UnknownInstance)?;
        if !slot.active || slot.generation != id.generation || slot.instance.is_none() {
            return Err(RuntimeError::UnknownInstance);
        }
        Ok(index)
    }

    fn instance_rig(&self, index: usize) -> Result<Arc<Rig>, RuntimeError> {
        self.slots
            .get(index)
            .and_then(|slot| slot.instance.as_ref())
            .map(|instance| instance.rig().clone())
            .ok_or(RuntimeError::UnknownInstance)
    }

    fn resolve_clip_for_rig(
        &self,
        handle: ClipHandle,
        rig: &Rig,
    ) -> Result<(Arc<Clip>, Looping), RuntimeError> {
        let clip = self
            .clips
            .get(handle.0 as usize)
            .cloned()
            .ok_or(RuntimeError::UnknownClip)?;
        clip.check_rig(rig)
            .map_err(|_| RuntimeError::IncompatibleClip)?;
        let looping = clip.looping();
        Ok((clip, looping))
    }

    fn validate_mask(&self, mask: Option<MaskHandle>) -> Result<(), RuntimeError> {
        if let Some(mask) = mask
            && self.masks.get(mask.0 as usize).is_none()
        {
            return Err(RuntimeError::UnknownMask);
        }
        Ok(())
    }

    fn apply_command(&mut self, command: AnimationCommand) {
        if self.try_apply_command(command).is_err() {
            self.command_rejections = self.command_rejections.saturating_add(1);
        }
    }

    fn try_apply_command(&mut self, command: AnimationCommand) -> Result<(), RuntimeError> {
        let id = command.instance();
        let slot_index = self.resolve_instance_slot(id)?;
        match command {
            AnimationCommand::Play {
                clip,
                looping,
                speed,
                ..
            } => {
                let clip_handle = clip;
                let rig = self.instance_rig(slot_index)?;
                let (clip, default_looping) = self.resolve_clip_for_rig(clip, &rig)?;
                let speed_q = quantize_speed(speed)?;
                let mode = looping.unwrap_or(default_looping);
                let instance = self.instance_mut(slot_index)?;
                instance.play(clip, clip_handle, mode, speed_q);
                Ok(())
            }
            AnimationCommand::CrossFade {
                clip,
                duration_ticks,
                looping,
                speed,
                ..
            } => {
                let rig = self.instance_rig(slot_index)?;
                let clip_handle = clip;
                let (clip, default_looping) = self.resolve_clip_for_rig(clip, &rig)?;
                let speed_q = quantize_speed(speed)?;
                let mode = looping.unwrap_or(default_looping);
                let instance = self.instance_mut(slot_index)?;
                instance.cross_fade(clip, clip_handle, duration_ticks, mode, speed_q)
            }
            AnimationCommand::Stop { .. } => {
                let instance = self.instance_mut(slot_index)?;
                instance.stop();
                Ok(())
            }
            AnimationCommand::Pause { paused, .. } => {
                let instance = self.instance_mut(slot_index)?;
                instance.set_paused(paused);
                Ok(())
            }
            AnimationCommand::SetSpeed { speed, .. } => {
                let speed_q = quantize_speed(speed)?;
                let instance = self.instance_mut(slot_index)?;
                instance.set_speed_q(speed_q)
            }
            AnimationCommand::SetWeight { layer, weight, .. } => {
                let instance = self.instance_mut(slot_index)?;
                instance.set_weight(layer, weight)
            }
            AnimationCommand::AddAdditive {
                clip,
                weight,
                mask,
                looping,
                speed,
                tag,
                ..
            } => {
                let clip_handle = clip;
                let rig = self.instance_rig(slot_index)?;
                let (clip, default_looping) = self.resolve_clip_for_rig(clip, &rig)?;
                self.validate_mask(mask)?;
                let speed_q = quantize_speed(speed)?;
                let mode = looping.unwrap_or(default_looping);
                let instance = self.instance_mut(slot_index)?;
                instance.add_additive(clip, clip_handle, weight, mask, mode, speed_q, tag)
            }
            AnimationCommand::ClearAdditive { slot, .. } => {
                let instance = self.instance_mut(slot_index)?;
                instance.clear_additive(slot)
            }
            AnimationCommand::ClearTaggedAdditive { tag, .. } => {
                let instance = self.instance_mut(slot_index)?;
                instance.clear_tagged_additive(tag)
            }
            AnimationCommand::SetIkGoal { goal, .. } => {
                let instance = self.instance_mut(slot_index)?;
                instance.set_ik_goal(goal)
            }
            AnimationCommand::ClearIkGoal { joint, .. } => {
                let instance = self.instance_mut(slot_index)?;
                instance.clear_ik_goal(joint);
                Ok(())
            }
            AnimationCommand::SetLayerMask { layer, mask, .. } => {
                self.validate_mask(mask)?;
                let instance = self.instance_mut(slot_index)?;
                instance.set_layer_mask(layer, mask)
            }
        }
    }

    fn instance_mut(&mut self, index: usize) -> Result<&mut AnimationInstance, RuntimeError> {
        self.slots
            .get_mut(index)
            .and_then(|slot| slot.instance.as_mut())
            .ok_or(RuntimeError::UnknownInstance)
    }

    pub fn step_tick(&mut self, tick: u64) -> Result<(), Error> {
        self.step_tick_with_plan(tick, 1, false)
    }

    fn begin_tick(&mut self, tick: u64) {
        self.current_tick = tick;
        let pending = self.commands.len();
        for _ in 0..pending {
            if let Some(command) = self.commands.pop_front() {
                self.apply_command(command);
            }
        }
    }

    fn step_positions(&mut self, start: usize, end: usize, reverse: bool) -> Result<(), Error> {
        let Self {
            slots,
            masks,
            event_scratch,
            active_order,
            ..
        } = self;
        if reverse {
            for position in (start..end).rev() {
                let Some(&slot_index) = active_order.get(position) else {
                    continue;
                };
                if let Some(instance) = slots
                    .get_mut(slot_index as usize)
                    .and_then(|slot| slot.instance.as_mut())
                {
                    instance.step_tick(masks, event_scratch)?;
                }
            }
        } else {
            for position in start..end {
                let Some(&slot_index) = active_order.get(position) else {
                    continue;
                };
                if let Some(instance) = slots
                    .get_mut(slot_index as usize)
                    .and_then(|slot| slot.instance.as_mut())
                {
                    instance.step_tick(masks, event_scratch)?;
                }
            }
        }
        Ok(())
    }

    fn record_tick_plots(&self) {
        let count = self.active_count.min(self.active_order.len());
        let mut joints_sampled = 0usize;
        let mut crossfades = 0usize;
        let mut events_emitted = 0usize;
        for position in 0..count {
            let Some(&slot_index) = self.active_order.get(position) else {
                continue;
            };
            let Some(instance) = self
                .slots
                .get(slot_index as usize)
                .and_then(|slot| slot.instance.as_ref())
            else {
                continue;
            };
            joints_sampled = joints_sampled.saturating_add(instance.sampled_joint_count());
            crossfades = crossfades.saturating_add(instance.active_crossfade_count());
            events_emitted = events_emitted.saturating_add(instance.events().len());
        }
        profile::plot_anim_active(count as f64);
        profile::plot_anim_joints_sampled(joints_sampled as f64);
        profile::plot_anim_crossfades(crossfades as f64);
        profile::plot_anim_events_emitted(events_emitted as f64);
    }

    pub fn step_tick_with_plan(
        &mut self,
        tick: u64,
        max_shards: usize,
        reverse: bool,
    ) -> Result<(), Error> {
        let _span = profile::span!("anim.tick", profile::COLOR_ANIMATION);
        self.begin_tick(tick);
        let count = self.active_count.min(self.active_order.len());
        let shard_count = max_shards.max(1).min(count.max(1));
        let base = count / shard_count;
        let remainder = count % shard_count;
        for shard_step in 0..shard_count {
            let shard = if reverse {
                shard_count - 1 - shard_step
            } else {
                shard_step
            };
            let start = shard * base + shard.min(remainder);
            let len = base + usize::from(shard < remainder);
            self.step_positions(start, start + len, reverse)?;
        }
        self.record_tick_plots();
        Ok(())
    }

    /// Advances the tick with an explicit shard execution order. `shard_order` holds
    /// shard indices in `0..shard_count`; a permutation steps every instance exactly once,
    /// and out-of-range indices are ignored. Used by determinism tests and a future job
    /// system; there are no threads inside the runtime.
    pub fn step_tick_with_order(
        &mut self,
        tick: u64,
        max_shards: usize,
        shard_order: &[usize],
    ) -> Result<(), Error> {
        let _span = profile::span!("anim.tick", profile::COLOR_ANIMATION);
        self.begin_tick(tick);
        let count = self.active_count.min(self.active_order.len());
        let shard_count = max_shards.max(1).min(count.max(1));
        let base = count / shard_count;
        let remainder = count % shard_count;
        for &shard in shard_order {
            if shard >= shard_count {
                continue;
            }
            let start = shard * base + shard.min(remainder);
            let len = base + usize::from(shard < remainder);
            self.step_positions(start, start + len, false)?;
        }
        self.record_tick_plots();
        Ok(())
    }

    /// Jumps an entity's active layers to `position_units` and resamples their poses.
    /// Used by the editor timeline preview; not part of the fixed simulation tick.
    pub fn seek_entity(&mut self, entity_key: u64, position_units: i64) -> Result<(), Error> {
        let index = self
            .lookup_find(entity_key)
            .ok_or(RuntimeError::UnknownInstance)?;
        let Self { slots, masks, .. } = self;
        let Some(instance) = slots
            .get_mut(index)
            .filter(|slot| slot.active)
            .and_then(|slot| slot.instance.as_mut())
        else {
            return Err(RuntimeError::UnknownInstance.into());
        };
        instance.seek_position(position_units, masks)
    }

    pub fn prepare_render(&mut self, alpha: f32) {
        let _span = profile::span!("anim.prepare_render", profile::COLOR_ANIMATION);
        let count = self.active_count.min(self.active_order.len());
        let mut palette_joints = 0usize;
        for position in 0..count {
            let Some(&slot_index) = self.active_order.get(position) else {
                continue;
            };
            if let Some(instance) = self
                .slots
                .get_mut(slot_index as usize)
                .and_then(|slot| slot.instance.as_mut())
            {
                instance.prepare_render(alpha);
                palette_joints = palette_joints.saturating_add(instance.joint_count());
            }
        }
        profile::plot_anim_palette_joints(palette_joints as f64);
    }

    pub fn state_hash(&self) -> u64 {
        let mut hash = Fnv1a64::new();
        hash.write_u64(self.current_tick);
        hash.write_u64(self.command_rejections);
        hash.write_u64(self.scene_rejections);
        hash.write_u64(self.budget_exhausted);
        hash.write_u32(self.masks.len() as u32);
        for mask_hash in &self.mask_hashes {
            hash.write_u64(*mask_hash);
        }
        let count = self.active_count.min(self.active_order.len());
        hash.write_u32(count as u32);
        for position in 0..count {
            let Some(&slot_index) = self.active_order.get(position) else {
                continue;
            };
            if let Some(instance) = self
                .slots
                .get(slot_index as usize)
                .and_then(|slot| slot.instance.as_ref())
            {
                instance.hash_state(&mut hash);
            }
        }
        hash.finish()
    }

    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            slot.active = false;
            slot.seen = 0;
            slot.entity_key = 0;
            slot.world = Mat4::IDENTITY;
            slot.descriptor = None;
            slot.instance = None;
        }
        self.active_count = 0;
        self.lookup_clear();
        self.commands.clear();
        self.command_rejections = 0;
        self.scene_rejections = 0;
        self.budget_exhausted = 0;
        self.current_tick = 0;
        self.sync_epoch = 0;
    }

    pub fn active_count(&self) -> usize {
        self.active_count
    }

    pub fn active_instance_id(&self, position: usize) -> Option<InstanceId> {
        if position >= self.active_count {
            return None;
        }
        let slot_index = *self.active_order.get(position)? as usize;
        self.slots
            .get(slot_index)
            .filter(|slot| slot.active)
            .and_then(|slot| slot.instance.as_ref())
            .map(AnimationInstance::id)
    }

    pub fn instance(&self, id: InstanceId) -> Option<&AnimationInstance> {
        let index = self.resolve_instance_slot(id).ok()?;
        self.slots.get(index).and_then(|slot| slot.instance.as_ref())
    }

    pub fn instance_id_for_entity(&self, entity_key: u64) -> Option<InstanceId> {
        let index = self.lookup_find(entity_key)?;
        let slot = self.slots.get(index)?;
        if !slot.active {
            return None;
        }
        slot.instance.as_ref().map(AnimationInstance::id)
    }

    pub fn instance_for_entity(&self, entity_key: u64) -> Option<&AnimationInstance> {
        let index = self.lookup_find(entity_key)?;
        let slot = self.slots.get(index)?;
        if !slot.active {
            return None;
        }
        slot.instance.as_ref()
    }

    pub fn entity_world(&self, entity_key: u64) -> Option<Mat4> {
        let index = self.lookup_find(entity_key)?;
        let slot = self.slots.get(index)?;
        slot.active.then_some(slot.world)
    }
}

fn descriptor_eq(a: &SceneDescriptor, b: &SceneDescriptor) -> bool {
    a.entity_key == b.entity_key
        && a.rig == b.rig
        && a.clip == b.clip
        && a.playing == b.playing
        && a.looping == b.looping
        && a.root_motion == b.root_motion
        && (a.speed == b.speed || (a.speed.is_nan() && b.speed.is_nan()))
}

fn initialize_instance(
    clips: &[Arc<Clip>],
    scene_rejections: &mut u64,
    instance: &mut AnimationInstance,
    descriptor: &SceneDescriptor,
) {
    let speed_q = quantize_speed(descriptor.speed).unwrap_or(SPEED_Q_ONE);
    let mut started = false;
    if let Some(handle) = descriptor.clip {
        match clips.get(handle.0 as usize) {
            Some(clip) if clip.check_rig(instance.rig()).is_ok() => {
                let looping = descriptor.looping.unwrap_or_else(|| clip.looping());
                instance.play(clip.clone(), handle, looping, speed_q);
                started = true;
            }
            _ => {
                *scene_rejections = scene_rejections.saturating_add(1);
            }
        }
    }
    if !started {
        instance.clear_all();
    }
    instance.set_root_motion_enabled(descriptor.root_motion == RootMotionMode::Extract);
    instance.set_paused(!descriptor.playing);
}

fn update_instance(
    clips: &[Arc<Clip>],
    scene_rejections: &mut u64,
    slot: &mut Slot,
    old: &SceneDescriptor,
    new: &SceneDescriptor,
) {
    let Some(instance) = slot.instance.as_mut() else {
        return;
    };
    if old.clip != new.clip {
        initialize_instance(clips, scene_rejections, instance, new);
        return;
    }
    if old.playing != new.playing {
        instance.set_paused(!new.playing);
    }
    if old.looping != new.looping {
        instance.apply_descriptor_looping(new.looping);
    }
    if old.root_motion != new.root_motion {
        instance.set_root_motion_enabled(new.root_motion == RootMotionMode::Extract);
    }
    if old.speed != new.speed
        && let Ok(speed_q) = quantize_speed(new.speed)
    {
        let _ = instance.set_speed_q(speed_q);
    }
}
