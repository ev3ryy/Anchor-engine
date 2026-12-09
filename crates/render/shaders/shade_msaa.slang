#include "shade_lib.slang"

[[vk::binding(8, 1)]]
Texture2DMS<uint2> visibility_ids;

float2 sample_offset(uint samples, uint index) {
    if (samples <= 1) {
        return float2(0.5, 0.5);
    }
    if (samples == 2) {
        return index == 0 ? float2(0.75, 0.75) : float2(0.25, 0.25);
    }
    if (samples == 4) {
        if (index == 0) return float2(0.375, 0.125);
        if (index == 1) return float2(0.875, 0.375);
        if (index == 2) return float2(0.125, 0.625);
        return float2(0.625, 0.875);
    }
    if (index == 0) return float2(0.5625, 0.3125);
    if (index == 1) return float2(0.4375, 0.6875);
    if (index == 2) return float2(0.8125, 0.5625);
    if (index == 3) return float2(0.3125, 0.1875);
    if (index == 4) return float2(0.1875, 0.8125);
    if (index == 5) return float2(0.0625, 0.4375);
    if (index == 6) return float2(0.6875, 0.9375);
    return float2(0.9375, 0.0625);
}

float3 compress_max(float3 color) {
    color = float3(finite_hdr(color.r), finite_hdr(color.g), finite_hdr(color.b));
    float peak = max(color.r, max(color.g, color.b));
    return color / (1.0 + peak);
}

float3 expand_max(float3 color) {
    float peak = max(color.r, max(color.g, color.b));
    return color / max(1.0 - peak, 1.0e-4);
}

[shader("compute")]
[numthreads(8, 8, 1)]
void shadeMain(uint3 global_id : SV_DispatchThreadID) {
    FrameData camera = frame_data[0];
    if (global_id.x >= uint(camera.screen_size.x) || global_id.y >= uint(camera.screen_size.y)) {
        return;
    }
    uint samples = clamp(camera.msaa_samples, 1u, 8u);
    uint2 ids[8] = { uint2(0, 0), uint2(0, 0), uint2(0, 0), uint2(0, 0), uint2(0, 0), uint2(0, 0), uint2(0, 0), uint2(0, 0) };
    uint coverage[8] = { 0, 0, 0, 0, 0, 0, 0, 0 };
    float2 centroid[8] = { float2(0.0, 0.0), float2(0.0, 0.0), float2(0.0, 0.0), float2(0.0, 0.0), float2(0.0, 0.0), float2(0.0, 0.0), float2(0.0, 0.0), float2(0.0, 0.0) };
    uint count = 0;
    for (uint sample_index = 0; sample_index < samples; sample_index++) {
        uint2 id = visibility_ids.Load(int2(global_id.xy), int(sample_index));
        float2 offset = sample_offset(samples, sample_index);
        bool found = false;
        for (uint slot = 0; slot < count; slot++) {
            if (ids[slot].x == id.x && ids[slot].y == id.y) {
                coverage[slot] += 1;
                centroid[slot] += offset;
                found = true;
                break;
            }
        }
        if (!found) {
            ids[count] = id;
            coverage[count] = 1;
            centroid[count] = offset;
            count += 1;
        }
    }

    float3 compressed = float3(0.0);
    float surface = 0.0;
    for (uint slot = 0; slot < count; slot++) {
        float3 color = sample_sky(camera, float2(global_id.xy) + centroid[slot] / float(coverage[slot]));
        if (ids[slot].x != 0xFFFFFFFFu) {
            float2 pixel = float2(global_id.xy) + centroid[slot] / float(coverage[slot]);
            color = shade_surface(ids[slot], pixel, global_id.xy);
            surface += float(coverage[slot]) * float(instances[ids[slot].x].selected);
        }
        compressed += compress_max(color) * float(coverage[slot]);
    }
    compressed /= float(samples);
    // Alpha is selection coverage, consumed by the post outline; it is never displayed.
    hdr_target[global_id.xy] = float4(expand_max(compressed), surface / float(samples));
}
