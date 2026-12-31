//! Animation runtime views and scene synchronization for the fixed tick.
//!
//! The runtime is owned by the caller (server world or client app); the simulation layer reads it
//! through borrow-only views and rebuilds scene descriptors from `TickAccess` every tick.

use std::collections::HashMap;

use animation::{
    AnimationEvent, ClipHandle, Looping, Pose, RigHandle, RootMotionDelta, RootMotionMode, Runtime,
    SceneDescriptor, SyncReport, Transform,
};
use scene::{
    Animator, AnimatorLoop, AnimatorRootMotion, AnimatorStatus, AssetId, Entity, TickAccess, Vec3,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationIkGoal {
    TwoBone {
        start: u16,
        mid: u16,
        end: u16,
        target: Vec3,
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
        target: Vec3,
        up: Vec3,
        pole: Vec3,
        twist: f32,
        weight: f32,
    },
}

/// A tick-queued animation command after script/token translation. The simulation crate owns it
/// so the fixed-tick animation sync never depends on the scripting crate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationCommand {
    Play {
        target: Entity,
        clip: AssetId,
        looping: Option<AnimatorLoop>,
        speed: f32,
    },
    CrossFade {
        target: Entity,
        clip: AssetId,
        duration_ticks: u32,
        looping: Option<AnimatorLoop>,
        speed: f32,
    },
    Stop {
        target: Entity,
    },
    Pause {
        target: Entity,
        paused: bool,
    },
    SetSpeed {
        target: Entity,
        speed: f32,
    },
    AddLayer {
        target: Entity,
        clip: AssetId,
        layer_tag: u64,
        weight: f32,
        looping: Option<AnimatorLoop>,
        speed: f32,
    },
    RemoveLayer {
        target: Entity,
        layer_tag: u64,
    },
    SetIkGoal {
        target: Entity,
        goal: AnimationIkGoal,
    },
    ClearIkGoal {
        target: Entity,
        joint: u16,
    },
}

impl AnimationCommand {
    pub fn target(&self) -> Entity {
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
}

#[derive(Clone, Copy)]
struct SyncEntry {
    entity: Entity,
    spawn_seq: u64,
    animator: Animator,
}

/// Scene-to-runtime bridge owned next to `animation::Runtime`.
///
/// Asset tables register handles here when they load or reload; the fixed tick rebuilds the
/// descriptor list from `scene::Animator` components and steps the runtime before gameplay
/// systems run.
pub struct AnimationSync {
    rigs: HashMap<AssetId, RigHandle>,
    clips: HashMap<AssetId, ClipHandle>,
    latest_rigs: HashMap<AssetId, RigHandle>,
    latest_clips: HashMap<AssetId, ClipHandle>,
    entries: Vec<SyncEntry>,
    descriptors: Vec<SceneDescriptor>,
    commands: Vec<AnimationCommand>,
    last_error: Option<String>,
    last_report: SyncReport,
    missing_rigs: u64,
    missing_clips: u64,
}

impl Default for AnimationSync {
    fn default() -> Self {
        Self::new()
    }
}

impl AnimationSync {
    pub fn new() -> Self {
        Self {
            rigs: HashMap::new(),
            clips: HashMap::new(),
            latest_rigs: HashMap::new(),
            latest_clips: HashMap::new(),
            entries: Vec::with_capacity(animation::DEFAULT_MAX_INSTANCES),
            descriptors: Vec::with_capacity(animation::DEFAULT_MAX_INSTANCES),
            commands: Vec::with_capacity(animation::MAX_PENDING_COMMANDS),
            last_error: None,
            last_report: SyncReport::default(),
            missing_rigs: 0,
            missing_clips: 0,
        }
    }

    pub fn clear(&mut self) {
        self.rigs.clear();
        self.clips.clear();
        self.latest_rigs.clear();
        self.latest_clips.clear();
        self.entries.clear();
        self.descriptors.clear();
        self.commands.clear();
        self.last_error = None;
        self.last_report = SyncReport::default();
        self.missing_rigs = 0;
        self.missing_clips = 0;
    }

    /// Queues animation commands for the next fixed tick. Commands that do not fit the runtime
    /// queue are dropped with a status diagnostic.
    pub fn queue_commands(&mut self, commands: impl IntoIterator<Item = AnimationCommand>) {
        for command in commands {
            if self.commands.len() < animation::MAX_PENDING_COMMANDS {
                self.commands.push(command);
            } else if self.last_error.is_none() {
                self.last_error =
                    Some("animation: script command queue is full; extra commands dropped".into());
                break;
            }
        }
    }

    pub fn clear_commands(&mut self) {
        self.commands.clear();
    }

    /// Records the first diagnostic until it is taken by [`Self::take_error`].
    pub fn report_error(&mut self, message: impl Into<String>) {
        if self.last_error.is_none() {
            self.last_error = Some(message.into());
        }
    }

    pub fn register_rig(&mut self, id: AssetId, handle: RigHandle) {
        self.rigs.insert(id, handle);
        self.latest_rigs.insert(id, handle);
    }

    pub fn register_clip(&mut self, id: AssetId, handle: ClipHandle) {
        self.clips.insert(id, handle);
        self.latest_clips.insert(id, handle);
    }

    /// Hot-reloaded handle for new commands; active Play descriptors keep the previous handle
    /// until `commit_pending`.
    pub fn stage_rig(&mut self, id: AssetId, handle: RigHandle) {
        self.latest_rigs.insert(id, handle);
    }

    pub fn stage_clip(&mut self, id: AssetId, handle: ClipHandle) {
        self.latest_clips.insert(id, handle);
    }

    /// Promotes staged hot-reload handles for the next Play/Stop cycle.
    pub fn commit_pending(&mut self) {
        self.rigs = self.latest_rigs.clone();
        self.clips = self.latest_clips.clone();
    }

    pub fn remove_rig(&mut self, id: AssetId) {
        self.rigs.remove(&id);
        self.latest_rigs.remove(&id);
    }

    pub fn remove_clip(&mut self, id: AssetId) {
        self.clips.remove(&id);
        self.latest_clips.remove(&id);
    }

    pub fn rig_handle(&self, id: AssetId) -> Option<RigHandle> {
        self.latest_rigs.get(&id).copied()
    }

    pub fn clip_handle(&self, id: AssetId) -> Option<ClipHandle> {
        self.latest_clips.get(&id).copied()
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    pub fn last_report(&self) -> SyncReport {
        self.last_report
    }

    pub fn missing_assets(&self) -> (u64, u64) {
        (self.missing_rigs, self.missing_clips)
    }

    /// Syncs scene animators and advances the runtime one fixed tick.
    pub fn sync_scene_and_step(
        &mut self,
        tick: u64,
        scene: &TickAccess<'_>,
        physics: Option<&physics::Physics>,
        runtime: &mut Runtime,
    ) -> SyncReport {
        self.entries.clear();
        for (entity, animator) in scene.iter::<Animator>() {
            let Some(spawn_seq) = scene.spawn_seq(entity) else {
                continue;
            };
            self.entries.push(SyncEntry {
                entity,
                spawn_seq,
                animator: *animator,
            });
        }
        self.entries
            .sort_unstable_by_key(|entry| (entry.spawn_seq, entry.entity.index()));
        self.descriptors.clear();
        self.missing_rigs = 0;
        self.missing_clips = 0;
        for entry in &self.entries {
            let Some(rig) = self.rigs.get(&entry.animator.rig).copied() else {
                self.missing_rigs = self.missing_rigs.saturating_add(1);
                continue;
            };
            let clip = match entry.animator.clip {
                Some(id) => match self.clips.get(&id).copied() {
                    Some(handle) => Some(handle),
                    None => {
                        self.missing_clips = self.missing_clips.saturating_add(1);
                        None
                    }
                },
                None => None,
            };
            let world = entity_world(entry.entity, scene, physics);
            let speed = if entry.animator.speed.is_finite() {
                entry.animator.speed.clamp(
                    -animation::controller::MAX_SPEED,
                    animation::controller::MAX_SPEED,
                )
            } else {
                1.0
            };
            let root_motion = match entry.animator.root_motion {
                AnimatorRootMotion::None => RootMotionMode::None,
                AnimatorRootMotion::Extract => RootMotionMode::Extract,
            };
            let descriptor = SceneDescriptor::new(entry.entity.packed(), Some(rig), clip)
                .with_playing(entry.animator.playing)
                .with_looping(entry.animator.looping.map(map_looping))
                .with_speed(speed)
                .with_root_motion(root_motion)
                .with_world(animation::Mat4::from_glam(world));
            self.descriptors.push(descriptor);
        }
        let report = runtime.sync_scene(&self.descriptors);
        self.last_report = report;
        self.apply_commands(runtime);
        if let Err(err) = runtime.step_tick(tick) {
            self.last_error = Some(err.to_string());
        }
        report
    }

    fn resolve_clip(&mut self, id: AssetId) -> Option<animation::ClipHandle> {
        let handle = self.clips.get(&id).copied();
        if handle.is_none() {
            self.report_error(format!(
                "animation: clip {} is missing or failed to load",
                id.canonical()
            ));
        }
        handle
    }

    fn apply_commands(&mut self, runtime: &mut Runtime) {
        if self.commands.is_empty() {
            return;
        }
        let mut commands = std::mem::take(&mut self.commands);
        for command in commands.iter().copied() {
            self.apply_command(command, runtime);
        }
        commands.clear();
        self.commands = commands;
    }

    fn apply_command(&mut self, command: AnimationCommand, runtime: &mut Runtime) {
        let entity = command.target();
        let Some(instance) = runtime.instance_id_for_entity(entity.packed()) else {
            self.report_error(format!(
                "animation: entity {} has no active animator",
                entity.index()
            ));
            return;
        };
        let queued = match command {
            AnimationCommand::Play {
                clip,
                looping,
                speed,
                ..
            } => {
                let Some(clip) = self.resolve_clip(clip) else {
                    return;
                };
                animation::AnimationCommand::Play {
                    instance,
                    clip,
                    looping: looping.map(map_looping),
                    speed,
                }
            }
            AnimationCommand::CrossFade {
                clip,
                duration_ticks,
                looping,
                speed,
                ..
            } => {
                let Some(clip) = self.resolve_clip(clip) else {
                    return;
                };
                animation::AnimationCommand::CrossFade {
                    instance,
                    clip,
                    duration_ticks,
                    looping: looping.map(map_looping),
                    speed,
                }
            }
            AnimationCommand::Stop { .. } => animation::AnimationCommand::Stop { instance },
            AnimationCommand::Pause { paused, .. } => {
                animation::AnimationCommand::Pause { instance, paused }
            }
            AnimationCommand::SetSpeed { speed, .. } => {
                animation::AnimationCommand::SetSpeed { instance, speed }
            }
            AnimationCommand::AddLayer {
                clip,
                layer_tag,
                weight,
                looping,
                speed,
                ..
            } => {
                let Some(clip) = self.resolve_clip(clip) else {
                    return;
                };
                animation::AnimationCommand::AddAdditive {
                    instance,
                    clip,
                    weight,
                    mask: None,
                    looping: looping.map(map_looping),
                    speed,
                    tag: layer_tag,
                }
            }
            AnimationCommand::RemoveLayer { layer_tag, .. } => {
                animation::AnimationCommand::ClearTaggedAdditive {
                    instance,
                    tag: layer_tag,
                }
            }
            AnimationCommand::SetIkGoal { goal, .. } => {
                let Some(world) = runtime.entity_world(entity.packed()) else {
                    self.report_error(format!(
                        "animation: entity {} has no tick world matrix",
                        entity.index()
                    ));
                    return;
                };
                let Some(inverse) = animation::affine_inverse(world) else {
                    self.report_error("animation: entity world matrix is singular");
                    return;
                };
                let goal = match goal {
                    AnimationIkGoal::TwoBone {
                        start,
                        mid,
                        end,
                        target,
                        pole,
                        mid_axis,
                        soften,
                        twist,
                        weight,
                    } => animation::IkConstraint::TwoBone(animation::TwoBoneIk {
                        start,
                        mid,
                        end,
                        target: inverse.transform_point(to_anim_vec3(target)),
                        pole: inverse.transform_point(to_anim_vec3(pole)),
                        mid_axis: to_anim_vec3(mid_axis),
                        soften,
                        twist,
                        weight,
                    }),
                    AnimationIkGoal::Aim {
                        joint,
                        forward,
                        offset,
                        target,
                        up,
                        pole,
                        twist,
                        weight,
                    } => animation::IkConstraint::Aim(animation::AimIk {
                        joint,
                        forward: to_anim_vec3(forward),
                        offset: to_anim_vec3(offset),
                        target: inverse.transform_point(to_anim_vec3(target)),
                        up: to_anim_vec3(up),
                        pole: inverse.transform_vector(to_anim_vec3(pole)),
                        twist,
                        weight,
                    }),
                };
                animation::AnimationCommand::SetIkGoal { instance, goal }
            }
            AnimationCommand::ClearIkGoal { joint, .. } => {
                animation::AnimationCommand::ClearIkGoal { instance, joint }
            }
        };
        if let Err(err) = runtime.queue_command(queued) {
            self.report_error(format!("animation: {err}"));
        }
    }
}

fn to_anim_vec3(value: Vec3) -> animation::Vec3 {
    animation::Vec3::new(value.x, value.y, value.z)
}

fn map_looping(looping: AnimatorLoop) -> Looping {
    match looping {
        AnimatorLoop::Once => Looping::Once,
        AnimatorLoop::Loop => Looping::Loop,
        AnimatorLoop::PingPong => Looping::PingPong,
    }
}

fn entity_world(
    entity: Entity,
    scene: &TickAccess<'_>,
    physics: Option<&physics::Physics>,
) -> scene::Mat4 {
    if let Some(physics) = physics
        && let Some(world) = physics.entity_world(entity)
    {
        return world;
    }
    match scene.world(entity) {
        Ok(world) => world,
        Err(_) => match scene.local(entity) {
            Ok(local) => scene::Mat4::from_scale_rotation_translation(
                local.scale,
                local.rotation,
                local.translation,
            ),
            Err(_) => scene::Mat4::IDENTITY,
        },
    }
}

pub struct TickAnimationEvent<'a> {
    pub event: AnimationEvent,
    pub name: &'a str,
}

/// Read-only view of one fixed animation tick handed to tick systems.
pub struct AnimationTick<'a> {
    runtime: &'a Runtime,
}

impl<'a> AnimationTick<'a> {
    pub fn new(runtime: &'a Runtime) -> Self {
        Self { runtime }
    }

    pub fn model_matrix(&self, entity: Entity, joint: usize) -> Option<scene::Mat4> {
        let instance = self.runtime.instance_for_entity(entity.packed())?;
        instance.model_matrix(joint).map(|matrix| matrix.to_glam())
    }

    pub fn model_matrix_named(&self, entity: Entity, joint: &str) -> Option<scene::Mat4> {
        let instance = self.runtime.instance_for_entity(entity.packed())?;
        let index = instance.rig().find_joint(joint)?;
        instance.model_matrix(index).map(|matrix| matrix.to_glam())
    }

    pub fn joint_world(&self, entity: Entity, joint: usize) -> Option<scene::Mat4> {
        let key = entity.packed();
        let instance = self.runtime.instance_for_entity(key)?;
        let model = instance.model_matrix(joint)?;
        let world = self.runtime.entity_world(key)?;
        Some(world.mul(model).to_glam())
    }

    pub fn joint_world_named(&self, entity: Entity, joint: &str) -> Option<scene::Mat4> {
        let instance = self.runtime.instance_for_entity(entity.packed())?;
        let index = instance.rig().find_joint(joint)?;
        self.joint_world(entity, index)
    }

    pub fn local_pose(&self, entity: Entity) -> Option<&'a Pose> {
        self.runtime
            .instance_for_entity(entity.packed())
            .map(|instance| instance.local_pose())
    }

    pub fn local_transform(&self, entity: Entity, joint: usize) -> Option<Transform> {
        self.local_pose(entity)?.joint(joint)
    }

    pub fn finished(&self, entity: Entity) -> bool {
        self.runtime
            .instance_for_entity(entity.packed())
            .is_none_or(|instance| instance.is_finished())
    }

    pub fn status(&self, entity: Entity) -> AnimatorStatus {
        match self.runtime.instance_for_entity(entity.packed()) {
            None => AnimatorStatus::Inert,
            Some(instance) if instance.stopped() || instance.active_normal_layers() == 0 => {
                AnimatorStatus::RestPose
            }
            Some(_) => AnimatorStatus::Ok,
        }
    }

    pub fn events_dropped(&self, entity: Entity) -> u64 {
        self.runtime
            .instance_for_entity(entity.packed())
            .map_or(0, |instance| instance.events_dropped())
    }

    /// Root-motion delta extracted for `entity` during this tick, in the animator's model space.
    pub fn root_motion(&self, entity: Entity) -> RootMotionDelta {
        self.runtime
            .instance_for_entity(entity.packed())
            .map_or(RootMotionDelta::IDENTITY, |instance| {
                instance.root_motion_delta()
            })
    }

    pub fn root_motion_enabled(&self, entity: Entity) -> bool {
        self.runtime
            .instance_for_entity(entity.packed())
            .is_some_and(|instance| instance.root_motion().enabled)
    }

    pub fn events<'b>(
        &'b self,
        entity: Entity,
    ) -> impl Iterator<Item = TickAnimationEvent<'b>> + 'b {
        let events = self
            .runtime
            .instance_for_entity(entity.packed())
            .map_or(&[][..], |instance| instance.events());
        let runtime = self.runtime;
        events.iter().map(move |event| TickAnimationEvent {
            event: *event,
            name: runtime.event_name(event).unwrap_or(""),
        })
    }
}

/// Read-only view of the interpolated render pose handed to frame callbacks.
pub struct AnimationFrame<'a> {
    runtime: &'a Runtime,
}

impl<'a> AnimationFrame<'a> {
    pub fn new(runtime: &'a Runtime) -> Self {
        Self { runtime }
    }

    pub fn model_matrix(&self, entity: Entity, joint: usize) -> Option<scene::Mat4> {
        let instance = self.runtime.instance_for_entity(entity.packed())?;
        instance
            .render_model_matrix(joint)
            .map(|matrix| matrix.to_glam())
    }

    pub fn joint_world(&self, entity: Entity, joint: usize) -> Option<scene::Mat4> {
        let key = entity.packed();
        let instance = self.runtime.instance_for_entity(key)?;
        let model = instance.render_model_matrix(joint)?;
        let world = self.runtime.entity_world(key)?;
        Some(world.mul(model).to_glam())
    }

    pub fn local_pose(&self, entity: Entity) -> Option<&'a Pose> {
        self.runtime
            .instance_for_entity(entity.packed())
            .map(|instance| instance.render_pose())
    }

    pub fn local_transform(&self, entity: Entity, joint: usize) -> Option<Transform> {
        self.local_pose(entity)?.joint(joint)
    }

    pub fn status(&self, entity: Entity) -> AnimatorStatus {
        match self.runtime.instance_for_entity(entity.packed()) {
            None => AnimatorStatus::Inert,
            Some(instance) if instance.stopped() || instance.active_normal_layers() == 0 => {
                AnimatorStatus::RestPose
            }
            Some(_) => AnimatorStatus::Ok,
        }
    }

    pub fn finished(&self, entity: Entity) -> bool {
        self.runtime
            .instance_for_entity(entity.packed())
            .is_none_or(|instance| instance.is_finished())
    }
}
