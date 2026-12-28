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
}
