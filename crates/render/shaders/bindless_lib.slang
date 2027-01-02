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

// Mirrors `TextureStreamState` in `bindless.rs`. `demand` is reset to 0xFFFFFFFF by the CPU.
struct TextureStreamState {
    uint base_width;
    uint base_height;
    uint full_levels;
    uint resident_from;
    uint demand;
    uint pad0;
    uint pad1;
    uint pad2;
};

[[vk::binding(7, 0)]]
RWStructuredBuffer<TextureStreamState> texture_streaming;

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

// Reports the finest original mip level the current screen-space footprint needs. Gradients are
// analytic (V-buffer shading has no hardware derivatives); `mip_bias` matches sample_texture_grad.
void report_texture_demand(uint texture_index, float2 uv_dx, float2 uv_dy, float mip_bias) {
    uint slot = NonUniformResourceIndex(texture_index);
    TextureStreamState state = texture_streaming[slot];
    if (state.base_width == 0 || state.full_levels == 0 || state.resident_from == 0) {
        return;
    }
    float2 size = float2(state.base_width, state.base_height);
    float rho = max(length(uv_dx * size), length(uv_dy * size));
    if (!(rho > 0.0) || !(rho < 1.0e18)) {
        return;
    }
    float lod = log2(rho) + mip_bias;
    float level = clamp(floor(lod), 0.0, float(state.full_levels - 1));
    uint k = uint(level);
    if (k < state.resident_from) {
        InterlockedMin(texture_streaming[slot].demand, k);
    }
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
