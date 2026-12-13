struct FullscreenVarying {
    float4 position : SV_Position;
    [[vk::location(0)]] float2 uv;
};

FullscreenVarying fullscreen_vertex(uint vertex_id) {
    FullscreenVarying output;
    // Vulkan NDC: y = -1 is the top of the image. UV (0, 0) must land there.
    output.uv = float2((vertex_id << 1) & 2, vertex_id & 2);
    output.position = float4(output.uv * 2.0 - 1.0, 0.0, 1.0);
    return output;
}

[[vk::binding(0, 0)]]
Texture2D<float4> source_texture;

[[vk::binding(1, 0)]]
Texture2D<float4> bloom_texture;

[[vk::binding(2, 0)]]
SamplerState fullscreen_sampler;

struct BloomPush {
    float2 texel;
    float threshold;
    float knee;
    uint first;
    float radius;
    float exposure;
    float contrast;
    float saturation;
    float bloom_intensity;
    float vignette_intensity;
    float vignette_radius;
    float vignette_smoothness;
    float grain_intensity;
    float grain_time;
    uint tonemap_mode;
    uint flags;
    float outline_r;
    float outline_g;
    float outline_b;
    float outline_a;
    uint outline_width_px;
    uint outline_height_px;
    uint outline_width;
};

[[vk::push_constant]]
BloomPush post_push;

float3 apply_grain(float3 color, float2 uv) {
    if ((post_push.flags & 2) == 0) {
        return color;
    }
    float2 noise_uv = uv * 1000.0 + post_push.grain_time * float2(12.9898, 78.233);
    float noise = frac(sin(dot(noise_uv, float2(12.9898, 78.233))) * 43758.5453);
    return clamp(color + (noise - 0.5) * post_push.grain_intensity, 0.0, 1.0);
}
