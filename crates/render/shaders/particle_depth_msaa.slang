#include "frame.slang"
#include "particle_types.slang"

[[vk::binding(13, 2)]]
Texture2DMS<float> particle_scene_depth;

[[vk::binding(11, 2)]]
[[vk::image_format("r32f")]]
RWTexture2D<float> particle_resolved_depth;

float linearize_depth(FrameData camera, float2 pixel, float raw) {
    if (raw >= 1.0) {
        return camera.z_far;
    }
    float2 ndc = pixel / camera.screen_size * 2.0 - 1.0;
    ndc.y = -ndc.y;
    float4 view = mul(camera.inv_proj, float4(ndc, raw, 1.0));
    float linear = -(view.z / max(view.w, 1.0e-6));
    return clamp(linear, camera.z_near, camera.z_far);
}

[shader("compute")]
[numthreads(8, 8, 1)]
void depthMain(uint3 global_id : SV_DispatchThreadID) {
    FrameData camera = frame_data[0];
    if (float(global_id.x) >= camera.screen_size.x || float(global_id.y) >= camera.screen_size.y) {
        return;
    }
    int2 pixel = int2(global_id.xy);
    uint samples = clamp(camera.msaa_samples, 1u, 8u);
    float nearest = camera.z_far;
    for (uint sample_index = 0u; sample_index < samples; sample_index++) {
        float raw = particle_scene_depth.Load(pixel, int(sample_index));
        nearest = min(nearest, linearize_depth(camera, float2(pixel) + 0.5, raw));
    }
    particle_resolved_depth[pixel] = nearest;
}
