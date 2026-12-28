use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Snapshot of runtime counters exposed to diagnostics and Tracy plots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParticleMetrics {
    pub active_instances: u32,
    pub deterministic_instances: u32,
    pub cpu_visual_instances: u32,
    pub gpu_instances: u32,
    pub cpu_slots_used: u32,
    pub gpu_slots_used: u32,
    pub budget_rejections: u64,
    pub spawn_drops: u64,
}

pub(crate) struct RuntimeMetrics {
    active_instances: AtomicU32,
    deterministic_instances: AtomicU32,
    cpu_visual_instances: AtomicU32,
    gpu_instances: AtomicU32,
    cpu_slots_used: AtomicU32,
    gpu_slots_used: AtomicU32,
    budget_rejections: AtomicU64,
    spawn_drops: AtomicU64,
}

impl RuntimeMetrics {
    pub(crate) fn new() -> Self {
        Self {
            active_instances: AtomicU32::new(0),
            deterministic_instances: AtomicU32::new(0),
            cpu_visual_instances: AtomicU32::new(0),
            gpu_instances: AtomicU32::new(0),
            cpu_slots_used: AtomicU32::new(0),
            gpu_slots_used: AtomicU32::new(0),
            budget_rejections: AtomicU64::new(0),
            spawn_drops: AtomicU64::new(0),
        }
    }

    pub(crate) fn snapshot(&self) -> ParticleMetrics {
        ParticleMetrics {
            active_instances: self.active_instances.load(Ordering::Relaxed),
            deterministic_instances: self.deterministic_instances.load(Ordering::Relaxed),
            cpu_visual_instances: self.cpu_visual_instances.load(Ordering::Relaxed),
            gpu_instances: self.gpu_instances.load(Ordering::Relaxed),
            cpu_slots_used: self.cpu_slots_used.load(Ordering::Relaxed),
            gpu_slots_used: self.gpu_slots_used.load(Ordering::Relaxed),
            budget_rejections: self.budget_rejections.load(Ordering::Relaxed),
            spawn_drops: self.spawn_drops.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn store_instances(
        &self,
        active: u32,
        deterministic: u32,
        cpu_visual: u32,
        gpu: u32,
        cpu_slots: u32,
        gpu_slots: u32,
    ) {
        self.active_instances.store(active, Ordering::Relaxed);
        self.deterministic_instances
            .store(deterministic, Ordering::Relaxed);
        self.cpu_visual_instances
            .store(cpu_visual, Ordering::Relaxed);
        self.gpu_instances.store(gpu, Ordering::Relaxed);
        self.cpu_slots_used.store(cpu_slots, Ordering::Relaxed);
        self.gpu_slots_used.store(gpu_slots, Ordering::Relaxed);
    }

    pub(crate) fn store_spawn_drops(&self, drops: u64) {
        self.spawn_drops.store(drops, Ordering::Relaxed);
    }

    pub(crate) fn record_budget_rejection(&self) {
        self.budget_rejections.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn clear(&self) {
        self.active_instances.store(0, Ordering::Relaxed);
        self.deterministic_instances.store(0, Ordering::Relaxed);
        self.cpu_visual_instances.store(0, Ordering::Relaxed);
        self.gpu_instances.store(0, Ordering::Relaxed);
        self.cpu_slots_used.store(0, Ordering::Relaxed);
        self.gpu_slots_used.store(0, Ordering::Relaxed);
        self.budget_rejections.store(0, Ordering::Relaxed);
        self.spawn_drops.store(0, Ordering::Relaxed);
    }
}
