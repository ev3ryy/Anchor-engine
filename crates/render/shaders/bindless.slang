[[vk::binding(0, 0)]]
Texture2D textures[];

[[vk::binding(1, 0)]]
SamplerState samplers[4];

struct MaterialRef {
    uint type_id;
    uint flags;
    uint param_offset;
    uint param_size;
    uint textures[8];
    uint samplers[8];
};

[[vk::binding(2, 0)]]
StructuredBuffer<MaterialRef> materials;

[[vk::binding(3, 0)]]
ByteAddressBuffer material_params;

struct FramePush {
    column_major float4x4 view_proj;
    uint material_index;
    uint instance_base;
    uint light_count;
    uint pad2;
    float4 view_position;
};

struct Light {
    float3 position;
    uint light_type;
    float3 color;
    float intensity;
    float3 direction;
    float range;
    float inner_cone_cos;
    float outer_cone_cos;
    int shadow_index;
    float shadow_bias;
};

struct WorldMatrix {
    column_major float4x4 value;
};

[[vk::binding(4, 0)]]
StructuredBuffer<WorldMatrix> worlds;

[[vk::binding(5, 0)]]
StructuredBuffer<Light> lights;

[[vk::push_constant]]
FramePush frame;

struct UnlitParams {
    float4 color;
};

struct PbrParams {
    float4 base_color;
    float metallic;
    float roughness;
    float alpha_cutoff;
    float _padding;
};

static const uint MATERIAL_UNLIT = 1;
static const uint MATERIAL_PBR = 2;

float mip_bias_from_flags(uint flags) {
    int quarters = int((flags >> 24) & 0xFF);
    if (quarters >= 128) {
        quarters -= 256;
    }
    return float(quarters) * 0.25;
}

float4 sample_texture(uint texture_index, uint sampler_index, float2 uv, float mip_bias) {
    uint texture = NonUniformResourceIndex(texture_index);
    uint sampler = NonUniformResourceIndex(sampler_index);
    return textures[texture].SampleBias(samplers[sampler], uv, mip_bias);
}

float4 sample_texture_grad(
    uint texture_index,
    uint sampler_index,
    float2 uv,
    float2 ddx,
    float2 ddy,
    float mip_bias
) {
    uint texture = NonUniformResourceIndex(texture_index);
    uint sampler = NonUniformResourceIndex(sampler_index);
    float scale = exp2(mip_bias);
    return textures[texture].SampleGrad(samplers[sampler], uv, ddx * scale, ddy * scale);
}

float3 sample_normal(uint texture_index, uint sampler_index, float2 uv, float mip_bias) {
    float2 xy = sample_texture(texture_index, sampler_index, uv, mip_bias).rg * 2.0 - 1.0;
    float z = sqrt(saturate(1.0 - dot(xy, xy)));
    return float3(xy, z);
}

float3 sample_normal_grad(
    uint texture_index,
    uint sampler_index,
    float2 uv,
    float2 ddx,
    float2 ddy,
    float mip_bias
) {
    float2 xy = sample_texture_grad(texture_index, sampler_index, uv, ddx, ddy, mip_bias).rg * 2.0 - 1.0;
    float z = sqrt(saturate(1.0 - dot(xy, xy)));
    return float3(xy, z);
}
