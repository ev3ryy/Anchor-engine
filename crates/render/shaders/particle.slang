#include "particle_common.slang"

[[vk::binding(12, 2)]]
Texture2D<float> particle_resolved_depth;

struct Varying {
    float4 position : SV_Position;
    [[vk::location(0)]] float2 uv;
    [[vk::location(1)]] float2 local_uv;
    [[vk::location(2)]] float3 world_position;
    [[vk::location(3)]] nointerpolation uint particle_index;
    [[vk::location(4)]] nointerpolation uint effect_index;
};

float3 camera_right(FrameData camera) {
    return normalize(float3(camera.view[0].x, camera.view[1].x, camera.view[2].x));
}

float3 camera_up(FrameData camera) {
    return normalize(float3(camera.view[0].y, camera.view[1].y, camera.view[2].y));
}

EffectRenderData fetch_effect(uint index) {
    uint count = max(particle_push.effect_count, 1u);
    return particle_effects[min(index, count - 1u)];
}

[shader("vertex")]
Varying vertexMain(uint vertex_id : SV_VertexID, uint instance_id : SV_InstanceID) {
    Varying output = (Varying)0;
    uint count = min(particle_counters[0], particle_push.max_queue);
    if (instance_id >= count) {
        output.position = float4(0.0, 0.0, 2.0, 1.0);
        return output;
    }
    uint particle_index = particle_push.sort_enabled != 0u
        ? particle_values_a[instance_id]
        : instance_id;
    RenderParticle particle = particle_queue[particle_index];
    EffectRenderData effect = fetch_effect(particle.effect_index);

    static const float2 corners[6] = {
        float2(0.0, 0.0), float2(1.0, 0.0), float2(0.0, 1.0),
        float2(0.0, 1.0), float2(1.0, 0.0), float2(1.0, 1.0)
    };
    float2 corner = corners[vertex_id] - 0.5;
    float c = cos(particle.rotation);
    float s = sin(particle.rotation);
    float2 local = float2(corner.x * c - corner.y * s, corner.x * s + corner.y * c);

    FrameData camera = frame_data[0];
    float3 right = camera_right(camera);
    float3 up = camera_up(camera);
    bool stretch = effect.render_mode == PARTICLE_RENDER_STRETCH
        || (particle.flags & PARTICLE_FLAG_STRETCH) != 0u;
    float speed = length(particle.velocity);
    if (stretch && speed > 1.0e-5) {
        float vx = dot(particle.velocity, right);
        float vy = dot(particle.velocity, up);
        float2 projected = float2(vx, vy);
        if (dot(projected, projected) > 1.0e-10) {
            float2 direction = normalize(projected);
            float2 perpendicular = float2(-direction.y, direction.x);
            float along = dot(local, direction);
            float across = dot(local, perpendicular);
            float length_scale = clamp(speed, 1.0, 8.0);
            local = direction * along * length_scale + perpendicular * across;
        }
    }
    float3 world = particle.position + (right * local.x + up * local.y) * particle.size;
    output.position = mul(camera.view_proj, float4(world, 1.0));
    output.local_uv = corners[vertex_id];
    float columns = max(float(effect.atlas_columns), 1.0);
    float rows = max(float(effect.atlas_rows), 1.0);
    uint frame_count = max(effect.atlas_count, 1u);
    uint frame = min(particle.frame, frame_count - 1u);
    float column = float(frame % uint(columns));
    float row = float(frame / uint(columns));
    output.uv = (output.local_uv + float2(column, row)) / float2(columns, rows);
    output.world_position = world;
    output.particle_index = particle_index;
    output.effect_index = particle.effect_index;
    return output;
}

float3 shade_particle_lighting(
    FrameData camera,
    EffectRenderData effect,
    float3 world_position,
    float3 albedo,
    float2 local_uv,
    uint2 pixel
) {
    float3 right = camera_right(camera);
    float3 up = camera_up(camera);
    float3 view_dir = normalize(camera.view_position.xyz - world_position);
    float2 sphere = local_uv * 2.0 - 1.0;
    float3 normal = normalize(
        right * sphere.x + up * (-sphere.y) + view_dir * sqrt(saturate(1.0 - dot(sphere, sphere)))
    );

    float3 lit = lerp(camera.ambient_ground, camera.ambient_sky, normal.y * 0.5 + 0.5)
        * camera.ambient_intensity;
    uint directional = min(camera.dir_light_count, 16u);
    for (uint index = 0u; index < directional; index++) {
        Light light = lights[index];
        float3 travel = -light.direction;
        if (dot(travel, travel) <= 1.0e-8) {
            continue;
        }
        float3 light_dir = normalize(travel);
        lit += light.color * light.intensity * max(dot(normal, light_dir), 0.0);
    }

    uint grid_x = max(camera.grid_x, 1u);
    uint grid_y = max(camera.grid_y, 1u);
    uint tile_x = min(pixel.x / max(uint(camera.tile_size.x), 1u), grid_x - 1u);
    uint tile_y = min(pixel.y / max(uint(camera.tile_size.y), 1u), grid_y - 1u);
    float view_z = clamp(
        -mul(camera.view, float4(world_position, 1.0)).z,
        camera.z_near + 0.0001,
        camera.z_far
    );
    float z_scale = float(camera.grid_z) / log(camera.z_far / max(camera.z_near, 1.0e-4));
    uint slice = clamp(uint(log(view_z / max(camera.z_near, 1.0e-4)) * z_scale), 0u, camera.grid_z - 1u);
    uint cluster_index = tile_x + tile_y * grid_x + slice * grid_x * grid_y;
    ClusterGroup cluster = cluster_grid[cluster_index];
    for (uint local = 0u; local < cluster.count; local++) {
        Light light = lights[light_indices[cluster.offset + local]];
        float3 to_light = light.position - world_position;
        float distance = length(to_light);
        if (distance <= 1.0e-4) {
            continue;
        }
        float3 light_dir = to_light / distance;
        float ratio = distance / max(light.range, 0.001);
        float falloff = max(0.0, 1.0 - ratio * ratio * ratio * ratio);
        float attenuation = falloff * falloff / max(distance * distance, 0.0001);
        if (light.light_type == 2u) {
            float theta = dot(light_dir, normalize(-light.direction));
            float epsilon = max(light.inner_cone_cos - light.outer_cone_cos, 0.001);
            float spot = saturate((theta - light.outer_cone_cos) / epsilon);
            attenuation *= spot * spot;
        }
        lit += light.color * light.intensity * attenuation * max(dot(normal, light_dir), 0.0);
    }
    return albedo * lit;
}

[shader("fragment")]
float4 fragmentMain(Varying input) : SV_Target {
    RenderParticle particle = particle_queue[input.particle_index];
    EffectRenderData effect = fetch_effect(input.effect_index);
    uint texture_index = NonUniformResourceIndex(effect.texture_index);
    float4 texture = textures[texture_index].Sample(samplers[1], input.uv);
    float alpha = saturate(texture.a * particle.color.a);
    float3 albedo = texture.rgb * particle.color.rgb;
    float3 color = effect.lighting == PARTICLE_LIGHTING_LIT
        ? shade_particle_lighting(
            frame_data[0],
            effect,
            input.world_position,
            albedo,
            input.local_uv,
            uint2(input.position.xy)
        )
        : albedo;

    FrameData camera = frame_data[0];
    int2 pixel = clamp(
        int2(input.position.xy),
        int2(0, 0),
        int2(max(int(camera.screen_size.x) - 1, 0), max(int(camera.screen_size.y) - 1, 0))
    );
    float scene_depth = particle_resolved_depth.Load(int3(pixel, 0));
    float particle_depth = -mul(camera.view, float4(input.world_position, 1.0)).z;
    float bias = 1.0e-2;
    if (particle_depth > scene_depth + bias) {
        discard;
    }
    float fade = 1.0;
    if (effect.soft_distance > 0.0) {
        fade = saturate((scene_depth + bias - particle_depth) / effect.soft_distance);
    }
    color *= alpha;
    if (effect.blend == PARTICLE_BLEND_ADDITIVE) {
        return float4(color * fade, 0.0);
    }
    float out_alpha = alpha * fade;
    return float4(color * fade, out_alpha);
}
