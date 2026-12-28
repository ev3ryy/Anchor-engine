#include "bindless_lib.slang"
#include "frame.slang"
#include "particle_types.slang"

[[vk::binding(0, 2)]]
StructuredBuffer<RenderParticle> particle_input;

[[vk::binding(1, 2)]]
RWStructuredBuffer<RenderParticle> particle_queue;

[[vk::binding(2, 2)]]
StructuredBuffer<EffectRenderData> particle_effects;

[[vk::binding(3, 2)]]
RWStructuredBuffer<uint> particle_keys_a;

[[vk::binding(4, 2)]]
RWStructuredBuffer<uint> particle_keys_b;

[[vk::binding(5, 2)]]
RWStructuredBuffer<uint> particle_values_a;

[[vk::binding(6, 2)]]
RWStructuredBuffer<uint> particle_values_b;

[[vk::binding(7, 2)]]
RWStructuredBuffer<uint> particle_histogram;

[[vk::binding(8, 2)]]
RWStructuredBuffer<uint> particle_offsets;

[[vk::binding(9, 2)]]
RWStructuredBuffer<uint> particle_counters;

[[vk::binding(10, 2)]]
RWStructuredBuffer<uint> particle_draw_args;

[[vk::binding(14, 2)]]
RWStructuredBuffer<SimParticle> particle_sim;

[[vk::binding(15, 2)]]
StructuredBuffer<ParticleInstancePod> particle_instances;

[[vk::binding(16, 2)]]
StructuredBuffer<EmitterPod> particle_emitters;

[[vk::binding(17, 2)]]
StructuredBuffer<ModulePod> particle_modules;

[[vk::binding(18, 2)]]
StructuredBuffer<EmitterLutPod> particle_luts;

[[vk::binding(19, 2)]]
StructuredBuffer<ColliderGridPod> particle_collider_grid;

[[vk::binding(20, 2)]]
StructuredBuffer<ColliderCellPod> particle_collider_cells;

[[vk::binding(21, 2)]]
StructuredBuffer<uint> particle_collider_indices;

[[vk::binding(22, 2)]]
StructuredBuffer<ColliderPod> particle_colliders;

[[vk::binding(23, 2)]]
RWStructuredBuffer<EmitterStatePod> particle_emitter_states;

[[vk::binding(24, 2)]]
RWStructuredBuffer<uint> particle_persistent;

[[vk::binding(25, 2)]]
RWStructuredBuffer<uint> particle_free_next;

[[vk::binding(26, 2)]]
RWStructuredBuffer<uint> particle_live_a;

[[vk::binding(27, 2)]]
RWStructuredBuffer<uint> particle_live_b;

[[vk::push_constant]]
ParticlePush particle_push;
