struct RenderParticle {
    float3 position;
    float size;
    float4 color;
    float3 velocity;
    float rotation;
    uint effect_index;
    uint frame;
    uint flags;
    float depth;
};

struct SimParticle {
    float3 position;
    float age;
    float3 previous;
    float lifetime;
    float3 velocity;
    float rotation;
    float4 tint;
    uint seed;
    uint serial;
    uint instance_index;
    uint emitter_index;
    float size_scale;
    float angular_velocity;
    uint flags;
    uint reserved;
};

struct EffectRenderData {
    uint texture_index;
    uint blend;
    uint render_mode;
    uint lighting;
    uint atlas_columns;
    uint atlas_rows;
    uint atlas_count;
    uint atlas_frame_start;
    float soft_distance;
    uint collision_layers;
    uint flags;
    uint pad0;
    uint luts_index;
    uint emitter_start;
    uint emitter_count;
    uint pad1;
};

struct ParticleInstancePod {
    column_major float4x4 world;
    float4 tint;
    uint seed;
    uint effect_index;
    uint slot_start;
    uint slot_capacity;
    float rate_scale;
    float time_scale;
    float size_scale;
    uint flags;
    uint generation;
    uint reserved0;
    uint reserved1;
    uint reserved2;
};

struct EmitterStatePod {
    uint base;
    uint capacity;
    uint next_unalloc;
    uint free_head;
    uint live;
    uint next_serial;
    uint pending_count;
    uint pending_serial;
    float time;
    float carry;
    uint cycle;
    uint burst_mask;
    uint initialized;
    uint dropped;
    uint reserved0;
    uint reserved1;
};

struct EmitterPod {
    uint name[16];
    uint max_particles;
    float spawn_rate;
    float spawn_duration;
    float spawn_delay;
    uint spawn_loop;
    uint shape_kind;
    float shape_radius;
    float3 shape_half_extents;
    float shape_angle_deg;
    uint shape_surface;
    uint velocity_kind;
    float3 velocity_direction;
    float velocity_angle_deg;
    float2 velocity_speed;
    float velocity_radial;
    float2 lifetime;
    float2 rotation;
    uint frame_mode;
    uint module_start;
    uint module_count;
    uint event_mask;
    uint burst_count;
    float burst_times[8];
    uint burst_counts[8];
    uint reserved[3];
};

struct ModulePod {
    uint kind;
    uint flags;
    float4 params;
    float3 vector;
    float scalar;
    uint reserved0;
    uint reserved1;
};

struct EmitterLutPod {
    float size[64];
    float4 color[64];
};

struct ColliderPod {
    uint kind;
    uint layer;
    uint entity_index;
    uint entity_generation;
    float3 center;
    float radius;
    float3 half_extents;
    float constant;
    float4 rotation;
};

struct ColliderCellPod {
    int3 key;
    uint start;
    uint count;
    uint reserved0;
    uint reserved1;
    uint reserved2;
};

struct ColliderGridPod {
    float3 origin;
    float cell_size;
    float inv_cell_size;
    uint plane_count;
    uint cell_count;
    uint index_count;
    uint collider_count;
    uint reserved0;
    uint reserved1;
    uint reserved2;
};

struct ParticlePush {
    uint cpu_count;
    uint max_queue;
    uint sort_enabled;
    uint effect_count;
    uint shift;
    uint pass_index;
    uint instance_count;
    uint live_source;
    float dt;
    uint gpu_active;
    uint diagnostics;
    uint pad0;
    uint pad1;
    uint pad2;
    uint pad3;
    uint pad4;
};

static const uint PARTICLE_FLAG_STRETCH = 1u;
static const uint PARTICLE_FLAG_ADDITIVE = 2u;
static const uint PARTICLE_FLAG_LIT = 4u;
static const uint PARTICLE_FLAG_COLLIDE = 8u;
static const uint PARTICLE_FLAG_KILL_ON_CONTACT = 16u;
static const uint SIM_FLAG_ALIVE = 256u;

static const uint INSTANCE_FLAG_PLAYING = 1u;
static const uint INSTANCE_FLAG_ACTIVE = 2u;

static const uint PARTICLE_BLEND_ALPHA = 0u;
static const uint PARTICLE_BLEND_ADDITIVE = 1u;

static const uint PARTICLE_RENDER_BILLBOARD = 0u;
static const uint PARTICLE_RENDER_STRETCH = 1u;

static const uint PARTICLE_LIGHTING_UNLIT = 0u;
static const uint PARTICLE_LIGHTING_LIT = 1u;

static const uint MAX_GPU_SLOTS = 262144u;
static const uint MAX_CPU_SLOTS = 16384u;
static const uint MAX_GPU_INSTANCES = 256u;
static const uint MAX_EMITTERS = 16u;
static const uint NO_SLOT = 0xFFFFFFFFu;
static const uint MAX_CONTACTS = 8u;

static const uint MODULE_KIND_GRAVITY = 0u;
static const uint MODULE_KIND_DRAG = 1u;
static const uint MODULE_KIND_WIND = 2u;
static const uint MODULE_KIND_TURBULENCE = 3u;
static const uint MODULE_KIND_COLLISION = 4u;
static const uint MODULE_KIND_KILL_PLANE = 5u;
