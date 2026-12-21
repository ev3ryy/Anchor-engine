#ifndef LAUNCHER_ABI_H
#define LAUNCHER_ABI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define LAUNCHER_ABI_VERSION 1u
#define LAUNCHER_ENTRY "launcher.entry"
#define LAUNCHER_PLATFORM "launcher.platform"
#define LAUNCHER_JOBS "launcher.jobs"

typedef int32_t LauncherStatus;
enum {
    LAUNCHER_OK = 0,
    LAUNCHER_ERROR = 1,
    LAUNCHER_INVALID = 2,
    LAUNCHER_UNAVAILABLE = 3,
    LAUNCHER_QUEUE_FULL = 4,
    LAUNCHER_CANCELLED = 5,
};

typedef struct LauncherString {
    const char* data;
    uint64_t len;
} LauncherString;

typedef struct LauncherAbi {
    uint32_t struct_size;
    uint32_t version;
} LauncherAbi;

typedef uint32_t LauncherBinding;

/* Borrow for this call/phase. Keep the binding ID and resolve again at the next phase. */
typedef struct LauncherService {
    const void* ops; /* table starts with LauncherAbi */
    void* state;
    void* scope; /* provider's session scope, for calls to LauncherResolver */
} LauncherService;

typedef struct LauncherResolver {
    LauncherAbi abi;
    LauncherStatus (*find)(void* scope, LauncherString role, LauncherBinding* out);
    LauncherStatus (*resolve)(void* scope, LauncherBinding binding, LauncherService* out);
} LauncherResolver;

enum {
    LAUNCHER_SURFACE_NONE = 0,
    LAUNCHER_SURFACE_WIN32 = 1,
};
enum {
    LAUNCHER_WINDOW_FOCUSED = 1u,
    LAUNCHER_WINDOW_MINIMIZED = 2u,
    LAUNCHER_WINDOW_CLOSED = 4u,
};

typedef struct LauncherWindow {
    uint32_t struct_size;
    uint32_t surface_kind;
    uint32_t width_px;
    uint32_t height_px;
    uint32_t dpi; /* 96 at 100%; zero when there is no surface */
    uint32_t flags;
    uint64_t generation;
    void* window; /* HWND for WIN32 */
    void* instance; /* HINSTANCE for WIN32 */
} LauncherWindow;

enum {
    LAUNCHER_INPUT_KEY_DOWN = 1,
    LAUNCHER_INPUT_KEY_UP = 2,
    LAUNCHER_INPUT_MOUSE_MOVE = 3,
    LAUNCHER_INPUT_MOUSE_BUTTON_DOWN = 4,
    LAUNCHER_INPUT_MOUSE_BUTTON_UP = 5,
    LAUNCHER_INPUT_MOUSE_WHEEL = 6,
    LAUNCHER_INPUT_GAMEPAD_BUTTON_DOWN = 7,
    LAUNCHER_INPUT_GAMEPAD_BUTTON_UP = 8,
    LAUNCHER_INPUT_GAMEPAD_AXIS = 9,
    LAUNCHER_INPUT_TEXT = 10,
    LAUNCHER_INPUT_IME_PREEDIT = 11,
    LAUNCHER_INPUT_DROP_PATH = 12,
    LAUNCHER_INPUT_POINTER_MOVE = 13,
};

/* Kinds 1..9 use c-engine InputEvent v1 codes and values. For text events,
   a/b are the byte offset and length in LauncherInput.text, both nonnegative. */
typedef struct LauncherInputEvent {
    uint32_t kind;
    uint32_t device;
    uint32_t code;
    int32_t a;
    int32_t b;
} LauncherInputEvent;

typedef struct LauncherInput {
    uint32_t struct_size;
    uint32_t count;
    const LauncherInputEvent* events;
    uint64_t dropped; /* since the previous delivered frame */
    LauncherString text;
} LauncherInput;

typedef struct LauncherFrameInput {
    uint32_t struct_size;
    uint32_t reserved;
    uint64_t now_ns;
    uint64_t frame_index;
    const LauncherInput* input;
    const LauncherWindow* window;
} LauncherFrameInput;

enum {
    LAUNCHER_FRAME_NEXT = 0,
    LAUNCHER_FRAME_WAIT = 1,
    LAUNCHER_FRAME_EXIT = 2,
};

typedef struct LauncherFrameRequest {
    uint32_t struct_size;
    uint32_t action;
    uint64_t wake_ns; /* absolute monotonic ns; WAIT may wake early for platform events */
    int32_t exit_code;
    uint32_t reserved;
} LauncherFrameRequest;

typedef struct LauncherContext {
    uint32_t struct_size;
    uint32_t reserved;
    LauncherString args; /* borrowed; valid through the session */
    const LauncherWindow* initial_window; /* borrowed for start; frame carries the live one */
    const LauncherResolver* services; /* borrowed for the session */
    void* scope; /* this plugin's scope; valid through stop */
} LauncherContext;

typedef struct LauncherEntry {
    LauncherAbi abi;
    /* If start fails it cleans its own partial state; stop is not called. */
    LauncherStatus (*start)(void* state, const LauncherContext* context);
    LauncherStatus (*frame)(void* state, const LauncherFrameInput* input, LauncherFrameRequest* out);
    void (*stop)(void* state);
} LauncherEntry;

enum {
    LAUNCHER_WINDOW_CLOSE = 1,
    LAUNCHER_WINDOW_TITLE = 2,
    LAUNCHER_WINDOW_CURSOR = 3, /* a = visible, b = locked */
    LAUNCHER_WINDOW_FULLSCREEN = 4, /* a = enabled */
};

typedef struct LauncherWindowCommand {
    uint32_t struct_size;
    uint32_t kind;
    LauncherString title;
    uint32_t a;
    uint32_t b;
} LauncherWindowCommand;

typedef struct LauncherPlatformRun {
    uint32_t struct_size;
    uint32_t reserved;
    void* user;
    uint64_t (*now_ns)(void);
    LauncherStatus (*begin)(void* user, const LauncherWindow* window);
    LauncherStatus (*on_frame)(void* user, const LauncherInput* input, const LauncherWindow* window,
                               LauncherFrameRequest* out);
    void (*end)(void* user);
} LauncherPlatformRun;

typedef struct LauncherPlatform {
    LauncherAbi abi;
    LauncherStatus (*open)(void* state, LauncherString args);
    /* Main thread owns open/run/close. run calls begin once, then frames and end on
       one engine thread. End is required after successful begin, including on errors.
       Stop scheduling on EXIT/error; join callbacks before returning from run. */
    LauncherStatus (*run)(void* state, const LauncherPlatformRun* callbacks);
    /* Engine thread; copy any borrowed arguments before returning. QUEUE_FULL leaves work with caller. */
    LauncherStatus (*command)(void* state, const LauncherWindowCommand* command);
    void (*close)(void* state);
} LauncherPlatform;

typedef void (*LauncherChunkFn)(void* context, uint64_t begin, uint64_t end);
typedef uint32_t (*LauncherCancelledFn)(const void* token);
typedef LauncherStatus (*LauncherBackgroundFn)(void* context, LauncherCancelledFn cancelled,
                                               const void* token);

typedef struct LauncherBackgroundTask {
    uint32_t struct_size;
    uint32_t reserved;
    LauncherBackgroundFn run;
    void* context; /* caller retains until completion is collected or stop drains the pool */
} LauncherBackgroundTask;

typedef struct LauncherBackgroundResult {
    uint64_t ticket;
    LauncherStatus status;
    uint32_t reserved;
} LauncherBackgroundResult;

typedef struct LauncherJobs {
    LauncherAbi abi;
    LauncherStatus (*run_chunks)(void* state, uint64_t count, uint64_t item_size,
                                 LauncherChunkFn callback, void* context);
    /* try_submit_background is available inside entry frame; returns UNAVAILABLE elsewhere. */
    LauncherStatus (*try_submit_background)(void* state, const LauncherBackgroundTask* task,
                                            uint64_t* out_ticket);
    LauncherStatus (*poll_background)(void* state, LauncherBackgroundResult* out, uint32_t capacity,
                                      uint32_t* out_count);
} LauncherJobs;

#ifdef __cplusplus
}
#define LAUNCHER_ASSERT static_assert
#define LAUNCHER_ALIGN alignof
#else
#define LAUNCHER_ASSERT _Static_assert
#define LAUNCHER_ALIGN _Alignof
#endif

#define LAUNCHER_LAYOUT(type, size, alignment, last, offset) \
    LAUNCHER_ASSERT(sizeof(type) == size && LAUNCHER_ALIGN(type) == alignment && \
                    offsetof(type, last) == offset, #type " layout")
LAUNCHER_LAYOUT(LauncherString, 16, 8, len, 8);
LAUNCHER_LAYOUT(LauncherAbi, 8, 4, version, 4);
LAUNCHER_LAYOUT(LauncherService, 24, 8, scope, 16);
LAUNCHER_LAYOUT(LauncherResolver, 24, 8, resolve, 16);
LAUNCHER_LAYOUT(LauncherWindow, 48, 8, instance, 40);
LAUNCHER_LAYOUT(LauncherInputEvent, 20, 4, b, 16);
LAUNCHER_LAYOUT(LauncherInput, 40, 8, text, 24);
LAUNCHER_LAYOUT(LauncherFrameInput, 40, 8, window, 32);
LAUNCHER_LAYOUT(LauncherFrameRequest, 24, 8, reserved, 20);
LAUNCHER_LAYOUT(LauncherContext, 48, 8, scope, 40);
LAUNCHER_LAYOUT(LauncherEntry, 32, 8, stop, 24);
LAUNCHER_LAYOUT(LauncherWindowCommand, 32, 8, b, 28);
LAUNCHER_LAYOUT(LauncherPlatformRun, 48, 8, end, 40);
LAUNCHER_LAYOUT(LauncherPlatform, 40, 8, close, 32);
LAUNCHER_LAYOUT(LauncherBackgroundTask, 24, 8, context, 16);
LAUNCHER_LAYOUT(LauncherBackgroundResult, 16, 8, reserved, 12);
LAUNCHER_LAYOUT(LauncherJobs, 32, 8, poll_background, 24);
#undef LAUNCHER_LAYOUT
#undef LAUNCHER_ALIGN
#undef LAUNCHER_ASSERT

#endif
