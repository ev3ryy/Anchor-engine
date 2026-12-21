#ifndef ANCHOR_EDITOR_ABI_H
#define ANCHOR_EDITOR_ABI_H

#include "launcher.h"
#include "anchor.h"
#include "anchor_asset.h"
#include "anchor_render.h"

#ifdef __cplusplus
extern "C" {
#endif

#define ANCHOR_EDITOR "anchor.editor"
#define ANCHOR_EDITOR_ABI_VERSION 1u

enum {
    ANCHOR_EDITOR_WANTS_KEYBOARD = 1u << 0,
    ANCHOR_EDITOR_WANTS_POINTER = 1u << 1,
    ANCHOR_EDITOR_WANTS_REPAINT = 1u << 2,
    ANCHOR_EDITOR_VIEWPORT_VALID = 1u << 3,
    ANCHOR_EDITOR_CAPTURE_KEYBOARD = 1u << 4,
    ANCHOR_EDITOR_CAPTURE_POINTER = 1u << 5,
};

enum {
    ANCHOR_EDITOR_OPEN_SCENE = 1,
    ANCHOR_EDITOR_SAVE_SCENE = 2,
    ANCHOR_EDITOR_SAVE_SCENE_AS = 3,
    ANCHOR_EDITOR_IMPORT_MODEL = 4,
    ANCHOR_EDITOR_NEW_PROJECT = 5,
    ANCHOR_EDITOR_OPEN_PROJECT = 6,
    ANCHOR_EDITOR_SCAFFOLD_PROJECT = 7,
    ANCHOR_EDITOR_PLAY = 8,
    ANCHOR_EDITOR_PAUSE = 9,
    ANCHOR_EDITOR_STOP = 10,
    ANCHOR_EDITOR_ASSIGN_MATERIAL = 11,
    ANCHOR_EDITOR_ASSIGN_SKYBOX = 12,
    ANCHOR_EDITOR_MATERIAL_EDITED = 13,
    ANCHOR_EDITOR_RESTORE_MATERIALS = 14,
    ANCHOR_EDITOR_OPEN_ASSET = 15,
    ANCHOR_EDITOR_RECOOK_TEXTURE = 16,
    ANCHOR_EDITOR_IMPORT_FILES = 17,
    ANCHOR_EDITOR_REVEAL = 18,
    ANCHOR_EDITOR_STATUS = 19,
    ANCHOR_EDITOR_REFRESH_ASSETS = 20,
    ANCHOR_EDITOR_ENGINE_SETTINGS = 21,
};

enum {
    ANCHOR_EDITOR_ACTION_WRITE_DISK = 1u << 0,
};

typedef struct AnchorEditorConfig {
    uint32_t struct_size;
    uint32_t reserved;
    LauncherString project_root;
    LauncherString assets_root;
    LauncherString scripts_root;
    LauncherString scene_path;
    LauncherString editor_settings_path;
    LauncherString engine_settings_path;
    LauncherString project_file;
    uint32_t has_project;
    uint32_t reserved2;
} AnchorEditorConfig;

typedef struct AnchorEditorAsset {
    uint32_t struct_size;
    uint32_t kind;
    AnchorAssetId id;
    uint64_t generation;
    LauncherString path;
    LauncherString error;
} AnchorEditorAsset;

typedef struct AnchorEditorAssetView {
    uint32_t struct_size;
    uint32_t reserved;
    const AnchorEditorAsset* materials;
    uint32_t material_count;
    uint32_t reserved0;
    const AnchorEditorAsset* meshes;
    uint32_t mesh_count;
    uint32_t reserved1;
} AnchorEditorAssetView;

typedef struct AnchorEditorInput {
    uint32_t struct_size;
    uint32_t reserved;
    uint64_t now_ns;
    uint64_t frame_index;
    float dt;
    uint32_t window_width_px;
    uint32_t window_height_px;
    uint32_t dpi;
    uint32_t flags;
    const LauncherInput* input;
} AnchorEditorInput;

typedef struct AnchorEditorFailure {
    LauncherString name;
    LauncherString error;
} AnchorEditorFailure;

typedef struct AnchorEditorDiagnostics {
    uint32_t struct_size;
    uint32_t playback; /* ANCHOR_PLAYBACK_* */
    uint64_t game_camera;
    const AnchorRenderDebugLine* debug_lines;
    uint32_t debug_line_count;
    uint32_t reserved0;
    const AnchorEditorFailure* failed_scripts;
    uint32_t failed_script_count;
    uint32_t reserved1;
    const LauncherString* console;
    uint32_t console_count;
    uint32_t reserved2;
    LauncherString status;
} AnchorEditorDiagnostics;

typedef struct AnchorEditorAction {
    uint32_t struct_size;
    uint32_t kind;
    const char* path;
    uint64_t path_len;
    const char* text;
    uint64_t text_len;
    uint64_t entity;
    AnchorAssetId asset;
    uint32_t flags;
    uint32_t reserved;
} AnchorEditorAction;

typedef struct AnchorEditorFrame {
    uint32_t struct_size;
    uint32_t flags;
    uint64_t revision;
    uint64_t world;
    AnchorRenderUiPacket ui;
    AnchorRenderCamera camera;
    uint32_t viewport_width_px;
    uint32_t viewport_height_px;
    const AnchorSceneEdit* edits;
    uint32_t edit_count;
    uint32_t reserved;
    const AnchorEditorAction* actions;
    uint32_t action_count;
    uint32_t reserved2;
    uint32_t pick_requested;
    uint32_t reserved3;
    uint64_t pick_id;
    float pick_origin[3];
    float pick_direction[3];
    float pick_max_distance;
    uint32_t reserved4;
    const uint64_t* selection;
    uint32_t selection_count;
    uint32_t reserved5;
} AnchorEditorFrame;

typedef struct AnchorEditorResult {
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
    uint64_t action_index;
    uint32_t action_kind;
    uint32_t reserved3;
} AnchorEditorResult;

typedef struct AnchorEditorReport {
    uint32_t struct_size;
    uint32_t flags;
    uint64_t revision;
    uint64_t world;
    const AnchorEditorResult* results;
    uint32_t result_count;
    uint32_t reserved;
    uint64_t pick_id;
    uint64_t pick_entity;
    float pick_distance;
    uint32_t pick_hit;
} AnchorEditorReport;

typedef struct AnchorEditor {
    uint32_t struct_size;
    uint32_t version;
    LauncherStatus (*open)(void* state, const AnchorEditorConfig* config);
    LauncherStatus (*close)(void* state);
    LauncherStatus (*begin_frame)(void* state, const AnchorEditorInput* input,
                                  const AnchorSceneSnapshot* scene_view,
                                  const AnchorEditorAssetView* asset_view,
                                  const AnchorEditorDiagnostics* diagnostics,
                                  AnchorEditorFrame* out);
    LauncherStatus (*report_results)(void* state, const AnchorEditorReport* report);
    LauncherStatus (*invalidate_assets)(void* state, const AnchorAssetChange* changes,
                                        uint32_t count);
} AnchorEditor;

#ifdef __cplusplus
}
#define ANCHOR_EDITOR_ASSERT static_assert
#define ANCHOR_EDITOR_ALIGN alignof
#else
#define ANCHOR_EDITOR_ASSERT _Static_assert
#define ANCHOR_EDITOR_ALIGN _Alignof
#endif

#define ANCHOR_EDITOR_LAYOUT(type, size, alignment, last, offset) \
    ANCHOR_EDITOR_ASSERT(sizeof(type) == size && ANCHOR_EDITOR_ALIGN(type) == alignment && \
                         offsetof(type, last) == offset, #type " layout")
ANCHOR_EDITOR_LAYOUT(AnchorEditorConfig, 128, 8, reserved2, 124);
ANCHOR_EDITOR_LAYOUT(AnchorEditorAsset, 64, 8, error, 48);
ANCHOR_EDITOR_LAYOUT(AnchorEditorAssetView, 40, 8, reserved1, 36);
ANCHOR_EDITOR_LAYOUT(AnchorEditorInput, 56, 8, input, 48);
ANCHOR_EDITOR_LAYOUT(AnchorEditorFailure, 32, 8, error, 16);
ANCHOR_EDITOR_LAYOUT(AnchorEditorDiagnostics, 80, 8, status, 64);
ANCHOR_EDITOR_LAYOUT(AnchorEditorAction, 72, 8, reserved, 68);
ANCHOR_EDITOR_LAYOUT(AnchorEditorFrame, 272, 8, reserved5, 268);
ANCHOR_EDITOR_LAYOUT(AnchorEditorResult, 72, 8, reserved3, 68);
ANCHOR_EDITOR_LAYOUT(AnchorEditorReport, 64, 8, pick_hit, 60);
ANCHOR_EDITOR_LAYOUT(AnchorEditor, 48, 8, invalidate_assets, 40);
#undef ANCHOR_EDITOR_LAYOUT
#undef ANCHOR_EDITOR_ALIGN
#undef ANCHOR_EDITOR_ASSERT

#endif
