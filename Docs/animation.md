# animation

Skeletal animation for the engine: deterministic math, cooked `.rig`/`.anim` formats, fixed-tick runtime, IK, root motion, joint attachments and the skinned render handoff. The Lua surface is documented in [`scripting/animation.md`](scripting/animation.md); this document covers the Rust crate and its integration.

## Crates and dependencies

| Crate | Role |
|---|---|
| `animation` | Leaf crate: `det_math`, SoA4 math, rig, clip, sampler, blending, IK, root motion, events, runtime, RIG1/ANM1 formats and `.rig.ron`/`.anim.ron` documents. Depends only on `glam` (boundary types), `bytemuck`, `serde`/`ron` and `profile`. |
| `scene` | `Animator` and `JointAttachment` components plus serializable document values; no animation calls from `scene`. |
| `asset` | Cooks `.rig.ron`/`.anim.ron` into `cooked/<guid>.rig|anim`, owns glTF import, MSH2 with skin stream and `Document.rigs`/`animations`. |
| `render` | Consumes `animation::SkinMatrix` palettes and bounds; owns GPU skinning in graphics passes and shade compute. Does not sample clips. |
| `game` | `AnimationSync` builds `SceneDescriptor`s from `TickAccess` in `spawn_seq` order, applies queued Lua commands, exposes `AnimationTick`/`AnimationFrame` and `apply_root_motion`. |
| `app` | Owns `animation::Runtime`, loads/cooks animation assets, steps inside `ProjectHook::tick`, falls back to an independent 64 Hz driver when physics is absent, prepares render poses and joint attachments. |
| `editor` | Browser entries, Animator inspector, clip source editor and a separate timeline preview `Runtime`. |

## Fixed tick and frame

1. Frame layer: `Project::update` and scripts queue `AnimationCommand` values. Lua commands are resolved to asset GUIDs, joint indices and clamped options before reaching the runtime.
2. `AnimationSync::sync_scene_and_step` rebuilds descriptors from `scene::TickAccess` (`spawn_seq` order, deterministic entity world matrix from physics or scene), calls `Runtime::sync_scene`, applies queued script commands and calls `Runtime::step_tick`.
3. `Runtime::step_tick` drains runtime commands, advances every active instance by one fixed tick (playback, sampling, events, blend, IK, local-to-model) and stores `prev`/`curr` local poses. `Project::tick` reads the resulting `AnimationTick`: `local_pose`, `local_transform`, `model_matrix`, `joint_world`, events, `finished`, status and root-motion delta.
4. Physics steps and writes poses back. The app calls `Runtime::prepare_render(alpha)` to interpolate `prev`/`curr` into the render pose, build render models and palettes, and computes `SkinFrame` entries and conservative skinned bounds for `render.draw`.
5. `JointAttachment` transforms are presentation-only and updated from the interpolated pose after `prepare_render`; gameplay reads `AnimationTick::joint_world`.

`Runtime::step_tick_with_plan(tick, max_shards, reverse)` and `Runtime::step_tick_with_order(tick, max_shards, order)` shard instance stepping deterministically. The shard order is a seam for a future job system; no threads exist inside the crate.

## Formats and limits

| Format | Summary |
|---|---|
| RIG1 | `cooked/<guid>.rig`; DFS-ordered joints (`parent < index`), rest TRS in SoA4 with identity tail, inverse bind matrices, FNV-1a `rig_hash` over canonical content. |
| ANM1 | `cooked/<guid>.anim`; three key streams (T/R/S) with timepoints in `TIME_HZ = 65 536` units, per-stream snapshot caches, events, optional root-motion track. Keys store 48-bit quaternions and f16 vectors. |
| MSH2 | Mesh version 2 adds a 12-byte `SkinVertex` stream (`joints: [u16; 4]`, `weights: [u8; 4]`, sum 255) after a header carrying `rig_guid`, `rig_hash` and `joint_count`. MSH1 v1 still loads. |
| RON | `.rig.ron` and `.anim.ron` are editable sources; `asset` cooks them with `ensure_cooked` (revision + source/rig hash) and writes atomically. |

| Limit | Value |
|---|---|
| Rig joints | 1024 (cook warns above 256) |
| Clip duration | 3600 s / `u32` units |
| Events per clip | 4096 |
| Cooked clip bytes | 32 MiB |
| Keys per stream / unique times | 524 288 / 65 535 |
| Instance capacity | 4096 |
| Normal / additive layers per instance | 4 / 4 |
| IK goals per instance | 8 |
| Events per tick per instance | 256 |
| Pending runtime commands | 1024 |
| Frame skin palette | 32 768 joints × 128 B = 4 MiB |

Malformed RIG1/ANM1/MSH2/RON inputs return errors through `animation::Error`/`asset::Error`; validators check section bounds, counts, sorting, cross-references, finiteness and canonical tails before constructing runtime data.

## Determinism and testing

Simulation paths avoid platform math (`det_math` provides `sin_cos`, `asin`, `acos`, `safe_rsqrt`), forbid `unsafe`, `HashMap` in ordering and allocations after warmup. Floating-point expressions have a fixed order; scalar and SoA4 paths are bit-identical; comparisons use `f32::to_bits`.

- `crates/animation/tests/phase13.rs` runs the determinism matrix (sampling, blend, IK, CPU skinning, root motion, runtime) across `max_shards = 1, 2, 3, 7` and forward/reverse/shuffled range orders, pins golden FNV-1a hashes, checks zero allocations in `step_tick`/blend/IK/`prepare_render` after warmup, verifies `prepare_render` buffer reuse, and exercises limits/degradation.
- `print_golden_hashes_for_manual_cross_platform_check` is ignored by default and prints the six fixture hashes for manual x64/ARM64 comparison (`cargo test -p animation --test phase13 -- --ignored --nocapture print_golden_hashes`). No CI matrix exists in this repository; a hash mismatch on another platform is a blocking bug, not a tolerance.
- `crates/animation/tests/fuzz_phase13.rs` and `crates/asset/tests/fuzz_phase13.rs` mutate RIG1, ANM1, `.rig.ron`, `.anim.ron` and MSH2 (static and skinned) with a deterministic xorshift generator: exhaustive prefix truncations plus 12 000 mutations per fixture, asserting only `Result` outcomes without panics.
- `Layer` pre-sizes its sampling caches at instance creation, so activating a layer mid-tick does not allocate. `AnimationInstance::retained_bytes()` reports retained buffer bytes for budget checks.
- `Runtime::prepare_render` never changes simulation state or `state_hash`; the hash covers tick, rejections, masks, instances (`InstanceId`, playback, layers, fades, masks, tags, IK goals, events dropped, root delta) and canonicalized `prev`/`curr` poses.

## Profiling

Tracy zones are placed around passes only, never per joint or vertex:

| Zone | Scope |
|---|---|
| `anim.tick` | One runtime tick (commands, instance stepping, metrics). |
| `anim.sample` | Sampling and root-motion extraction for one instance tick. |
| `anim.events` | Event stream collection and merge for one instance tick. |
| `anim.blend` | Block blend pass in `BlendContext::run_block_range`. |
| `anim.ik` | IK constraint loop for one instance tick. |
| `anim.l2m` | One `local_to_model_range` pass. |
| `anim.palette` | Skin palette computation for one instance in `prepare_render`. |
| `anim.prepare_render` | One runtime `prepare_render` call. |

Plots: `anim.active`, `anim.joints_sampled`, `anim.palette_joints`, `anim.crossfades`, `anim.events_emitted`. Zone color is `profile::COLOR_ANIMATION`. Build with `--features tracy` (the root `engine` default enables it) and connect Tracy Profiler 0.15.x.

## Measured budgets

Measured with `cargo test --release -p animation --test phase13` on an AMD Ryzen 5 6600H (12 threads, Windows 11), 64 active instances × 80 joints, two normal layers (one crossfading) + one additive layer + one two-bone IK goal, 200-tick samples after 8 warmup ticks (best of three runs):

| Measurement | Result |
|---|---|
| Tick, 1 shard | ~1.63 ms (16 µs per instance) |
| Tick, 2 / 4 shards | ~1.61 ms (virtual shards, single thread) |
| Tick, 8 shards | 1.63–2.50 ms (scheduling noise on the shared test process) |
| `prepare_render` (interpolation, local-to-model, palette) | ~0.88 ms |
| Instance memory (`retained_bytes`, 80 joints) | 167 992 B (~164 KiB): 8 preallocated layers with sampling caches and poses |
| Frame palette capacity | 4 MiB (32 768 × 128 B) |
| Skin matrix / transform block / event | 128 B / 160 B / 12 B |

The original 0.5 ms target for tick and frame preparation was not reached on this scalar implementation; the measured values above are the current baseline. Memory exceeds the 48 KiB per-instance target because all 4 normal and 4 additive layers preallocate sampling caches and poses so mid-tick commands never allocate. Both gaps are optimization work for after v1, not correctness regressions.

## Acceptance checks

The automated coverage spans the full chain: synthetic glTF import (`asset` gltf tests), cooking/reload and scene persistence (`asset`/`app`), fixed-tick stepping and replay hash independent of frame batching or shard order (`game`/`animation`), root motion + IK + additive/crossfade (`animation`/`game`), Lua play/crossfade/IK and limits (`script`), editor preview scrub and clip source save/hot reload (`editor`/`app`), and skinned visibility/shadow/silhouette compute shading via shared `skin_lib.slang` (`render` shader and GPU tests). Manual external glTF import and visual inspection of shadows/outlines/culling on a real model remain a desktop acceptance checklist item; no external model is checked into the repository.

Verification:

```text
cargo check --workspace
cargo test -p animation -p asset -p render -p game -p app -p script -p editor
```

`render` shader tests need `slangc` in `PATH`; GPU integration tests skip without a Vulkan device.

## Known limits after v1

- No morph targets/blend shapes, animation state-machine assets, retargeting, bone physics, motion matching, animation LOD or clip streaming.
- IK supports two-bone and aim solvers only, up to 8 goals per instance; constraints apply in declaration order.
- Root motion is extracted as a per-tick delta; applying it to entities remains the project's responsibility (`game::apply_root_motion` is the helper).
- Skin palette is capped at 32 768 joints per frame; overflow falls back to bind pose with diagnostics.
- Only one shard is executed at a time; `RangePlan`/shard order APIs are ready for a future job system.
- Scalar per-lane math leaves tick and frame preparation above the original 0.5 ms target; per-instance layer caches exceed the 48 KiB memory guideline.
