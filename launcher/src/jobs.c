#include "host.h"

#include <string.h>

typedef struct ChunkCall {
    LauncherChunkFn callback;
    void* context;
} ChunkCall;

static void run_chunk(ThreadCtx* ctx, void* user, usize begin, usize end) {
    const ChunkCall* call = user;
    /* The core's sequential and queue-full branches may call us outside a job. */
    ++ctx->job_depth;
    call->callback(call->context, begin, end);
    --ctx->job_depth;
}

static LauncherStatus run_chunks(void* state, u64 count, u64 item_size,
                                 LauncherChunkFn callback, void* context) {
    Scope* scope = state;
    if (!scope_on_engine(scope) || !callback || !item_size || count > SIZE_MAX / item_size) {
        return LAUNCHER_INVALID;
    }
    if (!count) return LAUNCHER_OK;
    Host* host = scope->host;
    if (atomic_load_explicit(&host->cancelling, memory_order_acquire)) return LAUNCHER_CANCELLED;
    ChunkCall call = {callback, context};
    if (!host->frame_jobs || count == 1 || count * item_size < 16 * 1024) {
        run_chunk(&host->thread, &call, 0, count);
    } else {
        parallel_for(host->frame_jobs, &host->thread, count, item_size, run_chunk, &call);
    }
    return LAUNCHER_OK;
}

static u32 cancelled(const void* token) {
    const Host* host = token;
    return atomic_load_explicit(&host->cancelling, memory_order_acquire);
}

static void run_background(ThreadCtx* ctx, void* payload) {
    (void)ctx;
    BackgroundSlot* slot;
    memcpy(&slot, payload, sizeof slot);
    slot->status = cancelled(slot->host) ? LAUNCHER_CANCELLED :
        slot->task.run(slot->task.context, cancelled, slot->host);
    atomic_store_explicit(&slot->ready, 1, memory_order_release);
}

static LauncherStatus submit(void* state, const LauncherBackgroundTask* task, u64* out_ticket) {
    Scope* scope = state;
    if (!scope_on_engine(scope) || !task || task->struct_size < sizeof *task || !task->run || !out_ticket) {
        return LAUNCHER_INVALID;
    }
    Host* host = scope->host;
    if (atomic_load_explicit(&host->cancelling, memory_order_acquire)) return LAUNCHER_CANCELLED;
    if (!host->in_frame || !host->background_jobs || host->next_ticket == UINT64_MAX) {
        return LAUNCHER_UNAVAILABLE;
    }
    for (u32 i = 0; i < ARRAY_COUNT(host->background); ++i) {
        BackgroundSlot* slot = &host->background[i];
        if (slot->ticket) continue;
        slot->host = host;
        slot->owner = scope->owner;
        slot->task = *task;
        slot->ticket = host->next_ticket + 1;
        atomic_store_explicit(&slot->ready, 0, memory_order_relaxed);
        if (!job_submit(host->background_jobs, run_background, &slot, sizeof slot, JOB_PRIO_LOW)) {
            slot->ticket = 0;
            return LAUNCHER_QUEUE_FULL;
        }
        *out_ticket = ++host->next_ticket;
        return LAUNCHER_OK;
    }
    return LAUNCHER_QUEUE_FULL;
}

static LauncherStatus poll(void* state, LauncherBackgroundResult* out, u32 capacity, u32* out_count) {
    Scope* scope = state;
    if (!scope_on_engine(scope) || !out_count || (capacity && !out)) return LAUNCHER_INVALID;
    Host* host = scope->host;
    u32 count = 0;
    for (u32 i = 0; i < ARRAY_COUNT(host->background) && count < capacity; ++i) {
        BackgroundSlot* slot = &host->background[i];
        if (!slot->ticket || slot->owner != scope->owner ||
            !atomic_load_explicit(&slot->ready, memory_order_acquire)) continue;
        out[count++] = (LauncherBackgroundResult){.ticket = slot->ticket, .status = slot->status};
        slot->ticket = 0;
    }
    *out_count = count;
    return LAUNCHER_OK;
}

void host_jobs_drain(Host* host, ThreadCtx* ctx) {
    atomic_store_explicit(&host->cancelling, 1, memory_order_release);
    if (host->background_jobs) jobs_wait_idle(host->background_jobs, NULL);
    if (host->frame_jobs) jobs_wait_idle(host->frame_jobs, ctx);
}

const LauncherJobs launcher_jobs = {
    .abi = {sizeof(LauncherJobs), LAUNCHER_ABI_VERSION},
    .run_chunks = run_chunks, .try_submit_background = submit, .poll_background = poll,
};
