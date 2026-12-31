#include "bindless.slang"
#include "frame.slang"
#include "skin_lib.slang"

struct Varying {
    float4 position : SV_Position;
    [[vk::location(0)]] float2 uv;
};

[shader("vertex")]
Varying vertexMain(
    [[vk::location(0)]] float3 position : POSITION,
    [[vk::location(2)]] float2 uv : TEXCOORD,
    [[vk::location(3)]] uint4 joints : JOINTS_0,
    [[vk::location(4)]] float4 weights : WEIGHTS_0,
    uint instanceId : SV_InstanceID
) {
    Varying output;
    uint slot = frame.instance_base + instanceId;
    InstanceData instance = instances[slot];
    float3 local = skin_position(instance, joints, weights, position);
    float4x4 world = worlds[slot].value;
    float4 world_pos = mul(world, float4(local, 1.0));
    output.position = mul(frame_data[0].matrices[frame.pad2], world_pos);
    output.uv = uv;
    return output;
}

[shader("fragment")]
void fragmentMain(Varying input) {
    MaterialRef material = materials[frame.material_index];
    PbrParams params = material_params.Load<PbrParams>(material.param_offset);
    float4 albedo = sample_texture(material.textures[0], material.samplers[0], input.uv, 0.0);
    if (albedo.a * params.base_color.a < params.alpha_cutoff) {
        discard;
    }
}
