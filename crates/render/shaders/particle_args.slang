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
    particle_persistent[0] = min(particle_counters[1], MAX_GPU_SLOTS);
}
