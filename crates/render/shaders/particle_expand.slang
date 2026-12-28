#include "particle_common.slang"

uint depth_key(float depth) {
    float clamped = clamp(depth, 1.0e-6, 1.0e30);
    return 0xFFFFFFFFu - asuint(clamped);
}

[shader("compute")]
[numthreads(64, 1, 1)]
void expandMain(uint3 global_id : SV_DispatchThreadID) {
    uint index = global_id.x;
    if (index >= particle_push.cpu_count) {
        return;
    }
    RenderParticle particle = particle_input[index];
    if (!(particle.position.x == particle.position.x)
        || !(particle.position.y == particle.position.y)
        || !(particle.position.z == particle.position.z)
        || !(particle.size == particle.size)
        || !(particle.rotation == particle.rotation)) {
        return;
    }
    float3 view_pos = mul(frame_data[0].view, float4(particle.position, 1.0)).xyz;
    float depth = -view_pos.z;
    if (!(depth > 0.0) || depth > 1.0e30) {
        return;
    }
    particle.depth = depth;
    uint slot = 0;
    InterlockedAdd(particle_counters[0], 1u, slot);
    if (slot >= particle_push.max_queue) {
        return;
    }
    particle_queue[slot] = particle;
    particle_keys_a[slot] = depth_key(depth);
    particle_values_a[slot] = slot;
}
