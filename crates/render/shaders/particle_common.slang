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

[[vk::push_constant]]
ParticlePush particle_push;
