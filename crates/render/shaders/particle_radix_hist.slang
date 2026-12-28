#include "particle_common.slang"

groupshared uint shared_histogram[256];

[shader("compute")]
[numthreads(256, 1, 1)]
void histMain(uint3 group_id : SV_GroupID, uint3 local_id : SV_GroupThreadID) {
    uint count = min(particle_counters[0], particle_push.max_queue);
    uint blocks = (count + 255u) / 256u;
    uint block = group_id.x;
    if (block >= blocks) {
        return;
    }
    uint lane = local_id.x;
    shared_histogram[lane] = 0u;
    GroupMemoryBarrierWithGroupSync();
    uint base = block * 256u;
    for (uint offset = lane; offset < 256u && base + offset < count; offset += 256u) {
        uint index = base + offset;
        uint key = (particle_push.pass_index & 1u) == 0u ? particle_keys_a[index] : particle_keys_b[index];
        uint digit = (key >> particle_push.shift) & 255u;
        uint ignored;
        InterlockedAdd(shared_histogram[digit], 1u, ignored);
    }
    GroupMemoryBarrierWithGroupSync();
    particle_histogram[block * 256u + lane] = shared_histogram[lane];
}
