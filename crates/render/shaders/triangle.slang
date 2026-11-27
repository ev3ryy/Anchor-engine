#include "bindless.slang"
import pbr;

struct WorldMatrix {
    column_major float4x4 value;
};

[[vk::binding(4, 0)]]
StructuredBuffer<WorldMatrix> worlds;

struct Varying {
    float4 position : SV_Position;
    [[vk::location(0)]] float3 world_position;
    [[vk::location(1)]] float3 world_normal;
    [[vk::location(2)]] float2 uv;
};

[shader("vertex")]
Varying vertexMain(
    [[vk::location(0)]] float3 position : POSITION,
    [[vk::location(1)]] float3 normal : NORMAL,
    [[vk::location(2)]] float2 uv : TEXCOORD,
    uint instanceId : SV_InstanceID
) {
    Varying output;
    float4x4 world = worlds[frame.instance_base + instanceId].value;
    float4 world_pos = mul(world, float4(position, 1.0));
    output.position = mul(frame.view_proj, world_pos);
    output.world_position = world_pos.xyz;
    float3 x_axis = float3(world[0][0], world[1][0], world[2][0]);
    float3 y_axis = float3(world[0][1], world[1][1], world[2][1]);
    float3 z_axis = float3(world[0][2], world[1][2], world[2][2]);
    float3 row0 = cross(y_axis, z_axis);
    float3 row1 = cross(z_axis, x_axis);
    float3 row2 = cross(x_axis, y_axis);
    float det = dot(x_axis, row0);
    float3 world_n = abs(det) > 1e-8 ? mul(float3x3(row0, row1, row2), normal) / det : normal;
    output.world_normal = length(world_n) > 1e-4 ? normalize(world_n) : float3(0.0, 1.0, 0.0);
    output.uv = uv;
    return output;
}

float3 shade_normal(float3 geometric, float3 world_pos, float2 uv, float3 tangent_normal) {
    float3 n = dot(geometric, geometric) > 1e-8 ? normalize(geometric) : float3(0.0, 1.0, 0.0);
    float3 dp1 = ddx(world_pos);
    float3 dp2 = ddy(world_pos);
    float2 duv1 = ddx(uv);
    float2 duv2 = ddy(uv);
    float3 dp2perp = cross(dp2, n);
    float3 dp1perp = cross(n, dp1);
    float3 tangent = dp2perp * duv1.x + dp1perp * duv2.x;
    float3 bitangent = dp2perp * duv1.y + dp1perp * duv2.y;
    float len2 = max(dot(tangent, tangent), dot(bitangent, bitangent));
    if (len2 < 1e-8) {
        return n;
    }
    float invmax = rsqrt(len2);
    return normalize(
        tangent_normal.x * tangent * invmax +
        tangent_normal.y * bitangent * invmax +
        tangent_normal.z * n);
}

[shader("fragment")]
float4 fragmentMain(Varying input) : SV_Target {
    MaterialRef material = materials[frame.material_index];
    if (material.type_id == 0) {
        return float4(1.0, 0.0, 1.0, 1.0);
    }
    float4 albedo_tex = sample_texture(
        material.textures[0],
        material.samplers[0],
        input.uv,
        0.0);
    if (material.type_id == MATERIAL_UNLIT) {
        float4 color = material_params.Load<UnlitParams>(material.param_offset).color;
        return float4(albedo_tex.rgb * color.rgb, 1.0);
    }
    if (material.type_id != MATERIAL_PBR) {
        return float4(1.0, 0.0, 1.0, 1.0);
    }

    PbrParams params = material_params.Load<PbrParams>(material.param_offset);
    float alpha = albedo_tex.a * params.base_color.a;
    if (params.alpha_cutoff > 0.0 && alpha < params.alpha_cutoff) {
        discard;
    }

    float3 albedo = albedo_tex.rgb * params.base_color.rgb;
    float4 orm = sample_texture(
        material.textures[2],
        material.samplers[0],
        input.uv,
        0.0);
    float ao = orm.r;
    float roughness = clamp(orm.g * params.roughness, 0.25, 1.0);
    float metallic = clamp(orm.b * params.metallic, 0.0, 1.0);
    float3 map_normal = sample_normal(
        material.textures[1],
        material.samplers[0],
        input.uv,
        0.0);
    float3 N = shade_normal(input.world_normal, input.world_position, input.uv, map_normal);
    float3 view_vec = frame.view_position.xyz - input.world_position;
    float3 V = dot(view_vec, view_vec) > 1e-8 ? normalize(view_vec) : float3(0.0, 0.0, 1.0);
    float3 F0 = lerp(float3(0.04), albedo, metallic);
    float3 c_diff = albedo * (1.0 - metallic) * ao;
    float NdotV = max(dot(N, V), 0.0001);

    float3 Lo = float3(0.0);
    for (uint light_index = 0; light_index < frame.light_count; light_index++) {
        Light light = lights[light_index];
        float3 travel = -light.direction;
        if (dot(travel, travel) <= 1e-8) {
            continue;
        }
        float3 L = normalize(travel);
        float3 radiance = light.color * light.intensity;
        Lo += calc_pbr_lighting(L, V, N, NdotV, radiance, roughness, F0, c_diff);
    }

    float3 ambient = float3(0.03) * albedo * ao;
    return float4(ambient + Lo, 1.0);
}
