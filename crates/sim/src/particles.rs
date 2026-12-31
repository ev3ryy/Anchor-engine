use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use particles::{
    Admission, AdmissionRejection, ColliderSnapshot, CookedEffect, CpuInstance, CpuInstanceDesc,
    CpuRuntime, ParticleCommand, ParticleCommandBuffer, ParticleEvent,
};
use scene::{AssetId, TickAccess};

/// Fixed-tick CPU particle simulation owned by the simulation layer.
///
/// Scene-attached instances and command-created deterministic instances live in one runtime; the
/// command queue is split from the runtime so `Simulation`/`Project::tick` can read this tick's
/// events and queue commands for the next tick at the same time.
pub struct ParticleRuntime {
    pub cpu: CpuRuntime,
    pub commands: ParticleCommandBuffer,
    effects: HashMap<AssetId, Arc<CookedEffect>>,
    deterministic: Rc<RefCell<HashSet<AssetId>>>,
    snapshot: ColliderSnapshot,
}

impl Default for ParticleRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl ParticleRuntime {
    pub fn new() -> Self {
        Self {
            cpu: CpuRuntime::new(),
            commands: ParticleCommandBuffer::new(),
            effects: HashMap::new(),
            deterministic: Rc::new(RefCell::new(HashSet::new())),
            snapshot: ColliderSnapshot::default(),
        }
    }

    pub fn set_gpu_available(&mut self, available: bool) {
        self.cpu.set_gpu_available(available);
    }

    /// Mirrors the renderer's GPU capability into the activation budget before a scene sync.
    /// The capacity only changes while no GPU slice is live, so active instances keep their pool.
    pub fn configure_gpu_backend(&mut self, available: bool, capacity: u32) {
        self.cpu.configure_gpu_backend(available, capacity);
    }

    pub fn register_effect(&mut self, id: AssetId, effect: Arc<CookedEffect>) {
        if effect.params.is_deterministic() {
            self.deterministic.borrow_mut().insert(id);
        } else {
            self.deterministic.borrow_mut().remove(&id);
        }
        self.effects.insert(id, effect);
    }

    /// Shared set of effect GUIDs that deterministic presentation commands must reject.
    pub fn deterministic_catalog(&self) -> Rc<RefCell<HashSet<AssetId>>> {
        Rc::clone(&self.deterministic)
    }

    pub fn mark_deterministic_effect(&mut self, id: AssetId) {
        self.deterministic.borrow_mut().insert(id);
    }

    pub fn clear_effects(&mut self) {
        self.effects.clear();
        self.deterministic.borrow_mut().clear();
    }

    pub fn effect(&self, id: AssetId) -> Option<&Arc<CookedEffect>> {
        self.effects.get(&id)
    }

    pub fn reserve(&mut self, effect: &CookedEffect) -> Result<Admission, AdmissionRejection> {
        self.cpu.reserve(effect)
    }

    pub fn activate(&mut self, desc: CpuInstanceDesc) -> Result<u64, AdmissionRejection> {
        self.cpu.activate(desc)
    }

    pub fn activate_admitted(
        &mut self,
        desc: CpuInstanceDesc,
        admission: Admission,
        requested_id: u64,
    ) -> Result<u64, AdmissionRejection> {
        self.cpu.activate_admitted(desc, admission, requested_id)
    }

    pub fn remove(&mut self, id: u64) -> bool {
        self.cpu.remove(id)
    }

    pub fn instances(&self) -> &[CpuInstance] {
        self.cpu.instances()
    }

    pub fn events(&self) -> &[ParticleEvent] {
        self.cpu.events()
    }

    pub fn events_dropped(&self) -> u32 {
        self.cpu.events_dropped()
    }

    pub fn metrics(&self) -> particles::ParticleMetrics {
        self.cpu.metrics()
    }

    pub fn memory_bytes(&self) -> usize {
        self.cpu.memory_bytes()
    }

    pub fn queue_command(&mut self, command: ParticleCommand, tick: u64) -> bool {
        self.commands.push_at(tick, command)
    }

    pub fn queue_command_at_next_tick(&mut self, command: ParticleCommand) -> bool {
        self.commands.push(command)
    }

    /// Resets instances, events and queued commands for a new Play session or Stop.
    pub fn reset(&mut self) {
        self.cpu.clear();
        self.commands.clear();
        self.snapshot.clear();
    }

    /// Runs one fixed tick before the gameplay systems: scene sync, collider snapshot and CPU step.
    pub fn step_tick(&mut self, tick: u64, scene: &TickAccess<'_>) {
        let mut layers = 0u32;
        for instance in self.cpu.instances() {
            if !instance.backend.is_gpu() {
                layers |= instance.effect.params.collision_layers;
            }
        }
        for queued in self.commands.pending() {
            if queued.tick > tick {
                continue;
            }
            if let ParticleCommand::CreateDeterministic { desc, .. } = &queued.command {
                layers |= desc.effect.params.collision_layers;
            }
        }
        if layers == 0 {
            self.snapshot.clear();
        } else if let Err(error) = self.snapshot.rebuild_from_tick_access(scene, layers) {
            let _ = error;
            self.snapshot.clear();
        }
        self.cpu.sync_scene(scene);
        self.cpu.step(tick, &self.snapshot, &mut self.commands);
        self.commands.set_next_tick(tick.saturating_add(1));
    }

    /// Advances the host-side clock of GPU instances by the presented frame step.
    pub fn advance_gpu_time(&mut self, dt: f32) {
        self.cpu.advance_gpu_time(dt);
    }

    pub fn tick_view(&mut self) -> (ParticleTick<'_>, &mut ParticleCommandBuffer) {
        let runtime = &self.cpu;
        let commands = &mut self.commands;
        (ParticleTick { runtime }, commands)
    }

    pub fn state_hash(&self) -> u64 {
        self.cpu.state_hash_with_commands(&self.commands)
    }

    pub fn sync_script_instances(&mut self, scene: &scene::Scene) {
        let mut updates = Vec::new();
        for instance in self.cpu.instances() {
            if instance.from_component || instance.effect.params.is_deterministic() {
                continue;
            }
            if let Some(entity) = instance.entity
                && let Ok(world) = scene.world(entity)
                && world.is_finite()
            {
                updates.push((instance.id, world));
            }
        }
        for (id, world) in updates {
            self.cpu.set_instance_world(id, world);
        }
    }

    pub fn snapshot(&self) -> &ColliderSnapshot {
        &self.snapshot
    }

    pub fn spawn_dropped(&self) -> u64 {
        self.cpu.dropped_spawns()
    }
}

/// Read-only view of the particle tick handed to a tick system.
pub struct ParticleTick<'a> {
    runtime: &'a CpuRuntime,
}

impl ParticleTick<'_> {
    pub fn events(&self) -> &[ParticleEvent] {
        self.runtime.events()
    }

    pub fn events_dropped(&self) -> u32 {
        self.runtime.events_dropped()
    }

    pub fn instance(&self, id: u64) -> Option<&CpuInstance> {
        self.runtime.instance(id)
    }

    pub fn instances(&self) -> &[CpuInstance] {
        self.runtime.instances()
    }

    pub fn alive_count(&self) -> u32 {
        self.runtime.alive_count()
    }

    pub fn last_tick(&self) -> u64 {
        self.runtime.last_tick()
    }
}
