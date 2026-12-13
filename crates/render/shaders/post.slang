#include "fullscreen.slang"

[shader("vertex")]
FullscreenVarying vertexMain(uint vertex_id : SV_VertexID) {
    return fullscreen_vertex(vertex_id);
}

float finite_channel(float value) {
    if (!(value == value)) {
        return 0.0;
    }
    return clamp(value, -65504.0, 65504.0);
}

float3 finite_color(float3 color) {
    return float3(finite_channel(color.r), finite_channel(color.g), finite_channel(color.b));
}

float3 aces_fitted(float3 value) {
    float a = 2.51;
    float b = 0.03;
    float c = 2.43;
    float d = 0.59;
    float e = 0.14;
    return clamp((value * (a * value + b)) / (value * (c * value + d) + e), 0.0, 1.0);
}

// Alpha of the HDR target is selection coverage, not color. Reads outside the image add no
// coverage so a selection touching the border does not get a frame-wide edge.
float selection(uint2 pixel, uint2 size) {
    if (pixel.x >= size.x || pixel.y >= size.y) {
        return 0.0;
    }
    return source_texture.Load(int3(pixel, 0)).a;
}

float3 apply_outline(float3 color, float2 uv) {
    if ((post_push.flags & 16) == 0) {
        return color;
    }
    int2 size = int2(post_push.outline_width_px, post_push.outline_height_px);
    int2 pixel = int2(uv * float2(size));
    float here = selection(uint2(pixel), uint2(size));
    int reach = int(post_push.outline_width);
    float ring = here;
    [loop]
    for (int y = -reach; y <= reach; y++) {
        [loop]
        for (int x = -reach; x <= reach; x++) {
            ring = max(ring, selection(uint2(pixel + int2(x, y)), uint2(size)));
        }
    }
    float3 tint = float3(post_push.outline_r, post_push.outline_g, post_push.outline_b);
    if (here > 0.0) {
        color = lerp(color, tint, 0.25 * post_push.outline_a);
    }
    return lerp(color, tint, saturate(ring - here) * post_push.outline_a);
}

[shader("fragment")]
float4 fragmentMain(FullscreenVarying input) : SV_Target {
    float3 color = finite_color(source_texture.Sample(fullscreen_sampler, input.uv).rgb);
    color = apply_outline(color, input.uv);
    if (post_push.bloom_intensity > 0.001) {
        color += finite_color(bloom_texture.Sample(fullscreen_sampler, input.uv).rgb) * post_push.bloom_intensity;
    }
    color *= post_push.exposure;
    float luma = dot(color, float3(0.2126, 0.7152, 0.0722));
    color = lerp(float3(luma), color, post_push.saturation);
    color = max(float3(0.0), (color - 0.5) * post_push.contrast + 0.5);
    if ((post_push.flags & 1) != 0) {
        float dist = length(input.uv - 0.5);
        float vignette = smoothstep(
            post_push.vignette_radius,
            post_push.vignette_radius - post_push.vignette_smoothness,
            dist
        );
        color *= lerp(1.0 - post_push.vignette_intensity, 1.0, vignette);
    }
    if (post_push.tonemap_mode == 1) {
        color = aces_fitted(color);
    } else if (post_push.tonemap_mode == 2) {
        color = color / (color + 1.0);
    } else {
        color = clamp(color, 0.0, 1.0);
    }
    color = apply_grain(color, input.uv);
    if ((post_push.flags & 4) != 0) {
        color = pow(max(color, float3(0.0)), 1.0 / 2.2);
    }
    return float4(color, 1.0);
}
