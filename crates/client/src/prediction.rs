//! Client-side prediction of the local owner using the project's shared simulation.
//!
//! The predictor owns a separate [`SimWorld`] that runs only the whitelisted predicted systems.
//! It keeps a ring of predicted owner states by command sequence and a bounded queue of commands
//! not yet confirmed by a snapshot, then compares against the authoritative owner state and
//! replays pending commands when they diverge.

use std::collections::VecDeque;

use replication::{
    ArchetypeId, EntityState, NetId as EntityNetId, NetValue, OwnerMotion, ResolvedSchema,
    TransformState, WorldState, write_entity,
};
use scene::Entity;
use sim::{InputCommand, InputPacket, NetId as SimNetId, SimWorld, Simulation, TickInput};

#[derive(Clone, Copy, Debug)]
pub struct PredictionConfig {
    pub max_history: usize,
    pub max_pending: usize,
    pub max_empty_ticks: u32,
    pub epsilon_translation: f32,
    pub epsilon_rotation: f32,
    pub epsilon_value: f32,
    pub epsilon_velocity: f32,
    pub hard_reset_distance: f32,
    pub archetype: ArchetypeId,
}

impl Default for PredictionConfig {
    fn default() -> Self {
        Self {
            max_history: 128,
            max_pending: 256,
            max_empty_ticks: 8,
            epsilon_translation: 0.02,
            epsilon_rotation: 0.005,
            epsilon_value: 0.05,
            epsilon_velocity: 0.35,
            hard_reset_distance: 2.0,
            archetype: ArchetypeId(0),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PredictionOutcome {
    pub state: Option<EntityState>,
    pub corrected: bool,
    pub hard_reset: bool,
    pub empty_steps: u32,
    pub correction_distance: f32,
    pub pending: usize,
}

/// Object-safe bridge between the generic mirror client and a project's shared simulation.
pub trait PredictionSink<C: InputCommand> {
    fn configure(&mut self, schema: &ResolvedSchema);
    fn reset(&mut self);
    /// The full replicated world state of the snapshot being applied, delivered before
    /// reconciliation and replay. Projects mirror server-authoritative obstacles (doors, moving
    /// platforms) into their prediction world here; the default keeps owner-only prediction.
    fn apply_world(&mut self, _world: &WorldState, _schema: &ResolvedSchema) {}
    /// Seeds the predictor with the current authoritative owner state when it is attached, so
    /// the first predicted command starts from the server's components instead of defaults.
    fn seed_owner_state(&mut self, _state: &EntityState) {}
    fn predict(&mut self, seq: u32, command: &C) -> Option<EntityState>;
    fn reconcile(
        &mut self,
        last_cmd_seq: u32,
        last_cmd_tick: u32,
        snapshot_tick: u64,
        authoritative: Option<&EntityState>,
        authoritative_motion: Option<OwnerMotion>,
    ) -> PredictionOutcome;
    fn current_state(&self) -> Option<EntityState>;
    /// Commands predicted but not yet confirmed by a snapshot.
    fn pending(&self) -> usize {
        0
    }
}

/// Prediction owner backed by a headless [`SimWorld`] and the project's [`Simulation`].
pub struct PredictionWorld<S: Simulation> {
    world: SimWorld<S>,
    owner: SimNetId,
    entity: Entity,
    config: PredictionConfig,
    schema: Option<ResolvedSchema>,
    history: VecDeque<(u32, EntityState, Option<OwnerMotion>)>,
    pending: VecDeque<(u32, S::Command)>,
    current: Option<EntityState>,
    overflowed: bool,
}

impl<S: Simulation> PredictionWorld<S> {
    pub fn new(
        mut world: SimWorld<S>,
        owner: EntityNetId,
        entity: Entity,
        config: PredictionConfig,
    ) -> Self {
        let sim_owner = SimNetId(owner.0);
        if world.net_id(entity).is_none() {
            let _ = world.insert_net_id(sim_owner, entity);
        }
        Self {
            world,
            owner: sim_owner,
            entity,
            config,
            schema: None,
            history: VecDeque::new(),
            pending: VecDeque::new(),
            current: None,
            overflowed: false,
        }
    }

    pub fn world(&self) -> &SimWorld<S> {
        &self.world
    }

    pub fn world_mut(&mut self) -> &mut SimWorld<S> {
        &mut self.world
    }

    pub fn config(&self) -> &PredictionConfig {
        &self.config
    }

    pub fn pending_commands(&self) -> &VecDeque<(u32, S::Command)> {
        &self.pending
    }

    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    fn capture(&self, schema: &ResolvedSchema) -> Option<EntityState> {
        let id = EntityNetId(self.owner.0);
        let state = WorldState::capture(
            self.world.scene(),
            schema,
            [(id, self.entity, self.config.archetype)],
        )
        .ok()?;
        state.get(id).cloned()
    }

    fn capture_motion(&self) -> Option<OwnerMotion> {
        let entity = self.entity;
        let physics = self.world.physics();
        let pose = physics.character_pose(entity)?;
        let velocity = physics.character_velocity(entity)?;
        Some(OwnerMotion {
            linear_velocity: velocity,
            on_ground: pose.on_ground,
        })
    }

    fn set_state(
        &mut self,
        state: &EntityState,
        motion: Option<OwnerMotion>,
        schema: &ResolvedSchema,
    ) -> bool {
        if write_entity(self.world.scene_mut(), self.entity, schema, state).is_err() {
            return false;
        }
        self.world.scene_mut().update();
        self.world.sync();
        if let Some(motion) = motion {
            let entity = self.entity;
            self.world.physics_mut().set_character_state(
                entity,
                state.transform.translation,
                motion.linear_velocity,
                motion.on_ground,
            );
        }
        true
    }

    fn step_world(&mut self, command: Option<&S::Command>) {
        let owner = self.owner;
        let input = self
            .world
            .resources_mut()
            .get_or_insert_with(TickInput::<S::Command>::new);
        input.clear();
        input.set(owner, command.copied().unwrap_or_default());
        let _ = self.world.step_predicted();
    }

    fn push_history(&mut self, seq: u32, state: EntityState, motion: Option<OwnerMotion>) {
        self.history.push_back((seq, state, motion));
        let max = self.config.max_history.max(1);
        while self.history.len() > max {
            self.history.pop_front();
        }
    }

    fn history_state(&self, seq: u32) -> Option<(EntityState, Option<OwnerMotion>)> {
        self.history
            .iter()
            .rev()
            .find(|(entry_seq, _, _)| *entry_seq == seq)
            .map(|(_, state, motion)| (state.clone(), *motion))
    }

    fn replay_pending(
        &mut self,
        schema: &ResolvedSchema,
        pending: Vec<(u32, S::Command)>,
    ) -> Option<EntityState> {
        self.pending.clear();
        for (seq, command) in pending {
            self.step_world(Some(&command));
            if let Some(state) = self.capture(schema) {
                let motion = self.capture_motion();
                self.current = Some(state.clone());
                self.push_history(seq, state, motion);
            }
            self.pending.push_back((seq, command));
        }
        if let Some(state) = self.capture(schema) {
            self.current = Some(state.clone());
        }
        self.current.clone()
    }
}

impl<S: Simulation> PredictionSink<S::Command> for PredictionWorld<S> {
    fn configure(&mut self, schema: &ResolvedSchema) {
        self.schema = Some(schema.clone());
        self.current = self.capture(schema);
    }

    fn seed_owner_state(&mut self, state: &EntityState) {
        let Some(schema) = self.schema.clone() else {
            return;
        };
        if self.set_state(state, None, &schema) {
            self.current = self.capture(&schema);
        }
    }

    fn reset(&mut self) {
        self.history.clear();
        self.pending.clear();
        self.overflowed = false;
        if let Some(schema) = self.schema.clone() {
            self.current = self.capture(&schema);
        } else {
            self.current = None;
        }
    }

    fn predict(&mut self, seq: u32, command: &S::Command) -> Option<EntityState> {
        let schema = self.schema.clone()?;
        if self.pending.len() >= self.config.max_pending.max(1) {
            self.pending.clear();
            self.history.clear();
            self.overflowed = true;
        }
        self.step_world(Some(command));
        let state = self.capture(&schema)?;
        let motion = self.capture_motion();
        self.current = Some(state.clone());
        self.push_history(seq, state.clone(), motion);
        self.pending.push_back((seq, *command));
        Some(state)
    }

    fn reconcile(
        &mut self,
        last_cmd_seq: u32,
        last_cmd_tick: u32,
        snapshot_tick: u64,
        authoritative: Option<&EntityState>,
        authoritative_motion: Option<OwnerMotion>,
    ) -> PredictionOutcome {
        let Some(schema) = self.schema.clone() else {
            return PredictionOutcome::default();
        };
        let Some(authoritative) = authoritative.cloned() else {
            return PredictionOutcome::default();
        };
        let had_current = self.current.is_some();
        let pending_after: Vec<(u32, S::Command)> = self
            .pending
            .iter()
            .filter(|(seq, _)| *seq > last_cmd_seq)
            .copied()
            .collect();
        let empty_steps64 = if last_cmd_tick == 0 {
            0
        } else {
            snapshot_tick.saturating_sub(u64::from(last_cmd_tick))
        };
        let empty_steps = empty_steps64.min(u64::from(u32::MAX)) as u32;
        let overflowed = std::mem::take(&mut self.overflowed);

        let mut matched = false;
        let mut compare_failed = false;
        let mut base_missing = false;
        let mut correction_distance = 0.0f32;
        let empty_too_old = empty_steps64 > u64::from(self.config.max_empty_ticks);
        if last_cmd_seq > 0 && !overflowed && !empty_too_old {
            if let Some((base, base_motion)) = self.history_state(last_cmd_seq) {
                if self.set_state(&base, base_motion, &schema) {
                    for _ in 0..empty_steps {
                        self.step_world(None);
                    }
                    if let Some(predicted) = self.capture(&schema) {
                        let predicted_motion = self.capture_motion();
                        if states_close(&predicted, &authoritative, &self.config)
                            && motion_close(predicted_motion, authoritative_motion, &self.config)
                        {
                            matched = true;
                        } else {
                            compare_failed = true;
                            correction_distance = translation_distance(&predicted, &authoritative);
                        }
                    }
                }
            } else {
                base_missing = true;
            }
        }

        if last_cmd_seq > 0 && matched {
            self.history.retain(|(seq, _, _)| *seq <= last_cmd_seq);
            let state = self.replay_pending(&schema, pending_after);
            return PredictionOutcome {
                state,
                corrected: false,
                hard_reset: false,
                empty_steps,
                correction_distance: 0.0,
                pending: self.pending.len(),
            };
        }

        // Hard reset: start from the quantized authoritative state at snapshot tick and replay
        // every pending command after the confirmed sequence.
        if !self.set_state(&authoritative, authoritative_motion, &schema) {
            return PredictionOutcome::default();
        }
        self.pending.clear();
        self.history.clear();
        if last_cmd_seq > 0 {
            self.push_history(
                last_cmd_seq,
                authoritative.clone(),
                authoritative_motion,
            );
        }
        let state = self.replay_pending(&schema, pending_after);
        let hard_reset = had_current
            && (overflowed
                || last_cmd_seq > 0 && base_missing
                || empty_too_old
                || correction_distance >= self.config.hard_reset_distance);
        let corrected = had_current && (last_cmd_seq > 0 || compare_failed);
        PredictionOutcome {
            state,
            corrected,
            hard_reset,
            empty_steps,
            correction_distance,
            pending: self.pending.len(),
        }
    }

    fn current_state(&self) -> Option<EntityState> {
        self.current.clone()
    }

    fn pending(&self) -> usize {
        self.pending.len()
    }
}

fn translation_distance(a: &EntityState, b: &EntityState) -> f32 {
    (a.transform.translation - b.transform.translation).length()
}

fn motion_close(a: Option<OwnerMotion>, b: Option<OwnerMotion>, config: &PredictionConfig) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            (a.linear_velocity - b.linear_velocity).length() <= config.epsilon_velocity
                && a.on_ground == b.on_ground
        }
        _ => true,
    }
}

fn normalize_quat(value: scene::Quat) -> scene::Quat {
    let length = value.length();
    if value.is_finite() && length > 1.0e-6 {
        value / length
    } else {
        scene::Quat::IDENTITY
    }
}

fn quat_close(a: scene::Quat, b: scene::Quat, epsilon: f32) -> bool {
    let dot = normalize_quat(a).dot(normalize_quat(b)).abs();
    dot >= 1.0 - epsilon
}

fn vec3_close(a: scene::Vec3, b: scene::Vec3, epsilon: f32) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs().max_element() <= epsilon
}

fn value_close(a: &NetValue, b: &NetValue, epsilon: f32) -> bool {
    match (a, b) {
        (NetValue::Bool(a), NetValue::Bool(b)) => a == b,
        (NetValue::I32(a), NetValue::I32(b)) => a == b,
        (NetValue::U32(a), NetValue::U32(b)) => a == b,
        (NetValue::Enum(a), NetValue::Enum(b)) => a == b,
        (NetValue::String(a), NetValue::String(b)) => a == b,
        (NetValue::AssetId(a), NetValue::AssetId(b)) => a == b,
        (NetValue::F32(a), NetValue::F32(b)) => (*a - *b).abs() <= epsilon,
        (NetValue::Vec2(a), NetValue::Vec2(b)) => (a.x - b.x).abs() <= epsilon && (a.y - b.y).abs() <= epsilon,
        (NetValue::Vec3(a), NetValue::Vec3(b)) => vec3_close(*a, *b, epsilon),
        (NetValue::Vec4(a), NetValue::Vec4(b)) => {
            (a.x - b.x).abs() <= epsilon
                && (a.y - b.y).abs() <= epsilon
                && (a.z - b.z).abs() <= epsilon
                && (a.w - b.w).abs() <= epsilon
        }
        (NetValue::Quat(a), NetValue::Quat(b)) => quat_close(*a, *b, epsilon),
        _ => false,
    }
}

fn transform_close(a: &TransformState, b: &TransformState, config: &PredictionConfig) -> bool {
    vec3_close(a.translation, b.translation, config.epsilon_translation)
        && vec3_close(a.scale, b.scale, config.epsilon_value)
        && quat_close(a.rotation, b.rotation, config.epsilon_rotation)
}

/// Compares only the fields a client predicts, with quantization/float tolerances.
pub fn states_close(a: &EntityState, b: &EntityState, config: &PredictionConfig) -> bool {
    if !transform_close(&a.transform, &b.transform, config) {
        return false;
    }
    if a.components.len() != b.components.len() {
        return false;
    }
    for (id, component) in &a.components {
        let Some(other) = b.components.get(id) else {
            return false;
        };
        if component.fields.len() != other.fields.len() {
            return false;
        }
        for (field, value) in &component.fields {
            let Some(other_value) = other.fields.get(field) else {
                return false;
            };
            if !value_close(value, other_value, config.epsilon_value) {
                return false;
            }
        }
    }
    true
}

/// Helper used by tests and simple clients to build the input packet for an epoch.
pub fn input_packet<C: InputCommand>(epoch: u32, commands: &[sim::SequencedCommand<C>]) -> Vec<u8> {
    InputPacket {
        epoch,
        commands: commands.to_vec(),
    }
    .encode()
}
