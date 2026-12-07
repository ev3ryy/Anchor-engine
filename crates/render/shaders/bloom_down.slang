#include "fullscreen.slang"

[shader("vertex")]
FullscreenVarying vertexMain(uint vertex_id : SV_VertexID) {
    return fullscreen_vertex(vertex_id);
}

float luma(float3 color) {
    return dot(color, float3(0.2126, 0.7152, 0.0722));
}

// NaN fails the comparison; Inf clamps to FP16 max so Inf/Inf cannot become NaN.
float finite_hdr(float value) {
    if (!(value >= 0.0)) {
        return 0.0;
    }
    return min(value, 65504.0);
}

float3 finite_hdr3(float3 color) {
    return float3(finite_hdr(color.r), finite_hdr(color.g), finite_hdr(color.b));
}

float3 prefilter_threshold(float3 color, float threshold, float knee) {
    color = finite_hdr3(color);
    float lum = luma(color);
    float curve = clamp(lum - threshold + knee, 0.0, 2.0 * knee);
    float soft = (curve * curve) / (4.0 * knee + 1.0e-4);
    float factor = max(lum - threshold, soft) / max(lum, 1.0e-4);
    return color * max(factor, 0.0);
}

[shader("fragment")]
float4 fragmentMain(FullscreenVarying input) : SV_Target {
    float2 texel = post_push.texel;
    float3 a = source_texture.Sample(fullscreen_sampler, input.uv + float2(-2.0, -2.0) * texel).rgb;
    float3 b = source_texture.Sample(fullscreen_sampler, input.uv + float2(0.0, -2.0) * texel).rgb;
    float3 c = source_texture.Sample(fullscreen_sampler, input.uv + float2(2.0, -2.0) * texel).rgb;
    float3 d = source_texture.Sample(fullscreen_sampler, input.uv + float2(-2.0, 0.0) * texel).rgb;
    float3 e = source_texture.Sample(fullscreen_sampler, input.uv).rgb;
    float3 f = source_texture.Sample(fullscreen_sampler, input.uv + float2(2.0, 0.0) * texel).rgb;
    float3 g = source_texture.Sample(fullscreen_sampler, input.uv + float2(-2.0, 2.0) * texel).rgb;
    float3 h = source_texture.Sample(fullscreen_sampler, input.uv + float2(0.0, 2.0) * texel).rgb;
    float3 i = source_texture.Sample(fullscreen_sampler, input.uv + float2(2.0, 2.0) * texel).rgb;
    float3 j = source_texture.Sample(fullscreen_sampler, input.uv + float2(-1.0, -1.0) * texel).rgb;
    float3 k = source_texture.Sample(fullscreen_sampler, input.uv + float2(1.0, -1.0) * texel).rgb;
    float3 l = source_texture.Sample(fullscreen_sampler, input.uv + float2(-1.0, 1.0) * texel).rgb;
    float3 m = source_texture.Sample(fullscreen_sampler, input.uv + float2(1.0, 1.0) * texel).rgb;

    float3 color;
    if (post_push.first == 1) {
        a = prefilter_threshold(a, post_push.threshold, post_push.knee);
        b = prefilter_threshold(b, post_push.threshold, post_push.knee);
        c = prefilter_threshold(c, post_push.threshold, post_push.knee);
        d = prefilter_threshold(d, post_push.threshold, post_push.knee);
        e = prefilter_threshold(e, post_push.threshold, post_push.knee);
        f = prefilter_threshold(f, post_push.threshold, post_push.knee);
        g = prefilter_threshold(g, post_push.threshold, post_push.knee);
        h = prefilter_threshold(h, post_push.threshold, post_push.knee);
        i = prefilter_threshold(i, post_push.threshold, post_push.knee);
        j = prefilter_threshold(j, post_push.threshold, post_push.knee);
        k = prefilter_threshold(k, post_push.threshold, post_push.knee);
        l = prefilter_threshold(l, post_push.threshold, post_push.knee);
        m = prefilter_threshold(m, post_push.threshold, post_push.knee);
        float3 box1 = (a + b + d + e) * 0.25;
        float3 box2 = (b + c + e + f) * 0.25;
        float3 box3 = (d + e + g + h) * 0.25;
        float3 box4 = (e + f + h + i) * 0.25;
        float3 box5 = (j + k + l + m) * 0.25;
        float w1 = 1.0 / (1.0 + luma(box1));
        float w2 = 1.0 / (1.0 + luma(box2));
        float w3 = 1.0 / (1.0 + luma(box3));
        float w4 = 1.0 / (1.0 + luma(box4));
        float w5 = 1.0 / (1.0 + luma(box5));
        color = (box1 * w1 + box2 * w2 + box3 * w3 + box4 * w4 + box5 * w5) / (w1 + w2 + w3 + w4 + w5 + 1.0e-4);
    } else {
        color = e * 0.125;
        color += (a + c + g + i) * 0.03125;
        color += (b + d + f + h) * 0.0625;
        color += (j + k + l + m) * 0.125;
    }
    return float4(color, 1.0);
}
