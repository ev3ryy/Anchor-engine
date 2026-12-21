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

enum {
    ANCHOR_FIELD_BOOL = 0,
    ANCHOR_FIELD_I32 = 1,
    ANCHOR_FIELD_U32 = 2,
    ANCHOR_FIELD_F32 = 3,
    ANCHOR_FIELD_VEC2 = 4,
    ANCHOR_FIELD_VEC3 = 5,
    ANCHOR_FIELD_VEC4 = 6,
    ANCHOR_FIELD_QUAT = 7,
    ANCHOR_FIELD_STRING = 8,
    ANCHOR_FIELD_ASSET_ID = 9,
    ANCHOR_FIELD_ENTITY = 10,
    ANCHOR_FIELD_ENUM = 11,
};

enum {
    ANCHOR_FIELD_OPTIONAL = 1u << 0,
    ANCHOR_FIELD_NONE = 1u << 1,
};

typedef struct AnchorFieldValue {
    uint32_t struct_size;
    uint32_t kind;
    uint32_t flags;
    uint32_t enum_variant;
    int64_t integer;
    float real[4];
    const char* text;
    uint64_t text_len;
    AnchorAssetId asset;
    uint64_t entity;
} AnchorFieldValue;

typedef struct AnchorFieldModel {
    uint32_t struct_size;
    uint32_t reserved;
    const char* name;
    uint64_t name_len;
    AnchorFieldValue value;
} AnchorFieldModel;

typedef struct AnchorComponentModel {
    uint32_t struct_size;
    uint32_t version;
    const char* key;
    uint64_t key_len;
    const AnchorFieldModel* fields;
    uint32_t field_count;
    uint32_t reserved;
} AnchorComponentModel;

typedef struct AnchorEntityModel {
    uint32_t struct_size;
    uint32_t flags;
    uint64_t entity;
    uint64_t parent;
    float translation[3];
    float rotation[4];
    float scale[3];
    const AnchorComponentModel* components;
    uint32_t component_count;
    uint32_t reserved;
} AnchorEntityModel;

typedef struct AnchorSceneSnapshot {
    uint32_t struct_size;
    uint32_t flags;
    uint64_t revision;
    uint64_t world;
    uint64_t game_camera;
    const AnchorEntityModel* entities;
    uint32_t entity_count;
    uint32_t reserved;
} AnchorSceneSnapshot;

enum {
    ANCHOR_SCENE_RESET = 1u << 0,
};

typedef struct AnchorSceneChanges {
    uint32_t struct_size;
    uint32_t flags;
    uint64_t revision;
    uint64_t world;
    const uint64_t* removed;
    uint32_t removed_count;
    uint32_t reserved0;
    const AnchorEntityModel* upserts;
    uint32_t upsert_count;
    uint32_t reserved1;
} AnchorSceneChanges;

enum {
    ANCHOR_EDIT_SPAWN = 1,
    ANCHOR_EDIT_DESPAWN = 2,
    ANCHOR_EDIT_DUPLICATE = 3,
    ANCHOR_EDIT_SET_PARENT = 4,
    ANCHOR_EDIT_SET_TRANSFORM = 5,
    ANCHOR_EDIT_SET_NAME = 6,
    ANCHOR_EDIT_SET_FIELD = 7,
    ANCHOR_EDIT_ADD_COMPONENT = 8,
    ANCHOR_EDIT_REMOVE_COMPONENT = 9,
    ANCHOR_EDIT_SET_GAME_CAMERA = 10,
    ANCHOR_EDIT_RESTORE_SNAPSHOT = 11,
};

enum {
    ANCHOR_EDIT_HAS_PARENT = 1u << 0,
};

typedef struct AnchorSceneEdit {
    uint32_t struct_size;
    uint32_t kind;
    uint64_t entity;
    uint64_t parent;
    uint32_t flags;
    uint32_t reserved;
    float translation[3];
    float rotation[4];
    float scale[3];
    const char* component;
    uint64_t component_len;
    const char* field;
    uint64_t field_len;
    AnchorFieldValue value;
} AnchorSceneEdit;

typedef struct AnchorSceneEditResult {
    uint32_t struct_size;
    LauncherStatus status;
    uint32_t changed;
    uint32_t reserved;
    uint64_t revision;
    uint64_t world;
    uint64_t undo_token;
    const uint64_t* created;
    uint32_t created_count;
    uint32_t reserved2;
} AnchorSceneEditResult;

/* Out snapshot/changes/edit-result buffers are owned by the provider and stay valid until the
   next call on this scene service. Commands and strings are borrowed for the call. */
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
ANCHOR_LAYOUT(AnchorFieldValue, 80, 8, entity, 72);
ANCHOR_LAYOUT(AnchorFieldModel, 104, 8, value, 24);
ANCHOR_LAYOUT(AnchorComponentModel, 40, 8, reserved, 36);
ANCHOR_LAYOUT(AnchorEntityModel, 80, 8, reserved, 76);
ANCHOR_LAYOUT(AnchorSceneSnapshot, 48, 8, reserved, 44);
ANCHOR_LAYOUT(AnchorSceneChanges, 56, 8, reserved1, 52);
ANCHOR_LAYOUT(AnchorSceneEdit, 184, 8, value, 104);
ANCHOR_LAYOUT(AnchorSceneEditResult, 56, 8, reserved2, 52);
ANCHOR_LAYOUT(AnchorScene, 64, 8, set_playback, 56);
#undef ANCHOR_LAYOUT
#undef ANCHOR_ALIGN
#undef ANCHOR_ASSERT

#endif
