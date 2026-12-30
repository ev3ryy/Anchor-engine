#include "ui_common.slang"

[[vk::binding(0, 0)]]
Texture2D<float4> ui_textures[128];

[[vk::binding(1, 0)]]
SamplerState ui_samplers[4];

struct ImageVarying {
    float4 position : SV_Position;
    [[vk::location(0)]] float2 uv;
    [[vk::location(1)]] float4 color;
    [[vk::location(2)]] nointerpolation uint texture_index;
    [[vk::location(3)]] nointerpolation uint sampler_index;
    [[vk::location(4)]] nointerpolation uint flags;
};

[shader("vertex")]
ImageVarying vertexMain(
    [[vk::location(0)]] float2 pos : POSITION,
    [[vk::location(1)]] float2 uv : TEXCOORD0,
    [[vk::location(2)]] uint color : COLOR0,
    [[vk::location(3)]] uint texture_index : TEXCOORD1,
    [[vk::location(4)]] uint sampler_index : TEXCOORD2,
    [[vk::location(5)]] uint flags : TEXCOORD3
) {
    ImageVarying output;
    output.position = float4(ui_ndc(pos, ui_push.target_size), 0.0, 1.0);
    output.uv = uv;
    output.color = decode_srgb_color(color);
    output.texture_index = texture_index;
    output.sampler_index = sampler_index;
    output.flags = flags;
    return output;
}

[shader("fragment")]
float4 fragmentMain(ImageVarying input) : SV_Target {
    uint texture_index = NonUniformResourceIndex(input.texture_index);
    uint sampler_index = NonUniformResourceIndex(input.sampler_index);
    float4 texture = ui_textures[texture_index].Sample(ui_samplers[sampler_index], input.uv);
    float4 color;
    if ((input.flags & 1u) != 0u) {
        float coverage = texture.r;
        color = float4(input.color.rgb * coverage, input.color.a * coverage);
    } else {
        color = float4(
            texture.rgb * texture.a * input.color.rgb,
            texture.a * input.color.a
        );
    }
    return encode_output(color);
}
