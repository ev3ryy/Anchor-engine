#include "particle_gpu_lib.slang"

[shader("compute")]
[numthreads(64, 1, 1)]
void emitPrepassMain(uint3 global_id : SV_DispatchThreadID) {
    uint task = global_id.x;
    uint instance_index = task / MAX_EMITTERS;
    uint emitter_index = task % MAX_EMITTERS;
    if (instance_index >= particle_push.instance_count || instance_index >= MAX_GPU_INSTANCES) {
        return;
    }
    ParticleInstancePod instance = particle_instances[instance_index];
    if ((instance.flags & INSTANCE_FLAG_ACTIVE) == 0u
        || instance.generation == 0u) {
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
    EmitterPod pod = particle_emitters[effect.emitter_start + emitter_index];
    EmitterStatePod state = particle_emitter_states[state_index];
    if (state.initialized == 0u) {
        uint base = instance.slot_start;
        for (uint i = 0u; i < emitter_index; i++) {
            base += particle_emitters[effect.emitter_start + i].max_particles;
        }
        state.base = base;
        state.capacity = pod.max_particles;
        state.next_unalloc = base;
        state.free_head = NO_SLOT;
        state.live = 0u;
        state.next_serial = 0u;
        state.pending_count = 0u;
        state.pending_serial = 0u;
        state.time = 0.0;
        state.carry = 0.0;
        state.cycle = 0u;
        state.burst_mask = 0u;
        state.initialized = 1u;
        state.dropped = 0u;
    }
    state.pending_count = 0u;
    state.pending_serial = state.next_serial;
    bool playing = (instance.flags & INSTANCE_FLAG_PLAYING) != 0u;
    float dt = playing ? particle_push.dt * instance.time_scale : 0.0;
    if (!(dt > 0.0)) {
        particle_emitter_states[state_index] = state;
        return;
    }
    float duration = max(pod.spawn_duration, 1.0e-6);
    float delay = max(pod.spawn_delay, 0.0);
    float t0 = state.time;
    float t1 = t0 + dt;
    state.time = t1;
    float active_start = max(t0, delay);
    float active_end = pod.spawn_loop != 0u ? t1 : min(t1, delay + duration);
    if (active_end <= active_start) {
        particle_emitter_states[state_index] = state;
        return;
    }
    float active_dt = active_end - active_start;
    float rate = pod.spawn_rate * instance.rate_scale;
    uint rate_spawn = 0u;
    if (rate > 0.0) {
        float total = state.carry + rate * active_dt;
        float whole = floor(clamp(total, 0.0, 4294967295.0));
        state.carry = clamp(total - whole, 0.0, 0.999999);
        rate_spawn = uint(whole);
    } else {
        state.carry = 0.0;
    }
    uint burst_spawn = 0u;
    float cursor = active_start;
    uint guard = 0u;
    while (cursor < active_end && guard < 1024u) {
        guard++;
        float emission = max(cursor - delay, 0.0);
        uint cycle = uint(max(floor(emission / duration), 0.0));
        float cycle_start = delay + float(cycle) * duration;
        float segment_end = min(active_end, cycle_start + duration);
        float phase0 = max(cursor - cycle_start, 0.0);
        float phase1 = max(segment_end - cycle_start, 0.0);
        if (state.cycle != cycle) {
            state.cycle = cycle;
            state.burst_mask = 0u;
        }
        uint burst_count = min(pod.burst_count, 8u);
        for (uint burst = 0u; burst < burst_count; burst++) {
            if ((state.burst_mask & (1u << burst)) != 0u) {
                continue;
            }
            float burst_time = pod.burst_times[burst];
            bool hits = (phase0 <= 1.0e-6 && burst_time <= 1.0e-6)
                || (burst_time > phase0 && burst_time <= phase1);
            if (hits) {
                state.burst_mask |= (1u << burst);
                burst_spawn += pod.burst_counts[burst];
            }
        }
        if (segment_end <= cursor) {
            break;
        }
        cursor = segment_end;
    }
    uint total_spawn = burst_spawn + rate_spawn;
    uint live = min(state.live, state.capacity);
    uint available = state.capacity - live;
    state.pending_count = min(total_spawn, available);
    state.dropped += total_spawn - state.pending_count;
    state.next_serial += total_spawn;
    particle_emitter_states[state_index] = state;
}
