struct SkinMatrix {
    column_major float4x4 skin;
    column_major float4x4 normal;
};

[[vk::binding(6, 0)]]
StructuredBuffer<SkinMatrix> skin_matrices;

static const uint SKIN_NONE = 0xFFFFFFFFu;

float3 skin_position(InstanceData instance, uint4 joints, float4 weights, float3 position) {
    if (instance.skin_base == SKIN_NONE) {
        return position;
    }
    float3 accumulated = float3(0.0, 0.0, 0.0);
    [unroll]
    for (uint index = 0; index < 4; index++) {
        uint joint = joints[index];
        float weight = weights[index];
        float4 transformed = mul(
            skin_matrices[instance.skin_base + joint].skin,
            float4(position, 1.0)
        );
        accumulated += transformed.xyz * weight;
    }
    return accumulated;
}

float3 skin_normal(InstanceData instance, uint4 joints, float4 weights, float3 normal) {
    if (instance.skin_base == SKIN_NONE) {
        return normal;
    }
    float3 accumulated = float3(0.0, 0.0, 0.0);
    [unroll]
    for (uint index = 0; index < 4; index++) {
        uint joint = joints[index];
        float weight = weights[index];
        float4 transformed = mul(
            skin_matrices[instance.skin_base + joint].normal,
            float4(normal, 0.0)
        );
        accumulated += transformed.xyz * weight;
    }
    float len2 = dot(accumulated, accumulated);
    if (len2 < 1.0e-12) {
        return normal;
    }
    return accumulated * rsqrt(len2);
}
