#include "particle_gpu_lib.slang"

[shader("compute")]
[numthreads(64, 1, 1)]
void compactMain(uint3 global_id : SV_DispatchThreadID) {
    uint live_index = global_id.x;
    uint slot_limit = gpu_slot_limit();
    uint live_count = min(particle_persistent[0], slot_limit);
    if (live_index >= live_count) {
        return;
    }
    uint slot = live_read(particle_push.live_source, live_index);
    if (slot >= slot_limit) {
        return;
    }
    SimParticle sp = particle_sim[slot];
    if (sp.instance_index >= particle_push.instance_count
        || sp.instance_index >= MAX_GPU_INSTANCES) {
        return;
    }
    ParticleInstancePod instance = particle_instances[sp.instance_index];
    if ((instance.flags & INSTANCE_FLAG_ACTIVE) == 0u
        || instance.generation != sp.reserved
        || slot < instance.slot_start
        || slot >= instance.slot_start + instance.slot_capacity) {
        return;
    }
    if ((sp.flags & SIM_FLAG_ALIVE) != 0u) {
        uint destination;
        InterlockedAdd(particle_counters[1], 1u, destination);
        if (destination < MAX_GPU_SLOTS) {
            live_write(particle_push.live_source, destination, slot);
        }
        return;
    }
    if (sp.emitter_index < MAX_EMITTERS) {
        uint state_index = sp.instance_index * MAX_EMITTERS + sp.emitter_index;
        uint previous;
        InterlockedExchange(particle_emitter_states[state_index].free_head, slot, previous);
        particle_free_next[slot] = previous;
        InterlockedAdd(particle_emitter_states[state_index].live, 0xFFFFFFFFu);
    }
    sp.flags = 0u;
    particle_sim[slot] = sp;
}
