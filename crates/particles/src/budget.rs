use crate::CookedEffect;
use crate::gpu::{
    GPU_SLICE_GRANULARITY as GPU_GRANULARITY, INTEGRATED_GPU_SLOTS, MAX_CPU_SLOTS, MAX_GPU_SLOTS,
};

pub const CPU_POOL_CAPACITY: u32 = MAX_CPU_SLOTS;
pub const GPU_POOL_MAX_CAPACITY: u32 = MAX_GPU_SLOTS;
pub const GPU_POOL_INTEGRATED_CAPACITY: u32 = INTEGRATED_GPU_SLOTS;
pub const GPU_SLICE_GRANULARITY: u32 = GPU_GRANULARITY;
pub const AUTO_GPU_MIN_LIMIT: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    CpuDeterministic,
    CpuVisual,
    Gpu,
}

impl Backend {
    pub const fn is_gpu(self) -> bool {
        matches!(self, Self::Gpu)
    }

    pub const fn is_deterministic(self) -> bool {
        matches!(self, Self::CpuDeterministic)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuSlice {
    pub start: u32,
    pub count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuSlice {
    pub start: u32,
    /// Reserved slots, rounded up to [`GPU_SLICE_GRANULARITY`].
    pub count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admission {
    pub backend: Backend,
    pub cpu: Option<CpuSlice>,
    pub gpu: Option<GpuSlice>,
    pub fallback_reason: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionRejection {
    BudgetExhausted,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SlotPool {
    capacity: u32,
    free: Vec<(u32, u32)>,
}

impl SlotPool {
    fn new(capacity: u32) -> Self {
        let mut free = Vec::with_capacity(64);
        if capacity != 0 {
            free.push((0, capacity));
        }
        Self { capacity, free }
    }

    fn allocate(&mut self, count: u32) -> Option<u32> {
        if count == 0 || count > self.capacity {
            return None;
        }
        for index in 0..self.free.len() {
            let (start, length) = self.free[index];
            if length >= count {
                if length == count {
                    self.free.remove(index);
                } else {
                    self.free[index] = (start + count, length - count);
                }
                return Some(start);
            }
        }
        None
    }

    fn release(&mut self, start: u32, count: u32) {
        let Some(end) = start.checked_add(count) else {
            return;
        };
        if count == 0 || end > self.capacity {
            return;
        }
        // Reject overlapping free ranges so a double release cannot corrupt the pool.
        if self.free.iter().any(|&(free_start, length)| {
            start < free_start.saturating_add(length) && free_start < end
        }) {
            return;
        }
        let position = self
            .free
            .iter()
            .position(|(free_start, _)| *free_start >= start)
            .unwrap_or(self.free.len());
        self.free.insert(position, (start, count));
        let next = position + 1;
        if next < self.free.len() {
            let (next_start, next_length) = self.free[next];
            let current = self.free[position];
            if current.0.saturating_add(current.1) >= next_start {
                self.free[position].1 = current
                    .1
                    .max(next_start.saturating_add(next_length) - current.0);
                self.free.remove(next);
            }
        }
        if position > 0 {
            let previous = self.free[position - 1];
            let current = self.free[position];
            if previous.0.saturating_add(previous.1) >= current.0 {
                self.free[position - 1].1 = previous
                    .1
                    .max(current.0.saturating_add(current.1) - previous.0);
                self.free.remove(position);
            }
        }
    }

    fn used(&self) -> u32 {
        let free: u32 = self.free.iter().map(|(_, length)| *length).sum();
        self.capacity.saturating_sub(free)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParticleBudget {
    cpu: SlotPool,
    gpu: SlotPool,
    gpu_available: bool,
}

impl Default for ParticleBudget {
    fn default() -> Self {
        Self {
            cpu: SlotPool::new(CPU_POOL_CAPACITY),
            gpu: SlotPool::new(GPU_POOL_MAX_CAPACITY),
            gpu_available: true,
        }
    }
}

impl ParticleBudget {
    pub fn new(cpu_capacity: u32, gpu_capacity: u32, gpu_available: bool) -> Self {
        Self {
            cpu: SlotPool::new(cpu_capacity),
            gpu: SlotPool::new(gpu_capacity),
            gpu_available,
        }
    }

    pub fn integrated() -> Self {
        Self::new(CPU_POOL_CAPACITY, GPU_POOL_INTEGRATED_CAPACITY, true)
    }

    pub fn cpu_capacity(&self) -> u32 {
        self.cpu.capacity
    }

    pub fn gpu_capacity(&self) -> u32 {
        self.gpu.capacity
    }

    pub fn cpu_used(&self) -> u32 {
        self.cpu.used()
    }

    pub fn gpu_used(&self) -> u32 {
        self.gpu.used()
    }

    pub fn gpu_available(&self) -> bool {
        self.gpu_available
    }

    pub fn set_gpu_available(&mut self, available: bool) {
        self.gpu_available = available;
    }

    /// Replaces the GPU pool size while no GPU slice is live. An active admission keeps the old
    /// pool until the next activation, matching the backend-fixed-at-activation rule.
    pub fn set_gpu_capacity(&mut self, capacity: u32) {
        if capacity == 0 || self.gpu.used() != 0 || capacity == self.gpu.capacity {
            return;
        }
        self.gpu = SlotPool::new(capacity);
    }

    pub fn reserve(&mut self, effect: &CookedEffect) -> Result<Admission, AdmissionRejection> {
        let simulation = effect
            .params
            .simulation_mode()
            .map_err(|_| AdmissionRejection::Unsupported)?;
        let deterministic = effect.params.is_deterministic();
        let limit = effect.total_max_particles();
        match (simulation, deterministic) {
            (crate::SimulationMode::Cpu, true) => {
                let start = self
                    .cpu
                    .allocate(limit)
                    .ok_or(AdmissionRejection::BudgetExhausted)?;
                Ok(Admission {
                    backend: Backend::CpuDeterministic,
                    cpu: Some(CpuSlice {
                        start,
                        count: limit,
                    }),
                    gpu: None,
                    fallback_reason: None,
                })
            }
            (crate::SimulationMode::Cpu, false) => {
                let start = self
                    .cpu
                    .allocate(limit)
                    .ok_or(AdmissionRejection::BudgetExhausted)?;
                Ok(Admission {
                    backend: Backend::CpuVisual,
                    cpu: Some(CpuSlice {
                        start,
                        count: limit,
                    }),
                    gpu: None,
                    fallback_reason: None,
                })
            }
            (crate::SimulationMode::Gpu, false) => {
                if self.gpu_available {
                    let reserved = round_up(limit, GPU_SLICE_GRANULARITY)
                        .ok_or(AdmissionRejection::BudgetExhausted)?;
                    let start = self
                        .gpu
                        .allocate(reserved)
                        .ok_or(AdmissionRejection::BudgetExhausted)?;
                    Ok(Admission {
                        backend: Backend::Gpu,
                        cpu: None,
                        gpu: Some(GpuSlice {
                            start,
                            count: reserved,
                        }),
                        fallback_reason: None,
                    })
                } else {
                    let start = self
                        .cpu
                        .allocate(limit)
                        .ok_or(AdmissionRejection::BudgetExhausted)?;
                    Ok(Admission {
                        backend: Backend::CpuVisual,
                        cpu: Some(CpuSlice {
                            start,
                            count: limit,
                        }),
                        gpu: None,
                        fallback_reason: Some("gpu_unavailable"),
                    })
                }
            }
            (crate::SimulationMode::Auto, false) => {
                if self.gpu_available && limit >= AUTO_GPU_MIN_LIMIT {
                    let reserved = round_up(limit, GPU_SLICE_GRANULARITY)
                        .ok_or(AdmissionRejection::BudgetExhausted)?;
                    let start = self
                        .gpu
                        .allocate(reserved)
                        .ok_or(AdmissionRejection::BudgetExhausted)?;
                    Ok(Admission {
                        backend: Backend::Gpu,
                        cpu: None,
                        gpu: Some(GpuSlice {
                            start,
                            count: reserved,
                        }),
                        fallback_reason: None,
                    })
                } else {
                    let reason = if self.gpu_available {
                        Some("auto_below_gpu_threshold")
                    } else {
                        Some("gpu_unavailable")
                    };
                    let start = self
                        .cpu
                        .allocate(limit)
                        .ok_or(AdmissionRejection::BudgetExhausted)?;
                    Ok(Admission {
                        backend: Backend::CpuVisual,
                        cpu: Some(CpuSlice {
                            start,
                            count: limit,
                        }),
                        gpu: None,
                        fallback_reason: reason,
                    })
                }
            }
            _ => Err(AdmissionRejection::Unsupported),
        }
    }

    pub fn release(&mut self, admission: Admission) {
        if let Some(slice) = admission.cpu {
            self.cpu.release(slice.start, slice.count);
        }
        if let Some(slice) = admission.gpu {
            self.gpu.release(slice.start, slice.count);
        }
    }
}

fn round_up(value: u32, granularity: u32) -> Option<u32> {
    if granularity == 0 {
        return Some(value);
    }
    let remainder = value % granularity;
    if remainder == 0 {
        Some(value)
    } else {
        value.checked_add(granularity - remainder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::tests::sample_ron;

    fn effect(text: &str) -> CookedEffect {
        crate::cook_text(text).unwrap()
    }

    #[test]
    fn deterministic_effects_use_cpu_even_when_gpu_is_available() {
        let mut text = sample_ron().to_string();
        text = text.replacen("simulation: gpu,", "simulation: cpu,", 1);
        text = text.replacen("deterministic: false,", "deterministic: true,", 1);
        let effect = effect(&text);
        let mut budget = ParticleBudget::default();
        let admission = budget.reserve(&effect).unwrap();
        assert_eq!(admission.backend, Backend::CpuDeterministic);
        assert_eq!(admission.cpu.unwrap().count, 1024);
        assert_eq!(budget.cpu_used(), 1024);
        assert_eq!(budget.gpu_used(), 0);
        budget.release(admission);
        assert_eq!(budget.cpu_used(), 0);
    }

    #[test]
    fn gpu_slices_are_rounded_and_budget_exhaustion_is_explicit() {
        let effect = effect(sample_ron());
        let mut budget = ParticleBudget::new(4096, 1024, true);
        let first = budget.reserve(&effect).unwrap();
        assert_eq!(first.backend, Backend::Gpu);
        assert_eq!(first.gpu.unwrap().start, 0);
        assert_eq!(first.gpu.unwrap().count, 1024);
        assert_eq!(
            budget.reserve(&effect),
            Err(AdmissionRejection::BudgetExhausted)
        );
        budget.release(first);
        budget.set_gpu_available(false);
        let fallback = budget.reserve(&effect).unwrap();
        assert_eq!(fallback.backend, Backend::CpuVisual);
        assert_eq!(fallback.fallback_reason, Some("gpu_unavailable"));
        assert_eq!(fallback.cpu.unwrap().count, 1024);
    }

    #[test]
    fn releasing_the_same_slice_twice_does_not_corrupt_the_pool() {
        let mut pool = SlotPool::new(1024);
        let start = pool.allocate(512).unwrap();
        assert_eq!(start, 0);
        pool.release(start, 512);
        pool.release(start, 512);
        assert_eq!(pool.used(), 0);
        assert_eq!(pool.free, vec![(0, 1024)]);
        let first = pool.allocate(512).unwrap();
        let second = pool.allocate(512).unwrap();
        assert_ne!(first, second);
        assert_eq!(pool.used(), 1024);
    }

    #[test]
    fn auto_keeps_small_effects_on_cpu_and_falls_back_without_gpu() {
        let mut doc = crate::parse_effect(sample_ron()).unwrap();
        doc.simulation = crate::SimulationMode::Auto;
        doc.emitters[0].max_particles = 128;
        let small = crate::cook_document(&doc, 1).unwrap();
        let mut budget = ParticleBudget::default();
        let admission = budget.reserve(&small).unwrap();
        assert_eq!(admission.backend, Backend::CpuVisual);
        assert_eq!(admission.fallback_reason, Some("auto_below_gpu_threshold"));

        let mut doc = crate::parse_effect(sample_ron()).unwrap();
        doc.simulation = crate::SimulationMode::Auto;
        let large = crate::cook_document(&doc, 1).unwrap();
        let mut budget = ParticleBudget::integrated();
        let admission = budget.reserve(&large).unwrap();
        assert_eq!(admission.backend, Backend::Gpu);
        assert_eq!(admission.gpu.unwrap().count, 1024);
    }
}
