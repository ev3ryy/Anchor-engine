#include "ui_common.slang"

struct RectVarying {
    float4 position : SV_Position;
    [[vk::location(0)]] float4 geometry;
    [[vk::location(1)]] float4 params;
    [[vk::location(2)]] float4 fill;
    [[vk::location(3)]] float4 border;
};

[shader("vertex")]
RectVarying vertexMain(
    [[vk::location(0)]] float2 pos : POSITION,
    [[vk::location(1)]] float4 geometry : TEXCOORD0,
    [[vk::location(2)]] float4 params : TEXCOORD1,
    [[vk::location(3)]] uint fill : COLOR0,
    [[vk::location(4)]] uint border_color : COLOR1
) {
    RectVarying output;
    output.position = float4(ui_ndc(pos, ui_push.target_size), 0.0, 1.0);
    output.geometry = geometry;
    output.params = params;
    output.fill = decode_srgb_color(fill);
    output.border = decode_srgb_color(border_color);
    return output;
}

float box_sdf(float2 p, float4 geometry, float4 params) {
    uint packed = asuint(params.w);
    float max_radius = max(params.x, 0.0);
    float r_tl = max_radius * float(packed & 0xFFu) / 255.0;
    float r_tr = max_radius * float((packed >> 8) & 0xFFu) / 255.0;
    float r_br = max_radius * float((packed >> 16) & 0xFFu) / 255.0;
    float r_bl = max_radius * float((packed >> 24) & 0xFFu) / 255.0;

    float2 half_size = max(geometry.zw, float2(0.0));
    float2 local = p - geometry.xy;
    bool right = local.x >= 0.0;
    bool bottom = local.y >= 0.0;
    float radius = right
        ? (bottom ? r_br : r_tr)
        : (bottom ? r_bl : r_tl);
    float2 q = abs(local) - (half_size - float2(radius, radius));
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}

float capsule_sdf(float2 p, float4 endpoints, float half_width) {
    float2 a = endpoints.xy;
    float2 b = endpoints.zw;
    float2 pa = p - a;
    float2 ba = b - a;
    float h = saturate(dot(pa, ba) / max(dot(ba, ba), 1.0e-6));
    return length(pa - ba * h) - max(half_width, 0.0);
}

[shader("fragment")]
float4 fragmentMain(RectVarying input) : SV_Target {
    float2 p = input.position.xy;
    float dist = input.params.x < 0.0
        ? capsule_sdf(p, input.geometry, -input.params.x)
        : box_sdf(p, input.geometry, input.params);

    float border = max(input.params.y, 0.0);
    float softness = max(input.params.z, 0.0);
    float aa = max(fwidth(dist), 0.0001);
    float outer;
    float inner;
    if (softness > 0.0) {
        float s = max(softness, aa);
        outer = 1.0 - smoothstep(-s, s, dist);
        inner = 1.0 - smoothstep(-s, s, dist + border);
    } else {
        outer = saturate(0.5 - dist / aa);
        inner = saturate(0.5 - (dist + border) / aa);
    }
    outer = saturate(outer);
    inner = min(saturate(inner), outer);
    float border_coverage = max(outer - inner, 0.0);
    float4 color = input.fill * inner + input.border * border_coverage;
    return encode_output(color);
}
