# Benchmark and metrics

`tools/launcher/benchmark.py` runs reproducible old-host and launcher cases and writes a versioned JSON report (`format_version: 1`). Metrics are opt-in through `--metrics <path>` / `--metrics-warmup <n>`; per-frame metrics are never printed, only written as JSON when the process exits.

## Clock and metric definitions

All timings use `std::time::Instant` (monotonic). Points:

| Metric | Start | End |
|---|---|---|
| `frame_ms` | host frame begin (`entry_frame` after window validation, or old `RedrawRequested` start) | host frame end (after render, messages and input end) |
| `wait_ms` | previous frame end | current frame begin (idle/scheduling gap outside frame work) |
| `cpu_ms` | not a subtraction: sum of explicitly measured phase intervals below | — |
| `gpu_ms` | Vulkan timestamp query for the last submitted frame | valid flag in render result |
| `render.service_ms` | renderer `draw_frame` service call | return of `draw_frame` |
| `render.cpu_ms` | after the explicit GPU-fence wait in `Context::draw` | end of `Context::draw` |
| `render.wait_ms` | start of `wait_frame` | `wait_frame` return |
| `jobs.prep_wait_ms` | start of `launcher.jobs.run_chunks` in `pack_draws` | return of `run_chunks` |
| `phases.*_ms` | around the named runtime/render phase | phase return |

`cpu_ms` sums explicitly measured work phases: scene update, project update, scripts, physics sync/ticks/write-back, post-physics, asset pump, input, editor/scene-model+UI conversion, extract, render CPU after fence wait, and measured host work. `prep_ms`, `render.service_ms`, inter-frame `wait_ms` and GPU fence `render_wait_ms` are reported separately and are not folded into `cpu_ms`. `jobs.prep_wait_ms` is the time inside `run_chunks`.

`wait_ms` measures scheduling outside the frame, so old on-demand and launcher polling cases are compared by reporting `wait_ms`, frame throughput and idle CPU separately rather than comparing only `frame_ms`. Queue-full/fallback fields are per-frame events (`jobs.asset_queue_full_events`, `jobs.asset_unavailable_events`, `jobs.fallback_serial`, `render.prep_fallback`).

## Report contents

The matrix covers light/heavy scenes on the old host (`single_process`) and launcher (`dynamic`, Rust physics plugin), 0/1/2 ticks per frame for headless replay, fixed-dt windowed game traces for the same tick loads, serial/jobs prep, and assets on/off. Headless cases share the same replay files; windowed game/editor cases use the same fixed-dt/frame trace (`replay_id` records the trace), because the current replay entry is headless. Old editor is not treated as functionally identical to the launcher editor before stage 2; editor reports decompose runtime phases, `phases.editor_ms` and presentation phases.

The report records engine and pinned `c-engine` revisions and dirty flags, OS/architecture, compiler versions, GPU/driver, profile, provider, scene, content revision and binary artifact SHA-256 hashes, features, dynamic/static linkage, replay id, launch parameters, warmup count, closure size, per-repeat timings, RSS after warmup, peak RSS, wall time and p50/p95/p99/variance/stddev/CV per metric. All repeats stay in the report; `pooled_by_repeat_p50` records repeat-to-repeat variability.

Lifecycle timings are measured externally from process spawn to the `runtime lifecycle` marker lines: entry initialized, first submitted frame, first presented frame (when presentation exists), and warmup complete. `bytes` and closure include the launch executable plus every required module for the selected profile.

## Allocation scopes

`profile::TrackingAllocator` is installed per Rust plugin when built with `--features alloc-metrics` and reports `alloc_events`, `realloc_events`, `dealloc_events`, requested `alloc_bytes`/`realloc_bytes`/`dealloc_bytes` and `live_bytes` when the plugin shuts down. The benchmark labels each record with plugin name and `scope: module_global_allocator`. A module's counters include code statically linked into that DLL (for example runtime includes its linked rlibs), so per-plugin records are never summed and presented as a process-wide total. `process_wide_total` is `null` with an explicit note because the C launcher does not expose a process-wide allocator event hook; RSS and peak RSS are reported separately. The old-host profiling binary uses the same no-Tracy `alloc-metrics` feature set and reports one `plugin: engine` scope.

## Scheduling limitations

Stage 0 reports fixed-frame throughput, `wait_ms`, frame/CPU time and idle CPU samples for stopped windowed old/launcher editors. Windows public process APIs do not expose idle wakeup counts, so `scheduling.wakeups.value` is `null` with a reason. Input-to-frame latency has no deterministic wall arrival in a headless replay; `scheduling.input_to_frame_latency` is explicitly `null` until the input parity harness in stage 2. Old `Editor`/`Panels` and launcher `ModelPanels` are not treated as functional equivalents until stage 2; launcher editor numbers decompose runtime phases, `phases.editor_ms` (scene model/UI conversion) and presentation phases.

No numeric regression budgets are fixed yet; `Docs/baseline.md` remains the historical old-path reference.
