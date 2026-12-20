#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "launcher.h"
#include "plugin/plugin.h"

#ifndef TEST_PLUGIN_NAME
#define TEST_PLUGIN_NAME "stateful"
#endif

typedef struct Counter {
    LauncherAbi abi;
    u64 (*add)(void* state, u64 amount);
    void (*stress_alloc)(void* state);
} Counter;

STATIC_ASSERT(sizeof(Counter) == 24 && offsetof(Counter, stress_alloc) == 16, "test counter ABI");

typedef struct State {
    u64* total;
    EngineAPI* api;
    atomic_uint completed;
    u32 submitted;
} State;

static u64 add(void* opaque, u64 amount) {
    State* state = opaque;
    return *state->total += amount;
}

static void legacy_job(ThreadCtx* thread, void* payload) {
    (void)thread;
    State* state;
    memcpy(&state, payload, sizeof state);
    atomic_fetch_add_explicit(&state->completed, 1, memory_order_relaxed);
}

static void stress_alloc(void* opaque) {
    State* state = opaque;
    for (u32 i = 0; i < 2048; ++i) {
        ++state->submitted;
        if (!state->api->job_submit(state->api, legacy_job, &state, sizeof state)) {
            legacy_job(NULL, &state);
        }
    }
}

#ifndef TEST_FAIL_INIT
static const Counter counter = {{sizeof(Counter), 1}, add, stress_alloc};
#endif

static b32 init(EngineAPI* api, void* opaque) {
    State* state = opaque;
    state->api = api;
    atomic_init(&state->completed, 0);
    state->total = malloc(sizeof *state->total);
    if (!state->total) return 0;
    *state->total = 40;
#ifdef TEST_FAIL_INIT
    (void)add;
    (void)stress_alloc;
    free(state->total);
    state->total = NULL;
    puts("failing: cleaned partial init");
    fflush(stdout);
    return 0;
#else
    if (!api->service_register(api, "test.counter", 1, (void*)&counter)) {
        free(state->total);
        state->total = NULL;
        return 0;
    }
    puts("stateful: init");
    fflush(stdout);
    return 1;
#endif
}

static b32 update(ThreadCtx* thread, void* state, f32 dt) {
    (void)thread;
    (void)state;
    (void)dt;
    return 1;
}

static void shutdown(void* opaque) {
    State* state = opaque;
    if (state->submitted && state->submitted == atomic_load_explicit(&state->completed, memory_order_relaxed)) {
        puts("stateful: legacy jobs drained");
    }
    free(state->total);
    puts(TEST_PLUGIN_NAME ": shutdown");
    fflush(stdout);
}

static PluginDesc desc = {
    .api_version = PLUGIN_API_VERSION, .struct_size = sizeof desc, .name = TEST_PLUGIN_NAME,
    .version = 1, .state_size = sizeof(State), .init = init, .update = update, .shutdown = shutdown,
#ifdef TEST_DEP
    .deps = {TEST_DEP},
#endif
};

#ifndef TEST_DESC
#define TEST_DESC plugin_get_desc
#endif
PLUGIN_EXPORT PluginDesc* TEST_DESC(void);
PLUGIN_EXPORT PluginDesc* TEST_DESC(void) { return &desc; }
