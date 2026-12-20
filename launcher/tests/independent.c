#include <stdio.h>
#include <string.h>

#include "launcher.h"
#include "plugin/plugin.h"

typedef struct State {
    u64 until;
    i32 exit_code;
} State;

static LauncherStatus start(void* opaque, const LauncherContext* context) {
    State* state = opaque;
    if (context->initial_window->surface_kind != LAUNCHER_SURFACE_NONE) return LAUNCHER_ERROR;
    if (context->args.len == 5 && memcmp(context->args.data, "exit7", 5) == 0) state->exit_code = 7;
    return LAUNCHER_OK;
}

static LauncherStatus frame(void* opaque, const LauncherFrameInput* input, LauncherFrameRequest* out) {
    State* state = opaque;
    if (input->frame_index == 0) {
        state->until = input->now_ns + 2000000;
        out->action = LAUNCHER_FRAME_WAIT;
        out->wake_ns = state->until;
        return LAUNCHER_OK;
    }
    if (input->frame_index != 1 || input->now_ns < state->until) return LAUNCHER_ERROR;
    out->action = LAUNCHER_FRAME_EXIT;
    out->exit_code = state->exit_code;
    return LAUNCHER_OK;
}

static void stop(void* state) {
    (void)state;
    puts("independent: stop");
    fflush(stdout);
}

static const LauncherEntry entry = {{sizeof entry, LAUNCHER_ABI_VERSION}, start, frame, stop};

static b32 init(EngineAPI* api, void* state) {
    (void)state;
    return api->service_register(api, LAUNCHER_ENTRY, LAUNCHER_ABI_VERSION, (void*)&entry);
}

static b32 update(ThreadCtx* thread, void* state, f32 dt) {
    (void)thread;
    (void)state;
    (void)dt;
    return 1;
}

static void shutdown(void* state) { (void)state; }

static PluginDesc desc = {
    .api_version = PLUGIN_API_VERSION, .struct_size = sizeof desc, .name = "independent",
    .version = 1, .state_size = sizeof(State), .init = init, .update = update, .shutdown = shutdown,
};

#ifndef TEST_DESC
#define TEST_DESC plugin_get_desc
#endif
PLUGIN_EXPORT PluginDesc* TEST_DESC(void);
PLUGIN_EXPORT PluginDesc* TEST_DESC(void) { return &desc; }
