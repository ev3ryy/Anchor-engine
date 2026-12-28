//! Particle effect document, cooked `PTCL` format, curves, counter-based RNG, analytic collision
//! reference and the backend-neutral frame contract shared by CPU and GPU particles.

mod budget;
mod collision;
mod command;
mod cpu;
mod curve;
mod document;
mod error;
mod frame;
mod gpu;
mod math;
mod metrics;
mod pod;
mod ptcl;
mod rng;

pub use budget::{
    AUTO_GPU_MIN_LIMIT, Admission, AdmissionRejection, Backend, CPU_POOL_CAPACITY, CpuSlice,
    GPU_POOL_INTEGRATED_CAPACITY, GPU_POOL_MAX_CAPACITY, GPU_SLICE_GRANULARITY, GpuSlice,
    ParticleBudget,
};
pub use collision::{
    AnalyticCollider, AnalyticShape, COLLISION_SUBSTEP, ColliderSnapshot, CollisionOutcome,
    CollisionParams, CollisionScratch, Contact, ContactReason, DEFAULT_COLLISION_CELL_SIZE,
    KillPlane, MAX_COLLISION_SUBSTEPS, MAX_CONTACTS, collide_particle, collision_layer_bit,
    resolve_contacts, resolve_contacts_into, substep_plan,
};
pub use command::{
    CpuInstanceDesc, InstanceParams, MAX_PENDING_COMMANDS, ParticleCommand, ParticleCommandBuffer,
    QueuedCommand,
};
pub use cpu::{
    CPU_RUNTIME_MEMORY_BUDGET, CpuInstance, CpuRuntime, DeathReason, GRAVITY, MAX_EVENTS_PER_TICK,
    MAX_RUNTIME_INSTANCES, ParticleEvent, ParticleEventKind, SIM_TICK,
};
pub use curve::{
    ColorLut, LUT_SAMPLES, MAX_CURVE_POINTS, ScalarLut, bake_color_curve, bake_scalar_curve,
    eval_color_curve, eval_scalar_curve, sample_color_lut, sample_scalar_lut,
};
pub use document::{
    AtlasSpec, BlendMode, BudgetSpec, BurstSpec, CollisionLayerSpec, CollisionMode, EFFECT_VERSION,
    EffectDocument, EmitterSpec, EventKind, FrameMode, KillPlaneSpec, LightingMode, MAX_ATLAS_DIM,
    MAX_ATLAS_FRAMES, MAX_BURSTS, MAX_CONTACTS_LIMIT, MAX_EMITTER_RATE, MAX_EMITTERS, MAX_LIFETIME,
    MAX_MODULES_PER_EMITTER, MAX_NAME_BYTES, MAX_PARTICLES_PER_EFFECT, MAX_ROTATION_SPEED,
    MAX_TEXTURE_PATH_BYTES, MAX_TURBULENCE_OCTAVES, ModuleSpec, RenderMode, ShapeKind, ShapeSpec,
    SimulationMode, SpawnDocumentSpec, VelocityKind, VelocitySpec, validate_relative_path,
};
pub use error::Error;
pub use frame::{
    EffectFrame, InstanceReport, InstanceStatus, ParticleFrame, ParticleInstanceFrame,
    ParticleTextureId,
};
pub use metrics::ParticleMetrics;
pub use gpu::{
    COLLIDER_BOX, COLLIDER_CAPSULE, COLLIDER_CYLINDER, COLLIDER_PLANE, COLLIDER_SPHERE,
    ColliderCellPod, ColliderGpuData, ColliderGridPod, ColliderPod, EffectGpuData,
    EffectRenderData, EmitterStatePod, INSTANCE_FLAG_ACTIVE, INSTANCE_FLAG_PLAYING,
    INTEGRATED_GPU_SLOTS, MAX_CPU_SLOTS, MAX_GPU_COLLIDER_CELLS, MAX_GPU_COLLIDER_INDICES,
    MAX_GPU_COLLIDERS, MAX_GPU_EMITTERS, MAX_GPU_INSTANCES, MAX_GPU_LUTS, MAX_GPU_MODULES,
    MAX_GPU_SLOTS, MAX_PARTICLES_PER_EFFECT as GPU_MAX_PARTICLES_PER_EFFECT,
    PARTICLE_FLAG_ADDITIVE, PARTICLE_FLAG_COLLIDE, PARTICLE_FLAG_KILL_ON_CONTACT,
    PARTICLE_FLAG_LIT, PARTICLE_FLAG_STRETCH, ParticleInstancePod, RenderParticle, SIM_FLAG_ALIVE,
    SimParticle,
};
pub use pod::{
    AtlasFramePod, EVENT_BIT_COLLISION, EVENT_BIT_DEATH, EffectParamsPod, EmitterLutPod,
    EmitterPod, LAYER_BIT_CHARACTER, LAYER_BIT_PROP, LAYER_BIT_WORLD, MODULE_KIND_COLLISION,
    MODULE_KIND_DRAG, MODULE_KIND_GRAVITY, MODULE_KIND_KILL_PLANE, MODULE_KIND_TURBULENCE,
    MODULE_KIND_WIND, ModulePod, TextureRefPod,
};
pub use ptcl::{
    CookedEffect, CookedHeader, PTCL_ALIGN, PTCL_HEADER_SIZE, PTCL_MAGIC, PTCL_SECTION_COUNT,
    PTCL_VERSION, SECTION_ATLAS_FRAMES, SECTION_EMITTERS, SECTION_LUTS, SECTION_MODULES,
    SECTION_SHARED, SECTION_TEXTURES, SectionSpan, cook_document, hash_source, load_ptcl,
    save_ptcl,
};
pub use rng::*;

pub const DEFAULT_LUT_SAMPLES: usize = LUT_SAMPLES;

pub fn parse_effect(text: &str) -> Result<EffectDocument, Error> {
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .from_str(text)
        .map_err(|error| Error::Parse(error.to_string()))
}

pub fn format_effect(document: &EffectDocument) -> Result<String, Error> {
    ron::ser::to_string_pretty(document, ron::ser::PrettyConfig::default())
        .map_err(|error| Error::Parse(error.to_string()))
}

pub fn cook_text(text: &str) -> Result<CookedEffect, Error> {
    let _frame = profile::frame!("particles.cook");
    let document = parse_effect(text)?;
    cook_document(&document, hash_source(text.as_bytes()))
}

pub fn cook_to_bytes(text: &str) -> Result<Vec<u8>, Error> {
    cook_text(text)?.encode()
}
