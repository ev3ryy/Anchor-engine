#include "bindless.slang"
#include "frame.slang"
#include "skin_lib.slang"

[shader("vertex")]
float4 vertexMain(
    [[vk::location(0)]] float3 position : POSITION,
    [[vk::location(3)]] uint4 joints : JOINTS_0,
    [[vk::location(4)]] float4 weights : WEIGHTS_0,
    uint instanceId : SV_InstanceID
) : SV_Position {
    uint slot = frame.instance_base + instanceId;
    InstanceData instance = instances[slot];
    float3 local = skin_position(instance, joints, weights, position);
    float4x4 world = worlds[slot].value;
    float4 world_pos = mul(world, float4(local, 1.0));
    return mul(frame_data[0].matrices[frame.pad2], world_pos);
}
