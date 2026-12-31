//! Animation instances, playback state, layer stack and copyable commands.

use std::sync::Arc;

use crate::blend::{BlendContext, JointMask, WeightedLayer};
use crate::clip::{Clip, Looping};
use crate::error::{Error, RuntimeError};
use crate::events::{AnimationEvent, EventScratch, MAX_EVENTS_PER_TICK};
use crate::ik::{IkConstraint, apply_ik_constraint};
use crate::math::{
    Mat4, Quat, Transform, Vec3, lerp_vec3_finite, nlerp_quat_finite,
};
use crate::motion::MotionBlending;
use crate::pose::{Pose, PosePair};
use crate::rig::Rig;
use crate::root_motion::{RootMotionDelta, clip_root_motion_delta};
use crate::sampler::SamplingCache;

pub const MAX_NORMAL_LAYERS: usize = 4;
pub const MAX_ADDITIVE_LAYERS: usize = 4;
pub const MAX_TOTAL_LAYERS: usize = MAX_NORMAL_LAYERS + MAX_ADDITIVE_LAYERS;
pub const MAX_IK_GOALS: usize = 8;
pub const MAX_SPEED: f32 = 16.0;
pub const SPEED_Q_ONE: i32 = 65_536;
pub const MAX_PENDING_COMMANDS: usize = 1024;
pub const DEFAULT_MAX_INSTANCES: usize = 4096;

const SPEED_RANGE_Q: i32 = 16 * SPEED_Q_ONE;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct InstanceId {
    pub index: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RigHandle(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ClipHandle(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct MaskHandle(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerRef {
    Normal(u8),
    Additive(u8),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RootMotionHook {
    pub enabled: bool,
    pub delta: RootMotionDelta,
}

impl Default for RootMotionHook {
    fn default() -> Self {
        Self {
            enabled: false,
            delta: RootMotionDelta::IDENTITY,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationCommand {
    Play {
        instance: InstanceId,
        clip: ClipHandle,
        looping: Option<Looping>,
        speed: f32,
    },
    CrossFade {
        instance: InstanceId,
        clip: ClipHandle,
        duration_ticks: u32,
        looping: Option<Looping>,
        speed: f32,
    },
    Stop {
        instance: InstanceId,
    },
    Pause {
        instance: InstanceId,
        paused: bool,
    },
    SetSpeed {
        instance: InstanceId,
        speed: f32,
    },
    SetWeight {
        instance: InstanceId,
        layer: LayerRef,
        weight: f32,
    },
    AddAdditive {
        instance: InstanceId,
        clip: ClipHandle,
        weight: f32,
        mask: Option<MaskHandle>,
        looping: Option<Looping>,
        speed: f32,
        /// Script-facing layer tag; `0` means unmanaged by a layer handle.
        tag: u64,
    },
    ClearAdditive {
        instance: InstanceId,
        slot: Option<u8>,
    },
    ClearTaggedAdditive {
        instance: InstanceId,
        tag: u64,
    },
    SetIkGoal {
        instance: InstanceId,
        goal: IkConstraint,
    },
    ClearIkGoal {
        instance: InstanceId,
        joint: u16,
    },
    SetLayerMask {
        instance: InstanceId,
        layer: LayerRef,
        mask: Option<MaskHandle>,
    },
}

impl AnimationCommand {
    pub fn play(instance: InstanceId, clip: ClipHandle) -> Self {
        Self::Play {
            instance,
            clip,
            looping: None,
            speed: 1.0,
        }
    }

    pub fn cross_fade(instance: InstanceId, clip: ClipHandle, duration_ticks: u32) -> Self {
        Self::CrossFade {
            instance,
            clip,
            duration_ticks,
            looping: None,
            speed: 1.0,
        }
    }

    pub fn stop(instance: InstanceId) -> Self {
        Self::Stop { instance }
    }

    pub fn pause(instance: InstanceId, paused: bool) -> Self {
        Self::Pause { instance, paused }
    }

    pub fn set_speed(instance: InstanceId, speed: f32) -> Self {
        Self::SetSpeed { instance, speed }
    }

    pub fn set_weight(instance: InstanceId, layer: LayerRef, weight: f32) -> Self {
        Self::SetWeight {
            instance,
            layer,
            weight,
        }
    }

    pub fn add_additive(
        instance: InstanceId,
        clip: ClipHandle,
        weight: f32,
        mask: Option<MaskHandle>,
    ) -> Self {
        Self::AddAdditive {
            instance,
            clip,
            weight,
            mask,
            looping: None,
            speed: 1.0,
            tag: 0,
        }
    }

    pub fn clear_additive(instance: InstanceId, slot: Option<u8>) -> Self {
        Self::ClearAdditive { instance, slot }
    }

    pub fn clear_tagged_additive(instance: InstanceId, tag: u64) -> Self {
        Self::ClearTaggedAdditive { instance, tag }
    }

    pub fn set_layer_mask(
        instance: InstanceId,
        layer: LayerRef,
        mask: Option<MaskHandle>,
    ) -> Self {
        Self::SetLayerMask {
            instance,
            layer,
            mask,
        }
    }

    pub fn instance(&self) -> InstanceId {
        match self {
            Self::Play { instance, .. }
            | Self::CrossFade { instance, .. }
            | Self::Stop { instance }
            | Self::Pause { instance, .. }
            | Self::SetSpeed { instance, .. }
            | Self::SetWeight { instance, .. }
            | Self::AddAdditive { instance, .. }
            | Self::ClearAdditive { instance, .. }
            | Self::ClearTaggedAdditive { instance, .. }
            | Self::SetIkGoal { instance, .. }
            | Self::ClearIkGoal { instance, .. }
            | Self::SetLayerMask { instance, .. } => *instance,
        }
    }
}

pub fn quantize_speed(speed: f32) -> Result<i32, RuntimeError> {
    if !speed.is_finite() {
        return Err(RuntimeError::NonFinite("speed".to_string()));
    }
    let clamped = speed.clamp(-MAX_SPEED, MAX_SPEED);
    Ok((clamped * SPEED_Q_ONE as f32).round_ties_even() as i32)
}

fn round_div_64(acc: i64) -> i64 {
    if acc >= 0 {
        (acc + 32) / 64
    } else {
        -((-acc + 32) / 64)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlaybackAdvance {
    pub old_position: i64,
    pub new_position: i64,
    pub delta_units: i64,
    pub phase_units: u32,
    pub finished: bool,
    pub once_reached_end: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Playback {
    duration_units: u32,
    looping: Looping,
    position: i64,
    speed_q: i32,
    speed_frac_q: i32,
    finished: bool,
}

impl Playback {
    pub fn new(duration_units: u32, looping: Looping) -> Self {
        Self {
            duration_units: duration_units.max(1),
            looping,
            position: 0,
            speed_q: SPEED_Q_ONE,
            speed_frac_q: 0,
            finished: false,
        }
    }

    pub fn duration_units(&self) -> u32 {
        self.duration_units
    }

    pub fn looping(&self) -> Looping {
        self.looping
    }

    pub fn set_looping(&mut self, looping: Looping) {
        self.looping = looping;
        if looping != Looping::Once {
            self.finished = false;
        }
    }

    pub fn position(&self) -> i64 {
        self.position
    }

    pub fn phase_units(&self) -> u32 {
        phase_for(self.position, self.duration_units, self.looping)
    }

    pub fn speed_q(&self) -> i32 {
        self.speed_q
    }

    pub fn speed_frac_q(&self) -> i32 {
        self.speed_frac_q
    }

    pub fn speed(&self) -> f32 {
        self.speed_q as f32 / SPEED_Q_ONE as f32
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    pub fn direction(&self) -> i32 {
        if self.speed_q > 0 {
            1
        } else if self.speed_q < 0 {
            -1
        } else {
            0
        }
    }

    pub fn set_speed(&mut self, speed: f32) -> Result<(), RuntimeError> {
        let speed_q = quantize_speed(speed)?;
        self.set_speed_q(speed_q)
    }

    pub fn set_speed_q(&mut self, speed_q: i32) -> Result<(), RuntimeError> {
        if !(-SPEED_RANGE_Q..=SPEED_RANGE_Q).contains(&speed_q) {
            return Err(RuntimeError::InvalidInput(format!(
                "speed_q {speed_q} is outside [-{SPEED_RANGE_Q}, {SPEED_RANGE_Q}]"
            )));
        }
        self.speed_q = speed_q;
        self.speed_frac_q = 0;
        Ok(())
    }

    pub fn restart(&mut self) {
        self.position = 0;
        self.speed_frac_q = 0;
        self.finished = false;
    }

    /// Direct playback jump used by editor preview scrubbing; does not change speed or looping.
    pub fn seek_units(&mut self, units: i64) {
        let duration = i64::from(self.duration_units);
        self.position = match self.looping {
            Looping::Once => units.clamp(0, duration),
            Looping::Loop | Looping::PingPong => units,
        };
        self.speed_frac_q = 0;
        self.finished = false;
    }

    pub fn advance_tick(&mut self) -> PlaybackAdvance {
        let old_position = self.position;
        let duration = self.duration_units as i64;
        let delta_units = if self.finished && self.looping == Looping::Once {
            0
        } else {
            let acc = i64::from(self.speed_frac_q) + i64::from(self.speed_q);
            let delta = round_div_64(acc);
            self.speed_frac_q = (acc - delta * 64) as i32;
            delta
        };
        let mut once_reached_end = false;
        match self.looping {
            Looping::Once => {
                if delta_units > 0 {
                    let target = old_position.saturating_add(delta_units);
                    if target >= duration {
                        once_reached_end = old_position < duration;
                        self.position = duration;
                        self.finished = true;
                    } else {
                        self.position = target;
                    }
                } else if delta_units < 0 {
                    let target = old_position.saturating_add(delta_units);
                    if target <= 0 {
                        self.position = 0;
                        self.finished = true;
                    } else {
                        self.position = target;
                    }
                }
            }
            Looping::Loop | Looping::PingPong => {
                self.position = old_position.saturating_add(delta_units);
            }
        }
        let phase_units = phase_for(self.position, self.duration_units, self.looping);
        PlaybackAdvance {
            old_position,
            new_position: self.position,
            delta_units,
            phase_units,
            finished: self.finished,
            once_reached_end,
        }
    }
}

pub fn phase_for(position: i64, duration_units: u32, looping: Looping) -> u32 {
    let duration = duration_units.max(1) as i64;
    match looping {
        Looping::Once => position.clamp(0, duration) as u32,
        Looping::Loop => position.rem_euclid(duration) as u32,
        Looping::PingPong => {
            let period = 2 * duration;
            let p = position.rem_euclid(period);
            let phase = if p <= duration { p } else { period - p };
            phase as u32
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Fade {
    from: f32,
    to: f32,
    elapsed: u32,
    duration: u32,
}

impl Fade {
    fn advance(&mut self) {
        if self.elapsed < self.duration {
            self.elapsed += 1;
        }
    }

    fn weight(&self) -> f32 {
        if self.duration == 0 {
            return self.to;
        }
        let u = (self.elapsed as f32) / (self.duration as f32);
        let u = u.clamp(0.0, 1.0);
        self.from + (self.to - self.from) * u
    }

    fn done(&self) -> bool {
        self.elapsed >= self.duration
    }
}

struct Layer {
    active: bool,
    clip: Option<Arc<Clip>>,
    clip_handle: ClipHandle,
    playback: Playback,
    weight: f32,
    fade: Option<Fade>,
    mask: Option<MaskHandle>,
    tag: u64,
    sampling: SamplingCache,
    pose: Pose,
}

impl Layer {
    fn new(joint_count: usize) -> Self {
        let mut sampling = SamplingCache::new();
        sampling.configure_joint_count(joint_count);
        Self {
            active: false,
            clip: None,
            clip_handle: ClipHandle(0),
            playback: Playback::new(1, Looping::Once),
            weight: 0.0,
            fade: None,
            mask: None,
            tag: 0,
            sampling,
            pose: Pose::new(joint_count),
        }
    }

    fn clear(&mut self) {
        self.active = false;
        self.clip = None;
        self.clip_handle = ClipHandle(0);
        self.playback = Playback::new(1, Looping::Once);
        self.weight = 0.0;
        self.fade = None;
        self.mask = None;
        self.tag = 0;
    }

    fn start(
        &mut self,
        clip: Arc<Clip>,
        clip_handle: ClipHandle,
        looping: Looping,
        speed_q: i32,
        weight: f32,
        fade: Option<Fade>,
    ) {
        let duration = clip.duration_units();
        self.active = true;
        self.clip = Some(clip);
        self.clip_handle = clip_handle;
        self.playback = Playback::new(duration, looping);
        self.playback.speed_q = speed_q;
        self.playback.speed_frac_q = 0;
        self.weight = weight;
        self.fade = fade;
        self.mask = None;
        self.tag = 0;
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LayerView<'a> {
    pub slot: u8,
    pub clip: ClipHandle,
    pub playback: &'a Playback,
    pub weight: f32,
    pub mask: Option<MaskHandle>,
}

pub struct AnimationInstance {
    id: InstanceId,
    entity_key: u64,
    rig: Arc<Rig>,
    pair: PosePair,
    render: Pose,
    models: Vec<Mat4>,
    render_models: Vec<Mat4>,
    render_palette: crate::skin::SkinPalette,
    blend: BlendContext,
    normal_layers: [Layer; MAX_NORMAL_LAYERS],
    additive_layers: [Layer; MAX_ADDITIVE_LAYERS],
    paused: bool,
    stopped: bool,
    events: [AnimationEvent; MAX_EVENTS_PER_TICK],
    event_count: u16,
    events_dropped: u64,
    ik_goals: [Option<IkConstraint>; MAX_IK_GOALS],
    root_motion: RootMotionHook,
}

impl AnimationInstance {
    pub(crate) fn new(id: InstanceId, entity_key: u64, rig: Arc<Rig>) -> Self {
        let joint_count = rig.joint_count();
        let events = [AnimationEvent::EMPTY; MAX_EVENTS_PER_TICK];
        let rest_models = rig.rest_model_matrices();
        let render_palette = crate::skin::SkinPalette::from_rig(&rig);
        Self {
            id,
            entity_key,
            pair: PosePair::from_rest(&rig),
            render: Pose::from_rest(&rig),
            models: rest_models.clone(),
            render_models: rest_models,
            render_palette,
            blend: BlendContext::from_rig(&rig),
            normal_layers: std::array::from_fn(|_| Layer::new(joint_count)),
            additive_layers: std::array::from_fn(|_| Layer::new(joint_count)),
            rig,
            paused: false,
            stopped: false,
            events,
            event_count: 0,
            events_dropped: 0,
            ik_goals: [None; MAX_IK_GOALS],
            root_motion: RootMotionHook::default(),
        }
    }

    pub fn id(&self) -> InstanceId {
        self.id
    }

    pub fn entity_key(&self) -> u64 {
        self.entity_key
    }

    pub fn rig(&self) -> &Arc<Rig> {
        &self.rig
    }

    pub fn joint_count(&self) -> usize {
        self.rig.joint_count()
    }

    pub fn local_pose(&self) -> &Pose {
        &self.pair.curr
    }

    pub fn previous_pose(&self) -> &Pose {
        &self.pair.prev
    }

    pub fn render_pose(&self) -> &Pose {
        &self.render
    }

    pub fn model_matrix(&self, joint: usize) -> Option<Mat4> {
        self.models.get(joint).copied()
    }

    pub fn render_model_matrix(&self, joint: usize) -> Option<Mat4> {
        self.render_models.get(joint).copied()
    }

    pub fn render_palette(&self) -> &crate::skin::SkinPalette {
        &self.render_palette
    }

    /// Heap bytes retained by this instance's pose, cache, blend and palette buffers.
    pub fn retained_bytes(&self) -> usize {
        let layer_bytes: usize = self
            .normal_layers
            .iter()
            .chain(self.additive_layers.iter())
            .map(|layer| layer.pose.retained_bytes() + layer.sampling.retained_bytes())
            .sum();
        std::mem::size_of::<Self>()
            + self.pair.prev.retained_bytes()
            + self.pair.curr.retained_bytes()
            + self.render.retained_bytes()
            + self.models.capacity() * std::mem::size_of::<Mat4>()
            + self.render_models.capacity() * std::mem::size_of::<Mat4>()
            + self.render_palette.retained_bytes()
            + self.blend.retained_bytes()
            + layer_bytes
    }

    pub fn is_finished(&self) -> bool {
        if self.stopped {
            return true;
        }
        for layer in &self.normal_layers {
            if !layer.active || layer.clip.is_none() {
                continue;
            }
            if !layer.playback.finished() {
                return false;
            }
        }
        true
    }

    pub fn events(&self) -> &[AnimationEvent] {
        self.events
            .get(..self.event_count as usize)
            .unwrap_or(&[])
    }

    pub fn events_dropped(&self) -> u64 {
        self.events_dropped
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    pub fn ik_goals(&self) -> &[Option<IkConstraint>; MAX_IK_GOALS] {
        &self.ik_goals
    }

    pub fn ik_constraints(&self) -> &[Option<IkConstraint>; MAX_IK_GOALS] {
        &self.ik_goals
    }

    pub fn root_motion(&self) -> RootMotionHook {
        self.root_motion
    }

    pub fn root_motion_delta(&self) -> RootMotionDelta {
        self.root_motion.delta
    }

    pub(crate) fn set_root_motion_enabled(&mut self, enabled: bool) {
        self.root_motion.enabled = enabled;
        if !enabled {
            self.root_motion.delta = RootMotionDelta::IDENTITY;
        }
    }

    pub fn normal_layer(&self, slot: usize) -> Option<LayerView<'_>> {
        let layer = self.normal_layers.get(slot)?;
        if !layer.active {
            return None;
        }
        Some(LayerView {
            slot: slot as u8,
            clip: layer.clip_handle,
            playback: &layer.playback,
            weight: layer.weight,
            mask: layer.mask,
        })
    }

    pub fn additive_layer(&self, slot: usize) -> Option<LayerView<'_>> {
        let layer = self.additive_layers.get(slot)?;
        if !layer.active {
            return None;
        }
        Some(LayerView {
            slot: (MAX_NORMAL_LAYERS + slot) as u8,
            clip: layer.clip_handle,
            playback: &layer.playback,
            weight: layer.weight,
            mask: layer.mask,
        })
    }

    pub fn active_normal_layers(&self) -> usize {
        self.normal_layers.iter().filter(|layer| layer.active).count()
    }

    pub fn active_additive_layers(&self) -> usize {
        self.additive_layers
            .iter()
            .filter(|layer| layer.active)
            .count()
    }

    /// Sum of joints sampled across all active layers on the last tick (for profiling).
    pub fn sampled_joint_count(&self) -> usize {
        let layers = self
            .normal_layers
            .iter()
            .chain(self.additive_layers.iter())
            .filter(|layer| layer.active && layer.clip.is_some())
            .count();
        layers.saturating_mul(self.joint_count())
    }

    /// Number of active normal layers currently cross-fading (for profiling).
    pub fn active_crossfade_count(&self) -> usize {
        self.normal_layers
            .iter()
            .filter(|layer| layer.active && layer.fade.is_some())
            .count()
    }

    fn clear_layers(&mut self) {
        for layer in &mut self.normal_layers {
            layer.clear();
        }
        for layer in &mut self.additive_layers {
            layer.clear();
        }
    }

    pub(crate) fn clear_all(&mut self) {
        self.clear_layers();
        self.ik_goals = [None; MAX_IK_GOALS];
        self.root_motion.delta = RootMotionDelta::IDENTITY;
        self.event_count = 0;
        self.stopped = true;
    }

    pub(crate) fn play(
        &mut self,
        clip: Arc<Clip>,
        clip_handle: ClipHandle,
        looping: Looping,
        speed_q: i32,
    ) {
        self.clear_layers();
        self.ik_goals = [None; MAX_IK_GOALS];
        self.paused = false;
        self.stopped = false;
        self.normal_layers[0].start(clip, clip_handle, looping, speed_q, 1.0, None);
    }

    pub(crate) fn cross_fade(
        &mut self,
        clip: Arc<Clip>,
        clip_handle: ClipHandle,
        duration_ticks: u32,
        looping: Looping,
        speed_q: i32,
    ) -> Result<(), RuntimeError> {
        if duration_ticks == 0 {
            self.clear_layers();
            self.stopped = false;
            self.normal_layers[0].start(clip, clip_handle, looping, speed_q, 1.0, None);
            return Ok(());
        }
        let free = self
            .normal_layers
            .iter()
            .position(|layer| !layer.active || layer.clip.is_none())
            .ok_or(RuntimeError::NoLayerSlot)?;
        for layer in &mut self.normal_layers {
            if layer.active && layer.clip.is_some() {
                let from = layer.weight;
                layer.fade = Some(Fade {
                    from,
                    to: 0.0,
                    elapsed: 0,
                    duration: duration_ticks,
                });
            }
        }
        self.paused = false;
        self.stopped = false;
        self.normal_layers[free].start(
            clip,
            clip_handle,
            looping,
            speed_q,
            0.0,
            Some(Fade {
                from: 0.0,
                to: 1.0,
                elapsed: 0,
                duration: duration_ticks,
            }),
        );
        Ok(())
    }

    pub(crate) fn stop(&mut self) {
        self.clear_layers();
        self.ik_goals = [None; MAX_IK_GOALS];
        self.root_motion.delta = RootMotionDelta::IDENTITY;
        self.paused = false;
        self.stopped = true;
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub(crate) fn set_speed_q(&mut self, speed_q: i32) -> Result<(), RuntimeError> {
        for layer in &mut self.normal_layers {
            if layer.active {
                layer.playback.set_speed_q(speed_q)?;
            }
        }
        for layer in &mut self.additive_layers {
            if layer.active {
                layer.playback.set_speed_q(speed_q)?;
            }
        }
        Ok(())
    }

    fn layer_mut(&mut self, layer: LayerRef) -> Option<&mut Layer> {
        match layer {
            LayerRef::Normal(index) => self.normal_layers.get_mut(index as usize),
            LayerRef::Additive(index) => self.additive_layers.get_mut(index as usize),
        }
    }

    pub(crate) fn set_weight(&mut self, layer: LayerRef, weight: f32) -> Result<(), RuntimeError> {
        if !weight.is_finite() {
            return Err(RuntimeError::NonFinite("layer weight".to_string()));
        }
        if let LayerRef::Additive(_) = layer
            && !(-4.0..=4.0).contains(&weight)
        {
            return Err(RuntimeError::InvalidInput(format!(
                "additive weight {weight} is outside [-4, 4]"
            )));
        }
        let target = self.layer_mut(layer).ok_or(RuntimeError::NoLayerSlot)?;
        if !target.active {
            return Err(RuntimeError::NoLayerSlot);
        }
        target.weight = weight;
        target.fade = None;
        Ok(())
    }

    pub(crate) fn add_additive(
        &mut self,
        clip: Arc<Clip>,
        clip_handle: ClipHandle,
        weight: f32,
        mask: Option<MaskHandle>,
        looping: Looping,
        speed_q: i32,
        tag: u64,
    ) -> Result<(), RuntimeError> {
        if !weight.is_finite() {
            return Err(RuntimeError::NonFinite("additive weight".to_string()));
        }
        if !(-4.0..=4.0).contains(&weight) {
            return Err(RuntimeError::InvalidInput(format!(
                "additive weight {weight} is outside [-4, 4]"
            )));
        }
        let free = self
            .additive_layers
            .iter()
            .position(|layer| !layer.active || layer.clip.is_none())
            .ok_or(RuntimeError::NoLayerSlot)?;
        self.additive_layers[free].start(clip, clip_handle, looping, speed_q, weight, None);
        self.additive_layers[free].mask = mask;
        self.additive_layers[free].tag = tag;
        Ok(())
    }

    pub(crate) fn clear_tagged_additive(&mut self, tag: u64) -> Result<(), RuntimeError> {
        if tag == 0 {
            return Ok(());
        }
        for layer in &mut self.additive_layers {
            if layer.active && layer.tag == tag {
                layer.clear();
            }
        }
        Ok(())
    }

    pub(crate) fn clear_additive(&mut self, slot: Option<u8>) -> Result<(), RuntimeError> {
        match slot {
            Some(index) => {
                let target = self
                    .additive_layers
                    .get_mut(index as usize)
                    .ok_or(RuntimeError::NoLayerSlot)?;
                target.clear();
                Ok(())
            }
            None => {
                for layer in &mut self.additive_layers {
                    layer.clear();
                }
                Ok(())
            }
        }
    }

    pub(crate) fn set_layer_mask(
        &mut self,
        layer: LayerRef,
        mask: Option<MaskHandle>,
    ) -> Result<(), RuntimeError> {
        let target = self.layer_mut(layer).ok_or(RuntimeError::NoLayerSlot)?;
        if !target.active {
            return Err(RuntimeError::NoLayerSlot);
        }
        target.mask = mask;
        Ok(())
    }

    pub(crate) fn set_ik_goal(&mut self, goal: IkConstraint) -> Result<(), RuntimeError> {
        if !goal.is_finite() {
            return Err(RuntimeError::NonFinite("ik goal".to_string()));
        }
        let clamped = goal.clamped();
        clamped.validate(&self.rig)?;
        let key = clamped.joint();
        let mut count = 0usize;
        for existing in &mut self.ik_goals {
            if let Some(current) = existing {
                if current.joint() == key {
                    *current = clamped;
                    return Ok(());
                }
                count += 1;
            }
        }
        if count >= MAX_IK_GOALS {
            return Err(RuntimeError::TooManyIkGoals);
        }
        if let Some(slot) = self.ik_goals.get_mut(count) {
            *slot = Some(clamped);
        }
        Ok(())
    }

    pub(crate) fn clear_ik_goal(&mut self, joint: u16) {
        let mut write = 0usize;
        for read in 0..MAX_IK_GOALS {
            let item = self.ik_goals[read].take();
            if let Some(constraint) = item {
                if constraint.joint() != joint {
                    if let Some(slot) = self.ik_goals.get_mut(write) {
                        *slot = Some(constraint);
                        write += 1;
                    }
                }
            }
        }
        for slot in self.ik_goals.iter_mut().skip(write) {
            *slot = None;
        }
    }

    pub(crate) fn apply_descriptor_looping(&mut self, looping: Option<Looping>) {
        for layer in &mut self.normal_layers {
            if layer.active {
                if let Some(clip) = &layer.clip {
                    let mode = looping.unwrap_or_else(|| clip.looping());
                    layer.playback.set_looping(mode);
                }
            }
        }
    }

    pub(crate) fn step_tick(
        &mut self,
        masks: &[JointMask],
        scratch: &mut EventScratch,
    ) -> Result<(), Error> {
        self.event_count = 0;
        self.root_motion.delta = RootMotionDelta::IDENTITY;
        if self.paused {
            self.pair.prev.copy_from(&self.pair.curr);
            return Ok(());
        }

        for layer in &mut self.normal_layers {
            if !layer.active {
                continue;
            }
            let mut remove = false;
            if let Some(fade) = layer.fade.as_mut() {
                fade.advance();
                layer.weight = fade.weight();
                if fade.done() {
                    if fade.to == 0.0 {
                        remove = true;
                    } else {
                        layer.weight = fade.to;
                    }
                }
            }
            if remove {
                layer.clear();
            } else if let Some(fade) = layer.fade
                && fade.done()
            {
                layer.fade = None;
            }
        }

        let root_motion_enabled = self.root_motion.enabled;
        let mut root_blending = MotionBlending::new();
        let mut advances = [PlaybackAdvance::default(); MAX_TOTAL_LAYERS];
        {
            let _sample_span = profile::span!("anim.sample", profile::COLOR_ANIMATION);
            for slot in 0..MAX_NORMAL_LAYERS {
                let layer = &mut self.normal_layers[slot];
                if !layer.active {
                    continue;
                }
                let Some(clip) = layer.clip.as_deref() else {
                    continue;
                };
                let advance = layer.playback.advance_tick();
                advances[slot] = advance;
                layer
                    .sampling
                    .sample_into(clip, advance.phase_units, &mut layer.pose)?;
                if root_motion_enabled && layer.weight > 0.0 {
                    let delta = clip_root_motion_delta(
                        clip,
                        layer.playback.looping(),
                        advance.old_position,
                        advance.new_position,
                    );
                    let _ = root_blending.add_layer(delta.to_transform(), layer.weight);
                }
            }
            for slot in 0..MAX_ADDITIVE_LAYERS {
                let layer = &mut self.additive_layers[slot];
                if !layer.active {
                    continue;
                }
                let Some(clip) = layer.clip.as_deref() else {
                    continue;
                };
                let advance = layer.playback.advance_tick();
                advances[MAX_NORMAL_LAYERS + slot] = advance;
                layer
                    .sampling
                    .sample_into(clip, advance.phase_units, &mut layer.pose)?;
            }
        }
        {
            let _events_span = profile::span!("anim.events", profile::COLOR_ANIMATION);
            let mut lengths = [0u16; MAX_TOTAL_LAYERS];
            let mut totals = [0u64; MAX_TOTAL_LAYERS];
            for slot in 0..MAX_NORMAL_LAYERS {
                let layer = &self.normal_layers[slot];
                if !layer.active {
                    continue;
                }
                let Some(clip) = layer.clip.as_deref() else {
                    continue;
                };
                let (generated, total) = scratch.collect_layer(
                    slot as u8,
                    clip,
                    layer.clip_handle,
                    layer.playback.looping(),
                    advances[slot],
                );
                lengths[slot] = generated;
                totals[slot] = total;
            }
            for slot in 0..MAX_ADDITIVE_LAYERS {
                let layer = &self.additive_layers[slot];
                if !layer.active {
                    continue;
                }
                let Some(clip) = layer.clip.as_deref() else {
                    continue;
                };
                let code = (MAX_NORMAL_LAYERS + slot) as u8;
                let (generated, total) = scratch.collect_layer(
                    code,
                    clip,
                    layer.clip_handle,
                    layer.playback.looping(),
                    advances[MAX_NORMAL_LAYERS + slot],
                );
                lengths[MAX_NORMAL_LAYERS + slot] = generated;
                totals[MAX_NORMAL_LAYERS + slot] = total;
            }
            scratch.merge_into(
                &lengths,
                &totals,
                &mut self.events,
                &mut self.event_count,
                &mut self.events_dropped,
            );
        }
        if root_motion_enabled {
            self.root_motion.delta = RootMotionDelta::from_transform(root_blending.finish());
        }

        self.pair.copy_curr_to_prev();
        self.blend_current(masks)
    }

    fn blend_current(&mut self, masks: &[JointMask]) -> Result<(), Error> {
        let Self {
            normal_layers,
            additive_layers,
            blend,
            pair,
            rig,
            models,
            ik_goals,
            ..
        } = self;
        let dummy = WeightedLayer::new(&normal_layers[0].pose, 0.0);
        let mut weighted = [dummy; MAX_TOTAL_LAYERS];
        let mut count = 0usize;
        for layer in normal_layers.iter() {
            if !layer.active || layer.clip.is_none() || !(layer.weight > 0.0) {
                continue;
            }
            let mask = layer.mask.and_then(|handle| masks.get(handle.0 as usize));
            let entry = match mask {
                Some(mask) => WeightedLayer::with_mask(&layer.pose, layer.weight, mask),
                None => WeightedLayer::new(&layer.pose, layer.weight),
            };
            if let Some(slot) = weighted.get_mut(count) {
                *slot = entry;
            }
            count += 1;
        }
        for layer in additive_layers.iter() {
            if !layer.active || layer.clip.is_none() || layer.weight == 0.0 {
                continue;
            }
            let mask = layer.mask.and_then(|handle| masks.get(handle.0 as usize));
            let entry = match mask {
                Some(mask) => {
                    WeightedLayer::additive_with_mask(&layer.pose, layer.weight, mask)
                }
                None => WeightedLayer::additive(&layer.pose, layer.weight),
            };
            if let Some(slot) = weighted.get_mut(count) {
                *slot = entry;
            }
            count += 1;
        }
        blend.run(&weighted[..count], &mut pair.curr)?;
        crate::pose::local_to_model(rig, &pair.curr, Mat4::IDENTITY, models)?;
        {
            let _ik_span = profile::span!("anim.ik", profile::COLOR_ANIMATION);
            for constraint in ik_goals.iter().flatten() {
                apply_ik_constraint(rig, &mut pair.curr, models, constraint)?;
            }
        }
        Ok(())
    }

    /// Samples all active layers at `position_units` without advancing playback or emitting events.
    pub(crate) fn seek_position(
        &mut self,
        position_units: i64,
        masks: &[JointMask],
    ) -> Result<(), Error> {
        self.event_count = 0;
        for layer in &mut self.normal_layers {
            if !layer.active {
                continue;
            }
            let Some(clip) = layer.clip.as_deref() else {
                continue;
            };
            layer.playback.seek_units(position_units);
            layer
                .sampling
                .sample_into(clip, layer.playback.phase_units(), &mut layer.pose)?;
        }
        for layer in &mut self.additive_layers {
            if !layer.active {
                continue;
            }
            let Some(clip) = layer.clip.as_deref() else {
                continue;
            };
            layer.playback.seek_units(position_units);
            layer
                .sampling
                .sample_into(clip, layer.playback.phase_units(), &mut layer.pose)?;
        }
        self.blend_current(masks)?;
        self.pair.prev.copy_from(&self.pair.curr);
        Ok(())
    }

    pub(crate) fn prepare_render(&mut self, alpha: f32) {
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let joint_count = self.joint_count();
        let block_count = joint_count.div_ceil(4);
        for block in 0..block_count {
            let prev_block = self.pair.prev.blocks()[block];
            let curr_block = self.pair.curr.blocks()[block];
            let mut render_block = self.render.blocks()[block];
            let base = block * 4;
            let lane_count = joint_count.saturating_sub(base).min(4);
            for lane in 0..lane_count {
                let left = prev_block.lane(lane);
                let right = curr_block.lane(lane);
                render_block.set_lane(
                    lane,
                    Transform {
                        translation: lerp_vec3_finite(left.translation, right.translation, alpha),
                        rotation: nlerp_quat_finite(left.rotation, right.rotation, alpha),
                        scale: lerp_vec3_finite(left.scale, right.scale, alpha),
                    },
                );
            }
            self.render.blocks_mut()[block] = render_block;
            for lane in 0..lane_count {
                self.render.mark_joint_valid(base + lane);
            }
        }
        let _ = crate::pose::local_to_model(
            &self.rig,
            &self.render,
            Mat4::IDENTITY,
            &mut self.render_models,
        );
        {
            let _palette_span = profile::span!("anim.palette", profile::COLOR_ANIMATION);
            let _ = self
                .render_palette
                .compute(&self.rig, &self.render_models);
        }
    }

    pub(crate) fn hash_state(&self, hash: &mut Fnv1a64) {
        let id = self.id;
        hash.write_u32(id.index);
        hash.write_u32(id.generation);
        hash.write_u64(self.entity_key);
        hash.write_u64(self.rig.rig_hash());
        hash.write_bool(self.paused);
        hash.write_bool(self.stopped);
        hash.write_bool(self.root_motion.enabled);
        hash.write_transform(self.root_motion.delta.to_transform());
        for layer in self.normal_layers.iter().chain(self.additive_layers.iter()) {
            hash.write_bool(layer.active);
            hash.write_u32(layer.clip_handle.0);
            hash.write_bool(layer.clip.is_some());
            hash.write_i64(layer.playback.position);
            hash.write_i32(layer.playback.speed_q);
            hash.write_i32(layer.playback.speed_frac_q);
            hash.write_u8(looping_code(layer.playback.looping));
            hash.write_bool(layer.playback.finished);
            hash.write_f32(layer.weight);
            match layer.fade {
                Some(fade) => {
                    hash.write_bool(true);
                    hash.write_f32(fade.from);
                    hash.write_f32(fade.to);
                    hash.write_u32(fade.elapsed);
                    hash.write_u32(fade.duration);
                }
                None => hash.write_bool(false),
            }
            match layer.mask {
                Some(mask) => {
                    hash.write_bool(true);
                    hash.write_u32(mask.0);
                }
                None => hash.write_bool(false),
            }
            hash.write_u64(layer.tag);
        }
        for goal in self.ik_goals {
            match goal {
                Some(goal) => {
                    hash.write_bool(true);
                    hash_ik_constraint(hash, goal);
                }
                None => hash.write_bool(false),
            }
        }
        hash.write_u32(self.event_count as u32);
        for event in self.events() {
            hash.write_u32(event.clip.0);
            hash.write_u8(event.layer);
            hash.write_u16(event.event_index);
            hash.write_u32(event.time_units);
        }
        hash.write_u64(self.events_dropped);

        let joint_count = self.joint_count();
        hash.write_u32(joint_count as u32);
        for joint in 0..joint_count {
            let block = joint / 4;
            let lane = joint % 4;
            if let Some(prev_block) = self.pair.prev.blocks().get(block)
                && let Some(curr_block) = self.pair.curr.blocks().get(block)
            {
                hash.write_transform(prev_block.lane(lane));
                hash.write_transform(curr_block.lane(lane));
            }
        }
    }
}

fn hash_ik_constraint(hash: &mut Fnv1a64, constraint: IkConstraint) {
    match constraint {
        IkConstraint::TwoBone(two_bone) => {
            hash.write_u8(1);
            hash.write_u16(two_bone.start);
            hash.write_u16(two_bone.mid);
            hash.write_u16(two_bone.end);
            hash.write_vec3(two_bone.target);
            hash.write_vec3(two_bone.pole);
            hash.write_vec3(two_bone.mid_axis);
            hash.write_f32(two_bone.soften);
            hash.write_f32(two_bone.twist);
            hash.write_f32(two_bone.weight);
        }
        IkConstraint::Aim(aim) => {
            hash.write_u8(2);
            hash.write_u16(aim.joint);
            hash.write_vec3(aim.forward);
            hash.write_vec3(aim.offset);
            hash.write_vec3(aim.target);
            hash.write_vec3(aim.up);
            hash.write_vec3(aim.pole);
            hash.write_f32(aim.twist);
            hash.write_f32(aim.weight);
        }
    }
}

pub(crate) fn looping_code(looping: Looping) -> u8 {
    match looping {
        Looping::Once => 0,
        Looping::Loop => 1,
        Looping::PingPong => 2,
    }
}

pub(crate) struct Fnv1a64 {
    hash: u64,
}

impl Fnv1a64 {
    pub(crate) fn new() -> Self {
        Self {
            hash: 0xcbf2_9ce4_8422_2325,
        }
    }

    pub(crate) fn finish(self) -> u64 {
        self.hash
    }

    pub(crate) fn write_bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.hash ^= u64::from(*byte);
            self.hash = self.hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub(crate) fn write_bool(&mut self, value: bool) {
        self.write_u8(u8::from(value));
    }

    pub(crate) fn write_u8(&mut self, value: u8) {
        self.write_bytes(&[value]);
    }

    pub(crate) fn write_u16(&mut self, value: u16) {
        self.write_bytes(&value.to_le_bytes());
    }

    pub(crate) fn write_u32(&mut self, value: u32) {
        self.write_bytes(&value.to_le_bytes());
    }

    pub(crate) fn write_i32(&mut self, value: i32) {
        self.write_bytes(&value.to_le_bytes());
    }

    pub(crate) fn write_u64(&mut self, value: u64) {
        self.write_bytes(&value.to_le_bytes());
    }

    pub(crate) fn write_i64(&mut self, value: i64) {
        self.write_bytes(&value.to_le_bytes());
    }

    pub(crate) fn write_f32(&mut self, value: f32) {
        let bits = if value == 0.0 {
            0.0f32.to_bits()
        } else {
            value.to_bits()
        };
        self.write_u32(bits);
    }

    pub(crate) fn write_vec3(&mut self, value: Vec3) {
        self.write_f32(value.x);
        self.write_f32(value.y);
        self.write_f32(value.z);
    }

    pub(crate) fn write_quat_canonical(&mut self, value: Quat) {
        let q = value.canonicalize();
        self.write_f32(q.x);
        self.write_f32(q.y);
        self.write_f32(q.z);
        self.write_f32(q.w);
    }

    pub(crate) fn write_transform(&mut self, value: Transform) {
        self.write_vec3(value.translation);
        self.write_quat_canonical(value.rotation);
        self.write_vec3(value.scale);
    }
}
