//! Animation runtime views and scene synchronization for the fixed tick.
//!
//! The app owns `animation::Runtime`; the game layer reads it through borrow-only views and
//! rebuilds its scene descriptors from `TickAccess` at the start of every tick.

use std::collections::HashMap;

use animation::{
    AnimationEvent, ClipHandle, Looping, Pose, RigHandle, RootMotionDelta, RootMotionMode,
    Runtime, SceneDescriptor, SyncReport, Transform,
};
use scene::{
    Animator, AnimatorLoop, AnimatorRootMotion, AnimatorStatus, AssetId, Entity, TickAccess,
};

#[derive(Clone, Copy)]
struct SyncEntry {
    entity: Entity,
    spawn_seq: u64,
    animator: Animator,
}

/// Scene-to-runtime bridge owned by the app next to `animation::Runtime`.
///
/// Asset tables register handles here when they load or reload; the fixed tick rebuilds the
/// descriptor list from `scene::Animator` components and steps the runtime before `Project::tick`.
pub struct AnimationSync {
    rigs: HashMap<AssetId, RigHandle>,
    clips: HashMap<AssetId, ClipHandle>,
    latest_rigs: HashMap<AssetId, RigHandle>,
    latest_clips: HashMap<AssetId, ClipHandle>,
    entries: Vec<SyncEntry>,
    descriptors: Vec<SceneDescriptor>,
    script_commands: Vec<script::AnimationCommand>,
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
            script_commands: Vec::with_capacity(script::MAX_ANIMATION_COMMANDS),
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
        self.script_commands.clear();
        self.last_error = None;
        self.last_report = SyncReport::default();
        self.missing_rigs = 0;
        self.missing_clips = 0;
    }

    /// Queues script animation commands for the next fixed tick. Commands that do not fit the
    /// runtime queue are dropped with a status diagnostic.
    pub fn queue_script_commands(
        &mut self,
        commands: impl IntoIterator<Item = script::AnimationCommand>,
    ) {
        for command in commands {
            if self.script_commands.len() < animation::MAX_PENDING_COMMANDS {
                self.script_commands.push(command);
            } else if self.last_error.is_none() {
                self.last_error =
                    Some("animation: script command queue is full; extra commands dropped".into());
                break;
            }
        }
    }

    pub fn clear_script_commands(&mut self) {
        self.script_commands.clear();
    }

    fn note_error(&mut self, message: String) {
        if self.last_error.is_none() {
            self.last_error = Some(message);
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

    /// Syncs scene animators and advances the runtime one fixed tick. Runs inside `ProjectHook`.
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
                entry.animator.speed.clamp(-animation::controller::MAX_SPEED, animation::controller::MAX_SPEED)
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
        self.apply_script_commands(runtime);
        if let Err(err) = runtime.step_tick(tick) {
            self.last_error = Some(err.to_string());
        }
        report
    }

    fn resolve_script_clip(&mut self, id: AssetId) -> Option<animation::ClipHandle> {
        let handle = self.clips.get(&id).copied();
        if handle.is_none() {
            self.note_error(format!(
                "animation: clip {} is missing or failed to load",
                id.canonical()
            ));
        }
        handle
    }

    fn apply_script_commands(&mut self, runtime: &mut Runtime) {
        if self.script_commands.is_empty() {
            return;
        }
        let mut commands = std::mem::take(&mut self.script_commands);
        for command in commands.iter().copied() {
            self.apply_script_command(command, runtime);
        }
        commands.clear();
        self.script_commands = commands;
    }

    fn apply_script_command(&mut self, command: script::AnimationCommand, runtime: &mut Runtime) {
        let entity = match command.target() {
            script::Target::Entity(entity) => entity,
            script::Target::Token(_) => {
                self.note_error("animation: command target was not resolved".into());
                return;
            }
        };
        let Some(instance) = runtime.instance_id_for_entity(entity.packed()) else {
            self.note_error(format!(
                "animation: entity {} has no active animator",
                entity.index()
            ));
            return;
        };
        let queued = match command {
            script::AnimationCommand::Play {
                clip,
                looping,
                speed,
                ..
            } => {
                let Some(clip) = self.resolve_script_clip(clip) else {
                    return;
                };
                animation::AnimationCommand::Play {
                    instance,
                    clip,
                    looping: looping.map(map_looping),
                    speed,
                }
            }
            script::AnimationCommand::CrossFade {
                clip,
                duration_ticks,
                looping,
                speed,
                ..
            } => {
                let Some(clip) = self.resolve_script_clip(clip) else {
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
            script::AnimationCommand::Stop { .. } => animation::AnimationCommand::Stop { instance },
            script::AnimationCommand::Pause { paused, .. } => {
                animation::AnimationCommand::Pause { instance, paused }
            }
            script::AnimationCommand::SetSpeed { speed, .. } => {
                animation::AnimationCommand::SetSpeed { instance, speed }
            }
            script::AnimationCommand::AddLayer {
                clip,
                layer,
                weight,
                looping,
                speed,
                ..
            } => {
                let Some(clip) = self.resolve_script_clip(clip) else {
                    return;
                };
                animation::AnimationCommand::AddAdditive {
                    instance,
                    clip,
                    weight,
                    mask: None,
                    looping: looping.map(map_looping),
                    speed,
                    tag: layer.tag(),
                }
            }
            script::AnimationCommand::RemoveLayer { layer, .. } => {
                animation::AnimationCommand::ClearTaggedAdditive {
                    instance,
                    tag: layer.tag(),
                }
            }
            script::AnimationCommand::SetIkGoal { goal, .. } => {
                let Some(world) = runtime.entity_world(entity.packed()) else {
                    self.note_error(format!(
                        "animation: entity {} has no tick world matrix",
                        entity.index()
                    ));
                    return;
                };
                let Some(inverse) = animation::affine_inverse(world) else {
                    self.note_error("animation: entity world matrix is singular".into());
                    return;
                };
                let goal = match goal {
                    script::AnimationIkGoal::TwoBone {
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
                    script::AnimationIkGoal::Aim {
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
            script::AnimationCommand::ClearIkGoal { joint, .. } => {
                animation::AnimationCommand::ClearIkGoal { instance, joint }
            }
        };
        if let Err(err) = runtime.queue_command(queued) {
            self.note_error(format!("animation: {err}"));
        }
    }
}

fn to_anim_vec3(value: scene::Vec3) -> animation::Vec3 {
    animation::Vec3::new(value.x, value.y, value.z)
}

fn map_looping(looping: AnimatorLoop) -> Looping {
    match looping {
        AnimatorLoop::Once => Looping::Once,
        AnimatorLoop::Loop => Looping::Loop,
        AnimatorLoop::PingPong => Looping::PingPong,
    }
}

fn entity_world(entity: Entity, scene: &TickAccess<'_>, physics: Option<&physics::Physics>) -> scene::Mat4 {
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

/// Read-only view of one fixed animation tick handed to `Project::tick`.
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use animation::{
        BakeDocument, ChannelDocument, Clip, ClipDocument, EventDocument, InterpolationDocument,
        Looping, Quat as AnimQuat, Rig, RigJoint, RootMotionMode, RotationChannelDocument, Runtime,
        TrackDocument, Transform as AnimTransform, Vec3 as AnimVec3, VectorChannelDocument,
        VectorKeyDocument,
    };
    use scene::{
        Animator, AnimatorLoop, AnimatorRootMotion, AnimatorStatus, AssetId, Entity, Scene, Vec3,
    };

    use super::AnimationSync;
    use crate::{AnimationTick, ParticleRuntime, Project, ProjectHook, Resources, TickContext};

    fn fixture() -> (Arc<Rig>, Arc<Clip>, AssetId, AssetId) {
        let rig = Arc::new(
            Rig::from_joints(
                "hero",
                vec![
                    RigJoint {
                        name: "root".to_string(),
                        parent: None,
                        rest: AnimTransform {
                            translation: AnimVec3::ZERO,
                            rotation: AnimQuat::IDENTITY,
                            scale: AnimVec3::ONE,
                        },
                    },
                    RigJoint {
                        name: "child".to_string(),
                        parent: Some("root".to_string()),
                        rest: AnimTransform {
                            translation: AnimVec3::new(0.0, 1.0, 0.0),
                            rotation: AnimQuat::IDENTITY,
                            scale: AnimVec3::ONE,
                        },
                    },
                ],
            )
            .unwrap(),
        );
        let doc = ClipDocument {
            version: 1,
            guid: "22222222-2222-4222-8222-222222222222".to_string(),
            name: "run".to_string(),
            rig: "test.rig.ron".to_string(),
            duration: 1.0,
            looping: Looping::Loop,
            root_motion: RootMotionMode::None,
            additive: false,
            additive_reference: None,
            bake: BakeDocument::default(),
            events: vec![EventDocument {
                time: 0.5,
                name: "step".to_string(),
            }],
            tracks: vec![TrackDocument {
                joint: "child".to_string(),
                translation: ChannelDocument {
                    interpolation: InterpolationDocument::Linear,
                    keys: vec![
                        VectorKeyDocument {
                            time: 0.0,
                            value: [0.0, 1.0, 0.0],
                        },
                        VectorKeyDocument {
                            time: 1.0,
                            value: [0.0, 2.0, 0.0],
                        },
                    ],
                },
                rotation: RotationChannelDocument::default(),
                scale: VectorChannelDocument::default(),
            }],
        };
        let clip = Arc::new(doc.cook(&rig).unwrap().clip);
        let rig_id = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        let clip_id = AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap();
        (rig, clip, rig_id, clip_id)
    }

    fn animator(rig: AssetId, clip: AssetId) -> Animator {
        Animator {
            rig,
            clip: Some(clip),
            playing: true,
            looping: Some(AnimatorLoop::Loop),
            speed: 1.0,
            root_motion: AnimatorRootMotion::None,
        }
    }

    #[test]
    fn staged_hot_reload_handle_applies_after_commit_pending() {
        let (rig, clip, rig_id, clip_id) = fixture();
        let mut runtime = Runtime::new();
        let rig_handle = runtime.register_rig(rig);
        let old_clip_handle = runtime.register_clip(Arc::clone(&clip));
        let new_clip_handle = runtime.register_clip(clip);
        let mut sync = AnimationSync::new();
        sync.register_rig(rig_id, rig_handle);
        sync.register_clip(clip_id, old_clip_handle);
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene.insert(entity, animator(rig_id, clip_id)).unwrap();
        scene.update();
        sync.sync_scene_and_step(0, &scene.tick_access(), None, &mut runtime);
        assert_eq!(
            runtime
                .instance_for_entity(entity.packed())
                .and_then(|instance| instance.normal_layer(0))
                .map(|layer| layer.clip),
            Some(old_clip_handle)
        );

        sync.register_clip(clip_id, old_clip_handle);
        sync.stage_clip(clip_id, new_clip_handle);
        assert_eq!(sync.clip_handle(clip_id), Some(new_clip_handle));
        let report = sync.sync_scene_and_step(1, &scene.tick_access(), None, &mut runtime);
        assert_eq!(report.updated, 0);
        assert_eq!(
            runtime
                .instance_for_entity(entity.packed())
                .and_then(|instance| instance.normal_layer(0))
                .map(|layer| layer.clip),
            Some(old_clip_handle),
            "active play keeps the old clip until commit"
        );
        sync.commit_pending();
        let report = sync.sync_scene_and_step(2, &scene.tick_access(), None, &mut runtime);
        assert_eq!(report.updated, 1);
        assert_eq!(
            runtime
                .instance_for_entity(entity.packed())
                .and_then(|instance| instance.normal_layer(0))
                .map(|layer| layer.clip),
            Some(new_clip_handle)
        );
    }

    #[test]
    fn sync_creates_removes_and_orders_instances_by_spawn_seq() {
        let (rig, clip, rig_id, clip_id) = fixture();
        let mut runtime = Runtime::new();
        let rig_handle = runtime.register_rig(rig);
        let clip_handle = runtime.register_clip(clip);
        let mut sync = AnimationSync::new();
        sync.register_rig(rig_id, rig_handle);
        sync.register_clip(clip_id, clip_handle);
        let mut scene = Scene::new();
        let first = scene.spawn();
        scene
            .set_local_position(first, Vec3::new(1.0, 0.0, 0.0))
            .unwrap();
        scene.insert(first, animator(rig_id, clip_id)).unwrap();
        scene.update();
        let report = sync.sync_scene_and_step(0, &scene.tick_access(), None, &mut runtime);
        assert_eq!(report.created, 1);
        assert!(runtime.instance_id_for_entity(first.packed()).is_some());
        assert_eq!(
            AnimationTick::new(&runtime).status(first),
            AnimatorStatus::Ok
        );
        let matrix = AnimationTick::new(&runtime)
            .joint_world_named(first, "child")
            .unwrap();
        assert!((matrix.w_axis.x - 1.0).abs() < 1.0e-3, "{matrix:?}");
        assert!(matrix.w_axis.y > 1.0 && matrix.w_axis.y < 1.1, "{matrix:?}");

        let second = scene.spawn();
        scene.insert(second, animator(rig_id, clip_id)).unwrap();
        scene.update();
        let report = sync.sync_scene_and_step(1, &scene.tick_access(), None, &mut runtime);
        assert_eq!(report.created, 1);
        assert!(runtime.instance_id_for_entity(second.packed()).is_some());

        scene.remove::<Animator>(first).unwrap();
        scene.update();
        let report = sync.sync_scene_and_step(2, &scene.tick_access(), None, &mut runtime);
        assert_eq!(report.removed, 1);
        assert!(runtime.instance_id_for_entity(first.packed()).is_none());
        assert_eq!(
            AnimationTick::new(&runtime).status(first),
            AnimatorStatus::Inert
        );
    }

    struct Probe {
        entity: Entity,
        events: Vec<(u64, String)>,
        heights: Vec<f32>,
        statuses: Vec<AnimatorStatus>,
    }

    impl Project for Probe {
        fn tick(&mut self, ctx: &mut TickContext<'_>) {
            let names: Vec<String> = ctx
                .animation
                .events(self.entity)
                .map(|event| event.name.to_string())
                .collect();
            for name in names {
                self.events.push((ctx.tick.0, name));
            }
            let y = ctx
                .animation
                .joint_world_named(self.entity, "child")
                .map_or(f32::NAN, |matrix| matrix.w_axis.y);
            self.heights.push(y);
            self.statuses.push(ctx.animation.status(self.entity));
        }
    }

    #[test]
    fn project_tick_reads_event_and_pose_in_the_same_tick_and_replays() {
        fn run(ticks_per_frame: u32) -> (u64, Vec<(u64, String)>, Vec<f32>, Vec<AnimatorStatus>) {
            let (rig, clip, rig_id, clip_id) = fixture();
            let mut runtime = Runtime::new();
            let rig_handle = runtime.register_rig(rig);
            let clip_handle = runtime.register_clip(clip);
            let mut sync = AnimationSync::new();
            sync.register_rig(rig_id, rig_handle);
            sync.register_clip(clip_id, clip_handle);
            let mut scene = Scene::new();
            let entity = scene.spawn();
            scene.insert(entity, animator(rig_id, clip_id)).unwrap();
            scene.update();
            let mut physics =
                physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
            physics.sync(&scene);
            let mut resources = Resources::new();
            let mut particles = ParticleRuntime::new();
            let mut probe = Probe {
                entity,
                events: Vec::new(),
                heights: Vec::new(),
                statuses: Vec::new(),
            };
            let mut tick = 0u64;
            while tick < 40 {
                let step = ticks_per_frame.min((40 - tick) as u32);
                let dt = step as f32 * physics::TICK_INTERVAL;
                let mut hook = ProjectHook {
                    project: &mut probe,
                    resources: &mut resources,
                    particles: &mut particles,
                    animation: &mut runtime,
                    animation_sync: &mut sync,
                };
                let before = physics.tick().0;
                physics
                    .advance_with(dt, Some(&mut scene), Some(&mut hook))
                    .unwrap();
                physics.write_back_interpolated(&mut scene, physics.interpolation_alpha());
                scene.update();
                tick += physics.tick().0 - before;
            }
            let before_render = runtime.state_hash();
            runtime.prepare_render(0.5);
            assert_eq!(before_render, runtime.state_hash());
            (
                runtime.state_hash(),
                probe.events,
                probe.heights,
                probe.statuses,
            )
        }

        let one = run(1);
        let four = run(4);
        assert_eq!(one.0, four.0, "state hash depends on tick batching");
        assert_eq!(one.1, four.1, "events differ across tick batching");
        assert_eq!(one.2, four.2, "poses differ across tick batching");
        assert!(
            one.1.iter().any(|(_, name)| name == "step"),
            "{:?}",
            one.1
        );
        assert!(
            one.3
                .iter()
                .all(|status| *status == AnimatorStatus::Ok)
        );
        assert!(one.2[0] >= 1.0);
        assert!(*one.2.last().unwrap() > one.2[0]);
    }

    struct ThresholdProbe {
        anim_entity: Entity,
        character: Entity,
        event_tick: Option<u64>,
        crossed_tick: Option<u64>,
    }

    impl Project for ThresholdProbe {
        fn tick(&mut self, ctx: &mut TickContext<'_>) {
            if self.event_tick.is_none()
                && ctx
                    .animation
                    .events(self.anim_entity)
                    .any(|event| event.name == "step")
            {
                self.event_tick = Some(ctx.tick.0);
            }
            if self.event_tick.is_some() {
                ctx.out.push(physics::BodyCommand::CharacterVelocity {
                    entity: self.character,
                    velocity: Vec3::new(4.0, 0.0, 0.0),
                });
            }
            if self.crossed_tick.is_none()
                && ctx
                    .physics
                    .character_pose(self.character)
                    .is_some_and(|pose| pose.position.x >= 1.0)
            {
                self.crossed_tick = Some(ctx.tick.0);
            }
        }
    }

    #[test]
    fn event_triggers_a_command_and_threshold_crossing_deterministically() {
        fn run(ticks_per_frame: u32) -> (Option<u64>, Option<u64>, u64) {
            let (rig, clip, rig_id, clip_id) = fixture();
            let mut runtime = Runtime::new();
            let rig_handle = runtime.register_rig(rig);
            let clip_handle = runtime.register_clip(clip);
            let mut sync = AnimationSync::new();
            sync.register_rig(rig_id, rig_handle);
            sync.register_clip(clip_id, clip_handle);
            let mut scene = Scene::new();
            let anim_entity = scene.spawn();
            scene.insert(anim_entity, animator(rig_id, clip_id)).unwrap();
            let character = scene.spawn();
            scene.insert(character, scene::Character::default()).unwrap();
            scene
                .set_local_position(character, Vec3::new(0.0, 0.5, 0.0))
                .unwrap();
            scene.update();
            let mut physics =
                physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
            physics.sync(&scene);
            let mut resources = Resources::new();
            let mut particles = ParticleRuntime::new();
            let mut probe = ThresholdProbe {
                anim_entity,
                character,
                event_tick: None,
                crossed_tick: None,
            };
            let mut tick = 0u64;
            while tick < 100 {
                let step = ticks_per_frame.min((100 - tick) as u32);
                let dt = step as f32 * physics::TICK_INTERVAL;
                let mut hook = ProjectHook {
                    project: &mut probe,
                    resources: &mut resources,
                    particles: &mut particles,
                    animation: &mut runtime,
                    animation_sync: &mut sync,
                };
                let before = physics.tick().0;
                physics
                    .advance_with(dt, Some(&mut scene), Some(&mut hook))
                    .unwrap();
                physics.write_back_interpolated(&mut scene, physics.interpolation_alpha());
                scene.update();
                tick += physics.tick().0 - before;
            }
            (probe.event_tick, probe.crossed_tick, runtime.state_hash())
        }

        let one = run(1);
        let four = run(4);
        assert_eq!(one, four);
        assert!(one.0.is_some(), "event never fired");
        assert!(one.1.unwrap() > one.0.unwrap(), "threshold crossed before event");
    }

    #[test]
    fn spawned_entity_first_ticks_on_the_next_tick_and_removal_invalidates_it() {
        struct Spawner {
            rig_id: AssetId,
            clip_id: AssetId,
            spawned: Option<Entity>,
            statuses: Vec<(u64, AnimatorStatus)>,
        }

        impl Project for Spawner {
            fn tick(&mut self, ctx: &mut TickContext<'_>) {
                match ctx.tick.0 {
                    0 => {
                        ctx.commands.spawn(
                            scene::Spawn::new().with(animator(self.rig_id, self.clip_id)),
                        );
                    }
                    1 => {
                        let (entity, _) = ctx.scene.iter::<Animator>().next().expect("spawned");
                        self.spawned = Some(entity);
                        self.statuses
                            .push((ctx.tick.0, ctx.animation.status(entity)));
                    }
                    2 => {
                        if let Some(entity) = self.spawned {
                            ctx.commands
                                .remove(entity, scene::ComponentId::Animator);
                        }
                    }
                    3 => {
                        if let Some(entity) = self.spawned {
                            self.statuses
                                .push((ctx.tick.0, ctx.animation.status(entity)));
                        }
                    }
                    _ => {}
                }
            }
        }

        let (rig, clip, rig_id, clip_id) = fixture();
        let mut runtime = Runtime::new();
        let rig_handle = runtime.register_rig(rig);
        let clip_handle = runtime.register_clip(clip);
        let mut sync = AnimationSync::new();
        sync.register_rig(rig_id, rig_handle);
        sync.register_clip(clip_id, clip_handle);
        let mut scene = Scene::new();
        scene.update();
        let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
        let mut resources = Resources::new();
        let mut particles = ParticleRuntime::new();
        let mut spawner = Spawner {
            rig_id,
            clip_id,
            spawned: None,
            statuses: Vec::new(),
        };
        for _ in 0..4 {
            let mut hook = ProjectHook {
                project: &mut spawner,
                resources: &mut resources,
                particles: &mut particles,
                animation: &mut runtime,
                animation_sync: &mut sync,
            };
            physics
                .advance_with(physics::TICK_INTERVAL, Some(&mut scene), Some(&mut hook))
                .unwrap();
            scene.update();
        }
        assert_eq!(
            spawner.statuses,
            vec![
                (1, AnimatorStatus::Ok),
                (3, AnimatorStatus::Inert),
            ]
        );
        assert!(runtime.instance_id_for_entity(spawner.spawned.unwrap().packed()).is_none());
    }

    fn root_motion_fixture() -> (Arc<Rig>, Arc<Clip>, AssetId, AssetId) {
        let (rig, _, rig_id, clip_id) = fixture();
        let doc = ClipDocument {
            version: 1,
            guid: "22222222-2222-4222-8222-222222222222".to_string(),
            name: "walk".to_string(),
            rig: "test.rig.ron".to_string(),
            duration: 0.5,
            looping: Looping::Loop,
            root_motion: RootMotionMode::Extract,
            additive: false,
            additive_reference: None,
            bake: BakeDocument::default(),
            events: Vec::new(),
            tracks: vec![TrackDocument {
                joint: "root".to_string(),
                translation: ChannelDocument {
                    interpolation: InterpolationDocument::Linear,
                    keys: vec![
                        animation::VectorKeyDocument {
                            time: 0.0,
                            value: [0.0, 0.0, 0.0],
                        },
                        animation::VectorKeyDocument {
                            time: 0.5,
                            value: [0.0, 0.0, 1.0],
                        },
                    ],
                },
                rotation: animation::RotationChannelDocument::default(),
                scale: animation::VectorChannelDocument::default(),
            }],
        };
        let clip = Arc::new(doc.cook(&rig).unwrap().clip);
        (rig, clip, rig_id, clip_id)
    }

    struct RootMotionProbe {
        anim_entity: Entity,
        character: Entity,
        total: animation::RootMotionDelta,
        root_rest_every_tick: bool,
        ticks: u64,
    }

    impl Project for RootMotionProbe {
        fn tick(&mut self, ctx: &mut TickContext<'_>) {
            let delta = ctx.animation.root_motion(self.anim_entity);
            self.total = animation::compose_root_motion(self.total, delta);
            if let Some(root) = ctx.animation.local_transform(self.anim_entity, 0) {
                if root.translation != animation::Vec3::ZERO
                    || (1.0 - root.rotation.w.abs()) > 1e-4
                {
                    self.root_rest_every_tick = false;
                }
            }
            crate::apply_root_motion(ctx, self.character, delta);
            self.ticks += 1;
        }
    }

    #[test]
    fn root_motion_moves_character_once_and_replays() {
        fn run(ticks_per_frame: u32) -> (u64, animation::RootMotionDelta, f32, bool, u64) {
            let (rig, clip, rig_id, clip_id) = root_motion_fixture();
            let mut runtime = Runtime::new();
            let rig_handle = runtime.register_rig(rig);
            let clip_handle = runtime.register_clip(clip);
            let mut sync = AnimationSync::new();
            sync.register_rig(rig_id, rig_handle);
            sync.register_clip(clip_id, clip_handle);
            let mut scene = Scene::new();
            let anim_entity = scene.spawn();
            scene
                .insert(
                    anim_entity,
                    Animator {
                        rig: rig_id,
                        clip: Some(clip_id),
                        playing: true,
                        looping: Some(AnimatorLoop::Loop),
                        speed: 1.0,
                        root_motion: AnimatorRootMotion::Extract,
                    },
                )
                .unwrap();
            let character = scene.spawn();
            scene.insert(character, scene::Character::default()).unwrap();
            scene
                .set_local_position(character, Vec3::new(0.0, 0.0, 0.0))
                .unwrap();
            scene.update();
            let mut physics =
                physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
            physics.sync(&scene);
            let mut resources = Resources::new();
            let mut particles = ParticleRuntime::new();
            let mut probe = RootMotionProbe {
                anim_entity,
                character,
                total: animation::RootMotionDelta::IDENTITY,
                root_rest_every_tick: true,
                ticks: 0,
            };
            let mut tick = 0u64;
            while tick < 10 {
                let step = ticks_per_frame.min((10 - tick) as u32);
                let dt = step as f32 * physics::TICK_INTERVAL;
                let mut hook = ProjectHook {
                    project: &mut probe,
                    resources: &mut resources,
                    particles: &mut particles,
                    animation: &mut runtime,
                    animation_sync: &mut sync,
                };
                let before = physics.tick().0;
                physics
                    .advance_with(dt, Some(&mut scene), Some(&mut hook))
                    .unwrap();
                physics.write_back_interpolated(&mut scene, physics.interpolation_alpha());
                scene.update();
                tick += physics.tick().0 - before;
            }
            let z = physics
                .character_pose(character)
                .map_or(f32::NAN, |pose| pose.position.z);
            (
                runtime.state_hash(),
                probe.total,
                z,
                probe.root_rest_every_tick,
                probe.ticks,
            )
        }

        let one = run(1);
        let four = run(4);
        assert_eq!(one.0, four.0, "root motion replay hash differs");
        assert!(one.3, "root joint pose was not neutral during root motion");
        assert_eq!(one.4, 10);
        // 10 ticks * 1024 / 32768 units along +Z = 0.3125.
        assert!((one.1.translation.z - 0.3125).abs() < 1e-3, "{:?}", one.1.translation);
        assert!((one.1.translation.x).abs() < 1e-6);
        assert!((one.1.translation.y).abs() < 1e-6);
        assert!(
            (one.2 - one.1.translation.z).abs() < 2e-3,
            "character moved {} but delta sum was {}",
            one.2,
            one.1.translation.z
        );
        assert!((four.2 - one.2).abs() < 1e-5);
        assert!((four.1.translation.z - one.1.translation.z).abs() < 1e-5);
    }

    #[test]
    fn animation_hash_matches_with_and_without_a_physics_world() {
        let (rig, clip, rig_id, clip_id) = fixture();
        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene.insert(entity, animator(rig_id, clip_id)).unwrap();
        scene.update();

        let mut direct_runtime = Runtime::new();
        let rig_handle = direct_runtime.register_rig(rig.clone());
        let clip_handle = direct_runtime.register_clip(clip.clone());
        let mut direct_sync = AnimationSync::new();
        direct_sync.register_rig(rig_id, rig_handle);
        direct_sync.register_clip(clip_id, clip_handle);
        for tick in 0..10 {
            let access = scene.tick_access();
            direct_sync.sync_scene_and_step(tick, &access, None, &mut direct_runtime);
        }

        let mut physics_runtime = Runtime::new();
        let rig_handle = physics_runtime.register_rig(rig);
        let clip_handle = physics_runtime.register_clip(clip);
        let mut physics_sync = AnimationSync::new();
        physics_sync.register_rig(rig_id, rig_handle);
        physics_sync.register_clip(clip_id, clip_handle);
        let mut physics = physics::Physics::new(&physics::PhysicsSettings::default()).unwrap();
        physics.sync(&scene);
        struct Empty;
        impl Project for Empty {}
        let mut project = Empty;
        let mut resources = Resources::new();
        let mut particles = ParticleRuntime::new();
        for _ in 0..10 {
            let mut hook = ProjectHook {
                project: &mut project,
                resources: &mut resources,
                particles: &mut particles,
                animation: &mut physics_runtime,
                animation_sync: &mut physics_sync,
            };
            physics
                .advance_with(physics::TICK_INTERVAL, Some(&mut scene), Some(&mut hook))
                .unwrap();
            physics.write_back(&mut scene);
            scene.update();
        }
        assert_eq!(direct_runtime.state_hash(), physics_runtime.state_hash());
    }

    #[test]
    fn lua_animation_commands_reach_the_fixed_tick() {
        let (rig, clip, rig_id, clip_id) = fixture();
        let rig_hash = rig.rig_hash();
        let folder = std::env::temp_dir().join(format!(
            "engine-game-{}-lua-animation",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&folder);
        let scripts = folder.join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(
            scripts.join("drive.luau"),
            r#"
local M = {}
function M.update(world, self, dt, me)
    self.frame = (self.frame or 0) + 1
    local clip = "22222222-2222-4222-8222-222222222222"
    if self.frame == 1 then
        animation.play(me, clip, { looping = "loop", speed = 1 })
        self.layer = animation.add_layer(me, clip, { weight = 0.5 })
        animation.set_ik_goal(me, "child", vector.create(10, 0, -1), {
            forward = vector.create(0, 0, -1),
            pole = vector.create(1, 0, 0),
            weight = 1,
        })
    elseif self.frame == 2 then
        animation.remove_layer(me, self.layer)
    elseif self.frame == 3 then
        animation.play(me, "33333333-3333-4333-8333-333333333333")
    end
end
return M
"#,
        )
        .unwrap();

        let mut scene = Scene::new();
        let entity = scene.spawn();
        scene
            .insert(
                entity,
                Animator {
                    rig: rig_id,
                    clip: None,
                    playing: true,
                    looping: None,
                    speed: 1.0,
                    root_motion: AnimatorRootMotion::None,
                },
            )
            .unwrap();
        scene
            .insert(
                entity,
                scene::Script {
                    module: "drive.luau".to_string(),
                },
            )
            .unwrap();
        scene
            .set_local_position(entity, Vec3::new(10.0, 0.0, 0.0))
            .unwrap();
        scene.update();

        let mut game = crate::Game::new(&crate::GameSettings::default()).unwrap();
        game.set_script_root(&scripts);
        game.set_playing(true);
        let catalog = game.animation_catalog();
        catalog.set_rig(rig_id, rig_hash, vec!["root".into(), "child".into()]);
        catalog.set_clip(clip_id, rig_hash);

        let mut runtime = Runtime::new();
        let rig_handle = runtime.register_rig(rig);
        let clip_handle = runtime.register_clip(clip);
        let mut sync = AnimationSync::new();
        sync.register_rig(rig_id, rig_handle);
        sync.register_clip(clip_id, clip_handle);

        let mut run_frame = |game: &mut crate::Game, runtime: &mut Runtime, sync: &mut AnimationSync, tick: u64| {
            game.update(
                &mut scene,
                None,
                &input::Input::default(),
                crate::Capture::default(),
                1.0 / 64.0,
            )
            .unwrap();
            let commands = game.take_animation_commands();
            sync.queue_script_commands(commands);
            sync.sync_scene_and_step(tick, &scene.tick_access(), None, runtime);
        };

        run_frame(&mut game, &mut runtime, &mut sync, 0);
        let instance = runtime.instance_for_entity(entity.packed()).unwrap();
        assert_eq!(
            instance.normal_layer(0).map(|layer| layer.clip),
            Some(clip_handle)
        );
        assert_eq!(instance.active_additive_layers(), 1);
        let goal = instance.ik_goals()[0].expect("ik goal");
        let animation::IkConstraint::Aim(aim) = goal else {
            panic!("expected aim goal");
        };
        assert!((aim.target.x).abs() < 1e-4, "{:?}", aim.target);
        assert!((aim.target.y).abs() < 1e-4, "{:?}", aim.target);
        assert!((aim.target.z + 1.0).abs() < 1e-4, "{:?}", aim.target);
        assert_eq!(aim.joint, 1);
        assert!((aim.forward.z + 1.0).abs() < 1e-4);

        run_frame(&mut game, &mut runtime, &mut sync, 1);
        assert_eq!(
            runtime
                .instance_for_entity(entity.packed())
                .unwrap()
                .active_additive_layers(),
            0
        );
        assert_eq!(
            runtime
                .instance_for_entity(entity.packed())
                .unwrap()
                .normal_layer(0)
                .map(|layer| layer.clip),
            Some(clip_handle)
        );

        run_frame(&mut game, &mut runtime, &mut sync, 2);
        let warning = sync.take_error().expect("missing clip warning");
        assert!(warning.contains("missing or failed to load"), "{warning}");
        assert_eq!(
            runtime
                .instance_for_entity(entity.packed())
                .unwrap()
                .normal_layer(0)
                .map(|layer| layer.clip),
            Some(clip_handle)
        );

        game.stop(&mut scene);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
