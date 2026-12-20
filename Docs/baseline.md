# Baseline

Phase 0 baseline for the `c-engine` migration. Measurements were taken on the old Anchor launch (`feff3ed`) with an opt-in baseline probe that does not change normal runs: a report path enables a fixed frame count, exit, frame timings, allocations and screenshots. The probe files are `crates/app/src/baseline.rs`, `crates/render/src/frame_time.rs`, `crates/profile/src/lib.rs` (allocator counters) and the `app`/`render` wiring.

## Revisions and environment

| Item | Revision / value |
|---|---|
| Anchor engine | `feff3ed94e18d60aca6acf2c566822e25fec67ba`, branch `new-core`, plus the Phase 0 baseline probe working tree |
| c-engine | `69120b2968757421d2fbdd0496befeac5d9aaa49` (sibling checkout, unchanged) |
| Rust | `rustc 1.100.0 (0ef1bc386 2026-11-09)`, host `x86_64-pc-windows-msvc` |
| Cargo | `cargo 1.100.0 (3acc79c0c 2026-11-05)` |
| Clang | `clang version 23.1.7`, target `x86_64-pc-windows-msvc`, `C:\Program Files\LLVM\bin\clang.exe` (not on `PATH`; `LLVM_BIN` is required by `c-engine`'s build on this machine) |
| OS | Windows 11 IoT Enterprise LTSC, 10.0.26100, 15,930,312 KiB visible memory |
| CPU | AMD Ryzen 5 6600H, 6 cores / 12 logical processors |
| GPU | AMD Radeon(TM) Graphics (integrated), driver 32.0.13046.2004 |
| Display | 1536x960 desktop; captured game window 1550x926 including the window frame |
| Measurement timestamp | 2026-12-20T06:50:15Z (summary written by `tools/baseline/run.ps1`) |

## `anchor` inventory

No separate game project folder is checked into the engine or present in the working workspace at this revision. The project-facing call sites are the scaffold, the `anchor` integration tests and the project docs. The baseline fixtures are generated from the scaffold contract.

| Site | `anchor` items used |
|---|---|
| `crates/app/src/scaffold.rs` (generated project `src/main.rs`) | `anchor::app::run`, `anchor::app::Launch::from_args`, `anchor::game::{Project, Context, TickContext}`, `anchor::scene::{Component, Entity, Registry, Scene, Character}`, `anchor::script::{GameApi, BridgeValue}`, `anchor::profile::{start, ProfiledAllocator}` when the `tracy` feature is on |
| `crates/anchor/tests/component.rs` | `anchor::scene::{Component, ComponentKey, FieldKind, Registry, Scene, register_engine_components}` |
| `Docs/projects.md`, `Docs/scripting/game.md` | `anchor::app::run`, `anchor::scene::{Component, Registry, Scene}`, `anchor::script::GameApi` |
| `crates/app/src/lib.rs` | `app::run` takes `game::Project` and returns a `winit` `EventLoopError` |
| `crates/anchor/src/lib.rs` | re-exports `app`, `game`, `input`, `physics`, `profile`, `render`, `scene`, `scene_macros`, `script`, `window` and `ENGINE_ROOT` |

Third-party types currently reachable through `anchor` and their migration path:

| Current leak | Where | Migration path |
|---|---|---|
| `winit` | `anchor::window::winit`, `app::run` error type | Keep winit as an internal platform backend behind `launcher.platform/v1`; project-facing launch/error types become backend-neutral |
| Vulkan/ash | `anchor::render::ash`; `render::Context::{device, instance, physical_device, graphics_queue, graphics_queue_family, color_format}`; `render::Overlay` raw handles | Move editor/UI GPU access behind the render service (`open/draw_frame`, logical viewport/texture IDs); quarantine or remove raw access from the project SDK |
| oxijolt | `anchor::physics::BodyEntry::body: oxijolt::BodyId`; `physics::Error::{World, Shape, Body, Step, Character}` wrapping `oxijolt::*Error`; `Physics::set_event_settings(oxijolt::EventSettings)` | Replace with neutral setting/error/ID types in the `anchor.physics/v1` contract; keep the Rust facade over the same contract while the C++ backend is added |
| Tracy | `anchor::profile::ProfiledAllocator` and optional `tracy_client` re-exports | Keep as the profiling facade/adapter; add the service-neutral counters/plots needed by the launcher |

The internal `editor` crate uses `render.device()`, `render.instance()` and `render.physical_device()` at `crates/editor/src/lib.rs:187` and `:200-201`; that consumer must move behind the render UI packet/viewport boundary before raw Vulkan methods are removed.

## Baseline projects and scenarios

`tools/baseline/run.ps1` creates two fixture projects from `tools/baseline/template/`, builds one release fixture binary and runs both projects through it. Both use the scaffolded `Project` layer (`Health` component, `play`, `update`, `tick`, `GameApi` bridge), `scripts/game.luau`, `scripts/player.luau`, a camera, a directional light and an environment.

| Scenario | Contents |
|---|---|
| `light` | 6 nodes: ground, player capsule with `Character` and script, one dynamic cube prop, camera, directional light, environment |
| `heavy` | 1093 nodes: ground, player, camera, directional light, environment, 960 static cube props with static bodies and colliders, 128 dynamic cubes in 16 eight-high columns (`gravity_factor: 0.0`, so the reference frame is stationary), all using primitive cube meshes |

Run conditions:

- Fixture binary: `cargo build --release --offline` from the template, no `tracy` feature, global `anchor::profile::CountingAllocator<std::alloc::System>`.
- Launch: `--game --project <project.ron>` with generated `editor.ron`/`engine.ron` defaults (vsync off, MSAA off, bloom on, physics `worker_threads = 1`, scripts enabled, seed `1`, 8 ms script budget, 64 MiB script limit).
- Reporting: 30 warmup frames then 300 recorded frames; `ANCHOR_BASELINE_REPORT` enables the probe, `ANCHOR_BASELINE_WARMUP` and `ANCHOR_BASELINE_FRAMES` set the counts.
- Metrics: `startup_ms` is `app::run` entry to the end of the first presented frame; `frame_ms` is the redraw callback wall time; `cpu_ms` subtracts the render `wait_frame` fence wait from `frame_ms`; `gpu_ms` is a Vulkan timestamp pair around the submitted command buffer read after the next fence wait; allocation events are `alloc + realloc` calls inside the callback; RSS is the peak working set sampled every 20 ms by the script; screenshots are `PrintWindow` captures after 2.5 s of `--game`.

## Measurements

Build sizes:

| Artifact | Bytes | MiB |
|---|---:|---:|
| `target/release/engine.exe` (default features, including Tracy client) | 19,466,240 | 18.56 |
| `target/release/engine.pdb` | 9,908,224 | 9.45 |
| `target/debug/engine.exe` | 58,512,896 | 55.80 |
| Fixture release `anchor-baseline.exe` (no Tracy feature) | 19,257,344 | 18.37 |

Frame, frame-phase, GPU and RSS results over 300 recorded frames:

| Metric | `light` | `heavy` |
|---|---:|---:|
| `startup_ms` | 462.7 | 434.1 |
| `frame_ms` p50 / p95 / p99 / max | 9.956 / 10.657 / 11.193 / 11.533 | 11.281 / 12.092 / 12.672 / 14.394 |
| `cpu_ms` p50 / p95 / p99 / max | 1.231 / 1.610 / 1.785 / 2.036 | 2.013 / 2.526 / 2.917 / 4.047 |
| `gpu_ms` p50 / p95 / p99 / max | 9.312 / 9.620 / 10.202 / 10.424 | 10.215 / 10.988 / 11.775 / 13.458 |
| Peak working set (MiB) | 425.6 | 428.5 |
| Ticks executed in 300 frames | 195 | 222 |
| Wall time of measured process (ms) | 4032.5 | 4415.3 |

Allocation results:

| Metric | `light` | `heavy` |
|---|---:|---:|
| Allocation events (`alloc + realloc`) per frame p50 / p95 / p99 / max | 637 / 639 / 639 / 639 | 647 / 649 / 649 / 649 |
| Recorded-window `alloc` / `realloc` / `dealloc` | 132,852 / 58,200 / 132,770 | 133,153 / 60,900 / 133,396 |
| Process total `alloc` / `realloc` / `dealloc` (includes startup) | 159,969 / 64,521 / 159,799 | 178,918 / 69,981 / 178,748 |

`cargo test -p scene --test alloc -- --nocapture`: 2 passed; typed/dynamic component access performs 0 allocations over 16 warm iterations.

`cargo test -p physics --test alloc -- --nocapture --test-threads=1`: 2 passed; warm `sync` and `write_back` perform 0 allocations over 64 calls each; `step_with` with contact recording on makes 7 backend event allocations over 64 ticks; with contacts off it performs 0 allocations.

Replay and test suite:

| Command | Result |
|---|---|
| `cargo test --workspace` | 409 passed, 0 failed across unit, integration and doc test groups; log `target/baseline/logs/tests-workspace.log` |
| `cargo test -p physics -p game replay -- --nocapture` | 5 physics replay tests and 3 game replay-module tests passed |
| `cargo test -p app workspace::tests::a_legacy_anchor_project_file_with_core_fields_loads` | 1 passed (test added for Phase 0) |
| `cargo test -p app playback::tests` | 2 passed (Play/Stop snapshot tests added for Phase 0) |

Replay scenarios covered by the suite include `replaying_the_same_scene_gives_the_same_state_hash`, `character_replay_is_deterministic`, `contacts_are_identical_across_a_replay`, `body_commands_are_applied_deterministically_across_a_replay`, `a_tick_hook_does_not_change_the_state_hash_of_an_empty_replay`, and `a_ticked_fire_event_replays_identically_at_any_frame_batching`.

## Old data, Play/Stop and render result

Old data support at `feff3ed`:

| Data | Guarantee verified | Test |
|---|---|---|
| Project descriptor | Version 1 loads with defaults for omitted `engine`, `scripts`, `assets`, `start_scene`, `rust` and `game`; legacy `.anchor` file with core fields also loads; other versions and empty script folders are rejected | `workspace::tests::defaults_fill_a_minimal_file`, `a_legacy_anchor_project_file_with_core_fields_loads`, `rejects_other_version`, `rejects_empty_script_folder` |
| `.ron` scenes | Documents without `materials` and environments without `skybox` defaults load; GUID material references and scene material round-trips are preserved | `asset::tests::old_scene_without_materials_parses_and_empty_map_is_omitted`, `environment_skybox_roundtrips_and_old_documents_default`, `missing_path_roundtrips_as_guid`, `document_scene_roundtrip_keeps_material` |
| Cooked scenes | Version 4 blobs still load; current blobs round-trip project components and cook deterministically; schema/version checks stay explicit | `scene::cooked::tests::version_four_files_still_load`, `a_project_component_roundtrips_through_a_blob`, `cooking_is_deterministic` |
| Unknown components | Scene documents keep unregistered component text and write it back on save; project component names round-trip through the registry and cooked blob | `asset::tests`, `scene::values` tests, `scene::cooked::tests` |
| Settings | Editor and engine settings require version 1 and default added sections; missing settings are created by the editor | `editor::settings::tests::roundtrip_and_rejects_other_version`, `editor::engine_settings::tests::roundtrip_and_rejects_other_version` |

Play/Stop behavior pinned by `crates/app/src/playback.rs` tests:

| Transition | Scene/physics action | Rebuild physics |
|---|---|---|
| `Stopped -> Playing` | Snapshot the scene; app clears editor history and console, stops/restarts scripts, runs `project.play` | Yes |
| `Playing <-> Paused` | State changes only; snapshot kept | No |
| `Paused/Playing -> Stopped` | App runs `game.stop` and `project.stop`, restores the snapshot, syncs scripts reset | Yes |
| `reset` | Drops the snapshot without restoring; leaves the scene as edited by the replacement load | No |

The tests verify that an entity spawned and another moved/despawned during Play are removed/restored by Stop, and that Reset discards the snapshot.

Reference render frames are saved next to this file:

| Frame | Size | Bytes | SHA-256 |
|---|---|---:|---|
| [light.png](baseline/light.png) | 1550x926 | 31,695 | `70489a3336b297f2eef489e9814c2602c6243dab3e1a13357e9898790a14ed15` |
| [heavy.png](baseline/heavy.png) | 1550x926 | 80,287 | `fc6ad395ada46a19cdd0d71ba4707d41c2728a5553f388e0b210a06f782a00b6` |

Both hashes repeated identically across consecutive captures on this machine.

## Known old-launch observations

- A fresh project folder without `editor.ron`/`engine.ron` does not activate in `--game` mode because settings creation only runs when the editor UI is present. The baseline script performs a three-frame editor pass on `light` and copies the generated settings to `heavy` before measuring; engine/scene parity remains unaffected.
- `frame_ms` includes the GPU fence wait; `cpu_ms` is reported separately to keep CPU and GPU costs distinguishable. The GPU timestamp belongs to the previously submitted frame.
- The fixture release uses `CountingAllocator` (no Tracy feature) while `engine.exe` release uses the default Tracy allocator; absolute timings are specific to this machine and these conditions.
- Per-frame allocation activity is roughly 640 events per recorded frame on both fixtures, while the fixed tick and allocation tests show zero engine-owned allocations after warmup. The frame-path allocation count is a concrete target for the later streaming/jobs work.

## Reproduce

From the engine repository root in Windows PowerShell:

```powershell
.\tools\baseline\run.ps1 -Warmup 30 -Frames 300
```

The script runs the workspace tests, allocation tests, release/debug engine builds and fixture build, generates projects under `target/baseline/work/`, starts the fixture editor once for default settings, measures both `--game` scenarios, captures screenshots, and writes `target/baseline/summary.json` plus logs under `target/baseline/logs/`. Use `-SkipTests`, `-SkipBuild`, `-SkipScreenshots`, `-OutDir <path>` or different `-Warmup`/`-Frames` values to rerun a subset.

The probe can also be driven directly on any binary that installs `CountingAllocator`:

```powershell
$env:ANCHOR_BASELINE_REPORT = "target\baseline\manual.json"
$env:ANCHOR_BASELINE_WARMUP = "30"
$env:ANCHOR_BASELINE_FRAMES = "300"
target\baseline\cargo-target\release\anchor-baseline.exe --game --project target\baseline\work\light\project.ron
```

It writes `<report>.json` and `<report>.frames.csv` and exits after the requested frames.
