# Particles

Particles are visual effects plus an optional deterministic CPU simulation for gameplay. Visual effects default to GPU simulation; deterministic effects always run on the CPU in the fixed 64 Hz tick. CPU and GPU particles share one render queue, one sort and one HDR pass.

## Effect format

An effect is a `.particle.ron` file with a stable GUID. `asset::ensure_cooked` validates it, bakes curves to LUTs and writes `cooked/<guid>.ptcl`. Unknown fields and enum variants are parse errors; absolute paths and paths leaving the asset root are rejected; all numbers are checked for finiteness and range.

```ron
(
    version: 1,
    guid: "11111111-1111-4111-8111-111111111111",
    simulation: gpu,
    deterministic: false,
    budget: (priority: 0),
    blend: alpha,
    render: billboard,
    lighting: unlit,
    texture: "textures/smoke.png",
    atlas: (columns: 4, rows: 1, count: 4),
    soft_distance: 0.35,
    collision_layers: [world, prop],
    emitters: [
        (
            name: "smoke",
            max_particles: 1024,
            spawn: (rate: 60.0, bursts: [(time: 0.0, count: 8)], duration: 2.0, loop: true, delay: 0.0),
            shape: (kind: sphere, radius: 0.25, surface: false),
            velocity: (kind: cone, direction: [0, 1, 0], angle_deg: 25.0, speed: [0.6, 1.4]),
            lifetime: (0.8, 1.6),
            size: [(0.0, 0.15), (0.3, 0.45), (1.0, 0.8)],
            color: [(0.0, [0.8, 0.8, 0.8, 1.0]), (1.0, [0.25, 0.25, 0.25, 0.0])],
            rotation: (0.0, 0.0),
            frame: sequence,
            modules: [
                gravity(scale: 0.02),
                drag(linear: 0.4),
                wind(vector: [0.3, 0.0, 0.0]),
                turbulence(strength: 0.2, frequency: 0.8, octaves: 2),
                collision(mode: bounce, restitution: 0.1, friction: 0.5, max_contacts: 2),
                kill_planes([(normal: [0, -1, 0], offset: -1.0)]),
            ],
            events: [],
        ),
    ],
)
```

### Effect fields

| Field | Type | Default | Meaning |
|---|---|---|---|
| `version` | `u32` | `1` | Schema version; must be `1`. |
| `guid` | `string` | required | Effect asset GUID. |
| `simulation` | `gpu` \| `auto` \| `cpu` | `gpu` | Requested backend intent; effective backend is fixed at activation. |
| `deterministic` | `bool` | `false` | Deterministic gameplay simulation; allowed only with `simulation: cpu`. |
| `budget.priority` | `i32` | `0` | Higher priority is admitted first; ties keep stable scene order. |
| `blend` | `alpha` \| `additive` | `alpha` | HDR blend mode. |
| `render` | `billboard` \| `stretch` | `billboard` | Camera-facing or velocity-stretched billboard. |
| `lighting` | `unlit` \| `lit` | `unlit` | Lit reuses scene ambient/directional/cluster lights. |
| `texture` | `string` | required | Relative path to a texture asset. |
| `atlas` | `{ columns, rows, count }` | `1 x 1`, `1` | Regular frame grid; dimensions up to 16, count up to 256. |
| `soft_distance` | `f32` | `0` | Soft depth fade distance in world units; `0` leaves hard depth rejection only. |
| `collision_layers` | list | `[world, prop]` | Scene collision layers sampled by collisions. |
| `emitters` | list | required | 1 to 16 emitters per effect; total `max_particles` is 1 to 65 536. |

Each emitter has `name`, `max_particles`, `spawn`, `shape`, `velocity`, `lifetime`, `size`, `color`, `rotation`, `frame`, `modules` and `events`.

Spawn fields are `rate` (particles/second), `bursts` (up to 8 `(time, count)` entries), `duration` (seconds per emission cycle), `loop` and `delay`. The fractional emission carry is kept per emitter. Shape kinds are `point`, `sphere`, `hemisphere`, `cone` and `box`, with `radius`, `half_extents`, `angle_deg` and `surface`. Velocity kinds are `cone` and `sphere`, with `direction`, `angle_deg`, `speed: [min, max]` and `radial`. Frame modes are `random` and `sequence`.

### Curves and LUT

Size is a scalar curve over normalized age `t = age / lifetime`; color is an RGBA curve stored linear and unpremultiplied. Each curve has 1 to 8 points with strictly increasing time in `0..=1`. At cook time each curve is baked into a 64-sample LUT and both CPU and GPU sample the same LUT with linear interpolation. The instance `tint` multiplies RGB and alpha at render time.

### Modules

| Module | Fields | Meaning |
|---|---|---|
| `gravity` | `scale` | Downward acceleration `9.81 * scale`. |
| `drag` | `linear` | Velocity damping `v /= 1 + linear * dt`. |
| `wind` | `vector` | Constant world acceleration. |
| `turbulence` | `strength`, `frequency`, `octaves` (1..3) | Analytic counter-based noise acceleration. |
| `collision` | `mode` (`bounce`\|`kill`), `restitution`, `friction`, `max_contacts` (1..8) | Analytic scene collider response. |
| `kill_planes` | list of `{ normal, offset }` | Removes particles on the negative side of a plane. |

### Events

`events` accepts `collision` and `death`, only on deterministic effects. They are appended to the per-tick event buffer read by Rust `Project::tick` through `TickContext::particles`; the buffer cap is 256 events per tick and excess events increment a deterministic drop counter. Lua has no access to these events.

## Randomness and seeds

Randomness is counter-based: `hash_u32(seed, emitter_index, serial, property)` depends only on those four values, never on slot allocation order or a mutable RNG stream. CPU and GPU use the same hash. A deterministic instance derives its effective seed from `GameSettings::seed`, stable scene entity order, the component `seed` and the effect GUID.

## Backend selection and budgets

The backend and pool slice are fixed when an instance activates; live particles never migrate between CPU and GPU.

| `simulation` | `deterministic` | Activation rule |
|---|---|---|
| `cpu` | `true` | `CpuDeterministic`; fixed 64 Hz tick, included in replay hash, events allowed. |
| `cpu` | `false` | `CpuVisual`; fixed 64 Hz tick, excluded from replay hash. |
| `gpu` | `false` | `Gpu` when available and a GPU slice fits; CPU-visual fallback when the GPU backend is unavailable and CPU budget fits; otherwise rejected (`budget_exhausted`). |
| `auto` | `false` | `Gpu` when available and working limit is at least 256; otherwise CPU-visual; GPU budget rejection is still an explicit rejection. |

- CPU pool: 16 384 slots. Deterministic instances reserve first in stable order; visual CPU instances and fallbacks share the remainder.
- GPU pool: 262 144 slots on discrete GPUs, 65 536 on integrated GPUs or when settings lower it. Slices round up to 256 slots.
- A rejected GPU instance reports `budget_exhausted`; it is never silently moved to CPU mid-frame.
- Admission order is deterministic first, then descending `budget.priority`, then stable scene order. Live instances are not evicted.

## Simulation and lifecycle

- CPU simulation steps once per fixed 64 Hz tick, with fractional carry and substepping up to 4 steps for collisions/Frame dt. Visual output interpolates previous and current positions by the frame `alpha`.
- GPU simulation advances once per rendered frame by `dt` clamped to `[0, 1/30]`; paused frames use `dt = 0`. It does not enter replay.
- Play resets pools and instances; Stop destroys instances and invalidates script handles; Pause freezes simulation while continuing to draw the last state. Scene change releases all instances.
- Hot reload: saving a `.particle.ron` produces a new cooked effect. New activations use it; active scene instances continue with their old effect and report `restart_play_required` until Play restarts or the emitter is recreated.
- Failed cook/load leaves the emitter inert with a diagnostic status; it never panics or breaks the frame.

## Collisions

CPU and GPU collide particles against analytic scene `Collider` shapes (`plane`, `sphere`, `box`, `capsule`, `cylinder`) on layers selected by `collision_layers`; sensors are ignored. Static planes are tested as half-spaces, other shapes use a uniform spatial grid. `bounce` reflects the normal component with `restitution` and applies tangential `friction`; `kill` removes the particle with a `Contact` death reason. `kill_planes` removes particles beyond a plane. Jolt bodies and meshes are not used in v1.

## Cooked format `.ptcl`

`.ptcl` is a little-endian container with magic `PTCL`, format version `1`, source-document hash (for invalidation), effect GUID and six aligned sections: shared params, emitters, modules, LUTs, atlas frame UVs and texture references. Reading validates file size, alignment, section bounds and POD layout and returns `asset::Error` on malformed input. Source RON is parsed only during cook, never at runtime.

## Limits and diagnostics

- 16 emitters, 64 modules per emitter, 65 536 slots per effect, 16x16 atlas grid, 256 atlas frames, 8 curve points, 8 bursts, 3 turbulence octaves, rotation speed within ±1 000 000.
- 16 384 CPU slots, 262 144 GPU slots; 250 000 live GPU particles targeted at 1080p / 60 fps on a mid-range discrete GPU.
- GPU pool memory is bounded to 64 MiB at the 262 144-slot limit (60.30 MiB accounted); the integrated-GPU default is 65 536 slots (23.55 MiB). CPU simulation memory at 16 384 slots is 1.43 MiB.
- Unsupported features (mesh particles, ribbons/trails, sub-emitters, particle shadows/lights, Jolt collisions, live backend migration) are outside v1.
- Inspector status values: `active`, `paused`, `budget_exhausted`, `unsupported`, `missing_effect`, `restart_play_required`, and `fallback_cpu(reason)`.

### Diagnostics

- Tracy zones: `particles.cpu.tick`, `particles.cpu.pack`, `particles.gpu.sim`, `particles.gpu.expand`, `particles.gpu.sort`, `particles.gpu.render`.
- Tracy plots: `particles.active_instances`, `particles.cpu_slots`, `particles.gpu_slots`, `particles.budget_rejections`, `particles.spawn_drops`, plus `particles.gpu_live` and `particles.gpu_dropped` only while opt-in GPU diagnostics are enabled.
- CPU counters are atomic snapshots on `CpuRuntime`/`ParticleRuntime` (`metrics()`): active instances by backend, reserved CPU/GPU slots, budget rejections and spawn drops.
- GPU counters are read back only when diagnostics are explicitly enabled (`ANCHOR_PARTICLE_DIAGNOSTICS=1` in the app, or `Context::set_particle_diagnostics` + `Context::particle_diagnostics` in tests/tools). The normal frame never reads GPU counters; the extra drop counter pass is gated by a push constant.
- Stats shows the resolved backend status, CPU/GPU pool occupancy and limits, GPU pool memory, active instance breakdown, rejection reasons and cooked format version (`PTCL v1`). The emitter Inspector shows the instance's resolved backend, reserved slot count and status.
- Stage 5 measurements, validation-layer results and the acceptance matrix are in [`particles-acceptance.md`](particles-acceptance.md).

## Editor and scripting

The Assets tab lists `.particle.ron` as **Particles**. **New Particle** creates a valid template with a fresh GUID. Selecting a particle asset opens the effect editor in the preview pane: shared fields, emitter list, modules, curves with mini-graphs, validation/LUT check, particle limit, backend estimate, and a CPU-visual preview with Play/Pause/Restart, camera-facing/stretch switch and atlas grid. **Save and recook** writes the file atomically and hot-reloads the cooked effect.

The `particle_emitter` component is edited by the specialized Inspector panel with effect selection, seed, tint, playing and scale fields, status and pool usage. Dropping a particle asset on an entity assigns its effect; dropping it on the viewport spawns an emitter in front of the camera. Scripts access visual particles through the [`particles`](scripting/particles.md) API.
