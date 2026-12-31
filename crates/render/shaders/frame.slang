struct FrameData {
    column_major float4x4 view;
    column_major float4x4 inv_proj;
    column_major float4x4 view_proj;
    float4 view_position;
    float2 tile_size;
    float2 screen_size;
    float z_near;
    float z_far;
    uint grid_x;
    uint grid_y;
    uint grid_z;
    uint total_lights;
    uint dir_light_count;
    uint msaa_samples;
    uint skybox_texture;
    uint pad2;
    column_major float4x4 matrices[36];
    float4 splits;
    float4 texel_sizes;
    float4 point_params[4];
    float3 ambient_sky;
    float ambient_intensity;
    float3 ambient_ground;
    float skybox_intensity;
    float skybox_rotation;
};

struct ClusterGroup {
    uint offset;
    uint count;
};

struct InstanceData {
    uint64_t vertex_address;
    uint64_t index_address;
    uint64_t skin_address;
    uint material_index;
    uint index_offset;
    uint skin_base;
    uint selected;
};

[[vk::binding(0, 1)]]
StructuredBuffer<FrameData> frame_data;

[[vk::binding(1, 1)]]
RWStructuredBuffer<ClusterGroup> cluster_grid;

[[vk::binding(2, 1)]]
RWStructuredBuffer<uint> light_indices;

[[vk::binding(3, 1)]]
StructuredBuffer<InstanceData> instances;

[[vk::binding(4, 1)]]
SamplerComparisonState shadow_sampler;

[[vk::binding(5, 1)]]
DepthTexture2DArray csm_maps;

[[vk::binding(6, 1)]]
DepthTexture2DArray spot_maps;

[[vk::binding(7, 1)]]
DepthTextureCubeArray point_maps;

[[vk::binding(9, 1)]]
[[vk::image_format("rgba16f")]]
RWTexture2D<float4> hdr_target;

static const uint MAX_LIGHTS_PER_CLUSTER = 256;
