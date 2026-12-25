# Replay and diagnostics

Stage 0 diagnostics are shared by the old host (`crates/app` replay entry) and the launcher runtime plugin. Both consume the same replay file through `runtime::replay::ReplaySession`, print the same `runtime hash ...` lines, and compute hashes from `runtime::diagnostics`.

## Hash reports

`--state-hash` and replay runs emit one JSON object per line after `runtime hash `:

| Field | Meaning |
|---|---|
| `format_version` | Hash encoding version (`1`). |
| `kind` | `TickStateHash` or `FrameStateHash`. |
| `frame` | Runtime frame counter at the sample point. |
| `tick` | Physics tick counter at the sample point. |
| `value` | FNV-1a 64 over the canonical little-endian encoding. |
| `coverage` | Sections and their claims, including excluded fields and phases. |
| `incomplete_reasons` | Missing or unsupported state; empty means complete for the listed coverage. |

`TickStateHash` is taken after each fixed tick and before interpolated write-back. It covers entities sorted by packed handle, hierarchy, registered components in stable key order with schema versions and canonical field values, exported physics state (tick, settings, sorted bodies with current/previous/target poses and velocity, characters, sorted contacts, queued commands), and `Project::write_diagnostics` bytes. Scene local transforms of physics-owned dynamic bodies and characters are represented by exported physics poses, not by the interpolated scene pose. Lua and frame-phase state are outside the fixed-tick contract.

`FrameStateHash` is taken after `post_physics`. It adds all presented local transforms, playback/script tick/input state, and supported Lua state: global and instance tables, sorted keys, cycle markers and resolved spawn tokens. Lua functions with upvalues and non-data values such as userdata are tagged unsupported and reported in `incomplete_reasons`.

The project hook is Rust-only and not scriptable:

```rust
fn write_diagnostics(
    &self,
    ctx: &game::DiagnosticsContext<'_>,
    out: &mut Vec<u8>,
) -> Result<game::StateCoverage, &'static str> {
    out.extend_from_slice(&self.score.to_le_bytes());
    Ok(game::StateCoverage::Covered)
}
```

Returning `Err(reason)` or leaving the default marks the report incomplete. `game::Empty` returns `NotApplicable`. The hook receives the phase, frame/tick, scene and project `Resources`.

## Replay format

Replay files are versioned RON with `format_version: 1`, `project` (relative to the replay file or absolute), `content_revision`, `seed`, `mode` (`host`, `fixed_tick`, `provider`), `stop` with exactly one of `frames` or `ticks`, and `frames`. Each frame has exact `dt_ns`, ordered input events (`kind`, `device`, `code`, `a`, `b`), optional `focus`, `dropped`, and capture flags. Unknown fields are rejected.

`content_revision` is the 16-hex-digit FNV-1a 64 fingerprint of every regular file under the project root, sorted by forward-slash relative path and length-prefixed, excluding `target/`, `.git/` and the replay file itself. A mismatch rejects the replay before a frame runs.

The file schema reserves `tick_events` and `asset_completions`. This build parses them but refuses non-empty lists explicitly until project tick-event delivery and deterministic asset-completion injection exist; a pressure/performance scenario with background work is not a deterministic replay.

The driver ignores wall clocks and platform input while running: it ingests the recorded input batch, calls `simulate_frame_limited` with the recorded `dt_ns`, samples `TickStateHash` on every tick boundary, samples `FrameStateHash` at the frame boundary, then ends the input frame. It disables the debug hot-reload watcher, verifies the project seed, and rejects a frame that would overshoot an exact tick stop.

## Acceptance suites

`python tools/launcher/replay.py --suite host,tick,provider` runs three separate suites:

| Suite | What it checks |
|---|---|
| `host` | Old host and launcher with the Rust physics path produce identical `runtime hash` lines for the same frame trace and input events. |
| `tick` | Different frame batching produces identical per-tick hash sequences, and an exact tick stop runs no extra tick. |
| `provider` | Repeating one provider (Rust adapter, Rust physics plugin, C++ Jolt plugin) gives identical hashes and reports. Cross-provider bit equality is not required. |

Smoke `--state-hash` checks in `headless.py`, `game.py`, `editor.py` and `physics_cpp.py` remain regression fixtures only; they do not prove complete hash coverage.
