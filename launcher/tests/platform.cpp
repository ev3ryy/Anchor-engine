#include <atomic>
#include <chrono>
#include <cstdio>
#include <thread>

#include "launcher.h"
#include "anchor.h"
extern "C" {
#include "plugin/plugin.h"
}

static_assert(sizeof(EngineAPI) == 96 && offsetof(EngineAPI, service_register) == 64);
static_assert(sizeof(PluginDesc) == 136 && offsetof(PluginDesc, init) == 96);

struct State {
    // The registry allocates zeroed state. atomic_ref keeps the root trivial.
    uint32_t pending;
    uint32_t applied;
};

extern "C" {
static LauncherStatus open_platform(void*, LauncherString) { return LAUNCHER_OK; }

static LauncherStatus run_platform(void* opaque, const LauncherPlatformRun* callbacks) {
    auto& state = *static_cast<State*>(opaque);
    std::atomic_bool done{false};
    LauncherStatus status = LAUNCHER_OK;
    try {
        std::thread engine([&] {
            LauncherWindow window{sizeof(LauncherWindow), LAUNCHER_SURFACE_NONE, 640, 480, 96,
                                  LAUNCHER_WINDOW_FOCUSED, 1, nullptr, nullptr};
            const LauncherInputEvent events[] = {
                {LAUNCHER_INPUT_KEY_DOWN, 0, 'A', 1, 0}, {LAUNCHER_INPUT_TEXT, 0, 0, 0, 2},
            };
            LauncherInput input{sizeof(LauncherInput), 2, events, 0, {"\xc3\xa9", 2}};
            status = callbacks->begin(callbacks->user, &window);
            if (status == LAUNCHER_OK) {
                for (;;) {
                    if (std::atomic_ref(state.applied).load()) window.width_px = 960;
                    LauncherFrameRequest request{};
                    status = callbacks->on_frame(callbacks->user, &input, &window, &request);
                    if (status != LAUNCHER_OK || request.action == LAUNCHER_FRAME_EXIT) break;
                    input.count = 0;
                    input.text = {};
                    const uint64_t now = callbacks->now_ns();
                    if (request.action == LAUNCHER_FRAME_WAIT && request.wake_ns > now) {
                        std::this_thread::sleep_for(std::chrono::nanoseconds(request.wake_ns - now));
                    }
                }
                callbacks->end(callbacks->user);
            }
            done.store(true, std::memory_order_release);
        });
        while (!done.load(std::memory_order_acquire)) {
            if (std::atomic_ref(state.pending).exchange(0)) std::atomic_ref(state.applied).store(1);
            std::this_thread::yield();
        }
        engine.join();
    } catch (...) {
        return LAUNCHER_ERROR;
    }
    return status;
}

static LauncherStatus command(void* opaque, const LauncherWindowCommand* request) {
    auto& state = *static_cast<State*>(opaque);
    if (request->struct_size < sizeof *request || request->kind != LAUNCHER_WINDOW_FULLSCREEN) {
        return LAUNCHER_INVALID;
    }
    return std::atomic_ref(state.pending).exchange(1) ? LAUNCHER_QUEUE_FULL : LAUNCHER_OK;
}

static void close_platform(void*) {
    std::puts("platform: close");
    std::fflush(stdout);
}

static const LauncherPlatform platform = {
    {sizeof platform, LAUNCHER_ABI_VERSION}, open_platform, run_platform, command, close_platform,
};

static b32 init(EngineAPI* api, void*) {
    return api->service_register(api, LAUNCHER_PLATFORM, LAUNCHER_ABI_VERSION,
                                 const_cast<LauncherPlatform*>(&platform));
}

static b32 update(ThreadCtx*, void*, f32) { return 1; }
static void shutdown(void*) {
    std::puts("platform: shutdown");
    std::fflush(stdout);
}

static PluginDesc desc = {
    PLUGIN_API_VERSION, sizeof(PluginDesc), "test-platform", 1, sizeof(State), {},
    init, update, shutdown, nullptr, nullptr,
};

#ifndef TEST_DESC
#define TEST_DESC plugin_get_desc
#endif
PLUGIN_EXPORT PluginDesc* TEST_DESC(void) { return &desc; }
}
