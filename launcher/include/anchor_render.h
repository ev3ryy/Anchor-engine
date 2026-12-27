#ifndef ANCHOR_RENDER_ABI_H
#define ANCHOR_RENDER_ABI_H

#include "launcher.h"
#include "anchor_asset.h"

#ifdef __cplusplus
extern "C" {
#endif

#define ANCHOR_RENDER "anchor.render"
#define ANCHOR_RENDER_ABI_VERSION 1u

enum {
    ANCHOR_RENDER_DRAW_OK = 0,
    ANCHOR_RENDER_DRAW_OUT_OF_DATE = 1,
    ANCHOR_RENDER_DRAW_MINIMIZED = 2,
    ANCHOR_RENDER_DRAW_SKIPPED = 3,
};

enum {
    ANCHOR_RENDER_TARGET_SWAPCHAIN = 0,
    ANCHOR_RENDER_TARGET_VIEWPORT = 1,
};

enum {
    ANCHOR_RENDER_MODEL_PRIMITIVE = 0,
    ANCHOR_RENDER_MODEL_MESH = 1,
};

enum {
    ANCHOR_RENDER_TEXTURE_COLOR = 0,
    ANCHOR_RENDER_TEXTURE_NORMAL = 1,
    ANCHOR_RENDER_TEXTURE_LINEAR = 2,
    ANCHOR_RENDER_TEXTURE_ORM = 3,
};

enum {
    ANCHOR_RENDER_SAMPLER_LINEAR_REPEAT = 0,
    ANCHOR_RENDER_SAMPLER_LINEAR_CLAMP = 1,
    ANCHOR_RENDER_SAMPLER_NEAREST_REPEAT = 2,
    ANCHOR_RENDER_SAMPLER_NEAREST_CLAMP = 3,
};

enum {
    ANCHOR_RENDER_MSAA_OFF = 0,
    ANCHOR_RENDER_MSAA_X2 = 1,
    ANCHOR_RENDER_MSAA_X4 = 2,
    ANCHOR_RENDER_MSAA_X8 = 3,
};

enum {
    ANCHOR_RENDER_TONEMAP_NONE = 0,
    ANCHOR_RENDER_TONEMAP_ACES = 1,
    ANCHOR_RENDER_TONEMAP_REINHARD = 2,
};

enum {
    ANCHOR_RENDER_RESOURCE_MESH = 1,
    ANCHOR_RENDER_RESOURCE_TEXTURE = 2,
    ANCHOR_RENDER_RESOURCE_MATERIAL = 3,
};

enum {
    ANCHOR_RENDER_MATERIAL_ALBEDO = 1u << 0,
    ANCHOR_RENDER_MATERIAL_NORMAL = 1u << 1,
    ANCHOR_RENDER_MATERIAL_ORM = 1u << 2,
};

typedef struct AnchorRenderSurface {
    uint32_t struct_size;
    uint32_t kind; /* LAUNCHER_SURFACE_* */
    uint32_t width_px;
    uint32_t height_px;
    uint32_t dpi;
    uint32_t reserved;
    uint64_t generation;
    void* window;
    void* instance;
} AnchorRenderSurface;

typedef struct AnchorRenderExtent {
    uint32_t struct_size;
    uint32_t width_px;
    uint32_t height_px;
    uint32_t reserved;
    uint64_t generation;
} AnchorRenderExtent;

typedef struct AnchorRenderSettings {
    uint32_t struct_size;
    uint32_t vsync;
    uint32_t msaa; /* ANCHOR_RENDER_MSAA_* */
    uint32_t fxaa_enabled;
    float exposure;
    float contrast;
    float saturation;
    uint32_t tonemap; /* ANCHOR_RENDER_TONEMAP_* */
    uint32_t gamma_correct;
    uint32_t bloom_enabled;
    float bloom_intensity;
    float bloom_threshold;
    float bloom_knee;
    float bloom_radius;
    uint32_t vignette_enabled;
    float vignette_intensity;
    float vignette_radius;
    float vignette_smoothness;
    uint32_t grain_enabled;
    float grain_intensity;
    uint32_t reserved;
} AnchorRenderSettings;

typedef struct AnchorRenderMesh {
    uint32_t struct_size;
    uint32_t reserved;
    AnchorAssetId id;
    uint64_t generation;
    const uint8_t* data;
    uint64_t len;
} AnchorRenderMesh;

typedef struct AnchorRenderTexture {
    uint32_t struct_size;
    uint32_t class_id; /* ANCHOR_RENDER_TEXTURE_* */
    AnchorAssetId id;
    uint64_t generation;
    const uint8_t* data;
    uint64_t len;
} AnchorRenderTexture;

typedef struct AnchorRenderMaterial {
    uint32_t struct_size;
    uint32_t sampler;
    AnchorAssetId id;
    uint64_t generation;
    float color[4];
    float metallic;
    float roughness;
    float alpha_cutoff;
    uint32_t reserved;
    AnchorAssetId albedo;
    AnchorAssetId normal;
    AnchorAssetId orm;
    uint32_t texture_mask; /* ANCHOR_RENDER_MATERIAL_* */
    uint32_t reserved2;
} AnchorRenderMaterial;

typedef struct AnchorRenderResources {
    uint32_t struct_size;
    uint32_t reserved;
    const AnchorRenderMesh* meshes;
    uint32_t mesh_count;
    uint32_t reserved0;
    const AnchorRenderTexture* textures;
    uint32_t texture_count;
    uint32_t reserved1;
    const AnchorRenderMaterial* materials;
    uint32_t material_count;
    uint32_t reserved2;
    const AnchorAssetId* removals;
    uint32_t removal_count;
    uint32_t reserved3;
} AnchorRenderResources;

typedef struct AnchorRenderDraw {
    uint32_t struct_size;
    uint32_t model_kind; /* ANCHOR_RENDER_MODEL_* */
    uint64_t entity;
    float world[16];
    uint32_t model;
    uint32_t reserved;
    AnchorAssetId mesh;
    AnchorAssetId material;
} AnchorRenderDraw;

typedef struct AnchorRenderLight {
    uint32_t struct_size;
    uint32_t light_type;
    uint64_t entity;
    float position[3];
    float intensity;
    float direction[3];
    float range;
    float color[3];
    float inner_cone_cos;
    float outer_cone_cos;
    float reserved_float;
} AnchorRenderLight;

typedef struct AnchorRenderEnvironment {
    uint32_t struct_size;
    uint32_t present;
    float sky[3];
    float ambient_intensity;
    float ground[3];
    float skybox_intensity;
    float skybox_rotation;
    uint32_t skybox_present;
    AnchorAssetId skybox;
    uint64_t skybox_generation;
} AnchorRenderEnvironment;

typedef struct AnchorRenderCamera {
    uint32_t struct_size;
    uint32_t reserved;
    float position[3];
    float yaw;
    float pitch;
    float fov_y;
    float near;
    float far;
} AnchorRenderCamera;

typedef struct AnchorRenderDebugLine {
    float a[3];
    float b[3];
    float color[4];
} AnchorRenderDebugLine;

typedef struct AnchorRenderFrame {
    uint32_t struct_size;
    uint32_t target; /* ANCHOR_RENDER_TARGET_* */
    uint32_t viewport_width;
    uint32_t viewport_height;
    AnchorRenderCamera camera;
    const AnchorRenderDraw* draws;
    uint32_t draw_count;
    uint32_t reserved0;
    const AnchorRenderLight* lights;
    uint32_t light_count;
    uint32_t reserved1;
    const AnchorRenderEnvironment* environment;
    const uint64_t* selection;
    uint32_t selection_count;
    uint32_t reserved2;
    const AnchorRenderDebugLine* debug_lines;
    uint32_t debug_line_count;
    uint32_t reserved3;
    float outline_color[4];
    uint32_t outline_width;
    uint32_t reserved4;
    uint64_t frame_index;
} AnchorRenderFrame;

typedef struct AnchorRenderUiVertex {
    float position[2];
    float uv[2];
    float color[4];
} AnchorRenderUiVertex;

typedef struct AnchorRenderUiClipRect {
    float min[2];
    float max[2];
    uint32_t texture_id;
    uint32_t reserved;
} AnchorRenderUiClipRect;

/* Partial update of a dynamic UI texture (font atlas, previews). */
typedef struct AnchorRenderUiImageDelta {
    uint32_t struct_size;
    uint32_t texture_id;
    uint32_t width;
    uint32_t height;
    uint32_t offset_x;
    uint32_t offset_y;
    uint32_t region_width;
    uint32_t region_height;
    const uint8_t* pixels;
    uint64_t len;
    uint32_t bytes_per_pixel;
    uint32_t row_stride;
} AnchorRenderUiImageDelta;

typedef struct AnchorRenderUiPacket {
    uint32_t struct_size;
    uint32_t reserved;
    const AnchorRenderUiVertex* vertices;
    uint32_t vertex_count;
    uint32_t reserved0;
    const uint32_t* indices;
    uint32_t index_count;
    uint32_t reserved1;
    const AnchorRenderUiClipRect* rects;
    uint32_t rect_count;
    uint32_t reserved2;
    const uint32_t* texture_ids;
    uint32_t texture_id_count;
    uint32_t reserved3;
    const AnchorRenderUiImageDelta* image_deltas;
    uint32_t image_delta_count;
    uint32_t reserved4;
    const uint32_t* free_textures;
    uint32_t free_texture_count;
    uint32_t reserved5;
} AnchorRenderUiPacket;

typedef struct AnchorRenderResult {
    uint32_t struct_size;
    uint32_t status; /* ANCHOR_RENDER_DRAW_* */
    uint32_t width_px;
    uint32_t height_px;
    uint32_t draw_count;
    uint32_t batch_count;
    uint32_t streaming;
    uint32_t gpu_ms_valid;
    float gpu_ms;
    float wait_ms;
    uint64_t frame_index;
    float cpu_ms;
    uint32_t reserved5;
} AnchorRenderResult;

typedef struct AnchorRenderCaps {
    uint32_t struct_size;
    uint32_t msaa_mask; /* bit 0: 1x, bit 1: 2x, bit 2: 4x, bit 3: 8x */
    uint32_t color_format; /* VkFormat value */
    uint32_t max_texture_size;
} AnchorRenderCaps;

typedef struct AnchorRenderStats {
    uint32_t struct_size;
    uint32_t frames;
    uint32_t draws;
    uint32_t batches;
    uint32_t streaming;
    uint32_t textures;
    uint32_t meshes;
    uint32_t materials;
    uint32_t queued_completions;
    uint32_t reserved;
    float last_wait_ms;
    float last_gpu_ms;
    uint32_t last_gpu_ms_valid;
    uint32_t reserved2;
    float last_cpu_ms;
    uint32_t reserved3;
} AnchorRenderStats;

typedef struct AnchorRenderResourceResult {
    uint32_t struct_size;
    uint32_t kind; /* ANCHOR_RENDER_RESOURCE_* */
    uint32_t status;
    AnchorAssetId id;
    uint64_t generation;
} AnchorRenderResourceResult;

typedef struct AnchorRender {
    uint32_t struct_size;
    uint32_t version;
    LauncherStatus (*open)(void* state, const AnchorRenderSurface* surface,
                           const AnchorRenderSettings* settings);
    LauncherStatus (*resize)(void* state, const AnchorRenderExtent* extent);
    LauncherStatus (*configure)(void* state, const AnchorRenderSettings* settings);
    LauncherStatus (*close)(void* state);
    LauncherStatus (*submit_resources)(void* state, const AnchorRenderResources* resources);
    LauncherStatus (*draw_frame)(void* state, const AnchorRenderFrame* frame,
                                 const AnchorRenderUiPacket* ui, AnchorRenderResult* out);
    LauncherStatus (*get_caps)(void* state, AnchorRenderCaps* out);
    LauncherStatus (*get_stats)(void* state, AnchorRenderStats* out);
    LauncherStatus (*poll_resource_completions)(void* state, AnchorRenderResourceResult* out,
                                                uint32_t capacity, uint32_t* out_count);
} AnchorRender;

#ifdef __cplusplus
}
#define ANCHOR_RENDER_ASSERT static_assert
#define ANCHOR_RENDER_ALIGN alignof
#else
#define ANCHOR_RENDER_ASSERT _Static_assert
#define ANCHOR_RENDER_ALIGN _Alignof
#endif

#define ANCHOR_RENDER_LAYOUT(type, size, alignment, last, offset) \
    ANCHOR_RENDER_ASSERT(sizeof(type) == size && ANCHOR_RENDER_ALIGN(type) == alignment && \
                         offsetof(type, last) == offset, #type " layout")
ANCHOR_RENDER_LAYOUT(AnchorRenderSurface, 48, 8, instance, 40);
ANCHOR_RENDER_LAYOUT(AnchorRenderExtent, 24, 8, generation, 16);
ANCHOR_RENDER_LAYOUT(AnchorRenderSettings, 84, 4, reserved, 80);
ANCHOR_RENDER_LAYOUT(AnchorRenderMesh, 48, 8, len, 40);
ANCHOR_RENDER_LAYOUT(AnchorRenderTexture, 48, 8, len, 40);
ANCHOR_RENDER_LAYOUT(AnchorRenderMaterial, 120, 8, reserved2, 116);
ANCHOR_RENDER_LAYOUT(AnchorRenderResources, 72, 8, reserved3, 68);
ANCHOR_RENDER_LAYOUT(AnchorRenderDraw, 120, 8, material, 104);
ANCHOR_RENDER_LAYOUT(AnchorRenderLight, 72, 8, reserved_float, 68);
ANCHOR_RENDER_LAYOUT(AnchorRenderEnvironment, 72, 8, skybox_generation, 64);
ANCHOR_RENDER_LAYOUT(AnchorRenderCamera, 40, 4, far, 36);
ANCHOR_RENDER_LAYOUT(AnchorRenderDebugLine, 40, 4, color, 24);
ANCHOR_RENDER_LAYOUT(AnchorRenderFrame, 160, 8, frame_index, 152);
ANCHOR_RENDER_LAYOUT(AnchorRenderUiVertex, 32, 4, color, 16);
ANCHOR_RENDER_LAYOUT(AnchorRenderUiClipRect, 24, 4, reserved, 20);
ANCHOR_RENDER_LAYOUT(AnchorRenderUiImageDelta, 56, 8, row_stride, 52);
ANCHOR_RENDER_LAYOUT(AnchorRenderUiPacket, 104, 8, reserved5, 100);
ANCHOR_RENDER_LAYOUT(AnchorRenderResult, 56, 8, reserved5, 52);
ANCHOR_RENDER_LAYOUT(AnchorRenderCaps, 16, 4, max_texture_size, 12);
ANCHOR_RENDER_LAYOUT(AnchorRenderStats, 64, 4, reserved3, 60);
ANCHOR_RENDER_LAYOUT(AnchorRenderResourceResult, 40, 8, generation, 32);
ANCHOR_RENDER_LAYOUT(AnchorRender, 80, 8, poll_resource_completions, 72);
#undef ANCHOR_RENDER_LAYOUT
#undef ANCHOR_RENDER_ALIGN
#undef ANCHOR_RENDER_ASSERT

#endif
