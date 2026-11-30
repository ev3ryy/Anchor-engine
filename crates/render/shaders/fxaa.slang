#include "fullscreen.slang"

float fxaa_luma(float3 color) {
    return dot(color, float3(0.299, 0.587, 0.114));
}

[shader("vertex")]
FullscreenVarying vertexMain(uint vertex_id : SV_VertexID) {
    return fullscreen_vertex(vertex_id);
}

[shader("fragment")]
float4 fragmentMain(FullscreenVarying input) : SV_Target {
    float2 texel = post_push.texel;
    float3 rgb_m = source_texture.Sample(fullscreen_sampler, input.uv).rgb;
    float luma_n = fxaa_luma(source_texture.Sample(fullscreen_sampler, input.uv + float2(0.0, -texel.y)).rgb);
    float luma_s = fxaa_luma(source_texture.Sample(fullscreen_sampler, input.uv + float2(0.0, texel.y)).rgb);
    float luma_w = fxaa_luma(source_texture.Sample(fullscreen_sampler, input.uv + float2(-texel.x, 0.0)).rgb);
    float luma_e = fxaa_luma(source_texture.Sample(fullscreen_sampler, input.uv + float2(texel.x, 0.0)).rgb);
    float luma_m = fxaa_luma(rgb_m);
    float luma_nw = fxaa_luma(source_texture.Sample(fullscreen_sampler, input.uv + float2(-texel.x, -texel.y)).rgb);
    float luma_ne = fxaa_luma(source_texture.Sample(fullscreen_sampler, input.uv + float2(texel.x, -texel.y)).rgb);
    float luma_sw = fxaa_luma(source_texture.Sample(fullscreen_sampler, input.uv + float2(-texel.x, texel.y)).rgb);
    float luma_se = fxaa_luma(source_texture.Sample(fullscreen_sampler, input.uv + float2(texel.x, texel.y)).rgb);

    float luma_max = max(luma_m, max(max(luma_n, luma_s), max(luma_w, luma_e)));
    float luma_min = min(luma_m, min(min(luma_n, luma_s), min(luma_w, luma_e)));
    float range = luma_max - luma_min;
    float3 color = rgb_m;
    if (range >= max(0.0312, luma_max * 0.125)) {
        float2 dir;
        dir.x = -((luma_nw + luma_ne) - (luma_sw + luma_se));
        dir.y = ((luma_nw + luma_sw) - (luma_ne + luma_se));
        float dir_reduce = max((luma_n + luma_s + luma_w + luma_e) * 0.25 * 0.125, 0.0078125);
        float rcp = rsqrt(dot(dir, dir) + dir_reduce);
        dir = clamp(dir * rcp, float2(-8.0), float2(8.0)) * texel;

        float3 rgb_a = 0.5 * (
            source_texture.Sample(fullscreen_sampler, input.uv + dir * (1.0 / 3.0 - 0.5)).rgb +
            source_texture.Sample(fullscreen_sampler, input.uv + dir * (2.0 / 3.0 - 0.5)).rgb
        );
        float3 rgb_b = rgb_a * 0.5 + 0.25 * (
            source_texture.Sample(fullscreen_sampler, input.uv + dir * -0.5).rgb +
            source_texture.Sample(fullscreen_sampler, input.uv + dir * 0.5).rgb
        );
        float luma_b = fxaa_luma(rgb_b);
        color = (luma_b < luma_min || luma_b > luma_max) ? rgb_a : rgb_b;
    }
    color = apply_grain(color, input.uv);
    // Bit 8: destination is an sRGB attachment, so hand it linear color.
    if ((post_push.flags & 8) != 0) {
        color = pow(max(color, float3(0.0)), 2.2);
    }
    return float4(color, 1.0);
}
