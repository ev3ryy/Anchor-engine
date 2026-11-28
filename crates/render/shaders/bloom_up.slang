#include "fullscreen.slang"

[shader("vertex")]
FullscreenVarying vertexMain(uint vertex_id : SV_VertexID) {
    return fullscreen_vertex(vertex_id);
}

[shader("fragment")]
float4 fragmentMain(FullscreenVarying input) : SV_Target {
    float2 texel = post_push.texel * post_push.radius;
    float3 a = source_texture.Sample(fullscreen_sampler, input.uv + float2(-1.0, -1.0) * texel).rgb;
    float3 b = source_texture.Sample(fullscreen_sampler, input.uv + float2(0.0, -1.0) * texel).rgb;
    float3 c = source_texture.Sample(fullscreen_sampler, input.uv + float2(1.0, -1.0) * texel).rgb;
    float3 d = source_texture.Sample(fullscreen_sampler, input.uv + float2(-1.0, 0.0) * texel).rgb;
    float3 e = source_texture.Sample(fullscreen_sampler, input.uv).rgb;
    float3 f = source_texture.Sample(fullscreen_sampler, input.uv + float2(1.0, 0.0) * texel).rgb;
    float3 g = source_texture.Sample(fullscreen_sampler, input.uv + float2(-1.0, 1.0) * texel).rgb;
    float3 h = source_texture.Sample(fullscreen_sampler, input.uv + float2(0.0, 1.0) * texel).rgb;
    float3 i = source_texture.Sample(fullscreen_sampler, input.uv + float2(1.0, 1.0) * texel).rgb;
    float3 color = e * 4.0;
    color += (b + d + f + h) * 2.0;
    color += (a + c + g + i);
    color /= 16.0;
    return float4(color, 1.0);
}
