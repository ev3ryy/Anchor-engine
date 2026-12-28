#include "particle_common.slang"

[shader("compute")]
[numthreads(64, 1, 1)]
void scatterMain(uint3 global_id : SV_DispatchThreadID) {
    uint count = min(particle_counters[0], particle_push.max_queue);
    uint blocks = (count + 255u) / 256u;
    uint block = global_id.x;
    if (block >= blocks) {
        return;
    }
    uint offset = block * 256u;
    uint limit = min(offset + 256u, count);
    bool source_a = (particle_push.pass_index & 1u) == 0u;
    for (uint index = offset; index < limit; index++) {
        uint key = source_a ? particle_keys_a[index] : particle_keys_b[index];
        uint value = source_a ? particle_values_a[index] : particle_values_b[index];
        uint digit = (key >> particle_push.shift) & 255u;
        uint destination = particle_offsets[block * 256u + digit];
        particle_offsets[block * 256u + digit] = destination + 1u;
        if (source_a) {
            particle_keys_b[destination] = key;
            particle_values_b[destination] = value;
        } else {
            particle_keys_a[destination] = key;
            particle_values_a[destination] = value;
        }
    }
}
