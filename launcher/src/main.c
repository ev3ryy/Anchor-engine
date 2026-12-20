#include "host.h"
#include "anchor.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct LockedAllocator {
    Allocator backing;
    atomic_flag lock;
} LockedAllocator;

static void* locked_alloc(void* user, void* ptr, usize old_size, usize new_size, usize align) {
    LockedAllocator* allocator = user;
    /* EngineAPI submits on the engine thread, then frees its record on a worker. */
    while (atomic_flag_test_and_set_explicit(&allocator->lock, memory_order_acquire)) platform_yield();
    void* result = allocator->backing.fn(allocator->backing.ctx, ptr, old_size, new_size, align);
    atomic_flag_clear_explicit(&allocator->lock, memory_order_release);
    return result;
}

static void* manifest_alloc(void* user, void* ptr, usize old_size, usize new_size, usize align) {
    (void)user;
    (void)old_size;
    (void)align;
    if (!new_size) {
        free(ptr);
        return NULL;
    }
    return new_size <= 64 * 1024 + 1 ? realloc(ptr, new_size) : NULL;
}

static void plugin_log(u32 level, const char* channel, const char* text, void* user) {
    (void)user;
    if (level >= PLUGIN_LOG_WARN) fprintf(stderr, "%s: %s\n", channel, text);
}

static LauncherStatus failure(Host* host, const char* phase, LauncherStatus status) {
    if (host->status == LAUNCHER_OK) {
        fprintf(stderr, "launcher: %s failed (status %d)\n", phase, status);
        host->status = status;
    }
    return status;
}

static LauncherString launch_args(const Host* host) {
    Str args = host->manifest.args;
    return (LauncherString){args.ptr, args.len};
}

static u64 now_ns(void) { return platform_time_ns(); }

static void detach_engine(Host* host) {
    events_detach(host->events, &host->thread);
    prof_detach(host->profiler, &host->thread);
    platform_thread_ctx_set(NULL);
}

static b32 valid_window(const LauncherWindow* window) {
    return window && window->struct_size >= sizeof *window;
}

static LauncherStatus begin_engine(void* user, const LauncherWindow* window) {
    Host* host = user;
    if (host->began || !valid_window(window)) return failure(host, "platform begin", LAUNCHER_INVALID);
    host->began = 1;
    platform_thread_ctx_set(&host->thread);
    if (!events_attach_main(host->events, &host->thread) || !prof_attach(host->profiler, &host->thread)) {
        detach_engine(host);
        return failure(host, "engine thread attach", LAUNCHER_ERROR);
    }

    LauncherService service;
    LauncherStatus status = host_resolve(host, host->entry, &service);
    if (status == LAUNCHER_OK) {
        const LauncherEntry* entry = service.ops;
        const LauncherContext context = {
            .struct_size = sizeof context, .args = launch_args(host), .initial_window = window,
            .services = &launcher_resolver, .scope = service.scope,
        };
        status = entry->start(service.state, &context);
    }
    if (status != LAUNCHER_OK) {
        host_jobs_drain(host, &host->thread);
        event_flush(host->events);
        detach_engine(host);
        return failure(host, "entry start", status);
    }
    host->started = 1;
    return LAUNCHER_OK;
}

static LauncherStatus run_frame(void* user, const LauncherInput* input, const LauncherWindow* window,
                                LauncherFrameRequest* out) {
    Host* host = user;
    if (!host->started || host->frame_exit || host->status != LAUNCHER_OK ||
        platform_thread_ctx() != &host->thread || !out || !valid_window(window) ||
        !input || input->struct_size < sizeof *input || (input->count && !input->events) ||
        (input->text.len && !input->text.data) || input->text.len > INT32_MAX) {
        return failure(host, "platform frame", LAUNCHER_INVALID);
    }
    LauncherService service;
    LauncherStatus status = host_resolve(host, host->entry, &service);
    if (status != LAUNCHER_OK) return failure(host, "entry resolve", status);
    event_flush(host->events);
    const LauncherEntry* entry = service.ops;
    const LauncherFrameInput frame = {
        .struct_size = sizeof frame, .now_ns = now_ns(), .frame_index = host->frame_index++,
        .input = input, .window = window,
    };
    *out = (LauncherFrameRequest){.struct_size = sizeof *out, .action = LAUNCHER_FRAME_NEXT};
    host->in_frame = 1;
    status = entry->frame(service.state, &frame, out);
    host->in_frame = 0;
    u32 profile_frame = (u32)host->frame_index;
    if (profile_frame) prof_collect(host->profiler, profile_frame);
    frame_reset(&host->thread.frame);
    if (status != LAUNCHER_OK) return failure(host, "entry frame", status);
    if (out->struct_size != sizeof *out || out->action > LAUNCHER_FRAME_EXIT) {
        return failure(host, "entry frame request", LAUNCHER_INVALID);
    }
    if (out->action == LAUNCHER_FRAME_EXIT) {
        host->frame_exit = 1;
        host->exit_code = out->exit_code;
    }
    return LAUNCHER_OK;
}

static void end_engine(void* user) {
    Host* host = user;
    if (!host->started || platform_thread_ctx() != &host->thread) {
        failure(host, "platform end", LAUNCHER_INVALID);
        return;
    }
    host_jobs_drain(host, &host->thread);
    LauncherService service;
    if (host_resolve(host, host->entry, &service) == LAUNCHER_OK) {
        const LauncherEntry* entry = service.ops;
        entry->stop(service.state);
    } else {
        failure(host, "entry stop", LAUNCHER_UNAVAILABLE);
    }
    event_flush(host->events);
    detach_engine(host);
    host->started = 0;
    host->finished = 1;
}

static b32 init_jobs(Host* host, Allocator* allocator) {
    u32 physical = platform_cpu_info().physical;
    u32 budget = physical > 1 ? physical - 1 : 0;
    u32 background = host->manifest.background_workers;
    if (background > budget) background = budget ? budget : 1;
    u32 frame = budget > background ? budget - background : 0;
    if (frame > JOBS_MAX_WORKERS) frame = JOBS_MAX_WORKERS;
    JobsConfig config = jobs_config_default();
    config.io_workers = 0;
    if (frame) {
        config.workers = frame;
        host->frame_jobs = jobs_init(allocator, &config);
        if (!host->frame_jobs) return 0;
    }
    if (background) {
        config.workers = background;
        host->background_jobs = jobs_init(allocator, &config);
        if (!host->background_jobs) return 0;
    }
    return 1;
}

static void run_platform(Host* host) {
    LauncherService service = {.ops = &launcher_headless};
    if (host->platform && host_resolve(host, host->platform, &service) != LAUNCHER_OK) {
        failure(host, "platform resolve", LAUNCHER_UNAVAILABLE);
        return;
    }
    const LauncherPlatform* platform = service.ops;
    LauncherStatus status = platform->open(service.state, launch_args(host));
    if (status != LAUNCHER_OK) {
        failure(host, "platform open", status);
        return;
    }
    const LauncherPlatformRun callbacks = {
        .struct_size = sizeof callbacks, .user = host, .now_ns = now_ns, .begin = begin_engine,
        .on_frame = run_frame, .end = end_engine,
    };
    status = platform->run(service.state, &callbacks);
    if (status != LAUNCHER_OK) failure(host, "platform run", status);
    if (host->status == LAUNCHER_OK && !host->finished) failure(host, "platform lifecycle", LAUNCHER_INVALID);
    platform->close(service.state);
}

static int launch(Str path) {
    Host host = {0};
    atomic_init(&host.cancelling, 0);
    for (u32 i = 0; i < ARRAY_COUNT(host.background); ++i) atomic_init(&host.background[i].ready, 0);
    Allocator file_allocator = {.fn = manifest_alloc};
    Span file = {0};
    if (!platform_fs_read_all(path, &file_allocator, &file)) {
        fprintf(stderr, "launcher: cannot read manifest '%.*s' (limit: 64 KiB)\n", (int)path.len, path.ptr);
        return 1;
    }
    int result = 1;
    if (!manifest_parse(path, file, &host.manifest)) goto free_manifest;
    if (!thread_ctx_init(&host.thread, 0, 256 * 1024, 64 * 1024)) {
        fputs("launcher: thread context initialization failed\n", stderr);
        goto free_manifest;
    }
    AllocVmStats stats;
    LockedAllocator lock = {.backing = alloc_vm_create(&stats), .lock = ATOMIC_FLAG_INIT};
    Allocator plugin_alloc = {locked_alloc, &lock};
    platform_thread_ctx_set(&host.thread);
    host.events = events_init(&plugin_alloc, NULL);
    host.profiler = prof_init(&plugin_alloc, NULL);
    if (!host.events || !host.profiler || !init_jobs(&host, &plugin_alloc)) {
        failure(&host, "core initialization", LAUNCHER_ERROR);
        goto cleanup;
    }
    const PluginConfig config = {.alloc = &plugin_alloc, .events = host.events, .jobs = host.frame_jobs,
                                 .profiler = host.profiler, .log = plugin_log};
    host.registry = plugin_registry_create(&config);
    if (!host.registry || !modules_load(&host, path) || !modules_publish(&host)) {
        failure(&host, "plugin startup", LAUNCHER_ERROR);
        goto cleanup;
    }
    platform_thread_ctx_set(NULL);
    run_platform(&host);

cleanup:
    platform_thread_ctx_set(&host.thread);
    if (host.started) end_engine(&host);
    host_jobs_drain(&host, &host.thread);
    modules_unload(&host);
    plugin_registry_destroy(host.registry);
    jobs_shutdown(host.background_jobs);
    jobs_shutdown(host.frame_jobs);
    if (host.profiler) prof_shutdown(host.profiler);
    if (host.events) events_shutdown(host.events);
    platform_thread_ctx_set(NULL);
    thread_ctx_destroy(&host.thread);
    if (stats.allocs != stats.frees) {
        fprintf(stderr, "launcher: core allocation balance failed (%zu allocs, %zu frees)\n",
                (size_t)stats.allocs, (size_t)stats.frees);
        if (host.status == LAUNCHER_OK) host.status = LAUNCHER_ERROR;
    }
    result = host.status == LAUNCHER_OK ? host.exit_code : 1;
free_manifest:
    free(file.ptr);
    return result;
}

int main(int argc, char** argv) {
    if (argc != 2) {
        fputs("usage: launcher MANIFEST\n", stderr);
        return 1;
    }
    if (!platform_init()) {
        fputs("launcher: platform initialization failed\n", stderr);
        return 1;
    }
    int code = launch((Str){argv[1], strlen(argv[1])});
    platform_shutdown();
    return code;
}
