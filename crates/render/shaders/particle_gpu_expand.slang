#include "particle_gpu_lib.slang"

[shader("compute")]
[numthreads(64, 1, 1)]
void gpuExpandMain(uint3 global_id : SV_DispatchThreadID) {
    uint live_index = global_id.x;
    uint slot_limit = gpu_slot_limit();
    uint live_count = min(particle_counters[1], slot_limit);
    if (live_index >= live_count) {
        return;
    }
    uint slot = live_read(particle_push.live_source ^ 1u, live_index);
    if (slot >= slot_limit) {
        return;
    }
    SimParticle sp = particle_sim[slot];
    if ((sp.flags & SIM_FLAG_ALIVE) == 0u
        || sp.instance_index >= particle_push.instance_count
        || sp.instance_index >= MAX_GPU_INSTANCES) {
        return;
    }
    ParticleInstancePod instance = particle_instances[sp.instance_index];
    if ((instance.flags & INSTANCE_FLAG_ACTIVE) == 0u
        || instance.generation != sp.reserved) {
        return;
    }
    uint effect_index = min(
        instance.effect_index,
        max(particle_push.effect_count, 1u) - 1u
    );
    EffectRenderData effect = particle_effects[effect_index];
    if (sp.emitter_index >= effect.emitter_count) {
        return;
    }
    EmitterPod emitter = particle_emitters[effect.emitter_start + sp.emitter_index];
    float lifetime = max(sp.lifetime, 1.0e-6);
    float t = clamp(sp.age / lifetime, 0.0, 1.0);
    float size = max(sample_scalar_lut(effect.luts_index + sp.emitter_index, t), 0.0)
        * instance.size_scale;
    float4 curve = sample_color_lut(effect.luts_index + sp.emitter_index, t);
    float4 tint = instance.tint;
    uint atlas_count = max(effect.atlas_count, 1u);
    uint frame;
    if (emitter.frame_mode == 1u) {
        frame = min(uint(floor(t * float(atlas_count))), atlas_count - 1u);
    } else {
        frame = hash_u32(
            instance.seed,
            sp.emitter_index,
            sp.serial,
            DOMAIN_FRAME
        ) % atlas_count;
    }
    float depth = render_particle_depth(sp.position);
    if (!(depth > 0.0) || depth > 1.0e30) {
        return;
    }
    RenderParticle particle;
    particle.position = sp.position;
    particle.size = size;
    particle.color = float4(
        curve.x * tint.x,
        curve.y * tint.y,
        curve.z * tint.z,
        curve.w * tint.w
    );
    particle.velocity = sp.velocity;
    particle.rotation = sp.rotation;
    particle.effect_index = effect_index;
    particle.frame = frame;
    particle.flags = sp.flags
        & (PARTICLE_FLAG_STRETCH
            | PARTICLE_FLAG_ADDITIVE
            | PARTICLE_FLAG_LIT
            | PARTICLE_FLAG_COLLIDE
            | PARTICLE_FLAG_KILL_ON_CONTACT);
    particle.depth = depth;
    uint queue_slot;
    InterlockedAdd(particle_counters[0], 1u, queue_slot);
    if (queue_slot >= particle_push.max_queue) {
        return;
    }
    particle_queue[queue_slot] = particle;
    particle_keys_a[queue_slot] = depth_key(depth);
    particle_values_a[queue_slot] = queue_slot;
}
