#ifndef ANCHOR_ASSET_ABI_H
#define ANCHOR_ASSET_ABI_H

#include "launcher.h"

#ifdef __cplusplus
extern "C" {
#endif

#define ANCHOR_ASSET "anchor.asset"
#define ANCHOR_ASSET_TOOLS "anchor.asset.tools"
#define ANCHOR_ASSET_ABI_VERSION 1u

enum {
    ANCHOR_ASSET_OVERFLOW = 6,
    ANCHOR_ASSET_STALE = 7,
    ANCHOR_ASSET_MISSING = 8,
};

enum {
    ANCHOR_ASSET_MOUNT_DIRECTORY = 1,
    ANCHOR_ASSET_MOUNT_PAK = 2,
};

enum {
    ANCHOR_ASSET_KIND_UNKNOWN = 0,
    ANCHOR_ASSET_KIND_SCENE = 1,
    ANCHOR_ASSET_KIND_PREFAB = 2,
    ANCHOR_ASSET_KIND_TEXTURE = 3,
    ANCHOR_ASSET_KIND_MESH = 4,
    ANCHOR_ASSET_KIND_MATERIAL = 5,
    ANCHOR_ASSET_KIND_BLOB = 6,
};

enum {
    ANCHOR_ASSET_CHANGE_ADDED = 0,
    ANCHOR_ASSET_CHANGE_MODIFIED = 1,
    ANCHOR_ASSET_CHANGE_REMOVED = 2,
};

enum {
    ANCHOR_ASSET_COOK_KEEP = 0,
    ANCHOR_ASSET_COOK_COLOR = 1,
    ANCHOR_ASSET_COOK_NORMAL = 2,
    ANCHOR_ASSET_COOK_LINEAR = 3,
    ANCHOR_ASSET_COOK_ORM = 4,
    ANCHOR_ASSET_COOK_HDRI = 5,
};

enum {
    ANCHOR_ASSET_TASK_IMPORT_MODEL = 1,
    ANCHOR_ASSET_TASK_COOK_TEXTURE = 2,
    ANCHOR_ASSET_TASK_BUILD_PAK = 3,
};

typedef struct AnchorAssetId {
    uint8_t bytes[16];
} AnchorAssetId;

typedef struct AnchorAssetMount {
    uint32_t struct_size;
    uint32_t kind; /* ANCHOR_ASSET_MOUNT_* */
    uint64_t generation;
    uint64_t entries;
} AnchorAssetMount;

typedef struct AnchorAssetRequest {
    uint32_t struct_size;
    uint32_t reserved;
    AnchorAssetId id;
} AnchorAssetRequest;

typedef struct AnchorAssetReady {
    uint32_t struct_size;
    uint32_t status;
    AnchorAssetId id;
    uint32_t kind;
    uint32_t reserved;
    uint64_t generation;
} AnchorAssetReady;

/* data is borrowed until release_blob(lease); the owning generation stays alive while leased. */
typedef struct AnchorAssetView {
    uint32_t struct_size;
    uint32_t kind;
    AnchorAssetId id;
    uint64_t generation;
    uint64_t lease;
    const uint8_t* data;
    uint64_t len;
    uint64_t reserved;
} AnchorAssetView;

typedef struct AnchorAsset {
    uint32_t struct_size;
    uint32_t version;
    LauncherStatus (*mount)(void* state, LauncherString source, AnchorAssetMount* out_mount);
    LauncherStatus (*request_batch)(void* state, const AnchorAssetRequest* requests, uint32_t count,
                                    uint32_t* out_accepted);
    LauncherStatus (*poll_ready)(void* state, AnchorAssetReady* out, uint32_t capacity,
                                 uint32_t* out_count);
    LauncherStatus (*acquire_blob)(void* state, const AnchorAssetId* id, uint64_t generation,
                                   AnchorAssetView* out_view);
    LauncherStatus (*release_blob)(void* state, uint64_t lease);
    LauncherStatus (*unmount)(void* state, LauncherString source);
} AnchorAsset;

/* path is borrowed until the next scan_changes call or stop. */
typedef struct AnchorAssetChange {
    uint32_t struct_size;
    uint32_t change; /* ANCHOR_ASSET_CHANGE_* */
    const char* path;
    uint64_t path_len;
    uint64_t stamp_ns;
    uint32_t kind;
    uint32_t reserved;
} AnchorAssetChange;

typedef struct AnchorAssetTaskResult {
    uint32_t struct_size;
    uint32_t status;
    uint64_t ticket;
    uint32_t kind; /* ANCHOR_ASSET_TASK_* */
    uint32_t reserved;
} AnchorAssetTaskResult;

typedef struct AnchorAssetTools {
    uint32_t struct_size;
    uint32_t version;
    LauncherStatus (*scan_changes)(void* state, LauncherString root, AnchorAssetChange* out,
                                   uint32_t capacity, uint32_t* out_count);
    LauncherStatus (*import_model)(void* state, LauncherString source, LauncherString output,
                                   uint64_t* out_ticket);
    LauncherStatus (*cook_texture)(void* state, LauncherString source, uint32_t cook,
                                   uint64_t* out_ticket);
    LauncherStatus (*build_pak)(void* state, LauncherString source, LauncherString output,
                                uint64_t* out_ticket);
    LauncherStatus (*poll_task)(void* state, AnchorAssetTaskResult* out, uint32_t capacity,
                                uint32_t* out_count);
} AnchorAssetTools;

#ifdef __cplusplus
}
#define ANCHOR_ASSET_ASSERT static_assert
#define ANCHOR_ASSET_ALIGN alignof
#else
#define ANCHOR_ASSET_ASSERT _Static_assert
#define ANCHOR_ASSET_ALIGN _Alignof
#endif

#define ANCHOR_ASSET_LAYOUT(type, size, alignment, last, offset) \
    ANCHOR_ASSET_ASSERT(sizeof(type) == size && ANCHOR_ASSET_ALIGN(type) == alignment && \
                        offsetof(type, last) == offset, #type " layout")
ANCHOR_ASSET_LAYOUT(AnchorAssetId, 16, 1, bytes, 0);
ANCHOR_ASSET_LAYOUT(AnchorAssetMount, 24, 8, entries, 16);
ANCHOR_ASSET_LAYOUT(AnchorAssetRequest, 24, 4, id, 8);
ANCHOR_ASSET_LAYOUT(AnchorAssetReady, 40, 8, generation, 32);
ANCHOR_ASSET_LAYOUT(AnchorAssetView, 64, 8, reserved, 56);
ANCHOR_ASSET_LAYOUT(AnchorAsset, 56, 8, unmount, 48);
ANCHOR_ASSET_LAYOUT(AnchorAssetChange, 40, 8, reserved, 36);
ANCHOR_ASSET_LAYOUT(AnchorAssetTaskResult, 24, 8, reserved, 20);
ANCHOR_ASSET_LAYOUT(AnchorAssetTools, 48, 8, poll_task, 40);
#undef ANCHOR_ASSET_LAYOUT
#undef ANCHOR_ASSET_ALIGN
#undef ANCHOR_ASSET_ASSERT

#endif
