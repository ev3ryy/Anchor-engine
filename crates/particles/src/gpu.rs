use bytemuck::{Pod, Zeroable};

use crate::pod::{EffectParamsPod, EmitterLutPod};

pub const MAX_GPU_SLOTS: u32 = 262_144;
pub const INTEGRATED_GPU_SLOTS: u32 = 65_536;
pub const MAX_CPU_SLOTS: u32 = 16_384;
pub const GPU_SLICE_GRANULARITY: u32 = 256;
pub const MAX_PARTICLES_PER_EFFECT: u32 = 65_536;

pub const PARTICLE_FLAG_STRETCH: u32 = 1 << 0;
pub const PARTICLE_FLAG_ADDITIVE: u32 = 1 << 1;
pub const PARTICLE_FLAG_LIT: u32 = 1 << 2;
pub const PARTICLE_FLAG_COLLIDE: u32 = 1 << 3;
pub const PARTICLE_FLAG_KILL_ON_CONTACT: u32 = 1 << 4;

/// One entry of the shared particle queue. Both backends produce the same struct; the renderer
/// never inspects where it came from.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct RenderParticle {
    pub position: [f32; 3],
    pub size: f32,
    pub color: [f32; 4],
    pub velocity: [f32; 3],
    pub rotation: f32,
    pub effect_index: u32,
    pub frame: u32,
    pub flags: u32,
    pub depth: f32,
}

/// Simulation state kept by the GPU pool. Presentation-only fields (size, colour, atlas frame,
/// rotation) are expanded from the emitter LUT during the expand pass.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct SimParticle {
    pub position: [f32; 3],
    pub age: f32,
    pub previous: [f32; 3],
    pub lifetime: f32,
    pub velocity: [f32; 3],
    pub rotation: f32,
    pub tint: [f32; 4],
    pub seed: u32,
    pub serial: u32,
    pub instance_index: u32,
    pub emitter_index: u32,
    pub size_scale: f32,
    pub angular_velocity: f32,
    pub flags: u32,
    pub reserved: u32,
}

/// Per-effect constants read by the expand and draw passes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct EffectRenderData {
    pub texture_index: u32,
    pub blend: u32,
    pub render_mode: u32,
    pub lighting: u32,
    pub atlas_columns: u32,
    pub atlas_rows: u32,
    pub atlas_count: u32,
    pub atlas_frame_start: u32,
    pub soft_distance: f32,
    pub collision_layers: u32,
    pub flags: u32,
    pub pad0: u32,
    pub luts_index: u32,
    pub emitter_start: u32,
    pub emitter_count: u32,
    pub pad1: u32,
}

impl EffectRenderData {
    pub fn from_params(params: &EffectParamsPod, emitter_start: u32, luts_index: u32) -> Self {
        Self {
            texture_index: params.texture_index,
            blend: params.blend,
            render_mode: params.render,
            lighting: params.lighting,
            atlas_columns: params.atlas_columns,
            atlas_rows: params.atlas_rows,
            atlas_count: params.atlas_count,
            atlas_frame_start: 0,
            soft_distance: params.soft_distance,
            collision_layers: params.collision_layers,
            flags: params.deterministic,
            pad0: 0,
            luts_index,
            emitter_start,
            emitter_count: params.emitter_count,
            pad1: 0,
        }
    }
}

/// One active effect instance uploaded for a frame. `world` is column-major like `glam::Mat4`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ParticleInstancePod {
    pub world: [f32; 16],
    pub tint: [f32; 4],
    pub seed: u32,
    pub effect_index: u32,
    pub emitter_start: u32,
    pub emitter_count: u32,
    pub rate_scale: f32,
    pub time_scale: f32,
    pub size_scale: f32,
    pub age: f32,
    pub flags: u32,
    pub lut_start: u32,
    pub reserved: [u32; 2],
}

/// Analytic collider in world space, as uploaded for GPU simulation.
///
/// `kind`: 0 plane (`half_extents` holds the unit normal, `constant` the plane offset),
/// 1 sphere, 2 box, 3 capsule, 4 cylinder. Capsule and cylinder axes are local +Y.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ColliderPod {
    pub kind: u32,
    pub layer: u32,
    pub entity_index: u32,
    pub entity_generation: u32,
    pub center: [f32; 3],
    pub radius: f32,
    pub half_extents: [f32; 3],
    pub constant: f32,
    pub rotation: [f32; 4],
}

pub const COLLIDER_PLANE: u32 = 0;
pub const COLLIDER_SPHERE: u32 = 1;
pub const COLLIDER_BOX: u32 = 2;
pub const COLLIDER_CAPSULE: u32 = 3;
pub const COLLIDER_CYLINDER: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ColliderCellPod {
    pub key: [i32; 3],
    pub start: u32,
    pub count: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ColliderGridPod {
    pub origin: [f32; 3],
    pub cell_size: f32,
    pub inv_cell_size: f32,
    pub plane_count: u32,
    pub cell_count: u32,
    pub index_count: u32,
    pub collider_count: u32,
    pub reserved: [u32; 3],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColliderGpuData {
    pub grid: ColliderGridPod,
    pub cells: Vec<ColliderCellPod>,
    pub cell_indices: Vec<u32>,
    pub colliders: Vec<ColliderPod>,
}

#[derive(Clone, Debug)]
pub struct EffectGpuData {
    pub params: EffectParamsPod,
    pub emitters: Vec<crate::pod::EmitterPod>,
    pub modules: Vec<crate::pod::ModulePod>,
    pub luts: Vec<EmitterLutPod>,
    pub frames: Vec<crate::pod::AtlasFramePod>,
}

const _: () = assert!(std::mem::size_of::<RenderParticle>() == 64);
const _: () = assert!(std::mem::size_of::<SimParticle>() == 96);
const _: () = assert!(std::mem::size_of::<EffectRenderData>() == 64);
const _: () = assert!(std::mem::size_of::<ParticleInstancePod>() == 128);
const _: () = assert!(std::mem::size_of::<ColliderPod>() == 64);
const _: () = assert!(std::mem::size_of::<ColliderCellPod>() == 32);
const _: () = assert!(std::mem::size_of::<ColliderGridPod>() == 48);
