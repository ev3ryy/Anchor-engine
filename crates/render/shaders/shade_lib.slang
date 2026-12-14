#include "bindless.slang"
#include "frame.slang"
import pbr;

struct Fetched {
    float3 position;
    float3 normal;
    float2 uv;
};

uint load_index(uint64_t address, uint byte_offset) {
    uint* pointer = (uint*)(address + byte_offset);
    return pointer[0];
}

float3 load_float3(uint64_t address, uint byte_offset) {
    float3* pointer = (float3*)(address + byte_offset);
    return pointer[0];
}

float2 load_float2(uint64_t address, uint byte_offset) {
    float2* pointer = (float2*)(address + byte_offset);
    return pointer[0];
}

Fetched fetch_vertex(InstanceData instance, uint vertex_index) {
    uint64_t address = instance.vertex_address + uint64_t(vertex_index) * 32;
    Fetched vertex;
    vertex.position = load_float3(address, 0);
    vertex.normal = load_float3(address, 12);
    vertex.uv = load_float2(address, 24);
    return vertex;
}

float3 barycentrics(float2 point, float2 a, float2 b, float2 c) {
    float2 v0 = b - a;
    float2 v1 = c - a;
    float2 v2 = point - a;
    float denom = v0.x * v1.y - v1.x * v0.y;
    if (abs(denom) < 1.0e-6) {
        return float3(1.0, 0.0, 0.0);
    }
    float v = (v2.x * v1.y - v1.x * v2.y) / denom;
    float w = (v0.x * v2.y - v2.x * v0.y) / denom;
    return float3(1.0 - v - w, v, w);
}

float2 clip_to_pixel(float4 clip, float2 screen) {
    // view_proj already flips Y for Vulkan, so NDC -1 is the top row.
    float2 ndc = clip.xy / clip.w;
    return (ndc * 0.5 + 0.5) * screen;
}

float3 perspective_bary(float3 bary, float w0, float w1, float w2) {
    float3 weighted = float3(bary.x / w0, bary.y / w1, bary.z / w2);
    return weighted / max(weighted.x + weighted.y + weighted.z, 1.0e-6);
}

float3 interpolate_float3(float3 bary, float3 a, float3 b, float3 c) {
    return a * bary.x + b * bary.y + c * bary.z;
}

float2 interpolate_float2(float3 bary, float2 a, float2 b, float2 c) {
    return a * bary.x + b * bary.y + c * bary.z;
}

float sample_cascade(float3 world_pos, float3 normal, float3 light_dir, uint cascade) {
    FrameData data = frame_data[0];
    float texel = data.texel_sizes[cascade];
    float cos_theta = clamp(dot(normal, light_dir), 0.0, 1.0);
    float sin_theta = sqrt(clamp(1.0 - cos_theta * cos_theta, 0.0, 1.0));
    float3 biased = world_pos + normal * (texel * (sin_theta * 1.5 + 0.5));
    float4 light_space = mul(data.matrices[cascade], float4(biased, 1.0));
    if (light_space.w <= 0.0) {
        return 1.0;
    }
    float3 projected = light_space.xyz / light_space.w;
    projected.xy = projected.xy * 0.5 + 0.5;
    if (projected.x < 0.0 || projected.y < 0.0 || projected.x > 1.0 || projected.y > 1.0) {
        return -1.0;
    }
    float depth = clamp(projected.z, 0.0, 1.0);
    float shadow = 0.0;
    [unroll]
    for (int y = -1; y <= 1; y++) {
        [unroll]
        for (int x = -1; x <= 1; x++) {
            shadow += csm_maps.SampleCmpLevelZero(
                shadow_sampler,
                float3(projected.xy + float2(x, y) / 2048.0, cascade),
                depth
            );
        }
    }
    return shadow / 9.0;
}

float cascaded_shadow(float3 world_pos, float view_z, float3 normal, float3 light_dir) {
    FrameData data = frame_data[0];
    if (view_z > data.splits[3]) {
        return 1.0;
    }
    uint cascade = 3;
    [unroll]
    for (uint index = 0; index < 4; index++) {
        if (view_z <= data.splits[index]) {
            cascade = index;
            break;
        }
    }
    float shadow = sample_cascade(world_pos, normal, light_dir, cascade);
    if (shadow < 0.0) {
        shadow = 1.0;
        [unroll]
        for (uint next = cascade + 1; next < 4; next++) {
            float sample = sample_cascade(world_pos, normal, light_dir, next);
            if (sample >= 0.0) {
                return sample;
            }
        }
        return shadow;
    }
    if (cascade < 3) {
        float cascade_far = data.splits[cascade];
        float cascade_near = cascade > 0 ? data.splits[cascade - 1] : data.z_near;
        float blend_width = (cascade_far - cascade_near) * 0.15;
        float blend_start = cascade_far - blend_width;
        if (view_z > blend_start) {
            float next = sample_cascade(world_pos, normal, light_dir, cascade + 1);
            if (next >= 0.0) {
                float blend = smoothstep(blend_start, cascade_far, view_z);
                shadow = lerp(shadow, next, blend);
            }
        }
    }
    return shadow;
}

float sample_spot(float3 world_pos, float3 normal, float3 light_dir, uint spot, float distance, float outer_cone_cos) {
    FrameData data = frame_data[0];
    float half_angle = acos(clamp(outer_cone_cos, -1.0, 0.9999));
    float texel = (2.0 * distance * tan(half_angle)) / 1024.0;
    float cos_theta = clamp(dot(normal, light_dir), 0.0, 1.0);
    float sin_theta = sqrt(clamp(1.0 - cos_theta * cos_theta, 0.0, 1.0));
    float3 biased = world_pos + normal * (texel * (sin_theta * 1.5 + 0.5));
    float4 light_space = mul(data.matrices[4 + spot], float4(biased, 1.0));
    if (light_space.w <= 0.0) {
        return 1.0;
    }
    float3 projected = light_space.xyz / light_space.w;
    projected.xy = projected.xy * 0.5 + 0.5;
    if (any(projected < 0.0) || any(projected > 1.0)) {
        return 1.0;
    }
    float shadow = 0.0;
    [unroll]
    for (int y = -1; y <= 1; y++) {
        [unroll]
        for (int x = -1; x <= 1; x++) {
            shadow += spot_maps.SampleCmpLevelZero(
                shadow_sampler,
                float3(projected.xy + float2(x, y) / 1024.0, spot),
                projected.z
            );
        }
    }
    return shadow / 9.0;
}

float sample_point(float3 world_pos, float3 normal, float3 light_pos, uint point, float range) {
    FrameData data = frame_data[0];
    float near_plane = data.point_params[point].x;
    float far_plane = data.point_params[point].y;
    float3 direction = world_pos - light_pos;
    float dist = length(direction);
    if (dist >= range) {
        return 1.0;
    }
    float3 biased = world_pos + normal * (0.03 * (dist / max(far_plane, 1.0e-3)));
    float3 biased_dir = biased - light_pos;
    float max_axis = max(abs(biased_dir.x), max(abs(biased_dir.y), abs(biased_dir.z)));
    float compare_depth = far_plane * (max_axis - near_plane) / ((far_plane - near_plane) * max_axis) - 0.002;
    compare_depth = clamp(compare_depth, 0.0, 1.0);
    return point_maps.SampleCmpLevelZero(shadow_sampler, float4(biased_dir, point), compare_depth);
}

float3 shade_surface(uint2 id, float2 pixel, uint2 tile_pixel) {
    FrameData camera = frame_data[0];

    InstanceData instance = instances[id.x];
    uint base = instance.index_offset + id.y * 3;
    uint i0 = load_index(instance.index_address, base * 4);
    uint i1 = load_index(instance.index_address, (base + 1) * 4);
    uint i2 = load_index(instance.index_address, (base + 2) * 4);
    Fetched v0 = fetch_vertex(instance, i0);
    Fetched v1 = fetch_vertex(instance, i1);
    Fetched v2 = fetch_vertex(instance, i2);
    float4x4 world = worlds[id.x].value;
    float3 p0 = mul(world, float4(v0.position, 1.0)).xyz;
    float3 p1 = mul(world, float4(v1.position, 1.0)).xyz;
    float3 p2 = mul(world, float4(v2.position, 1.0)).xyz;
    float3 x_axis = float3(world[0][0], world[1][0], world[2][0]);
    float3 y_axis = float3(world[0][1], world[1][1], world[2][1]);
    float3 z_axis = float3(world[0][2], world[1][2], world[2][2]);
    // Cofactors are the rows of the inverse. float3x3(...) takes rows, so that
    // matrix is M^-1. Normals need M^-T: a 90° turn makes M^-1 swap an axis
    // the other way, and the face that points at the light stays black.
    float3 cofactor_x = cross(y_axis, z_axis);
    float3 cofactor_y = cross(z_axis, x_axis);
    float3 cofactor_z = cross(x_axis, y_axis);
    float det_world = dot(x_axis, cofactor_x);
    float3x3 normal_matrix = abs(det_world) > 1.0e-8
        ? transpose(float3x3(cofactor_x, cofactor_y, cofactor_z)) / det_world
        : float3x3(1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0);
    float3 n0 = mul(normal_matrix, v0.normal);
    float3 n1 = mul(normal_matrix, v1.normal);
    float3 n2 = mul(normal_matrix, v2.normal);
    float4 c0 = mul(camera.view_proj, float4(p0, 1.0));
    float4 c1 = mul(camera.view_proj, float4(p1, 1.0));
    float4 c2 = mul(camera.view_proj, float4(p2, 1.0));
    float2 s0 = clip_to_pixel(c0, camera.screen_size);
    float2 s1 = clip_to_pixel(c1, camera.screen_size);
    float2 s2 = clip_to_pixel(c2, camera.screen_size);
    // Barycentrics are only meaningful inside the triangle that won visibility. An MSAA sample
    // sits up to half a pixel off the center, so on a shared edge it lands outside the triangle
    // and `barycentrics` returns weights that are negative yet still sum to one: the reconstructed
    // point leaves the surface and a face picks up a sliver of its neighbour's shading along the
    // edge. Dropping the negative weights and renormalizing pulls the point back onto the
    // triangle, which moves it no further than the sample itself was.
    float3 raw = barycentrics(pixel, s0, s1, s2);
    if (raw.x < 0.0 || raw.y < 0.0 || raw.z < 0.0) {
        raw = max(raw, float3(0.0, 0.0, 0.0));
        float sum = raw.x + raw.y + raw.z;
        raw = sum > 1.0e-6 ? raw / sum : float3(1.0, 0.0, 0.0);
    }
    float3 bary = perspective_bary(raw, c0.w, c1.w, c2.w);
    float3 bary_dx = perspective_bary(
        barycentrics(pixel + float2(1.0, 0.0), s0, s1, s2),
        c0.w,
        c1.w,
        c2.w
    );
    float3 bary_dy = perspective_bary(
        barycentrics(pixel + float2(0.0, 1.0), s0, s1, s2),
        c0.w,
        c1.w,
        c2.w
    );
    float3 world_pos = interpolate_float3(bary, p0, p1, p2);
    float3 geometric = interpolate_float3(bary, n0, n1, n2);
    geometric = dot(geometric, geometric) > 1.0e-8 ? normalize(geometric) : float3(0.0, 1.0, 0.0);
    float2 uv = interpolate_float2(bary, v0.uv, v1.uv, v2.uv);
    float2 uv_dx = interpolate_float2(bary_dx, v0.uv, v1.uv, v2.uv) - uv;
    float2 uv_dy = interpolate_float2(bary_dy, v0.uv, v1.uv, v2.uv) - uv;

    MaterialRef material = materials[NonUniformResourceIndex(instance.material_index)];
    float mip_bias = mip_bias_from_flags(material.flags);
    float4 albedo_tex = sample_texture_grad(material.textures[0], material.samplers[0], uv, uv_dx, uv_dy, mip_bias);
    if (material.type_id == 0) {
        return float3(1.0, 0.0, 1.0);
    }
    if (material.type_id == MATERIAL_UNLIT) {
        float4 color = material_params.Load<UnlitParams>(material.param_offset).color;
        return albedo_tex.rgb * color.rgb;
    }
    if (material.type_id != MATERIAL_PBR) {
        return float3(1.0, 0.0, 1.0);
    }

    PbrParams params = material_params.Load<PbrParams>(material.param_offset);
    float3 albedo = albedo_tex.rgb * params.base_color.rgb;
    float4 orm = sample_texture_grad(material.textures[2], material.samplers[0], uv, uv_dx, uv_dy, mip_bias);
    float ao = orm.r;
    float roughness = clamp(orm.g * params.roughness, 0.045, 1.0);
    float metallic = clamp(orm.b * params.metallic, 0.0, 1.0);
    float3 map_normal = sample_normal_grad(
        material.textures[1],
        material.samplers[0],
        uv,
        uv_dx,
        uv_dy,
        mip_bias
    );
    float3 edge1 = p1 - p0;
    float3 edge2 = p2 - p0;
    float2 duv1 = v1.uv - v0.uv;
    float2 duv2 = v2.uv - v0.uv;
    float det = duv1.x * duv2.y - duv2.x * duv1.y;
    float3 normal = geometric;
    if (abs(det) > 1.0e-8) {
        float3 tangent = (edge1 * duv2.y - edge2 * duv1.y) / det;
        float3 bitangent = (edge2 * duv1.x - edge1 * duv2.x) / det;
        float len2 = max(dot(tangent, tangent), dot(bitangent, bitangent));
        if (len2 > 1.0e-8) {
            float invmax = rsqrt(len2);
            normal = normalize(
                map_normal.x * tangent * invmax +
                map_normal.y * bitangent * invmax +
                map_normal.z * geometric
            );
        }
    }

    float3 view_vec = camera.view_position.xyz - world_pos;
    float3 view_dir = dot(view_vec, view_vec) > 1.0e-8 ? normalize(view_vec) : float3(0.0, 0.0, 1.0);
    float3 f0 = lerp(float3(0.04), albedo, metallic);
    float3 diffuse = albedo * (1.0 - metallic) * ao;
    float n_dot_v = max(dot(normal, view_dir), 0.0001);
    float view_z = -mul(camera.view, float4(world_pos, 1.0)).z;
    float3 lit = float3(0.0);

    for (uint dir_index = 0; dir_index < camera.dir_light_count; dir_index++) {
        Light light = lights[dir_index];
        float3 travel = -light.direction;
        if (dot(travel, travel) <= 1.0e-8) {
            continue;
        }
        float3 light_dir = normalize(travel);
        float shadow = 1.0;
        if (dir_index == 0 && light.shadow_index >= 0) {
            shadow = cascaded_shadow(world_pos, view_z, normal, light_dir);
        }
        lit += calc_pbr_lighting(
            light_dir,
            view_dir,
            normal,
            n_dot_v,
            light.color * light.intensity * shadow,
            roughness,
            f0,
            diffuse
        );
    }

    uint tile_x = min(tile_pixel.x / uint(camera.tile_size.x), camera.grid_x - 1);
    uint tile_y = min(tile_pixel.y / uint(camera.tile_size.y), camera.grid_y - 1);
    view_z = clamp(view_z, camera.z_near + 0.0001, camera.z_far);
    float z_scale = float(camera.grid_z) / log(camera.z_far / camera.z_near);
    uint slice = clamp(uint(log(view_z / camera.z_near) * z_scale), 0, camera.grid_z - 1);
    uint cluster_index = tile_x + tile_y * camera.grid_x + slice * camera.grid_x * camera.grid_y;
    ClusterGroup cluster = cluster_grid[cluster_index];
    for (uint local = 0; local < cluster.count; local++) {
        Light light = lights[light_indices[cluster.offset + local]];
        float3 to_light = light.position - world_pos;
        float distance = length(to_light);
        if (distance <= 1.0e-4) {
            continue;
        }
        float3 light_dir = to_light / distance;
        float ratio = distance / max(light.range, 0.001);
        float falloff = max(0.0, 1.0 - ratio * ratio * ratio * ratio);
        float attenuation = falloff * falloff / max(distance * distance, 0.0001);
        if (light.light_type == 2) {
            float theta = dot(light_dir, normalize(-light.direction));
            float epsilon = max(light.inner_cone_cos - light.outer_cone_cos, 0.001);
            float spot = saturate((theta - light.outer_cone_cos) / epsilon);
            attenuation *= spot * spot;
            if (light.shadow_index >= 0) {
                attenuation *= sample_spot(world_pos, normal, light_dir, uint(light.shadow_index), distance, light.outer_cone_cos);
            }
        } else if (light.light_type == 1 && light.shadow_index >= 0) {
            attenuation *= sample_point(world_pos, normal, light.position, uint(light.shadow_index), light.range);
        }
        if (attenuation < 0.001) {
            continue;
        }
        lit += calc_pbr_lighting(
            light_dir,
            view_dir,
            normal,
            n_dot_v,
            light.color * light.intensity * attenuation,
            roughness,
            f0,
            diffuse
        );
    }

    float3 hemi = lerp(camera.ambient_ground, camera.ambient_sky, normal.y * 0.5 + 0.5);
    return hemi * camera.ambient_intensity * albedo * ao + lit;
}

float finite_hdr(float value) {
    if (!(value >= 0.0)) {
        return 0.0;
    }
    return min(value, 65504.0);
}

float3 sample_sky(FrameData camera, float2 pixel) {
    if (camera.skybox_texture == 0xFFFFFFFFu) {
        return float3(0.02, 0.02, 0.02);
    }
    float2 ndc = (pixel / camera.screen_size) * 2.0 - 1.0;
    ndc.y = -ndc.y;
    float4 clip = mul(camera.inv_proj, float4(ndc, 1.0, 1.0));
    float3 view_dir = normalize(clip.xyz / clip.w);
    float3 world = float3(
        dot(float3(camera.view[0].x, camera.view[1].x, camera.view[2].x), view_dir),
        dot(float3(camera.view[0].y, camera.view[1].y, camera.view[2].y), view_dir),
        dot(float3(camera.view[0].z, camera.view[1].z, camera.view[2].z), view_dir)
    );
    float yaw = camera.skybox_rotation;
    float s = sin(yaw);
    float c = cos(yaw);
    world = float3(c * world.x + s * world.z, world.y, -s * world.x + c * world.z);
    world = normalize(world);
    float2 uv = float2(
        atan2(world.x, world.z) * 0.15915494 + 0.5,
        acos(clamp(world.y, -1.0, 1.0)) * 0.31830989
    );
    uint index = NonUniformResourceIndex(camera.skybox_texture);
    float3 sky = textures[index].SampleLevel(samplers[0], uv, 0.0).rgb * camera.skybox_intensity;
    return float3(finite_hdr(sky.r), finite_hdr(sky.g), finite_hdr(sky.b));
}
