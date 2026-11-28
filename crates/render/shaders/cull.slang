#include "bindless.slang"
#include "frame.slang"

bool test_sphere_aabb(float3 sphere_center, float radius, float3 aabb_min, float3 aabb_max) {
    float sq_dist = 0.0;
    [unroll]
    for (int axis = 0; axis < 3; axis++) {
        float value = sphere_center[axis];
        if (value < aabb_min[axis]) {
            float delta = aabb_min[axis] - value;
            sq_dist += delta * delta;
        }
        if (value > aabb_max[axis]) {
            float delta = value - aabb_max[axis];
            sq_dist += delta * delta;
        }
    }
    return sq_dist <= radius * radius;
}

[shader("compute")]
[numthreads(8, 8, 1)]
void cullMain(uint3 global_id : SV_DispatchThreadID) {
    FrameData camera = frame_data[0];
    if (global_id.x >= camera.grid_x || global_id.y >= camera.grid_y || global_id.z >= camera.grid_z) {
        return;
    }

    float2 min_px = float2(global_id.xy) * camera.tile_size;
    float2 max_px = float2(global_id.xy + 1) * camera.tile_size;
    float2 ndc_min = (min_px / camera.screen_size) * 2.0 - 1.0;
    float2 ndc_max = (max_px / camera.screen_size) * 2.0 - 1.0;
    ndc_min.y = -ndc_min.y;
    ndc_max.y = -ndc_max.y;

    float4 corner0 = mul(camera.inv_proj, float4(ndc_min.x, ndc_min.y, 1.0, 1.0));
    float4 corner1 = mul(camera.inv_proj, float4(ndc_max.x, ndc_min.y, 1.0, 1.0));
    float4 corner2 = mul(camera.inv_proj, float4(ndc_min.x, ndc_max.y, 1.0, 1.0));
    float4 corner3 = mul(camera.inv_proj, float4(ndc_max.x, ndc_max.y, 1.0, 1.0));
    float3 ray0 = corner0.xyz / corner0.w;
    float3 ray1 = corner1.xyz / corner1.w;
    float3 ray2 = corner2.xyz / corner2.w;
    float3 ray3 = corner3.xyz / corner3.w;

    float z_near = camera.z_near;
    float z_far = camera.z_far;
    float num_slices = float(camera.grid_z);
    float tile_near_z = -z_near * pow(z_far / z_near, float(global_id.z) / num_slices);
    float tile_far_z = -z_near * pow(z_far / z_near, float(global_id.z + 1) / num_slices);
    float3 p0 = ray0 * (tile_near_z / ray0.z);
    float3 p1 = ray1 * (tile_near_z / ray1.z);
    float3 p2 = ray2 * (tile_near_z / ray2.z);
    float3 p3 = ray3 * (tile_near_z / ray3.z);
    float3 p4 = ray0 * (tile_far_z / ray0.z);
    float3 p5 = ray1 * (tile_far_z / ray1.z);
    float3 p6 = ray2 * (tile_far_z / ray2.z);
    float3 p7 = ray3 * (tile_far_z / ray3.z);
    float3 aabb_min = min(min(min(p0, p1), min(p2, p3)), min(min(p4, p5), min(p6, p7)));
    float3 aabb_max = max(max(max(p0, p1), max(p2, p3)), max(max(p4, p5), max(p6, p7)));

    uint visible_lights[MAX_LIGHTS_PER_CLUSTER];
    uint light_count = 0;
    for (uint light_index = camera.dir_light_count; light_index < camera.total_lights && light_count < MAX_LIGHTS_PER_CLUSTER; light_index++) {
        Light light = lights[light_index];
        float3 view_pos = mul(camera.view, float4(light.position, 1.0)).xyz;
        if (view_pos.z + light.range < tile_far_z || view_pos.z - light.range > tile_near_z) {
            continue;
        }
        if (test_sphere_aabb(view_pos, light.range, aabb_min, aabb_max)) {
            visible_lights[light_count++] = light_index;
        }
    }

    uint cluster_index = global_id.x + global_id.y * camera.grid_x + global_id.z * camera.grid_x * camera.grid_y;
    uint offset = cluster_index * MAX_LIGHTS_PER_CLUSTER;
    cluster_grid[cluster_index].offset = offset;
    cluster_grid[cluster_index].count = light_count;
    for (uint stored = 0; stored < light_count; stored++) {
        light_indices[offset + stored] = visible_lights[stored];
    }
}
