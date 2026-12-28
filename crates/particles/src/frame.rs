use std::sync::Arc;

use glam::Mat4;

use crate::collision::ColliderSnapshot;
use crate::gpu::RenderParticle;
use crate::{Backend, CookedEffect};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParticleTextureId(pub u32);

impl ParticleTextureId {
    pub const INVALID: Self = Self(u32::MAX);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstanceStatus {
    Active,
    Paused,
    BudgetExhausted,
    Unsupported(String),
    MissingEffect,
    RestartPlayRequired,
    FallbackCpu(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceReport {
    pub id: u64,
    pub status: InstanceStatus,
}

#[derive(Clone, Debug)]
pub struct EffectFrame {
    pub effect: Arc<CookedEffect>,
    pub texture: ParticleTextureId,
}

#[derive(Clone, Debug)]
pub struct ParticleInstanceFrame {
    pub id: u64,
    pub effect_index: u32,
    pub backend: Backend,
    /// `false` pauses the instance while it keeps drawing its last state.
    pub playing: bool,
    pub world: Mat4,
    pub seed: u32,
    pub tint: [f32; 4],
    pub rate_scale: f32,
    pub time_scale: f32,
    pub size_scale: f32,
    pub slot_start: u32,
    pub slot_capacity: u32,
}

/// Backend-neutral snapshot of one rendered frame.
///
/// The app builds this from the scene, CPU simulation and admitted GPU instances; `render`
/// consumes it without knowing which backend produced a particle.
#[derive(Clone, Debug, Default)]
pub struct ParticleFrame {
    /// Presentation clock step for GPU simulation, already clamped to `[0, 1/30]`; zero while
    /// paused.
    pub gpu_dt: f32,
    pub paused: bool,
    /// Sorted back-to-front whenever at least one active effect uses alpha blending.
    pub sort_enabled: bool,
    pub effects: Vec<EffectFrame>,
    pub instances: Vec<ParticleInstanceFrame>,
    pub cpu_particles: Vec<RenderParticle>,
    pub colliders: ColliderSnapshot,
    pub reports: Vec<InstanceReport>,
}

impl ParticleFrame {
    pub fn is_empty(&self) -> bool {
        self.cpu_particles.is_empty() && !self.has_gpu_instances()
    }

    pub fn has_gpu_instances(&self) -> bool {
        self.instances
            .iter()
            .any(|instance| instance.backend.is_gpu())
    }

    pub fn has_cpu_particles(&self) -> bool {
        !self.cpu_particles.is_empty()
    }

    pub fn active_gpu_instances(&self) -> usize {
        self.instances
            .iter()
            .filter(|instance| instance.backend.is_gpu())
            .count()
    }
}
