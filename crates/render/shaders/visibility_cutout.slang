#include "bindless.slang"

struct Varying {
    float4 position : SV_Position;
    [[vk::location(0)]] float2 uv;
    // Vulkan has no fragment instance-id builtin, so the vertex stage forwards it.
    [[vk::location(1)]] nointerpolation uint instance;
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
    output.uv = uv;
    output.instance = frame.instance_base + instanceId;
    return output;
}

[shader("fragment")]
uint2 fragmentMain(Varying input, uint primitiveId : SV_PrimitiveID) : SV_Target {
    MaterialRef material = materials[frame.material_index];
    PbrParams params = material_params.Load<PbrParams>(material.param_offset);
    float4 albedo = sample_texture(material.textures[0], material.samplers[0], input.uv, 0.0);
    if (albedo.a * params.base_color.a < params.alpha_cutoff) {
        discard;
    }
    return uint2(input.instance, primitiveId);
}
