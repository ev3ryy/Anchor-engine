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

struct ParticlePush {
    uint cpu_count;
    uint max_queue;
    uint sort_enabled;
    uint effect_count;
    uint shift;
    uint pass_index;
    uint pad0;
    uint pad1;
    uint pad2;
    uint pad3;
    uint pad4;
    uint pad5;
    uint pad6;
    uint pad7;
    uint pad8;
    uint pad9;
};

static const uint PARTICLE_FLAG_STRETCH = 1u;
static const uint PARTICLE_FLAG_ADDITIVE = 2u;
static const uint PARTICLE_FLAG_LIT = 4u;

static const uint PARTICLE_BLEND_ALPHA = 0u;
static const uint PARTICLE_BLEND_ADDITIVE = 1u;

static const uint PARTICLE_RENDER_BILLBOARD = 0u;
static const uint PARTICLE_RENDER_STRETCH = 1u;

static const uint PARTICLE_LIGHTING_UNLIT = 0u;
static const uint PARTICLE_LIGHTING_LIT = 1u;
