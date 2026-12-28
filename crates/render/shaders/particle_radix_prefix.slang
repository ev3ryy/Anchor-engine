#include "particle_common.slang"

groupshared uint shared_totals[256];
groupshared uint shared_bases[256];

[shader("compute")]
[numthreads(256, 1, 1)]
void prefixMain(uint3 local_id : SV_GroupThreadID) {
    uint lane = local_id.x;
    uint count = min(particle_counters[0], particle_push.max_queue);
    uint blocks = (count + 255u) / 256u;
    uint total = 0u;
    for (uint block = 0u; block < blocks; block++) {
        total += particle_histogram[block * 256u + lane];
    }
    shared_totals[lane] = total;
    GroupMemoryBarrierWithGroupSync();
    if (lane == 0u) {
        uint running = 0u;
        for (uint bin = 0u; bin < 256u; bin++) {
            shared_bases[bin] = running;
            running += shared_totals[bin];
        }
    }
    GroupMemoryBarrierWithGroupSync();
    uint base = shared_bases[lane];
    for (uint block = 0u; block < blocks; block++) {
        uint index = block * 256u + lane;
        uint value = particle_histogram[index];
        particle_offsets[index] = base;
        base += value;
    }
}
