#include "bindless.slang"
#include "frame.slang"

[shader("vertex")]
float4 vertexMain(
    [[vk::location(0)]] float3 position : POSITION,
    [[vk::location(1)]] float3 normal : NORMAL,
    [[vk::location(2)]] float2 uv : TEXCOORD,
    uint instanceId : SV_InstanceID
) : SV_Position {
    float4x4 world = worlds[frame.instance_base + instanceId].value;
    float4 world_pos = mul(world, float4(position, 1.0));
    return mul(frame_data[0].matrices[frame.pad2], world_pos);
}
