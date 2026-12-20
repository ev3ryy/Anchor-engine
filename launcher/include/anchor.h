#ifndef ANCHOR_SCENE_ABI_H
#define ANCHOR_SCENE_ABI_H

#include "launcher.h"
#include "anchor_asset.h"
#include "anchor_physics.h"

#ifdef __cplusplus
extern "C" {
#endif

#define ANCHOR_SCENE "anchor.scene"
#define ANCHOR_ABI_VERSION 1u

enum {
    ANCHOR_PLAYBACK_STOPPED = 0,
    ANCHOR_PLAYBACK_PLAYING = 1,
    ANCHOR_PLAYBACK_PAUSED = 2,
};

typedef struct AnchorRay {
    uint32_t struct_size;
    uint32_t reserved;
    float origin[3];
    float direction[3];
    float max_distance;
} AnchorRay;

typedef struct AnchorRayHit {
    uint32_t struct_size;
    uint32_t entity_index;
    uint32_t entity_generation;
    float distance;
} AnchorRayHit;

typedef struct AnchorScene {
    uint32_t struct_size;
    uint32_t version;
    LauncherStatus (*open_scene)(void* state, LauncherString source);
    LauncherStatus (*save_scene)(void* state, LauncherString target);
    LauncherStatus (*read_snapshot)(void* state, const void* request, void* out);
    LauncherStatus (*read_changes)(void* state, uint64_t since_revision, void* out);
    LauncherStatus (*apply_edits)(void* state, uint64_t expected_revision, const void* commands,
                                  uint64_t len, void* out_result);
    LauncherStatus (*pick_ray)(void* state, const AnchorRay* ray, AnchorRayHit* out_hit);
    LauncherStatus (*set_playback)(void* state, uint32_t mode);
} AnchorScene;

#ifdef __cplusplus
}
#define ANCHOR_ASSERT static_assert
#define ANCHOR_ALIGN alignof
#else
#define ANCHOR_ASSERT _Static_assert
#define ANCHOR_ALIGN _Alignof
#endif

#define ANCHOR_LAYOUT(type, size, alignment, last, offset) \
    ANCHOR_ASSERT(sizeof(type) == size && ANCHOR_ALIGN(type) == alignment && \
                  offsetof(type, last) == offset, #type " layout")
ANCHOR_LAYOUT(AnchorRay, 36, 4, max_distance, 32);
ANCHOR_LAYOUT(AnchorRayHit, 16, 4, distance, 12);
ANCHOR_LAYOUT(AnchorScene, 64, 8, set_playback, 56);
#undef ANCHOR_LAYOUT
#undef ANCHOR_ALIGN
#undef ANCHOR_ASSERT

#endif
