use std::sync::Arc;

use glam::{Mat4, Vec3};
use scene::{Entity, ParticleEmitter};

use crate::budget::{
    Admission, AdmissionRejection, Backend, CPU_POOL_CAPACITY, GPU_POOL_MAX_CAPACITY,
    ParticleBudget,
};
use crate::collision::{
    ColliderSnapshot, CollisionParams, CollisionScratch, ContactReason, KillPlane,
    resolve_contacts_into, substep_plan,
};
use crate::command::{
    CpuInstanceDesc, InstanceParams, ParticleCommand, ParticleCommandBuffer, effective_seed,
    sanitize_scale,
};
use crate::curve::{sample_color_lut, sample_scalar_lut};
use crate::document::{BlendMode, CollisionMode, FrameMode, LightingMode, RenderMode};
use crate::gpu::{
    PARTICLE_FLAG_ADDITIVE, PARTICLE_FLAG_COLLIDE, PARTICLE_FLAG_KILL_ON_CONTACT,
    PARTICLE_FLAG_LIT, PARTICLE_FLAG_STRETCH, RenderParticle,
};
use crate::math;
use crate::metrics::{ParticleMetrics, RuntimeMetrics};
use crate::pod::{
    EVENT_BIT_COLLISION, EVENT_BIT_DEATH, EmitterPod, MODULE_KIND_COLLISION, MODULE_KIND_DRAG,
    MODULE_KIND_GRAVITY, MODULE_KIND_KILL_PLANE, MODULE_KIND_TURBULENCE, MODULE_KIND_WIND,
};
use crate::rng::{
    DOMAIN_DIRECTION_X, DOMAIN_DIRECTION_Y, DOMAIN_FRAME, DOMAIN_LIFETIME, DOMAIN_NORMAL_X,
    DOMAIN_NORMAL_Y, DOMAIN_POSITION_X, DOMAIN_POSITION_Y, DOMAIN_POSITION_Z, DOMAIN_ROTATION,
    DOMAIN_SPEED, hash_u32, range_f32, range_u32, unit_f32,
};
use crate::{CookedEffect, MAX_BURSTS, MAX_EMITTERS};

pub const SIM_TICK: f32 = 1.0 / 64.0;
pub const MAX_EVENTS_PER_TICK: usize = 256;
pub const MAX_RUNTIME_INSTANCES: usize = 256;
pub const GRAVITY: f32 = 9.81;
pub const CPU_RUNTIME_MEMORY_BUDGET: usize = 8 * 1024 * 1024;

const NO_INSTANCE: u64 = u64::MAX;
const NO_SLOT: u32 = u32::MAX;

const MAX_STEP_TURBULENCE: usize = 8;
const MAX_STEP_KILL_PLANES: usize = 16;

#[derive(Clone, Copy, Debug)]
struct TurbulenceSpec {
    strength: f32,
    frequency: f32,
    octaves: u8,
}

#[derive(Clone, Copy, Debug)]
struct EmitterStep {
    base_acceleration: Vec3,
    drag: f32,
    turbulence: [TurbulenceSpec; MAX_STEP_TURBULENCE],
    turbulence_count: u8,
    turbulence_overflow: bool,
    collision: Option<CollisionParams>,
    collision_layers: u32,
    max_contacts: u8,
    kill_planes: [KillPlane; MAX_STEP_KILL_PLANES],
    kill_plane_count: u8,
    kill_planes_overflow: bool,
    steps: u8,
    step: f32,
    event_mask: u32,
}

impl Default for EmitterStep {
    fn default() -> Self {
        Self {
            base_acceleration: Vec3::ZERO,
            drag: 0.0,
            turbulence: [TurbulenceSpec {
                strength: 0.0,
                frequency: 0.0,
                octaves: 1,
            }; MAX_STEP_TURBULENCE],
            turbulence_count: 0,
            turbulence_overflow: false,
            collision: None,
            collision_layers: 0,
            max_contacts: 0,
            kill_planes: [KillPlane {
                normal: Vec3::Y,
                offset: 0.0,
            }; MAX_STEP_KILL_PLANES],
            kill_plane_count: 0,
            kill_planes_overflow: false,
            steps: 1,
            step: 0.0,
            event_mask: 0,
        }
    }
}

fn compile_emitter_step(
    effect: &CookedEffect,
    emitter: &EmitterPod,
    dt: f32,
) -> EmitterStep {
    let mut compiled = EmitterStep {
        collision_layers: effect.params.collision_layers,
        event_mask: emitter.event_mask,
        ..EmitterStep::default()
    };
    let module_start = emitter.module_start as usize;
    let module_end = module_start + emitter.module_count as usize;
    let modules = effect.modules.get(module_start..module_end).unwrap_or(&[]);
    let mut gravity = 0.0f32;
    let mut wind = Vec3::ZERO;
    let mut drag = 0.0f32;
    for module in modules {
        match module.kind {
            MODULE_KIND_GRAVITY => gravity += module.params[0],
            MODULE_KIND_WIND => wind += Vec3::from_array(module.vector),
            MODULE_KIND_DRAG => drag += module.params[0],
            MODULE_KIND_TURBULENCE => {
                let spec = TurbulenceSpec {
                    strength: module.params[0],
                    frequency: module.params[1],
                    octaves: module.params[2].clamp(1.0, 3.0) as u8,
                };
                let count = compiled.turbulence_count as usize;
                if count < MAX_STEP_TURBULENCE {
                    compiled.turbulence[count] = spec;
                    compiled.turbulence_count += 1;
                } else {
                    compiled.turbulence_overflow = true;
                }
            }
            MODULE_KIND_COLLISION => {
                compiled.collision = Some(CollisionParams {
                    mode: if module.flags == CollisionMode::Kill.code() {
                        CollisionMode::Kill
                    } else {
                        CollisionMode::Bounce
                    },
                    restitution: module.params[0],
                    friction: module.params[1],
                    max_contacts: module.params[2].max(1.0) as u8,
                });
            }
            MODULE_KIND_KILL_PLANE => {
                let plane = KillPlane {
                    normal: Vec3::from_array(module.vector).normalize_or_zero(),
                    offset: module.scalar,
                };
                let count = compiled.kill_plane_count as usize;
                if count < MAX_STEP_KILL_PLANES {
                    compiled.kill_planes[count] = plane;
                    compiled.kill_plane_count += 1;
                } else {
                    compiled.kill_planes_overflow = true;
                }
            }
            _ => {}
        }
    }
    compiled.base_acceleration = Vec3::NEG_Y * GRAVITY * gravity + wind;
    compiled.drag = drag;
    let has_collision = compiled.collision.is_some();
    let has_kill_planes =
        compiled.kill_plane_count > 0 || compiled.kill_planes_overflow;
    let (steps, step) = if has_collision || has_kill_planes {
        substep_plan(dt)
    } else {
        (1, dt)
    };
    compiled.steps = steps.min(u32::from(u8::MAX)) as u8;
    compiled.step = step;
    compiled.max_contacts = compiled
        .collision
        .map(|params| usize::from(params.max_contacts))
        .unwrap_or(0)
        .min(crate::collision::MAX_CONTACTS) as u8;
    compiled
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleEventKind {
    Collision,
    Death,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeathReason {
    Age,
    Contact,
    KillPlane,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleEvent {
    pub instance_id: u64,
    pub owner: Option<Entity>,
    pub emitter: u32,
    pub serial: u32,
    pub kind: ParticleEventKind,
    pub collider: Option<Entity>,
    pub position: Vec3,
    pub normal: Vec3,
    pub velocity_before: Vec3,
    pub contact: Option<ContactReason>,
    pub death: Option<DeathReason>,
}

#[derive(Clone, Copy, Debug)]
struct CpuSlot {
    alive: bool,
    position: Vec3,
    previous: Vec3,
    velocity: Vec3,
    age: f32,
    lifetime: f32,
    serial: u32,
    emitter: u8,
    rotation: f32,
    previous_rotation: f32,
    angular_velocity: f32,
    free_next: u32,
}

impl Default for CpuSlot {
    fn default() -> Self {
        Self {
            alive: false,
            position: Vec3::ZERO,
            previous: Vec3::ZERO,
            velocity: Vec3::ZERO,
            age: 0.0,
            lifetime: 1.0,
            serial: 0,
            emitter: 0,
            rotation: 0.0,
            previous_rotation: 0.0,
            angular_velocity: 0.0,
            free_next: NO_SLOT,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct EmitterState {
    time: f32,
    carry: f32,
    next_serial: u32,
    burst_mask: u32,
    cycle: u32,
    command_burst: u32,
    free_head: u32,
    next_unalloc: u32,
    base: u32,
    capacity: u32,
    live: u32,
}

impl Default for EmitterState {
    fn default() -> Self {
        Self {
            time: 0.0,
            carry: 0.0,
            next_serial: 0,
            burst_mask: 0,
            cycle: 0,
            command_burst: 0,
            free_head: NO_SLOT,
            next_unalloc: 0,
            base: 0,
            capacity: 0,
            live: 0,
        }
    }
}

pub struct CpuInstance {
    pub id: u64,
    pub effect: Arc<CookedEffect>,
    pub backend: Backend,
    pub playing: bool,
    pub seed: u32,
    pub component_seed: u32,
    pub game_seed: u64,
    pub stable_order: u64,
    pub world: Mat4,
    pub tint: [f32; 4],
    pub rate_scale: f32,
    pub time_scale: f32,
    pub size_scale: f32,
    pub entity: Option<Entity>,
    pub from_component: bool,
    pub admission: Admission,
    /// Host-side simulated time for GPU instances, used to detect finished one-shot effects.
    pub gpu_elapsed: f32,
    emitters: [EmitterState; MAX_EMITTERS],
}

impl CpuInstance {
    pub fn slot_start(&self) -> u32 {
        if self.backend.is_gpu() {
            self.admission.gpu.map(|slice| slice.start).unwrap_or(0)
        } else {
            self.admission.cpu.map(|slice| slice.start).unwrap_or(0)
        }
    }

    pub fn slot_capacity(&self) -> u32 {
        if self.backend.is_gpu() {
            self.admission.gpu.map(|slice| slice.count).unwrap_or(0)
        } else {
            self.admission.cpu.map(|slice| slice.count).unwrap_or(0)
        }
    }

    pub fn live_count(&self) -> u32 {
        self.emitters
            .iter()
            .take(self.effect.emitters.len())
            .map(|emitter| emitter.live)
            .sum()
    }

    /// A non-looping instance whose emitters finished and whose particles have all died.
    pub fn is_finished(&self) -> bool {
        if self.effect.emitters.is_empty() {
            return false;
        }
        if self.backend.is_gpu() {
            let mut finished_at = 0.0f32;
            for emitter in &self.effect.emitters {
                if emitter.spawn_loop != 0 {
                    return false;
                }
                let end = emitter.spawn_delay.max(0.0)
                    + emitter.spawn_duration.max(1.0e-6)
                    + emitter.lifetime[1].max(0.0);
                finished_at = finished_at.max(end);
            }
            return self.gpu_elapsed >= finished_at;
        }
        let mut finished = true;
        for (index, emitter) in self.effect.emitters.iter().enumerate().take(MAX_EMITTERS) {
            if emitter.spawn_loop != 0 {
                return false;
            }
            let state = &self.emitters[index];
            let end = emitter.spawn_delay.max(0.0)
                + emitter.spawn_duration.max(1.0e-6)
                + emitter.lifetime[1].max(0.0);
            if state.live > 0 || state.time < end {
                finished = false;
            }
        }
        finished
    }

    fn reset(&mut self, slots: &mut [CpuSlot]) {
        for slot in slots {
            slot.alive = false;
            slot.free_next = NO_SLOT;
        }
        self.emitters = [EmitterState::default(); MAX_EMITTERS];
        let mut base = self.slot_start();
        for (emitter_index, emitter) in self.effect.emitters.iter().enumerate() {
            if emitter_index >= MAX_EMITTERS {
                break;
            }
            let state = &mut self.emitters[emitter_index];
            state.base = base;
            state.capacity = emitter.max_particles;
            state.next_unalloc = base;
            base = base.saturating_add(emitter.max_particles);
        }
    }
}

pub struct CpuRuntime {
    slots: Vec<CpuSlot>,
    slot_owner: Vec<u64>,
    instances: Vec<CpuInstance>,
    budget: ParticleBudget,
    next_instance_id: u64,
    events: Vec<ParticleEvent>,
    events_dropped: u32,
    scratch: CollisionScratch,
    last_tick: u64,
    spawn_dropped: u64,
    metrics: RuntimeMetrics,
}

impl Default for CpuRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl CpuRuntime {
    pub fn new() -> Self {
        let budget = ParticleBudget::new(CPU_POOL_CAPACITY, GPU_POOL_MAX_CAPACITY, false);
        Self::with_budget(budget)
    }

    pub fn with_budget(budget: ParticleBudget) -> Self {
        let capacity = budget.cpu_capacity() as usize;
        let mut instances = Vec::with_capacity(MAX_RUNTIME_INSTANCES);
        instances.reserve(MAX_RUNTIME_INSTANCES);
        Self {
            slots: vec![CpuSlot::default(); capacity],
            slot_owner: vec![NO_INSTANCE; capacity],
            instances,
            budget,
            next_instance_id: 1,
            events: Vec::with_capacity(MAX_EVENTS_PER_TICK),
            events_dropped: 0,
            scratch: CollisionScratch::with_capacity(64),
            last_tick: 0,
            spawn_dropped: 0,
            metrics: RuntimeMetrics::new(),
        }
    }

    pub fn metrics(&self) -> ParticleMetrics {
        self.metrics.snapshot()
    }

    /// Heap memory owned by the simulation pools and scratch buffers.
    pub fn memory_bytes(&self) -> usize {
        self.slots.capacity() * std::mem::size_of::<CpuSlot>()
            + self.slot_owner.capacity() * std::mem::size_of::<u64>()
            + self.instances.capacity() * std::mem::size_of::<CpuInstance>()
            + self.events.capacity() * std::mem::size_of::<ParticleEvent>()
            + self.scratch.memory_bytes()
    }

    fn refresh_metrics(&self) {
        let mut deterministic = 0u32;
        let mut cpu_visual = 0u32;
        let mut gpu = 0u32;
        for instance in &self.instances {
            match instance.backend {
                Backend::CpuDeterministic => deterministic += 1,
                Backend::CpuVisual => cpu_visual += 1,
                Backend::Gpu => gpu += 1,
            }
        }
        self.metrics.store_instances(
            self.instances.len() as u32,
            deterministic,
            cpu_visual,
            gpu,
            self.budget.cpu_used(),
            self.budget.gpu_used(),
        );
        self.metrics.store_spawn_drops(self.spawn_dropped);
    }

    fn reserve_internal(
        &mut self,
        effect: &CookedEffect,
    ) -> Result<Admission, AdmissionRejection> {
        match self.budget.reserve(effect) {
            Ok(admission) => {
                self.refresh_metrics();
                Ok(admission)
            }
            Err(error) => {
                if error == AdmissionRejection::BudgetExhausted {
                    self.metrics.record_budget_rejection();
                }
                self.refresh_metrics();
                Err(error)
            }
        }
    }

    fn reject_admission(
        &mut self,
        admission: Admission,
        error: AdmissionRejection,
    ) -> AdmissionRejection {
        self.budget.release(admission);
        if error == AdmissionRejection::BudgetExhausted {
            self.metrics.record_budget_rejection();
        }
        self.refresh_metrics();
        error
    }

    pub fn budget(&self) -> &ParticleBudget {
        &self.budget
    }

    pub fn budget_mut(&mut self) -> &mut ParticleBudget {
        &mut self.budget
    }

    pub fn set_gpu_available(&mut self, available: bool) {
        self.budget.set_gpu_available(available);
    }

    /// Configures the GPU backend reported by the renderer while no GPU slice is live.
    pub fn configure_gpu_backend(&mut self, available: bool, capacity: u32) {
        self.budget.set_gpu_available(available);
        if available {
            self.budget.set_gpu_capacity(capacity);
        }
    }

    pub fn capacity(&self) -> u32 {
        self.budget.cpu_capacity()
    }

    pub fn instances(&self) -> &[CpuInstance] {
        &self.instances
    }

    pub fn instance(&self, id: u64) -> Option<&CpuInstance> {
        self.instances.iter().find(|instance| instance.id == id)
    }

    pub fn instance_mut(&mut self, id: u64) -> Option<&mut CpuInstance> {
        self.instances.iter_mut().find(|instance| instance.id == id)
    }

    pub fn instance_for_entity(&self, entity: Entity) -> Option<&CpuInstance> {
        self.instances
            .iter()
            .find(|instance| instance.entity == Some(entity))
    }

    pub fn next_instance_id(&self) -> u64 {
        self.next_instance_id
    }

    /// Advances the host-side clock of active GPU instances so one-shot effects can report
    /// completion without a GPU readback. `dt` is the same presentation step the shaders receive.
    pub fn advance_gpu_time(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        for instance in &mut self.instances {
            if !instance.backend.is_gpu() || !instance.playing {
                continue;
            }
            let step = dt * instance.time_scale;
            if step.is_finite() && step > 0.0 {
                instance.gpu_elapsed = (instance.gpu_elapsed + step).min(1.0e9);
            }
        }
    }

    pub fn events(&self) -> &[ParticleEvent] {
        &self.events
    }

    pub fn events_dropped(&self) -> u32 {
        self.events_dropped
    }

    pub fn last_tick(&self) -> u64 {
        self.last_tick
    }

    pub fn dropped_spawns(&self) -> u64 {
        self.spawn_dropped
    }

    pub fn alive_count(&self) -> u32 {
        self.instances.iter().map(CpuInstance::live_count).sum()
    }

    pub fn reserve(&mut self, effect: &CookedEffect) -> Result<Admission, AdmissionRejection> {
        self.reserve_internal(effect)
    }

    pub fn release(&mut self, admission: Admission) {
        self.budget.release(admission);
        self.refresh_metrics();
    }

    /// Activates an instance, reserving its slice from the shared budget. CPU admissions get CPU
    /// slots and are integrated by this runtime; GPU admissions only keep the descriptor and
    /// budget slice so `app`/`render` can drive the GPU backend without a CPU mirror.
    pub fn activate(&mut self, mut desc: CpuInstanceDesc) -> Result<u64, AdmissionRejection> {
        desc.sanitize();
        let admission = self.reserve_internal(&desc.effect)?;
        self.activate_admitted(desc, admission, 0)
    }

    /// Activates an instance with an already-issued admission.
    pub fn activate_admitted(
        &mut self,
        mut desc: CpuInstanceDesc,
        admission: Admission,
        requested_id: u64,
    ) -> Result<u64, AdmissionRejection> {
        if self.instances.len() >= MAX_RUNTIME_INSTANCES {
            return Err(self.reject_admission(admission, AdmissionRejection::BudgetExhausted));
        }
        let gpu = admission.backend.is_gpu();
        let slice = if gpu {
            let Some(slice) = admission.gpu else {
                return Err(self.reject_admission(admission, AdmissionRejection::Unsupported));
            };
            if u64::from(slice.count) < u64::from(desc.effect.total_max_particles()) {
                return Err(self.reject_admission(admission, AdmissionRejection::Unsupported));
            }
            slice.start
        } else {
            let Some(slice) = admission.cpu else {
                return Err(self.reject_admission(admission, AdmissionRejection::Unsupported));
            };
            if slice.count != desc.effect.total_max_particles() {
                return Err(self.reject_admission(admission, AdmissionRejection::Unsupported));
            }
            slice.start
        };
        let (start, end) = if gpu {
            (0usize, 0usize)
        } else {
            let start = slice as usize;
            let end = start + desc.effect.total_max_particles() as usize;
            if end > self.slots.len() {
                return Err(self.reject_admission(admission, AdmissionRejection::Unsupported));
            }
            if self.slot_owner[start..end]
                .iter()
                .any(|owner| *owner != NO_INSTANCE)
            {
                return Err(self.reject_admission(admission, AdmissionRejection::Unsupported));
            }
            (start, end)
        };
        desc.sanitize();
        let id = if requested_id == 0 {
            while self
                .instances
                .iter()
                .any(|instance| instance.id == self.next_instance_id)
            {
                self.next_instance_id = self.next_instance_id.wrapping_add(1).max(1);
            }
            let id = self.next_instance_id;
            self.next_instance_id = self.next_instance_id.wrapping_add(1).max(1);
            id
        } else {
            if requested_id == NO_INSTANCE
                || self
                    .instances
                    .iter()
                    .any(|instance| instance.id == requested_id)
            {
                return Err(self.reject_admission(admission, AdmissionRejection::Unsupported));
            }
            self.next_instance_id = self.next_instance_id.max(requested_id.saturating_add(1));
            requested_id
        };
        let emitter_count = desc.effect.emitters.len().min(MAX_EMITTERS);
        let mut emitters = [EmitterState::default(); MAX_EMITTERS];
        if !gpu {
            let mut base = slice;
            for (emitter_index, emitter) in
                desc.effect.emitters.iter().take(emitter_count).enumerate()
            {
                emitters[emitter_index].base = base;
                emitters[emitter_index].capacity = emitter.max_particles;
                emitters[emitter_index].next_unalloc = base;
                base = base.saturating_add(emitter.max_particles);
            }
            if base > slice + desc.effect.total_max_particles() {
                return Err(self.reject_admission(admission, AdmissionRejection::Unsupported));
            }
        }
        if !gpu {
            for owner in &mut self.slot_owner[start..end] {
                *owner = id;
            }
            for slot in &mut self.slots[start..end] {
                slot.alive = false;
                slot.free_next = NO_SLOT;
            }
        }
        desc.backend = admission.backend;
        let seed = effective_seed(&desc);
        // GPU `slot_start/slot_capacity` live in the admission; CPU slots in the arrays above.
        let instance = CpuInstance {
            id,
            effect: desc.effect,
            backend: admission.backend,
            playing: desc.playing,
            seed,
            component_seed: desc.component_seed,
            game_seed: desc.game_seed,
            stable_order: desc.stable_order,
            world: desc.world,
            tint: desc.tint,
            rate_scale: desc.rate_scale,
            time_scale: desc.time_scale,
            size_scale: desc.size_scale,
            entity: desc.entity,
            from_component: desc.from_component,
            admission,
            gpu_elapsed: 0.0,
            emitters,
        };
        self.instances.push(instance);
        self.refresh_metrics();
        Ok(id)
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let Some(index) = self.instances.iter().position(|instance| instance.id == id) else {
            return false;
        };
        self.remove_instance_at(index);
        true
    }

    fn remove_instance_at(&mut self, index: usize) {
        let instance = self.instances.remove(index);
        if !instance.backend.is_gpu() {
            let start = instance.slot_start() as usize;
            let end = start + instance.slot_capacity() as usize;
            if let Some(slots) = self.slots.get_mut(start..end) {
                for slot in slots {
                    slot.alive = false;
                    slot.free_next = NO_SLOT;
                }
            }
            if let Some(owners) = self.slot_owner.get_mut(start..end) {
                for owner in owners {
                    *owner = NO_INSTANCE;
                }
            }
        }
        self.budget.release(instance.admission);
        self.refresh_metrics();
    }

    pub fn clear(&mut self) {
        while let Some(instance) = self.instances.last() {
            let admission = instance.admission;
            self.budget.release(admission);
            self.instances.pop();
        }
        for owner in &mut self.slot_owner {
            *owner = NO_INSTANCE;
        }
        for slot in &mut self.slots {
            slot.alive = false;
            slot.free_next = NO_SLOT;
        }
        self.events.clear();
        self.events_dropped = 0;
        self.last_tick = 0;
        self.spawn_dropped = 0;
        self.next_instance_id = 1;
        self.metrics.clear();
    }

    pub fn set_instance_params(&mut self, id: u64, params: InstanceParams) -> bool {
        let Some(instance) = self.instances.iter_mut().find(|instance| instance.id == id) else {
            return false;
        };
        apply_params(instance, params);
        true
    }

    pub fn set_instance_world(&mut self, id: u64, world: Mat4) -> bool {
        if !world.is_finite() {
            return false;
        }
        let Some(instance) = self.instances.iter_mut().find(|instance| instance.id == id) else {
            return false;
        };
        instance.world = world;
        true
    }

    pub fn set_instance_component_seed(&mut self, id: u64, component_seed: u32) -> bool {
        let Some(index) = self.instances.iter().position(|instance| instance.id == id) else {
            return false;
        };
        if self.instances[index].component_seed == component_seed {
            return true;
        }
        if self.instances[index].backend.is_gpu() {
            let instance = &mut self.instances[index];
            instance.component_seed = component_seed;
            instance.seed = component_seed;
            instance.gpu_elapsed = 0.0;
            return true;
        }
        let start = self.instances[index].slot_start() as usize;
        let capacity = self.instances[index].slot_capacity() as usize;
        let Some(slots) = self.slots.get_mut(start..start.saturating_add(capacity)) else {
            return false;
        };
        {
            let instance = &mut self.instances[index];
            instance.component_seed = component_seed;
            instance.seed = if instance.backend.is_deterministic() {
                crate::rng::deterministic_seed(
                    instance.game_seed,
                    instance.stable_order,
                    component_seed,
                    instance.effect.guid,
                )
            } else {
                component_seed
            };
            instance.reset(slots);
        }
        true
    }

    fn apply_command(&mut self, command: ParticleCommand) {
        match command {
            ParticleCommand::Start { instance } => {
                if let Some(instance) = self.instances.iter_mut().find(|i| i.id == instance) {
                    instance.playing = true;
                }
            }
            ParticleCommand::Stop { instance } => {
                if let Some(instance) = self.instances.iter_mut().find(|i| i.id == instance) {
                    instance.playing = false;
                }
            }
            ParticleCommand::SetPlaying { instance, playing } => {
                if let Some(instance) = self.instances.iter_mut().find(|i| i.id == instance) {
                    instance.playing = playing;
                }
            }
            ParticleCommand::SetParams { instance, params } => {
                if let Some(instance) = self.instances.iter_mut().find(|i| i.id == instance) {
                    apply_params(instance, params);
                }
            }
            ParticleCommand::Burst {
                instance,
                emitter,
                count,
            } => {
                if let Some(instance) = self.instances.iter_mut().find(|i| i.id == instance)
                    && let Some(state) = instance.emitters.get_mut(emitter as usize)
                {
                    state.command_burst = state.command_burst.saturating_add(count);
                }
            }
            ParticleCommand::CreateDeterministic { id, mut desc } => {
                if !desc.effect.params.is_deterministic() {
                    return;
                }
                desc.backend = Backend::CpuDeterministic;
                desc.sanitize();
                let Ok(admission) = self.reserve_internal(&desc.effect) else {
                    return;
                };
                if admission.backend != Backend::CpuDeterministic {
                    self.budget.release(admission);
                    return;
                }
                let _ = self.activate_admitted(desc, admission, id);
            }
            ParticleCommand::Remove { instance } => {
                self.remove(instance);
            }
        }
    }

    /// Mirrors component fields into scene-owned instances before the tick integrates them.
    pub fn sync_scene(&mut self, scene: &scene::TickAccess<'_>) {
        let mut index = 0;
        while index < self.instances.len() {
            let Some(entity) = self.instances[index].entity else {
                index += 1;
                continue;
            };
            let from_component = self.instances[index].from_component;
            if from_component {
                let component = match scene.get::<ParticleEmitter>(entity) {
                    Ok(Some(component)) => *component,
                    _ => {
                        self.remove_instance_at(index);
                        continue;
                    }
                };
                let world = scene.world(entity).ok();
                let params = InstanceParams {
                    playing: component.playing,
                    tint: component.tint.to_array(),
                    rate_scale: component.rate_scale,
                    time_scale: component.time_scale,
                    size_scale: component.size_scale,
                };
                apply_params(&mut self.instances[index], params);
                if let Some(world) = world
                    && world.is_finite()
                {
                    self.instances[index].world = world;
                }
                if self.instances[index].component_seed != component.seed {
                    if self.instances[index].backend.is_gpu() {
                        let instance = &mut self.instances[index];
                        instance.component_seed = component.seed;
                        instance.seed = component.seed;
                        instance.gpu_elapsed = 0.0;
                        index += 1;
                        continue;
                    }
                    let start = self.instances[index].slot_start() as usize;
                    let capacity = self.instances[index].slot_capacity() as usize;
                    if let Some(slots) = self.slots.get_mut(start..start.saturating_add(capacity)) {
                        let instance = &mut self.instances[index];
                        instance.component_seed = component.seed;
                        instance.seed = if instance.backend.is_deterministic() {
                            crate::rng::deterministic_seed(
                                instance.game_seed,
                                instance.stable_order,
                                component.seed,
                                instance.effect.guid,
                            )
                        } else {
                            component.seed
                        };
                        instance.reset(slots);
                    }
                }
            } else {
                match scene.world(entity) {
                    Ok(world) if world.is_finite() => {
                        self.instances[index].world = world;
                    }
                    Err(scene::Error::StaleEntity) => {
                        self.remove_instance_at(index);
                        continue;
                    }
                    _ => {}
                }
            }
            index += 1;
        }
    }

    pub fn step(
        &mut self,
        tick: u64,
        snapshot: &ColliderSnapshot,
        commands: &mut ParticleCommandBuffer,
    ) {
        let _span = profile::span!("particles.cpu.tick", profile::COLOR_PHYSICS);
        self.events.clear();
        self.events_dropped = 0;
        self.last_tick = tick;
        while let Some(command) = commands.pop_due(tick) {
            self.apply_command(command);
        }
        let instance_count = self.instances.len();
        for index in 0..instance_count {
            self.step_instance(index, snapshot);
        }
        self.refresh_metrics();
    }

    fn step_instance(&mut self, index: usize, snapshot: &ColliderSnapshot) {
        if self.instances[index].backend.is_gpu() {
            return;
        }
        let effect = self.instances[index].effect.clone();
        let deterministic = self.instances[index].backend.is_deterministic();
        let playing = self.instances[index].playing;
        let time_scale = self.instances[index].time_scale;
        let dt_eff = if playing { SIM_TICK * time_scale } else { 0.0 };
        let start = self.instances[index].slot_start() as usize;
        let capacity = self.instances[index].slot_capacity() as usize;
        let Some(range) = start
            .checked_add(capacity)
            .filter(|end| *end <= self.slots.len())
            .map(|end| start..end)
        else {
            return;
        };
        if dt_eff <= 0.0 {
            let slots = &mut self.slots[range];
            for slot in slots {
                if slot.alive {
                    slot.previous = slot.position;
                    slot.previous_rotation = slot.rotation;
                }
            }
            return;
        }
        let Self {
            instances,
            slots,
            scratch,
            events,
            events_dropped,
            spawn_dropped,
            ..
        } = self;
        let instance = &mut instances[index];
        let mut steps = [EmitterStep::default(); MAX_EMITTERS];
        for (emitter_index, emitter) in effect.emitters.iter().take(MAX_EMITTERS).enumerate() {
            steps[emitter_index] = compile_emitter_step(&effect, emitter, dt_eff);
        }
        {
            let instance_slots = &mut slots[range];
            for (offset, slot) in instance_slots.iter_mut().enumerate() {
                if !slot.alive {
                    continue;
                }
                let emitter_index = slot.emitter as usize;
                let Some(emitter_step) = steps.get(emitter_index) else {
                    slot.alive = false;
                    continue;
                };
                if emitter_index >= effect.emitters.len() {
                    slot.alive = false;
                    continue;
                }
                slot.previous = slot.position;
                slot.previous_rotation = slot.rotation;
                let alive = integrate_particle(
                    slot,
                    emitter_index,
                    emitter_step,
                    &effect,
                    instance,
                    snapshot,
                    scratch,
                    events,
                    events_dropped,
                    deterministic,
                );
                if !alive {
                    slot.alive = false;
                    if let Some(state) = instance.emitters.get_mut(emitter_index) {
                        slot.free_next = state.free_head;
                        state.free_head = (start + offset) as u32;
                        state.live = state.live.saturating_sub(1);
                    }
                }
            }
        }
        for emitter_index in 0..effect.emitters.len().min(MAX_EMITTERS) {
            let mut state = instance.emitters[emitter_index];
            advance_emitter(
                &mut state,
                emitter_index as u32,
                &effect.emitters[emitter_index],
                dt_eff,
                instance.seed,
                instance.world,
                instance.rate_scale,
                slots,
                spawn_dropped,
            );
            instance.emitters[emitter_index] = state;
        }
    }

    /// Packs every live CPU particle into the shared render queue.
    ///
    /// `effect_indices` is indexed parallel to [`Self::instances`] and names the effect entry in
    /// the frame. The output vector is cleared but its allocation is reused.
    pub fn pack_into(&self, alpha: f32, effect_indices: &[u32], out: &mut Vec<RenderParticle>) {
        let _span = profile::span!("particles.cpu.pack", profile::COLOR_PHYSICS);
        out.clear();
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        for (instance_index, instance) in self.instances.iter().enumerate() {
            if instance.backend.is_gpu() {
                continue;
            }
            let effect = &instance.effect;
            let effect_index = effect_indices.get(instance_index).copied().unwrap_or(0);
            let start = instance.slot_start() as usize;
            let capacity = instance.slot_capacity() as usize;
            let Some(slots) = self.slots.get(start..start + capacity) else {
                continue;
            };
            let mut base_flags = 0u32;
            if effect.params.render == RenderMode::Stretch.code() {
                base_flags |= PARTICLE_FLAG_STRETCH;
            }
            if effect.params.blend == BlendMode::Additive.code() {
                base_flags |= PARTICLE_FLAG_ADDITIVE;
            }
            if effect.params.lighting == LightingMode::Lit.code() {
                base_flags |= PARTICLE_FLAG_LIT;
            }
            let mut emitter_flags = [base_flags; MAX_EMITTERS];
            for emitter_index in 0..effect.emitters.len().min(MAX_EMITTERS) {
                let emitter = &effect.emitters[emitter_index];
                let start = emitter.module_start as usize;
                let end = start + emitter.module_count as usize;
                if let Some(modules) = effect.modules.get(start..end) {
                    for module in modules {
                        if module.kind == MODULE_KIND_COLLISION {
                            emitter_flags[emitter_index] |= PARTICLE_FLAG_COLLIDE;
                            if module.flags == CollisionMode::Kill.code() {
                                emitter_flags[emitter_index] |= PARTICLE_FLAG_KILL_ON_CONTACT;
                            }
                        }
                    }
                }
            }
            let blend = if instance.playing { alpha } else { 1.0 };
            let atlas_count = effect.params.atlas_count.max(1);
            for slot in slots {
                if !slot.alive {
                    continue;
                }
                let emitter_index = slot.emitter as usize;
                let Some(emitter) = effect.emitters.get(emitter_index) else {
                    continue;
                };
                let Some(lut) = effect.luts.get(emitter_index) else {
                    continue;
                };
                let lifetime = slot.lifetime.max(1.0e-6);
                let t = (slot.age / lifetime).clamp(0.0, 1.0);
                let size = sample_scalar_lut(&lut.size, t).max(0.0) * instance.size_scale;
                let curve = sample_color_lut(&lut.color, t);
                let color = [
                    curve[0] * instance.tint[0],
                    curve[1] * instance.tint[1],
                    curve[2] * instance.tint[2],
                    curve[3] * instance.tint[3],
                ];
                let position = slot.previous.lerp(slot.position, blend);
                let rotation =
                    slot.previous_rotation + (slot.rotation - slot.previous_rotation) * blend;
                let frame = if emitter.frame_mode == FrameMode::Sequence.code() {
                    ((t * atlas_count as f32).floor() as u32).min(atlas_count - 1)
                } else {
                    hash_u32(
                        instance.seed,
                        emitter_index as u32,
                        slot.serial,
                        DOMAIN_FRAME,
                    ) % atlas_count
                };
                out.push(RenderParticle {
                    position: position.to_array(),
                    size,
                    color,
                    velocity: slot.velocity.to_array(),
                    rotation,
                    effect_index,
                    frame,
                    flags: emitter_flags[emitter_index],
                    depth: 0.0,
                });
            }
        }
    }

    pub fn pack_particles(&self, alpha: f32, effect_indices: &[u32]) -> Vec<RenderParticle> {
        let mut out = Vec::new();
        self.pack_into(alpha, effect_indices, &mut out);
        out
    }

    /// Canonical hash of deterministic CPU state; visual/GPU instances are excluded.
    pub fn state_hash(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        absorb_u64(&mut hash, self.last_tick);
        absorb_u64(&mut hash, self.spawn_dropped);
        let mut indices: Vec<usize> = self
            .instances
            .iter()
            .enumerate()
            .filter(|(_, instance)| instance.backend.is_deterministic())
            .map(|(index, _)| index)
            .collect();
        indices.sort_unstable_by_key(|&index| {
            (self.instances[index].stable_order, self.instances[index].id)
        });
        absorb_u64(&mut hash, indices.len() as u64);
        for index in indices {
            let instance = &self.instances[index];
            absorb_u64(&mut hash, instance.id);
            absorb_u64(&mut hash, instance.stable_order);
            absorb_u64(&mut hash, instance.effect.source_hash);
            for byte in instance.effect.guid.0 {
                absorb_u64(&mut hash, u64::from(byte));
            }
            absorb_u64(&mut hash, u64::from(instance.backend.is_deterministic()));
            absorb_u64(&mut hash, u64::from(instance.playing));
            absorb_u64(&mut hash, u64::from(instance.seed));
            absorb_u64(&mut hash, u64::from(instance.component_seed));
            absorb_u64(&mut hash, instance.game_seed);
            for value in instance.world.to_cols_array() {
                absorb_f32(&mut hash, value);
            }
            for channel in instance.tint {
                absorb_f32(&mut hash, channel);
            }
            absorb_f32(&mut hash, instance.rate_scale);
            absorb_f32(&mut hash, instance.time_scale);
            absorb_f32(&mut hash, instance.size_scale);
            for emitter in instance
                .emitters
                .iter()
                .take(instance.effect.emitters.len().min(MAX_EMITTERS))
            {
                absorb_f32(&mut hash, emitter.time);
                absorb_f32(&mut hash, emitter.carry);
                absorb_u64(&mut hash, u64::from(emitter.next_serial));
                absorb_u64(&mut hash, u64::from(emitter.burst_mask));
                absorb_u64(&mut hash, u64::from(emitter.cycle));
                absorb_u64(&mut hash, u64::from(emitter.command_burst));
                absorb_u64(&mut hash, u64::from(emitter.free_head));
                absorb_u64(&mut hash, u64::from(emitter.next_unalloc));
                absorb_u64(&mut hash, u64::from(emitter.live));
            }
            let start = instance.slot_start() as usize;
            let capacity = instance.slot_capacity() as usize;
            if let Some(slots) = self.slots.get(start..start + capacity) {
                for slot in slots {
                    absorb_u64(&mut hash, u64::from(slot.alive));
                    absorb_u64(&mut hash, u64::from(slot.free_next));
                    if !slot.alive {
                        continue;
                    }
                    absorb_f32(&mut hash, slot.position.x);
                    absorb_f32(&mut hash, slot.position.y);
                    absorb_f32(&mut hash, slot.position.z);
                    absorb_f32(&mut hash, slot.previous.x);
                    absorb_f32(&mut hash, slot.previous.y);
                    absorb_f32(&mut hash, slot.previous.z);
                    absorb_f32(&mut hash, slot.velocity.x);
                    absorb_f32(&mut hash, slot.velocity.y);
                    absorb_f32(&mut hash, slot.velocity.z);
                    absorb_f32(&mut hash, slot.age);
                    absorb_f32(&mut hash, slot.lifetime);
                    absorb_f32(&mut hash, slot.rotation);
                    absorb_f32(&mut hash, slot.angular_velocity);
                    absorb_u64(&mut hash, u64::from(slot.serial));
                    absorb_u64(&mut hash, u64::from(slot.emitter));
                }
            }
        }
        hash
    }

    pub fn state_hash_with_commands(&self, commands: &ParticleCommandBuffer) -> u64 {
        let mut hash = self.state_hash();
        for byte in commands.state_hash().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        hash
    }
}

fn absorb_u64(hash: &mut u64, value: u64) {
    for byte in value.to_le_bytes() {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x100_0000_01b3);
    }
}

fn absorb_f32(hash: &mut u64, value: f32) {
    absorb_u64(hash, u64::from(value.to_bits()));
}

fn apply_params(instance: &mut CpuInstance, params: InstanceParams) {
    instance.playing = params.playing;
    let mut tint = params.tint;
    for channel in &mut tint {
        if !channel.is_finite() {
            *channel = 1.0;
        }
    }
    instance.tint = tint;
    instance.rate_scale = sanitize_scale(params.rate_scale, 64.0, 1.0);
    instance.time_scale = sanitize_scale(params.time_scale, 4.0, 1.0);
    instance.size_scale = sanitize_scale(params.size_scale, 1024.0, 1.0);
}

fn push_event(
    events: &mut Vec<ParticleEvent>,
    dropped: &mut u32,
    build: impl FnOnce() -> ParticleEvent,
) {
    if events.len() < MAX_EVENTS_PER_TICK {
        events.push(build());
    } else {
        *dropped = dropped.saturating_add(1);
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn integrate_particle(
    slot: &mut CpuSlot,
    emitter_index: usize,
    step_cfg: &EmitterStep,
    effect: &CookedEffect,
    instance: &CpuInstance,
    snapshot: &ColliderSnapshot,
    scratch: &mut CollisionScratch,
    events: &mut Vec<ParticleEvent>,
    events_dropped: &mut u32,
    deterministic: bool,
) -> bool {
    let steps = u32::from(step_cfg.steps);
    let step = step_cfg.step;
    let collision_layers = step_cfg.collision_layers;
    let max_contacts = usize::from(step_cfg.max_contacts);
    let has_collision = step_cfg.collision.is_some();
    let mut contacts_done = 0usize;
    let mut position = slot.position;
    let mut velocity = slot.velocity;
    let mut age = slot.age;
    let mut rotation = slot.rotation;
    let angular_velocity = slot.angular_velocity;
    let mut killed = false;
    let mut death_reason = DeathReason::Contact;
    let size_lut = effect.luts.get(emitter_index).map(|lut| &lut.size);
    'substeps: for _ in 0..steps {
        let mut acceleration = step_cfg.base_acceleration;
        if step_cfg.turbulence_overflow {
            let module_start = effect
                .emitters
                .get(emitter_index)
                .map(|emitter| emitter.module_start as usize)
                .unwrap_or(0);
            let module_end = module_start
                + effect
                    .emitters
                    .get(emitter_index)
                    .map(|emitter| emitter.module_count as usize)
                    .unwrap_or(0);
            if let Some(modules) = effect.modules.get(module_start..module_end) {
                for module in modules {
                    if module.kind == MODULE_KIND_TURBULENCE {
                        let octaves = module.params[2].clamp(1.0, 3.0) as u8;
                        let noise = turbulence(
                            instance.seed,
                            emitter_index as u32,
                            slot.serial,
                            position,
                            age,
                            module.params[1],
                            octaves,
                        );
                        acceleration += noise * module.params[0];
                    }
                }
            }
        } else {
            for spec in step_cfg
                .turbulence
                .iter()
                .take(step_cfg.turbulence_count as usize)
            {
                let noise = turbulence(
                    instance.seed,
                    emitter_index as u32,
                    slot.serial,
                    position,
                    age,
                    spec.frequency,
                    spec.octaves,
                );
                acceleration += noise * spec.strength;
            }
        }
        velocity += acceleration * step;
        if step_cfg.drag > 0.0 {
            velocity *= 1.0 / (1.0 + step_cfg.drag * step);
        }
        position += velocity * step;
        age += step;
        rotation += angular_velocity * step;
        if has_collision
            && contacts_done < max_contacts
            && collision_layers != 0
            && !snapshot.is_empty()
        {
            let mut params = step_cfg.collision.unwrap_or_default();
            params.max_contacts = (max_contacts - contacts_done).min(usize::from(u8::MAX)) as u8;
            let t = (age / slot.lifetime.max(1.0e-6)).clamp(0.0, 1.0);
            let radius = size_lut
                .map(|lut| sample_scalar_lut(lut, t).max(0.0) * 0.5 * instance.size_scale)
                .unwrap_or(0.0);
            let outcome = resolve_contacts_into(
                snapshot,
                scratch,
                collision_layers,
                &params,
                position,
                velocity,
                radius,
            );
            position = outcome.position;
            velocity = outcome.velocity;
            for contact in outcome.contacts() {
                if deterministic && step_cfg.event_mask & EVENT_BIT_COLLISION != 0 {
                    push_event(events, events_dropped, || ParticleEvent {
                        instance_id: instance.id,
                        owner: instance.entity,
                        emitter: emitter_index as u32,
                        serial: slot.serial,
                        kind: ParticleEventKind::Collision,
                        collider: contact.entity,
                        position: contact.position,
                        normal: contact.normal,
                        velocity_before: contact.velocity_before,
                        contact: Some(contact.reason),
                        death: None,
                    });
                }
                contacts_done += 1;
            }
            if outcome.killed {
                killed = true;
                death_reason = DeathReason::Contact;
                break 'substeps;
            }
        }
        if step_cfg.kill_planes_overflow {
            let module_start = effect
                .emitters
                .get(emitter_index)
                .map(|emitter| emitter.module_start as usize)
                .unwrap_or(0);
            let module_end = module_start
                + effect
                    .emitters
                    .get(emitter_index)
                    .map(|emitter| emitter.module_count as usize)
                    .unwrap_or(0);
            if let Some(modules) = effect.modules.get(module_start..module_end) {
                for module in modules {
                    if module.kind != MODULE_KIND_KILL_PLANE {
                        continue;
                    }
                    let normal = Vec3::from_array(module.vector).normalize_or_zero();
                    let plane = KillPlane {
                        normal,
                        offset: module.scalar,
                    };
                    if plane.kills(position) {
                        if deterministic && step_cfg.event_mask & EVENT_BIT_COLLISION != 0 {
                            push_event(events, events_dropped, || ParticleEvent {
                                instance_id: instance.id,
                                owner: instance.entity,
                                emitter: emitter_index as u32,
                                serial: slot.serial,
                                kind: ParticleEventKind::Collision,
                                collider: None,
                                position,
                                normal: -normal,
                                velocity_before: velocity,
                                contact: Some(ContactReason::KillPlane),
                                death: None,
                            });
                        }
                        killed = true;
                        death_reason = DeathReason::KillPlane;
                        break 'substeps;
                    }
                }
            }
        } else {
            for plane in step_cfg
                .kill_planes
                .iter()
                .take(step_cfg.kill_plane_count as usize)
            {
                if plane.kills(position) {
                    if deterministic && step_cfg.event_mask & EVENT_BIT_COLLISION != 0 {
                        push_event(events, events_dropped, || ParticleEvent {
                            instance_id: instance.id,
                            owner: instance.entity,
                            emitter: emitter_index as u32,
                            serial: slot.serial,
                            kind: ParticleEventKind::Collision,
                            collider: None,
                            position,
                            normal: -plane.normal,
                            velocity_before: velocity,
                            contact: Some(ContactReason::KillPlane),
                            death: None,
                        });
                    }
                    killed = true;
                    death_reason = DeathReason::KillPlane;
                    break 'substeps;
                }
            }
        }
    }
    slot.position = position;
    slot.velocity = velocity;
    slot.age = age;
    slot.rotation = rotation;
    if killed {
        if deterministic && step_cfg.event_mask & EVENT_BIT_DEATH != 0 {
            push_event(events, events_dropped, || ParticleEvent {
                instance_id: instance.id,
                owner: instance.entity,
                emitter: emitter_index as u32,
                serial: slot.serial,
                kind: ParticleEventKind::Death,
                collider: None,
                position,
                normal: Vec3::ZERO,
                velocity_before: velocity,
                contact: None,
                death: Some(death_reason),
            });
        }
        return false;
    }
    if age >= slot.lifetime {
        if deterministic && step_cfg.event_mask & EVENT_BIT_DEATH != 0 {
            push_event(events, events_dropped, || ParticleEvent {
                instance_id: instance.id,
                owner: instance.entity,
                emitter: emitter_index as u32,
                serial: slot.serial,
                kind: ParticleEventKind::Death,
                collider: None,
                position,
                normal: Vec3::ZERO,
                velocity_before: velocity,
                contact: None,
                death: Some(DeathReason::Age),
            });
        }
        return false;
    }
    true
}

#[inline]
fn turbulence(
    seed: u32,
    emitter: u32,
    serial: u32,
    position: Vec3,
    age: f32,
    frequency: f32,
    octaves: u8,
) -> Vec3 {
    let mut total = Vec3::ZERO;
    let mut amplitude = 1.0f32;
    let mut scale = 1.0f32;
    for octave in 0..octaves.min(3) {
        let p = position * (frequency * scale) + Vec3::splat(age * frequency * scale);
        total += lattice_noise(seed, emitter, serial, octave, p) * amplitude;
        amplitude *= 0.5;
        scale *= 2.0;
    }
    total
}

fn value_from_hash(bits: u32, shift: u32) -> f32 {
    let value = ((bits >> shift) & 0x3ff) as f32 / 1023.0;
    value * 2.0 - 1.0
}

#[inline]
fn lattice_noise(seed: u32, emitter: u32, serial: u32, octave: u8, p: Vec3) -> Vec3 {
    let cell = [
        math::floor(p.x).clamp(-1_000_000.0, 1_000_000.0) as i32,
        math::floor(p.y).clamp(-1_000_000.0, 1_000_000.0) as i32,
        math::floor(p.z).clamp(-1_000_000.0, 1_000_000.0) as i32,
    ];
    let f = Vec3::new(math::fract(p.x), math::fract(p.y), math::fract(p.z));
    let smooth = Vec3::new(
        math::smoothstep(f.x),
        math::smoothstep(f.y),
        math::smoothstep(f.z),
    );
    let mut value = Vec3::ZERO;
    for dx in 0..2 {
        for dy in 0..2 {
            for dz in 0..2 {
                let x = cell[0].wrapping_add(dx);
                let y = cell[1].wrapping_add(dy);
                let z = cell[2].wrapping_add(dz);
                let property = 0x4000_0000u32
                    ^ (u32::from(octave) << 24)
                    ^ (x as u32).wrapping_mul(0x9E37_79B1)
                    ^ (y as u32).wrapping_mul(0x85EB_CA6B)
                    ^ (z as u32).wrapping_mul(0xC2B2_AE35);
                let bits = hash_u32(seed, emitter, serial, property);
                let corner = Vec3::new(
                    value_from_hash(bits, 0),
                    value_from_hash(bits, 10),
                    value_from_hash(bits, 20),
                );
                let wx = if dx == 0 { 1.0 - smooth.x } else { smooth.x };
                let wy = if dy == 0 { 1.0 - smooth.y } else { smooth.y };
                let wz = if dz == 0 { 1.0 - smooth.z } else { smooth.z };
                value += corner * (wx * wy * wz);
            }
        }
    }
    value
}

#[allow(clippy::too_many_arguments)]
fn advance_emitter(
    state: &mut EmitterState,
    emitter_index: u32,
    pod: &EmitterPod,
    dt: f32,
    seed: u32,
    world: Mat4,
    rate_scale: f32,
    slots: &mut [CpuSlot],
    spawn_dropped: &mut u64,
) {
    let command_burst = state.command_burst;
    state.command_burst = 0;
    if command_burst > 0 {
        spawn_attempts(
            emitter_index,
            pod,
            seed,
            world,
            state,
            slots,
            command_burst,
            spawn_dropped,
        );
    }
    let duration = pod.spawn_duration.max(1.0e-6);
    let delay = pod.spawn_delay.max(0.0);
    let t0 = state.time;
    let t1 = t0 + dt;
    state.time = t1;
    let active_start = t0.max(delay);
    let active_end = if pod.spawn_loop != 0 {
        t1
    } else {
        t1.min(delay + duration)
    };
    if active_end <= active_start {
        return;
    }
    let active_dt = active_end - active_start;
    let mut rate_spawn = 0u32;
    let rate = pod.spawn_rate * rate_scale;
    if rate > 0.0 {
        let total = state.carry + rate * active_dt;
        let whole = total.floor().clamp(0.0, u32::MAX as f32) as u32;
        state.carry = (total - whole as f32).clamp(0.0, 0.999_999);
        rate_spawn = whole;
    } else {
        state.carry = 0.0;
    }
    let mut cursor = active_start;
    let mut guard = 0;
    while cursor < active_end && guard < 1024 {
        guard += 1;
        let emission = (cursor - delay).max(0.0);
        let cycle = math::floor(emission / duration).max(0.0) as u32;
        let cycle_start = delay + cycle as f32 * duration;
        let segment_end = active_end.min(cycle_start + duration);
        let phase0 = (cursor - cycle_start).max(0.0);
        let phase1 = (segment_end - cycle_start).max(0.0);
        if state.cycle != cycle {
            state.cycle = cycle;
            state.burst_mask = 0;
        }
        for burst in 0..(pod.burst_count as usize).min(MAX_BURSTS) {
            if state.burst_mask & (1u32 << burst) != 0 {
                continue;
            }
            let burst_time = pod.burst_times[burst];
            let hits = (phase0 <= 1.0e-6 && burst_time <= 1.0e-6)
                || (burst_time > phase0 && burst_time <= phase1);
            if hits {
                state.burst_mask |= 1u32 << burst;
                spawn_attempts(
                    emitter_index,
                    pod,
                    seed,
                    world,
                    state,
                    slots,
                    pod.burst_counts[burst],
                    spawn_dropped,
                );
            }
        }
        if segment_end <= cursor {
            break;
        }
        cursor = segment_end;
    }
    if rate_spawn > 0 {
        spawn_attempts(
            emitter_index,
            pod,
            seed,
            world,
            state,
            slots,
            rate_spawn,
            spawn_dropped,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_attempts(
    emitter_index: u32,
    pod: &EmitterPod,
    seed: u32,
    world: Mat4,
    state: &mut EmitterState,
    slots: &mut [CpuSlot],
    count: u32,
    spawn_dropped: &mut u64,
) {
    let mut remaining = count;
    while remaining > 0 {
        if state.live >= state.capacity {
            state.next_serial = state.next_serial.wrapping_add(remaining);
            *spawn_dropped = spawn_dropped.saturating_add(u64::from(remaining));
            break;
        }
        let slot_index = if state.free_head != NO_SLOT {
            let index = state.free_head;
            state.free_head = slots
                .get(index as usize)
                .map(|slot| slot.free_next)
                .unwrap_or(NO_SLOT);
            index
        } else if state.next_unalloc < state.base.saturating_add(state.capacity) {
            let index = state.next_unalloc;
            state.next_unalloc = state.next_unalloc.saturating_add(1);
            index
        } else {
            NO_SLOT
        };
        if slot_index == NO_SLOT {
            state.next_serial = state.next_serial.wrapping_add(remaining);
            *spawn_dropped = spawn_dropped.saturating_add(u64::from(remaining));
            break;
        }
        let serial = state.next_serial;
        state.next_serial = state.next_serial.wrapping_add(1);
        let Some(slot) = slots.get_mut(slot_index as usize) else {
            break;
        };
        spawn_slot(slot, emitter_index, pod, seed, serial, world);
        state.live = state.live.saturating_add(1);
        remaining -= 1;
    }
}

fn spawn_slot(
    slot: &mut CpuSlot,
    emitter_index: u32,
    pod: &EmitterPod,
    seed: u32,
    serial: u32,
    world: Mat4,
) {
    let local_shape = sample_shape(pod, seed, emitter_index, serial);
    let position = world.transform_point3(local_shape);
    let local_velocity = sample_velocity(pod, local_shape, seed, emitter_index, serial);
    let velocity = world.transform_vector3(local_velocity);
    let lifetime = range_f32(
        seed,
        emitter_index,
        serial,
        DOMAIN_LIFETIME,
        pod.lifetime[0],
        pod.lifetime[1],
    )
    .max(1.0e-6);
    let angular_velocity = range_f32(
        seed,
        emitter_index,
        serial,
        DOMAIN_ROTATION,
        pod.rotation[0],
        pod.rotation[1],
    );
    *slot = CpuSlot {
        alive: true,
        position,
        previous: position,
        velocity,
        age: 0.0,
        lifetime,
        serial,
        emitter: emitter_index as u8,
        rotation: 0.0,
        previous_rotation: 0.0,
        angular_velocity,
        free_next: NO_SLOT,
    };
}

fn random_unit(seed: u32, emitter: u32, serial: u32, domain_x: u32, domain_y: u32) -> Vec3 {
    let z = 1.0 - 2.0 * unit_f32(seed, emitter, serial, domain_x);
    let phi = std::f32::consts::TAU * unit_f32(seed, emitter, serial, domain_y);
    let (sin_phi, cos_phi) = math::sin_cos(phi);
    let r = math::sqrt((1.0 - z * z).max(0.0));
    Vec3::new(r * cos_phi, r * sin_phi, z)
}

fn cone_direction(
    axis: Vec3,
    angle_deg: f32,
    seed: u32,
    emitter: u32,
    serial: u32,
    domain_x: u32,
    domain_y: u32,
) -> Vec3 {
    let axis = if axis.length_squared() > 1.0e-12 {
        axis.normalize()
    } else {
        Vec3::Y
    };
    let half_angle = angle_deg.clamp(0.0, 180.0).to_radians();
    let cos_max = math::cos(half_angle);
    let z = 1.0 - unit_f32(seed, emitter, serial, domain_x) * (1.0 - cos_max);
    let phi = std::f32::consts::TAU * unit_f32(seed, emitter, serial, domain_y);
    let (sin_phi, cos_phi) = math::sin_cos(phi);
    let r = math::sqrt((1.0 - z * z).max(0.0));
    let helper = if axis.z.abs() < 0.999 {
        Vec3::Z
    } else {
        Vec3::X
    };
    let tangent = helper.cross(axis).normalize_or_zero();
    let bitangent = axis.cross(tangent);
    (tangent * (r * cos_phi) + bitangent * (r * sin_phi) + axis * z).normalize_or_zero()
}

fn sample_shape(pod: &EmitterPod, seed: u32, emitter: u32, serial: u32) -> Vec3 {
    let surface = pod.shape_surface != 0;
    match pod.shape_kind {
        0 => Vec3::ZERO,
        1 | 2 => {
            let mut direction =
                random_unit(seed, emitter, serial, DOMAIN_NORMAL_X, DOMAIN_NORMAL_Y);
            if pod.shape_kind == 2 && direction.y < 0.0 {
                direction.y = -direction.y;
            }
            let factor = if surface {
                1.0
            } else {
                math::cbrt(unit_f32(seed, emitter, serial, DOMAIN_POSITION_X))
            };
            direction * (pod.shape_radius * factor)
        }
        3 => {
            let direction = cone_direction(
                Vec3::Y,
                pod.shape_angle_deg,
                seed,
                emitter,
                serial,
                DOMAIN_NORMAL_X,
                DOMAIN_NORMAL_Y,
            );
            let factor = if surface {
                1.0
            } else {
                math::cbrt(unit_f32(seed, emitter, serial, DOMAIN_POSITION_X))
            };
            direction * (pod.shape_radius * factor)
        }
        4 => {
            let he = Vec3::from_array(pod.shape_half_extents);
            let mut p = Vec3::new(
                range_f32(seed, emitter, serial, DOMAIN_POSITION_X, -he.x, he.x),
                range_f32(seed, emitter, serial, DOMAIN_POSITION_Y, -he.y, he.y),
                range_f32(seed, emitter, serial, DOMAIN_POSITION_Z, -he.z, he.z),
            );
            if surface {
                let face = range_u32(seed, emitter, serial, DOMAIN_DIRECTION_X, 6);
                let sign = if range_u32(seed, emitter, serial, DOMAIN_DIRECTION_Y, 2) == 0 {
                    -1.0
                } else {
                    1.0
                };
                match face {
                    0 | 3 => p.x = he.x * sign,
                    1 | 4 => p.y = he.y * sign,
                    _ => p.z = he.z * sign,
                }
            }
            p
        }
        _ => Vec3::ZERO,
    }
}

fn sample_velocity(
    pod: &EmitterPod,
    local_shape: Vec3,
    seed: u32,
    emitter: u32,
    serial: u32,
) -> Vec3 {
    let axis = Vec3::from_array(pod.velocity_direction).normalize_or_zero();
    let direction = if pod.velocity_kind == 1 {
        random_unit(
            seed,
            emitter,
            serial,
            DOMAIN_DIRECTION_X,
            DOMAIN_DIRECTION_Y,
        )
    } else {
        cone_direction(
            axis,
            pod.velocity_angle_deg,
            seed,
            emitter,
            serial,
            DOMAIN_DIRECTION_X,
            DOMAIN_DIRECTION_Y,
        )
    };
    let speed = range_f32(
        seed,
        emitter,
        serial,
        DOMAIN_SPEED,
        pod.velocity_speed[0],
        pod.velocity_speed[1],
    );
    let mut velocity = direction * speed;
    if pod.velocity_radial != 0.0 {
        let outward = if local_shape.length_squared() > 1.0e-12 {
            local_shape.normalize()
        } else {
            Vec3::ZERO
        };
        velocity += outward * pod.velocity_radial;
    }
    velocity
}
