#include "particle_gpu_lib.slang"

uint emit_base_render_flags(
    EffectRenderData effect,
    EmitterPod emitter
) {
    uint flags = 0u;
    if (effect.render_mode == PARTICLE_RENDER_STRETCH) {
        flags |= PARTICLE_FLAG_STRETCH;
    }
    if (effect.blend == PARTICLE_BLEND_ADDITIVE) {
        flags |= PARTICLE_FLAG_ADDITIVE;
    }
    if (effect.lighting == PARTICLE_LIGHTING_LIT) {
        flags |= PARTICLE_FLAG_LIT;
    }
    for (uint offset = 0u; offset < emitter.module_count; offset++) {
        ModulePod module = particle_modules[emitter.module_start + offset];
        if (module.kind == MODULE_KIND_COLLISION) {
            flags |= PARTICLE_FLAG_COLLIDE;
            if (module.flags == 1u) {
                flags |= PARTICLE_FLAG_KILL_ON_CONTACT;
            }
        }
    }
    return flags;
}

bool allocate_slot(uint state_index, out uint slot) {
    slot = NO_SLOT;
    for (uint tries = 0u; tries < 64u; tries++) {
        uint head = particle_emitter_states[state_index].free_head;
        if (head == NO_SLOT) {
            break;
        }
        uint next = particle_free_next[head];
        uint original;
        InterlockedCompareExchange(
            particle_emitter_states[state_index].free_head,
            head,
            next,
            original
        );
        if (original == head) {
            slot = head;
            return true;
        }
    }
    for (uint tries = 0u; tries < 64u; tries++) {
        uint current = particle_emitter_states[state_index].next_unalloc;
        uint base = particle_emitter_states[state_index].base;
        uint capacity = particle_emitter_states[state_index].capacity;
        if (current >= base + capacity) {
            break;
        }
        uint original;
        InterlockedCompareExchange(
            particle_emitter_states[state_index].next_unalloc,
            current,
            current + 1u,
            original
        );
        if (original == current) {
            slot = current;
            return true;
        }
    }
    return false;
}

[shader("compute")]
[numthreads(64, 1, 1)]
void emitMain(uint3 group_id : SV_GroupID, uint3 local_id : SV_GroupThreadID) {
    uint instance_index = group_id.x / MAX_EMITTERS;
    uint emitter_index = group_id.x % MAX_EMITTERS;
    if (instance_index >= particle_push.instance_count || instance_index >= MAX_GPU_INSTANCES) {
        return;
    }
    ParticleInstancePod instance = particle_instances[instance_index];
    if ((instance.flags & INSTANCE_FLAG_ACTIVE) == 0u) {
        return;
    }
    uint effect_index = min(
        instance.effect_index,
        max(particle_push.effect_count, 1u) - 1u
    );
    EffectRenderData effect = particle_effects[effect_index];
    if (emitter_index >= effect.emitter_count) {
        return;
    }
    uint state_index = instance_index * MAX_EMITTERS + emitter_index;
    EmitterStatePod state = particle_emitter_states[state_index];
    if (state.initialized == 0u || state.pending_count == 0u) {
        return;
    }
    EmitterPod emitter = particle_emitters[effect.emitter_start + emitter_index];
    uint base_flags = emit_base_render_flags(effect, emitter);
    uint lane = local_id.x;
    for (uint spawn_index = lane; spawn_index < state.pending_count; spawn_index += 64u) {
        uint slot = NO_SLOT;
        if (!allocate_slot(state_index, slot)) {
            uint ignored;
            InterlockedAdd(particle_emitter_states[state_index].dropped, 1u, ignored);
            continue;
        }
        uint serial = state.pending_serial + spawn_index;
        float3 local_shape = sample_shape(emitter, instance.seed, emitter_index, serial);
        float3 position = transform_point(instance.world, local_shape);
        float3 local_velocity = sample_velocity(
            emitter,
            local_shape,
            instance.seed,
            emitter_index,
            serial
        );
        float3 velocity = transform_vector(instance.world, local_velocity);
        float lifetime = max(
            range_f32(
                instance.seed,
                emitter_index,
                serial,
                DOMAIN_LIFETIME,
                emitter.lifetime.x,
                emitter.lifetime.y
            ),
            1.0e-6
        );
        float angular_velocity = range_f32(
            instance.seed,
            emitter_index,
            serial,
            DOMAIN_ROTATION,
            emitter.rotation.x,
            emitter.rotation.y
        );
        SimParticle particle;
        particle.position = position;
        particle.age = 0.0;
        particle.previous = position;
        particle.lifetime = lifetime;
        particle.velocity = velocity;
        particle.rotation = 0.0;
        particle.tint = instance.tint;
        particle.seed = instance.seed;
        particle.serial = serial;
        particle.instance_index = instance_index;
        particle.emitter_index = emitter_index;
        particle.size_scale = instance.size_scale;
        particle.angular_velocity = angular_velocity;
        particle.flags = SIM_FLAG_ALIVE | base_flags;
        particle.reserved = instance.generation;
        particle_sim[slot] = particle;
        uint live_index;
        InterlockedAdd(particle_counters[1], 1u, live_index);
        if (live_index < MAX_GPU_SLOTS) {
            live_write(particle_push.live_source, live_index, slot);
        }
        uint ignored;
        InterlockedAdd(particle_emitter_states[state_index].live, 1u, ignored);
    }
}
