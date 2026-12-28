#include "particle_gpu_lib.slang"

struct ModuleRef {
    ModulePod pod;
};

[shader("compute")]
[numthreads(64, 1, 1)]
void simMain(uint3 global_id : SV_DispatchThreadID) {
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
    if ((sp.flags & SIM_FLAG_ALIVE) == 0u) {
        return;
    }
    if (sp.instance_index >= particle_push.instance_count
        || sp.instance_index >= MAX_GPU_INSTANCES) {
        sp.flags &= ~SIM_FLAG_ALIVE;
        particle_sim[slot] = sp;
        return;
    }
    ParticleInstancePod instance = particle_instances[sp.instance_index];
    if ((instance.flags & INSTANCE_FLAG_ACTIVE) == 0u
        || instance.generation != sp.reserved) {
        sp.flags &= ~SIM_FLAG_ALIVE;
        particle_sim[slot] = sp;
        return;
    }
    sp.previous = sp.position;
    if ((instance.flags & INSTANCE_FLAG_PLAYING) == 0u || !(particle_push.dt > 0.0)) {
        particle_sim[slot] = sp;
        return;
    }
    float dt = particle_push.dt * instance.time_scale;
    if (!(dt > 0.0)) {
        particle_sim[slot] = sp;
        return;
    }
    uint effect_index = min(
        instance.effect_index,
        max(particle_push.effect_count, 1u) - 1u
    );
    EffectRenderData effect = particle_effects[effect_index];
    if (sp.emitter_index >= effect.emitter_count) {
        sp.flags &= ~SIM_FLAG_ALIVE;
        particle_sim[slot] = sp;
        return;
    }
    EmitterPod emitter = particle_emitters[effect.emitter_start + sp.emitter_index];
    uint module_start = emitter.module_start;
    uint module_end = module_start + emitter.module_count;

    bool has_collision = false;
    uint collision_mode = 0u;
    float restitution = 0.0;
    float friction = 0.0;
    uint max_contacts = 1u;
    bool has_kill_planes = false;
    for (uint offset = 0u; offset < emitter.module_count; offset++) {
        ModulePod module = particle_modules[module_start + offset];
        if (module.kind == MODULE_KIND_COLLISION) {
            has_collision = true;
            collision_mode = module.flags;
            restitution = module.params.x;
            friction = module.params.y;
            max_contacts = uint(clamp(max(module.params.z, 1.0), 1.0, float(MAX_CONTACTS)));
        } else if (module.kind == MODULE_KIND_KILL_PLANE) {
            has_kill_planes = true;
        }
    }

    uint steps = 1u;
    float step = dt;
    if (has_collision || has_kill_planes) {
        if (dt > COLLISION_SUBSTEP) {
            float requested = ceil(dt / COLLISION_SUBSTEP);
            steps = uint(clamp(requested, 1.0, 4.0));
            step = min(dt / float(steps), COLLISION_SUBSTEP);
        }
    }

    float3 position = sp.position;
    float3 velocity = sp.velocity;
    float age = sp.age;
    float rotation = sp.rotation;
    bool killed = false;
    uint contacts_done = 0u;

    for (uint sub = 0u; sub < steps && !killed; sub++) {
        float3 acceleration = float3(0.0, 0.0, 0.0);
        float drag = 0.0;
        for (uint offset = 0u; offset < emitter.module_count; offset++) {
            ModulePod module = particle_modules[module_start + offset];
            if (module.kind == MODULE_KIND_GRAVITY) {
                acceleration += float3(0.0, -GRAVITY, 0.0) * module.params.x;
            } else if (module.kind == MODULE_KIND_WIND) {
                acceleration += module.vector;
            } else if (module.kind == MODULE_KIND_DRAG) {
                drag += module.params.x;
            } else if (module.kind == MODULE_KIND_TURBULENCE) {
                uint octaves = uint(clamp(module.params.z, 1.0, 3.0));
                float3 noise = turbulence(
                    sp.seed,
                    sp.emitter_index,
                    sp.serial,
                    position,
                    age,
                    module.params.y,
                    octaves
                );
                acceleration += noise * module.params.x;
            }
        }
        velocity += acceleration * step;
        if (drag > 0.0) {
            velocity *= 1.0 / (1.0 + drag * step);
        }
        position += velocity * step;
        age += step;
        rotation += sp.angular_velocity * step;

        if (has_collision
            && contacts_done < max_contacts
            && effect.collision_layers != 0u
            && particle_collider_grid[0].plane_count
                + particle_collider_grid[0].collider_count > 0u) {
            float t = clamp(age / max(sp.lifetime, 1.0e-6), 0.0, 1.0);
            float size = max(
                sample_scalar_lut(effect.luts_index + sp.emitter_index, t),
                0.0
            );
            float radius = size * 0.5 * instance.size_scale;
            ContactResult hit = resolve_contacts(
                effect.collision_layers,
                collision_mode,
                restitution,
                friction,
                max_contacts - contacts_done,
                position,
                velocity,
                radius
            );
            position = hit.position;
            velocity = hit.velocity;
            contacts_done += hit.contacts;
            if (hit.killed) {
                killed = true;
                break;
            }
        }
        for (uint offset = 0u; offset < emitter.module_count; offset++) {
            ModulePod module = particle_modules[module_start + offset];
            if (module.kind != MODULE_KIND_KILL_PLANE) {
                continue;
            }
            float3 normal = normalize_or_zero(module.vector);
            if (kill_plane_hits(normal, module.scalar, position)) {
                killed = true;
                break;
            }
        }
    }

    sp.position = position;
    sp.velocity = velocity;
    sp.age = age;
    sp.rotation = rotation;
    if (killed || age >= sp.lifetime) {
        sp.flags &= ~SIM_FLAG_ALIVE;
    }
    particle_sim[slot] = sp;
}
