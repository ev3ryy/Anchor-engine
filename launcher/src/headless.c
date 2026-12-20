#include "host.h"

#include "host/loop.h"

typedef struct HeadlessLoop {
    const LauncherPlatformRun* callbacks;
    const LauncherWindow* window;
    LauncherInputEvent events[1024];
    u32 count;
    u64 dropped;
    u64 ring_dropped;
    u64 wake_ns;
    LauncherStatus status;
} HeadlessLoop;

STATIC_ASSERT((int)LAUNCHER_INPUT_KEY_DOWN == (int)INPUT_KEY_DOWN &&
              (int)LAUNCHER_INPUT_GAMEPAD_AXIS == (int)INPUT_GAMEPAD_AXIS, "input kind mapping");

static void on_input(Engine* engine, const InputEvent* event, void* user) {
    (void)engine;
    HeadlessLoop* loop = user;
    if (loop->count == ARRAY_COUNT(loop->events)) {
        ++loop->dropped;
        return;
    }
    loop->events[loop->count++] = (LauncherInputEvent){event->kind, event->device, event->code,
                                                       event->a, event->b};
}

static void on_frame(Engine* engine, LoopFrameInfo* info, void* user) {
    (void)engine;
    HeadlessLoop* loop = user;
    if (loop->callbacks->now_ns() < loop->wake_ns) return;
    InputStats stats;
    platform_input_stats(&stats);
    LauncherInput input = {.struct_size = sizeof input, .count = loop->count, .events = loop->events,
                           .dropped = loop->dropped + (stats.dropped - loop->ring_dropped)};
    LauncherFrameRequest request = {0};
    loop->status = loop->callbacks->on_frame(loop->callbacks->user, &input, loop->window, &request);
    loop->count = 0;
    loop->dropped = 0;
    loop->ring_dropped = stats.dropped;
    loop->wake_ns = request.action == LAUNCHER_FRAME_WAIT ? request.wake_ns : 0;
    info->quit = loop->status != LAUNCHER_OK || request.action == LAUNCHER_FRAME_EXIT;
}

static LauncherStatus open_headless(void* state, LauncherString args) {
    (void)state;
    (void)args;
    return LAUNCHER_OK;
}

static LauncherStatus run_headless(void* state, const LauncherPlatformRun* callbacks) {
    (void)state;
    const LauncherWindow window = {.struct_size = sizeof window};
    LauncherStatus status = callbacks->begin(callbacks->user, &window);
    if (status != LAUNCHER_OK) return status;
    HeadlessLoop loop = {.callbacks = callbacks, .window = &window};
    const LoopConfig config = {.fixed_step_ns = 1000000, .max_dt_ns = 100000000, .max_steps = 1};
    const LoopCallbacks driver = {.frame = on_frame, .user = &loop, .input = on_input};
    host_loop_run(NULL, &config, &driver);
    callbacks->end(callbacks->user);
    return loop.status;
}

static LauncherStatus command_headless(void* state, const LauncherWindowCommand* command) {
    (void)state;
    (void)command;
    return LAUNCHER_UNAVAILABLE;
}

static void close_headless(void* state) { (void)state; }

const LauncherPlatform launcher_headless = {
    .abi = {sizeof(LauncherPlatform), LAUNCHER_ABI_VERSION},
    .open = open_headless, .run = run_headless, .command = command_headless, .close = close_headless,
};
