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
    uint instance = frame.instance_base + instanceId;
    if (instances[instance].selected == 0u) {
        return float4(2.0, 2.0, 2.0, 1.0);
    }
    float3 local = skin_position(instances[instance], joints, weights, position);
    float4x4 world = worlds[instance].value;
    return mul(frame.view_proj, mul(world, float4(local, 1.0)));
}

[shader("fragment")]
float4 fragmentMain() : SV_Target {
    return float4(0.0, 0.0, 0.0, 1.0);
}
