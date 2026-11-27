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
    uint pad1;
    uint pad2;
};

[[vk::push_constant]]
FramePush frame;

struct UnlitParams {
    float4 color;
};

static const uint MATERIAL_UNLIT = 1;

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

float3 sample_normal(uint texture_index, uint sampler_index, float2 uv, float mip_bias) {
    float2 xy = sample_texture(texture_index, sampler_index, uv, mip_bias).rg * 2.0 - 1.0;
    float z = sqrt(saturate(1.0 - dot(xy, xy)));
    return float3(xy, z);
}
