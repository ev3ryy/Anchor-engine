#include "shade_lib.slang"

[[vk::binding(8, 1)]]
Texture2D<uint2> visibility_ids;

[shader("compute")]
[numthreads(8, 8, 1)]
void shadeMain(uint3 global_id : SV_DispatchThreadID) {
    FrameData camera = frame_data[0];
    if (global_id.x >= uint(camera.screen_size.x) || global_id.y >= uint(camera.screen_size.y)) {
        return;
    }
    uint2 id = visibility_ids.Load(int3(global_id.xy, 0));
    if (id.x == 0xFFFFFFFFu) {
        hdr_target[global_id.xy] = float4(sample_sky(camera, float2(global_id.xy) + 0.5), 0.0);
        return;
    }
    float3 color = shade_surface(id, float2(global_id.xy) + 0.5, global_id.xy);
    // Alpha is selection coverage, consumed by the post outline; it is never displayed.
    hdr_target[global_id.xy] = float4(color, float(instances[id.x].selected));
}
