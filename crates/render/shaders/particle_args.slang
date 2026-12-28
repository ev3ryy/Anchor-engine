#include "particle_common.slang"

[shader("compute")]
[numthreads(1, 1, 1)]
void argsMain(uint3 global_id : SV_DispatchThreadID) {
    if (global_id.x != 0u) {
        return;
    }
    uint count = min(particle_counters[0], particle_push.max_queue);
    particle_draw_args[0] = 6u;
    particle_draw_args[1] = count;
    particle_draw_args[2] = 0u;
    particle_draw_args[3] = 0u;
    uint blocks = (count + 255u) / 256u;
    particle_draw_args[4] = blocks;
    particle_draw_args[5] = 1u;
    particle_draw_args[6] = 1u;
    particle_draw_args[7] = 1u;
    particle_draw_args[8] = 1u;
    particle_draw_args[9] = 1u;
    uint scatter_groups = (blocks + 63u) / 64u;
    particle_draw_args[10] = scatter_groups;
    particle_draw_args[11] = 1u;
    particle_draw_args[12] = 1u;
    uint gpu_limit = min(
        particle_push.max_queue > MAX_CPU_SLOTS
            ? particle_push.max_queue - MAX_CPU_SLOTS
            : 0u,
        MAX_GPU_SLOTS
    );
    particle_persistent[0] = min(particle_counters[1], gpu_limit);
    particle_persistent[2] = count;
    if (particle_push.diagnostics != 0u) {
        uint dropped = 0u;
        uint instances = min(particle_push.instance_count, MAX_GPU_INSTANCES);
        for (uint instance_index = 0u; instance_index < instances; instance_index++) {
            ParticleInstancePod instance = particle_instances[instance_index];
            if ((instance.flags & INSTANCE_FLAG_ACTIVE) == 0u) {
                continue;
            }
            uint effect_index = min(
                instance.effect_index,
                max(particle_push.effect_count, 1u) - 1u
            );
            uint emitter_count = min(
                particle_effects[effect_index].emitter_count,
                MAX_EMITTERS
            );
            uint state_base = instance_index * MAX_EMITTERS;
            for (uint emitter = 0u; emitter < emitter_count; emitter++) {
                dropped += particle_emitter_states[state_base + emitter].dropped;
            }
        }
        particle_persistent[1] = dropped;
    }
}
