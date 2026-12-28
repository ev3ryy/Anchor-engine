#include "particle_common.slang"

static const float GRAVITY = 9.81;
static const float COLLISION_SUBSTEP = 1.0 / 64.0;
static const float EPSILON = 1.0e-6;

uint gpu_slot_limit() {
    uint capacity = particle_push.max_queue > MAX_CPU_SLOTS
        ? particle_push.max_queue - MAX_CPU_SLOTS
        : 0u;
    return min(capacity, MAX_GPU_SLOTS);
}

static const uint DOMAIN_LIFETIME = 0u;
static const uint DOMAIN_POSITION_X = 1u;
static const uint DOMAIN_POSITION_Y = 2u;
static const uint DOMAIN_POSITION_Z = 3u;
static const uint DOMAIN_DIRECTION_X = 4u;
static const uint DOMAIN_DIRECTION_Y = 5u;
static const uint DOMAIN_SPEED = 7u;
static const uint DOMAIN_ROTATION = 8u;
static const uint DOMAIN_FRAME = 9u;
static const uint DOMAIN_NORMAL_X = 10u;
static const uint DOMAIN_NORMAL_Y = 11u;

uint hash_u32(uint seed, uint emitter, uint serial, uint property) {
    uint value = seed * 0x9E3779B1u
        + emitter * 0x85EBCA6Bu
        + serial * 0xC2B2AE35u
        + property * 0x27D4EB2Fu;
    value ^= value >> 16;
    value *= 0x7FEB352Du;
    value ^= value >> 15;
    value *= 0x846CA68Bu;
    value ^= value >> 16;
    return value;
}

float unit_f32(uint seed, uint emitter, uint serial, uint property) {
    uint bits = hash_u32(seed, emitter, serial, property) >> 8;
    return float(bits) * (1.0 / 16777216.0);
}

float range_f32(uint seed, uint emitter, uint serial, uint property, float lo, float hi) {
    return lo + (hi - lo) * unit_f32(seed, emitter, serial, property);
}

uint range_u32(uint seed, uint emitter, uint serial, uint property, uint bound) {
    if (bound <= 1u) {
        return 0u;
    }
    return hash_u32(seed, emitter, serial, property) % bound;
}

float sample_scalar_lut(uint lut_index, float t) {
    float scaled = clamp(t, 0.0, 1.0) * 63.0;
    uint index = uint(floor(scaled));
    if (index >= 63u) {
        return particle_luts[lut_index].size[63];
    }
    float fraction = scaled - float(index);
    float a = particle_luts[lut_index].size[index];
    float b = particle_luts[lut_index].size[index + 1u];
    return a + (b - a) * fraction;
}

float4 sample_color_lut(uint lut_index, float t) {
    float scaled = clamp(t, 0.0, 1.0) * 63.0;
    uint index = uint(floor(scaled));
    if (index >= 63u) {
        return particle_luts[lut_index].color[63];
    }
    float fraction = scaled - float(index);
    float4 a = particle_luts[lut_index].color[index];
    float4 b = particle_luts[lut_index].color[index + 1u];
    return a + (b - a) * fraction;
}

float3 safe_normalize(float3 value, float3 fallback) {
    float len2 = dot(value, value);
    if (len2 <= 1.0e-12) {
        return fallback;
    }
    return value * rsqrt(len2);
}

float3 normalize_or_zero(float3 value) {
    float len2 = dot(value, value);
    if (len2 <= 1.0e-12) {
        return float3(0.0, 0.0, 0.0);
    }
    return value * rsqrt(len2);
}

float3 transform_point(column_major float4x4 world, float3 point) {
    return mul(world, float4(point, 1.0)).xyz;
}

float3 transform_vector(column_major float4x4 world, float3 vector) {
    return mul(world, float4(vector, 0.0)).xyz;
}

float3 random_unit(uint seed, uint emitter, uint serial, uint domain_x, uint domain_y) {
    float z = 1.0 - 2.0 * unit_f32(seed, emitter, serial, domain_x);
    float phi = 6.283185307179586 * unit_f32(seed, emitter, serial, domain_y);
    float sin_phi = sin(phi);
    float cos_phi = cos(phi);
    float r = sqrt(max(1.0 - z * z, 0.0));
    return float3(r * cos_phi, r * sin_phi, z);
}

float3 cone_direction(
    float3 axis_value,
    float angle_deg,
    uint seed,
    uint emitter,
    uint serial,
    uint domain_x,
    uint domain_y
) {
    float3 axis = safe_normalize(axis_value, float3(0.0, 1.0, 0.0));
    float half_angle = radians(clamp(angle_deg, 0.0, 180.0));
    float cos_max = cos(half_angle);
    float z = 1.0 - unit_f32(seed, emitter, serial, domain_x) * (1.0 - cos_max);
    float phi = 6.283185307179586 * unit_f32(seed, emitter, serial, domain_y);
    float sin_phi = sin(phi);
    float cos_phi = cos(phi);
    float r = sqrt(max(1.0 - z * z, 0.0));
    float3 helper = abs(axis.z) < 0.999 ? float3(0.0, 0.0, 1.0) : float3(1.0, 0.0, 0.0);
    float3 tangent = normalize_or_zero(cross(helper, axis));
    float3 bitangent = cross(axis, tangent);
    return normalize_or_zero(
        tangent * (r * cos_phi) + bitangent * (r * sin_phi) + axis * z
    );
}

float3 sample_shape(EmitterPod pod, uint seed, uint emitter, uint serial) {
    bool surface = pod.shape_surface != 0u;
    if (pod.shape_kind == 1u || pod.shape_kind == 2u) {
        float3 direction = random_unit(seed, emitter, serial, DOMAIN_NORMAL_X, DOMAIN_NORMAL_Y);
        if (pod.shape_kind == 2u && direction.y < 0.0) {
            direction.y = -direction.y;
        }
        float factor = surface
            ? 1.0
            : pow(max(unit_f32(seed, emitter, serial, DOMAIN_POSITION_X), 0.0), 1.0 / 3.0);
        return direction * (pod.shape_radius * factor);
    }
    if (pod.shape_kind == 3u) {
        float3 direction = cone_direction(
            float3(0.0, 1.0, 0.0),
            pod.shape_angle_deg,
            seed,
            emitter,
            serial,
            DOMAIN_NORMAL_X,
            DOMAIN_NORMAL_Y
        );
        float factor = surface
            ? 1.0
            : pow(max(unit_f32(seed, emitter, serial, DOMAIN_POSITION_X), 0.0), 1.0 / 3.0);
        return direction * (pod.shape_radius * factor);
    }
    if (pod.shape_kind == 4u) {
        float3 he = pod.shape_half_extents;
        float3 p = float3(
            range_f32(seed, emitter, serial, DOMAIN_POSITION_X, -he.x, he.x),
            range_f32(seed, emitter, serial, DOMAIN_POSITION_Y, -he.y, he.y),
            range_f32(seed, emitter, serial, DOMAIN_POSITION_Z, -he.z, he.z)
        );
        if (surface) {
            uint face = range_u32(seed, emitter, serial, DOMAIN_DIRECTION_X, 6u);
            float sign = range_u32(seed, emitter, serial, DOMAIN_DIRECTION_Y, 2u) == 0u ? -1.0 : 1.0;
            if (face == 0u || face == 3u) {
                p.x = he.x * sign;
            } else if (face == 1u || face == 4u) {
                p.y = he.y * sign;
            } else {
                p.z = he.z * sign;
            }
        }
        return p;
    }
    return float3(0.0, 0.0, 0.0);
}

float3 sample_velocity(
    EmitterPod pod,
    float3 local_shape,
    uint seed,
    uint emitter,
    uint serial
) {
    float3 axis = normalize_or_zero(pod.velocity_direction);
    float3 direction = pod.velocity_kind == 1u
        ? random_unit(seed, emitter, serial, DOMAIN_DIRECTION_X, DOMAIN_DIRECTION_Y)
        : cone_direction(axis, pod.velocity_angle_deg, seed, emitter, serial, DOMAIN_DIRECTION_X, DOMAIN_DIRECTION_Y);
    float speed = range_f32(
        seed,
        emitter,
        serial,
        DOMAIN_SPEED,
        pod.velocity_speed.x,
        pod.velocity_speed.y
    );
    float3 velocity = direction * speed;
    if (pod.velocity_radial != 0.0) {
        float3 outward = normalize_or_zero(local_shape);
        velocity += outward * pod.velocity_radial;
    }
    return velocity;
}

float value_from_hash(uint bits, uint shift) {
    float value = float((bits >> shift) & 0x3FFu) / 1023.0;
    return value * 2.0 - 1.0;
}

float lattice_smooth(float x) {
    float t = clamp(x, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

float3 lattice_noise(uint seed, uint emitter, uint serial, uint octave, float3 p) {
    int3 cell;
    cell.x = int(clamp(floor(p.x), -1000000.0, 1000000.0));
    cell.y = int(clamp(floor(p.y), -1000000.0, 1000000.0));
    cell.z = int(clamp(floor(p.z), -1000000.0, 1000000.0));
    float3 f = float3(p.x - floor(p.x), p.y - floor(p.y), p.z - floor(p.z));
    float3 smooth = float3(lattice_smooth(f.x), lattice_smooth(f.y), lattice_smooth(f.z));
    float3 value = float3(0.0, 0.0, 0.0);
    for (int dx = 0; dx < 2; dx++) {
        for (int dy = 0; dy < 2; dy++) {
            for (int dz = 0; dz < 2; dz++) {
                uint x = uint(cell.x + dx);
                uint y = uint(cell.y + dy);
                uint z = uint(cell.z + dz);
                uint property = 0x40000000u
                    ^ (octave << 24)
                    ^ (x * 0x9E3779B1u)
                    ^ (y * 0x85EBCA6Bu)
                    ^ (z * 0xC2B2AE35u);
                uint bits = hash_u32(seed, emitter, serial, property);
                float3 corner = float3(
                    value_from_hash(bits, 0u),
                    value_from_hash(bits, 10u),
                    value_from_hash(bits, 20u)
                );
                float wx = dx == 0 ? 1.0 - smooth.x : smooth.x;
                float wy = dy == 0 ? 1.0 - smooth.y : smooth.y;
                float wz = dz == 0 ? 1.0 - smooth.z : smooth.z;
                value += corner * (wx * wy * wz);
            }
        }
    }
    return value;
}

float3 turbulence(
    uint seed,
    uint emitter,
    uint serial,
    float3 position,
    float age,
    float frequency,
    uint octaves
) {
    float3 total = float3(0.0, 0.0, 0.0);
    float amplitude = 1.0;
    float scale = 1.0;
    uint count = clamp(octaves, 1u, 3u);
    for (uint octave = 0u; octave < count; octave++) {
        float3 p = position * (frequency * scale) + float3(age * frequency * scale, age * frequency * scale, age * frequency * scale);
        total += lattice_noise(seed, emitter, serial, octave, p) * amplitude;
        amplitude *= 0.5;
        scale *= 2.0;
    }
    return total;
}

bool kill_plane_hits(float3 normal, float offset, float3 position) {
    return dot(normal, position) + offset > 0.0;
}

float3 bounce_velocity(float3 velocity, float3 normal, float restitution, float friction) {
    float normal_speed = dot(velocity, normal);
    if (normal_speed >= 0.0) {
        return velocity;
    }
    float3 tangent = velocity - normal * normal_speed;
    return normal * (-normal_speed * restitution) + tangent * (1.0 - friction);
}

float3 quat_rotate(float4 q, float3 v) {
    float3 u = q.xyz;
    float s = q.w;
    return v + 2.0 * cross(u, cross(u, v) + s * v);
}

float3 quat_conjugate_rotate(float4 q, float3 v) {
    return quat_rotate(float4(-q.x, -q.y, -q.z, q.w), v);
}

struct Hit {
    bool hit;
    float3 normal;
    float penetration;
    float3 point;
};

Hit no_hit() {
    Hit result;
    result.hit = false;
    result.normal = float3(0.0, 0.0, 0.0);
    result.penetration = 0.0;
    result.point = float3(0.0, 0.0, 0.0);
    return result;
}

Hit detect_plane(ColliderPod collider, float3 position, float radius) {
    Hit result = no_hit();
    float3 normal = collider.half_extents;
    float signed = dot(normal, position) + collider.constant;
    if (signed >= radius) {
        return result;
    }
    result.hit = true;
    result.normal = normal;
    result.penetration = radius - signed;
    result.point = position - normal * signed;
    return result;
}

Hit detect_box(ColliderPod collider, float3 position, float radius) {
    float3 local = quat_conjugate_rotate(collider.rotation, position - collider.center);
    float3 he = collider.half_extents;
    float3 clamped = float3(
        clamp(local.x, -he.x, he.x),
        clamp(local.y, -he.y, he.y),
        clamp(local.z, -he.z, he.z)
    );
    float3 delta = local - clamped;
    Hit result = no_hit();
    if (dot(delta, delta) > EPSILON * EPSILON) {
        float distance = sqrt(dot(delta, delta));
        if (distance >= radius) {
            return result;
        }
        float3 normal_local = delta / distance;
        result.hit = true;
        result.normal = normalize_or_zero(quat_rotate(collider.rotation, normal_local));
        result.penetration = radius - distance;
        result.point = collider.center + quat_rotate(collider.rotation, clamped);
        return result;
    }
    float distances[3];
    distances[0] = he.x - abs(local.x);
    distances[1] = he.y - abs(local.y);
    distances[2] = he.z - abs(local.z);
    uint axis = 0u;
    float best = distances[0];
    if (distances[1] < best) {
        best = distances[1];
        axis = 1u;
    }
    if (distances[2] < best) {
        best = distances[2];
        axis = 2u;
    }
    float sign = local[axis] >= 0.0 ? 1.0 : -1.0;
    float3 normal_local = float3(0.0, 0.0, 0.0);
    normal_local[axis] = sign;
    float3 face = local;
    face[axis] = he[axis] * sign;
    result.hit = true;
    result.normal = normalize_or_zero(quat_rotate(collider.rotation, normal_local));
    result.penetration = radius + max(best, 0.0);
    result.point = collider.center + quat_rotate(collider.rotation, face);
    return result;
}

Hit detect_capsule(ColliderPod collider, float3 position, float radius) {
    Hit result = no_hit();
    float3 local = quat_conjugate_rotate(collider.rotation, position - collider.center);
    float half_height = collider.half_extents.y;
    float3 segment = float3(0.0, clamp(local.y, -half_height, half_height), 0.0);
    float3 delta = local - segment;
    float distance = sqrt(dot(delta, delta));
    float sum = radius + collider.radius;
    if (distance >= sum) {
        return result;
    }
    float3 normal_local = distance > EPSILON ? delta / distance : float3(1.0, 0.0, 0.0);
    result.hit = true;
    result.normal = normalize_or_zero(quat_rotate(collider.rotation, normal_local));
    result.penetration = sum - distance;
    result.point = collider.center
        + quat_rotate(collider.rotation, segment + normal_local * collider.radius);
    return result;
}

Hit detect_cylinder(ColliderPod collider, float3 position, float radius) {
    Hit result = no_hit();
    float3 local = quat_conjugate_rotate(collider.rotation, position - collider.center);
    float half_height = collider.half_extents.y;
    float shape_radius = collider.radius;
    float3 radial = float3(local.x, 0.0, local.z);
    float radial_length = sqrt(dot(radial, radial));
    bool inside_axial = abs(local.y) <= half_height;
    bool inside_radial = radial_length <= shape_radius;
    if (inside_axial && inside_radial) {
        float side_distance = shape_radius - radial_length;
        float cap_distance = half_height - abs(local.y);
        if (side_distance <= cap_distance) {
            float3 direction = radial_length > EPSILON ? radial / radial_length : float3(1.0, 0.0, 0.0);
            float3 normal_local = float3(direction.x, 0.0, direction.z);
            float3 face = float3(
                normal_local.x * shape_radius,
                local.y,
                normal_local.z * shape_radius
            );
            result.hit = true;
            result.normal = normalize_or_zero(quat_rotate(collider.rotation, normal_local));
            result.penetration = radius + side_distance;
            result.point = collider.center + quat_rotate(collider.rotation, face);
            return result;
        }
        float sign = local.y >= 0.0 ? 1.0 : -1.0;
        float3 normal_local = float3(0.0, sign, 0.0);
        float3 face = float3(local.x, sign * half_height, local.z);
        result.hit = true;
        result.normal = normalize_or_zero(quat_rotate(collider.rotation, normal_local));
        result.penetration = radius + cap_distance;
        result.point = collider.center + quat_rotate(collider.rotation, face);
        return result;
    }
    float3 clamped_radial = (radial_length > shape_radius && radial_length > EPSILON)
        ? radial * (shape_radius / radial_length)
        : radial;
    float3 closest = float3(
        clamped_radial.x,
        clamp(local.y, -half_height, half_height),
        clamped_radial.z
    );
    float3 delta = local - closest;
    float distance = sqrt(dot(delta, delta));
    if (distance >= radius) {
        return result;
    }
    float3 normal_local;
    if (distance > EPSILON) {
        normal_local = delta / distance;
    } else if (radial_length > EPSILON) {
        normal_local = float3(radial.x, 0.0, radial.z) / radial_length;
    } else {
        normal_local = float3(0.0, 1.0, 0.0);
    }
    result.hit = true;
    result.normal = normalize_or_zero(quat_rotate(collider.rotation, normal_local));
    result.penetration = radius - distance;
    result.point = collider.center + quat_rotate(collider.rotation, closest);
    return result;
}

Hit detect_collider(ColliderPod collider, float3 position, float radius) {
    if (collider.kind == 0u) {
        return detect_plane(collider, position, radius);
    }
    if (collider.kind == 1u) {
        Hit result = no_hit();
        float3 delta = position - collider.center;
        float distance = sqrt(dot(delta, delta));
        float sum = radius + collider.radius;
        if (distance >= sum) {
            return result;
        }
        float3 normal = distance > EPSILON ? delta / distance : float3(0.0, 1.0, 0.0);
        result.hit = true;
        result.normal = normal;
        result.penetration = sum - distance;
        result.point = collider.center + normal * collider.radius;
        return result;
    }
    if (collider.kind == 2u) {
        return detect_box(collider, position, radius);
    }
    if (collider.kind == 3u) {
        return detect_capsule(collider, position, radius);
    }
    if (collider.kind == 4u) {
        return detect_cylinder(collider, position, radius);
    }
    return no_hit();
}

int3 cell_of(float3 value, float cell_size) {
    int3 cell;
    cell.x = int(clamp(floor(value.x / cell_size), -1000000.0, 1000000.0));
    cell.y = int(clamp(floor(value.y / cell_size), -1000000.0, 1000000.0));
    cell.z = int(clamp(floor(value.z / cell_size), -1000000.0, 1000000.0));
    return cell;
}

bool find_cell(int3 key, out ColliderCellPod result) {
    uint count = particle_collider_grid[0].cell_count;
    if (count == 0u) {
        return false;
    }
    uint lo = 0u;
    uint hi = count;
    while (lo < hi) {
        uint mid = (lo + hi) >> 1;
        int3 k = particle_collider_cells[mid].key;
        bool less = (k.x < key.x)
            || (k.x == key.x && (k.y < key.y || (k.y == key.y && k.z < key.z)));
        if (less) {
            lo = mid + 1u;
        } else {
            hi = mid;
        }
    }
    if (lo < count) {
        ColliderCellPod cell = particle_collider_cells[lo];
        if (cell.key.x == key.x && cell.key.y == key.y && cell.key.z == key.z) {
            result = cell;
            return true;
        }
    }
    result = particle_collider_cells[0];
    return false;
}

struct ContactResult {
    float3 position;
    float3 velocity;
    bool killed;
    uint contacts;
};

ContactResult resolve_contacts(
    uint collision_layers,
    uint mode,
    float restitution_value,
    float friction_value,
    uint max_contacts,
    float3 position,
    float3 velocity,
    float radius
) {
    ContactResult result;
    result.position = position;
    result.velocity = velocity;
    result.killed = false;
    result.contacts = 0u;
    uint limit = min(max_contacts, MAX_CONTACTS);
    float restitution = clamp(restitution_value, 0.0, 1.0);
    float friction = clamp(friction_value, 0.0, 1.0);
    ColliderGridPod grid = particle_collider_grid[0];
    if (limit == 0u || collision_layers == 0u) {
        return result;
    }
    uint contacts = 0u;
    for (uint plane_index = 0u; plane_index < grid.plane_count && contacts < limit; plane_index++) {
        ColliderPod collider = particle_colliders[plane_index];
        if ((collision_layers & collider.layer) == 0u) {
            continue;
        }
        Hit hit = detect_plane(collider, result.position, radius);
        if (!hit.hit) {
            continue;
        }
        if (mode == 1u) {
            result.killed = true;
            result.contacts = contacts + 1u;
            return result;
        }
        result.position += hit.normal * hit.penetration;
        result.velocity = bounce_velocity(result.velocity, hit.normal, restitution, friction);
        contacts++;
    }
    bool linear_all = false;
    if (contacts < limit && grid.collider_count > grid.plane_count && grid.cell_size > 0.0) {
        int3 low = cell_of(result.position - float3(radius, radius, radius), grid.cell_size);
        int3 high = cell_of(result.position + float3(radius, radius, radius), grid.cell_size);
        float span_x = float(high.x - low.x + 1);
        float span_y = float(high.y - low.y + 1);
        float span_z = float(high.z - low.z + 1);
        if (grid.cell_count == 0u || span_x * span_y * span_z > 512.0) {
            linear_all = true;
        } else {
            uint seen[16];
            uint seen_count = 0u;
            for (int x = low.x; x <= high.x && contacts < limit; x++) {
                for (int y = low.y; y <= high.y && contacts < limit; y++) {
                    for (int z = low.z; z <= high.z && contacts < limit; z++) {
                        ColliderCellPod cell;
                        if (!find_cell(int3(x, y, z), cell)) {
                            continue;
                        }
                        for (uint offset = 0u; offset < cell.count && contacts < limit; offset++) {
                            uint index = particle_collider_indices[cell.start + offset];
                            if (index < grid.plane_count || index >= grid.reserved0) {
                                continue;
                            }
                            bool duplicate = false;
                            for (uint s = 0u; s < seen_count; s++) {
                                if (seen[s] == index) {
                                    duplicate = true;
                                    break;
                                }
                            }
                            if (duplicate) {
                                continue;
                            }
                            if (seen_count < 16u) {
                                seen[seen_count] = index;
                                seen_count++;
                            }
                            ColliderPod collider = particle_colliders[index];
                            if ((collision_layers & collider.layer) == 0u) {
                                continue;
                            }
                            Hit hit = detect_collider(collider, result.position, radius);
                            if (!hit.hit) {
                                continue;
                            }
                            if (mode == 1u) {
                                result.killed = true;
                                result.contacts = contacts + 1u;
                                return result;
                            }
                            result.position += hit.normal * hit.penetration;
                            result.velocity = bounce_velocity(result.velocity, hit.normal, restitution, friction);
                            contacts++;
                        }
                    }
                }
            }
        }
    }
    if (contacts < limit) {
        uint start = linear_all ? grid.plane_count : grid.reserved0;
        uint end = grid.collider_count;
        bool has_range = linear_all
            ? end > grid.plane_count
            : (grid.reserved1 > 0u && start < end);
        for (uint index = start; has_range && index < end && contacts < limit; index++) {
            ColliderPod collider = particle_colliders[index];
            if ((collision_layers & collider.layer) == 0u) {
                continue;
            }
            Hit hit = detect_collider(collider, result.position, radius);
            if (!hit.hit) {
                continue;
            }
            if (mode == 1u) {
                result.killed = true;
                result.contacts = contacts + 1u;
                return result;
            }
            result.position += hit.normal * hit.penetration;
            result.velocity = bounce_velocity(result.velocity, hit.normal, restitution, friction);
            contacts++;
        }
    }
    result.contacts = contacts;
    return result;
}

float render_particle_depth(float3 position) {
    FrameData camera = frame_data[0];
    float3 view_pos = mul(camera.view, float4(position, 1.0)).xyz;
    return -view_pos.z;
}

uint depth_key(float depth) {
    float clamped = clamp(depth, 1.0e-6, 1.0e30);
    return 0xFFFFFFFFu - asuint(clamped);
}

uint live_read(uint live_source, uint index) {
    return (live_source & 1u) == 0u ? particle_live_a[index] : particle_live_b[index];
}

void live_write(uint live_source, uint index, uint value) {
    if ((live_source & 1u) == 0u) {
        particle_live_b[index] = value;
    } else {
        particle_live_a[index] = value;
    }
}
