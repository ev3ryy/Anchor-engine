struct UiPush {
    float2 target_size;
    uint flags;
};

[[vk::push_constant]]
UiPush ui_push;

[[vk::constant_id(0)]]
const uint ENCODE_SRGB = 0u;

float srgb_to_linear_channel(float c) {
    c = saturate(c);
    return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4);
}

float linear_to_srgb_channel(float c) {
    c = saturate(c);
    return c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

// Vertex colors are packed sRGB RGBA (r low byte, a high byte). Decoding here keeps
// interpolation in linear premultiplied space.
float4 decode_srgb_color(uint packed) {
    float r = float(packed & 0xFFu) / 255.0;
    float g = float((packed >> 8) & 0xFFu) / 255.0;
    float b = float((packed >> 16) & 0xFFu) / 255.0;
    float a = float((packed >> 24) & 0xFFu) / 255.0;
    float3 linear = float3(
        srgb_to_linear_channel(r),
        srgb_to_linear_channel(g),
        srgb_to_linear_channel(b)
    );
    return float4(linear * a, a);
}

float4 encode_output(float4 color) {
    if (ENCODE_SRGB != 0u) {
        color.r = linear_to_srgb_channel(color.r);
        color.g = linear_to_srgb_channel(color.g);
        color.b = linear_to_srgb_channel(color.b);
    }
    return color;
}

float2 ui_ndc(float2 pixel, float2 target_size) {
    float2 safe = max(target_size, float2(1.0, 1.0));
    return float2(pixel.x / safe.x * 2.0 - 1.0, pixel.y / safe.y * 2.0 - 1.0);
}
