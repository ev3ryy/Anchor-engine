#include "bindless.slang"
#include "frame.slang"

[shader("vertex")]
float4 vertexMain(
    [[vk::location(0)]] float3 position : POSITION,
    uint instanceId : SV_InstanceID
) : SV_Position {
    uint instance = frame.instance_base + instanceId;
    if (instances[instance].selected == 0u) {
        return float4(2.0, 2.0, 2.0, 1.0);
    }
    float4x4 world = worlds[instance].value;
    return mul(frame.view_proj, mul(world, float4(position, 1.0)));
}

[shader("fragment")]
float4 fragmentMain() : SV_Target {
    return float4(0.0, 0.0, 0.0, 1.0);
}
