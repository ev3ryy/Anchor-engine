#ifndef LAUNCHER_HOST_H
#define LAUNCHER_HOST_H

#include <stdatomic.h>

#include "core/events.h"
#include "core/profiler.h"
#include "jobs/jobs.h"
#include "launcher.h"
#include "manifest.h"
#include "platform/platform.h"

#define JOBS_BINDING PLUGIN_MAX_SERVICES
#define BACKGROUND_CAPACITY 64

typedef struct Host Host;
typedef struct Scope {
    Host* host;
    Plugin* plugin;
    OwnerId owner;
} Scope;

typedef LauncherStatus (*ModuleBindFn)(void* state, const LauncherContext* context);

typedef struct LoadedModule {
    const PluginDesc* desc;
    Module* image;
    Scope scope;
    ModuleBindFn bind;
} LoadedModule;

typedef struct Role {
    Scope* provider;
    ServiceRef ref;
} Role;

typedef struct BackgroundSlot {
    Host* host;
    OwnerId owner;
    u64 ticket; /* zero is free; only the engine thread reads/writes the ticket */
    LauncherBackgroundTask task;
    LauncherStatus status;
    atomic_bool ready;
} BackgroundSlot;

struct Host {
    Manifest manifest;
    PluginRegistry* registry;
    LoadedModule modules[PLUGIN_MAX_PLUGINS];
    Role roles[PLUGIN_MAX_SERVICES - 1];
    u32 order[PLUGIN_MAX_PLUGINS];
    u32 order_count;
    LauncherBinding entry;
    LauncherBinding platform;
    Events* events;
    Profiler* profiler;
    Jobs* frame_jobs;
    Jobs* background_jobs;
    ThreadCtx thread;
    BackgroundSlot background[BACKGROUND_CAPACITY];
    u64 next_ticket;
    atomic_bool cancelling;
    b32 in_frame;
    b32 started;
    b32 began;
    b32 finished;
    b32 frame_exit;
    u64 frame_index;
    LauncherStatus status;
    int32_t exit_code;
};

static inline b32 scope_on_engine(const Scope* scope) {
    ThreadCtx* ctx = platform_thread_ctx();
    return scope && ctx == &scope->host->thread && ctx->job_depth == 0;
}

extern const LauncherResolver launcher_resolver;
extern const LauncherJobs launcher_jobs;
extern const LauncherPlatform launcher_headless;

b32 modules_load(Host* host, Str manifest_path);
b32 modules_publish(Host* host);
void modules_unload(Host* host);
LauncherStatus host_resolve(const Host* host, LauncherBinding binding, LauncherService* out);
void host_jobs_drain(Host* host, ThreadCtx* ctx);

#ifdef HOST_PLUGINS_STATIC
const PluginDesc* launcher_static_desc(const char* name);
ModuleBindFn launcher_static_bind(const char* name);
#endif

#endif
