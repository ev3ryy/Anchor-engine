use std::fmt;

use crate::{Game, GameSettings, TickContext};

/// One debug line a project draws for the current frame, in world space.
pub type DebugLine = (scene::Vec3, scene::Vec3, [f32; 4]);

/// When a diagnostics snapshot is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticsPhase {
    /// On the fixed-tick boundary after a tick.
    Tick,
    /// On the frame boundary after `post_physics`.
    Frame,
}

/// What a project's diagnostics hook produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateCoverage {
    /// The project has no simulation state beyond the scene and physics.
    NotApplicable,
    /// The hook appended canonical bytes to the output buffer.
    Covered,
}

/// Project-owned state handed to [`Project::write_diagnostics`].
///
/// Diagnostics are read-only and run only when a hash/report is requested, never inside the
/// fixed-tick hot path. `scene` already contains every registered component; the hook exists for
/// project fields, `resources` and bridge state the ECS cannot see.
pub struct DiagnosticsContext<'a> {
    pub phase: DiagnosticsPhase,
    pub frame: u64,
    pub tick: u64,
    pub scene: &'a scene::Scene,
    pub resources: &'a crate::Resources,
}

/// Everything a project may touch during one frame of the engine loop.
///
/// The engine owns the scene, the physics world and the script host; a project reads the scene and
/// queues writes the same way a script does. Deterministic gameplay belongs in [`TickHook`], not
/// here: this runs once per frame with a variable `dt`.
pub struct Context<'a> {
    pub scene: &'a mut scene::Scene,
    pub physics: Option<&'a mut physics::Physics>,
    pub input: &'a input::Input,
    /// Which channels the editor is consuming this frame, so a project reading [`Self::input`]
    /// does not react to keys typed into a UI field or a click adjusting a gizmo.
    pub capture: crate::Capture,
    /// True when the binary runs without the editor UI (`--game`), so the project may look with
    /// the mouse unconditionally and draw no docks. False when an editor owns the window.
    pub game_mode: bool,
    pub scripts: &'a mut Game,
    /// Deterministic project state, shared with the tick phase.
    pub resources: &'a mut crate::Resources,
    /// Bridge calls scripts made last frame, in call order. Empty without a bridge.
    pub calls: &'a [script::BridgeCall],
    /// The physics tick the next step will simulate, from [`physics::Physics::tick`]. `0` when the
    /// app has no physics backend. Frame count lives on [`Game::tick`], not here.
    pub tick: u64,
    /// Weight of the coming tick in `0..1` for this frame, from
    /// [`physics::Physics::interpolation_alpha_after`]. Physics writes body and character poses
    /// blended by the same value after this call, so a camera placed from them should blend by it
    /// too: a camera snapped to the whole tick while its body is drawn between ticks drifts
    /// against the world and stutters.
    pub alpha: f32,
    pub playing: bool,
}

/// A game built on the engine. The binary the project ships implements this and hands itself to
/// `app::run`; the engine never names a concrete project.
///
/// Every method has a default, so an empty project is a valid engine build. Data components live
/// in the scene (the engine's own plus the project's registered ones); resources, systems and
/// per-process state live in the project.
pub trait Project: Sized + 'static {
    /// True only for the engine's content-only [`Empty`] project. A content-only runtime refuses
    /// a `project.ron` that names a Rust package, unless a project-linked runtime supplies `P`.
    #[doc(hidden)]
    const CONTENT_ONLY: bool = false;

    /// Gameplay settings this project starts with. A `project.ron` overrides them.
    fn settings(&self) -> GameSettings {
        GameSettings::default()
    }

    /// Registers the project's component types before the first scene exists. `app::run` calls
    /// this once, process-wide, so the registry's ids are stable for every scene, editor undo
    /// snapshot and cooked load. A project that forgets is still safe: a component registers
    /// itself on first insert, but the id then depends on which type is used first.
    fn register_components(&self, registry: &mut scene::Registry) {
        let _ = registry;
    }

    /// Called once, after the window and renderer exist and before the project's scene loads.
    /// Load project-owned data here; component types come from [`Self::register_components`].
    fn init(&mut self, ctx: &mut Context<'_>) -> Result<(), Error> {
        let _ = ctx;
        Ok(())
    }

    /// Per-frame layer: input-driven state, HUD data, script bridge calls. Runs before scripts.
    fn update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        let _ = (ctx, dt);
    }

    /// Runs after the frame's fixed ticks have been simulated and written back into the scene.
    ///
    /// [`Self::update`] runs before the step, so the poses it can read are a tick or more behind
    /// what this frame draws; a camera or crosshair that follows a simulated body belongs here, so
    /// it is placed from the same interpolated pose the renderer uses. `ctx.alpha` is that pose's
    /// weight between the last two ticks. Keep this to pose placement: gameplay state changes
    /// belong in [`Self::update`] or [`Self::tick`].
    fn post_physics(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx;
    }

    /// Play was pressed: the scene snapshot was taken and scripts are about to start.
    fn play(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx;
    }

    /// Play stopped: scripts are stopped and the scene is about to be restored.
    fn stop(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx;
    }

    /// The Rust → Lua bridge, when the project exposes one.
    fn bridge(&self) -> Option<&dyn script::GameApi> {
        None
    }

    /// Debug lines drawn with the scripts' lines this frame. Runs while playing.
    fn debug_draw(&self, out: &mut Vec<DebugLine>) {
        let _ = out;
    }

    /// Appends canonical bytes for project-owned simulation state to `out`.
    ///
    /// Diagnostics/acceptance only: this is Rust-side and deliberately not exposed to Luau.
    /// Returning `Err(reason)` marks the hash report incomplete instead of silently hashing an
    /// empty section; `NotApplicable` is for content-only projects such as [`Empty`]. The default
    /// is `Err` so a new project cannot claim complete coverage without implementing the hook.
    fn write_diagnostics(
        &self,
        _ctx: &DiagnosticsContext<'_>,
        _out: &mut Vec<u8>,
    ) -> Result<StateCoverage, &'static str> {
        Err("project state diagnostics hook not implemented")
    }

    /// Fixed-tick gameplay: runs at 64 Hz, before the world advances, with its writes applied in
    /// the same tick. This is the only place deterministic logic belongs; `update` is per frame.
    ///
    /// Data components are readable and writable through `ctx.scene`; transforms are read-only
    /// (a moving body's pose comes from `ctx.physics`), a body moves through `ctx.out`, and a
    /// spawn, despawn or reparent goes through `ctx.commands`, which is applied at the end of the
    /// same tick. A character moves by queuing `BodyCommand::CharacterVelocity` in `ctx.out`; with
    /// none it stands still, so movement, gravity and jumping are the project's to compute. The
    /// hook must not allocate.
    fn tick(&mut self, ctx: &mut TickContext<'_>) {
        let _ = ctx;
    }
}

#[derive(Debug)]
pub enum Error {
    Project(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Project(message) => write!(f, "project: {message}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<crate::Error> for Error {
    fn from(err: crate::Error) -> Self {
        Self::Project(err.to_string())
    }
}

/// The engine without a project: an editor that can open a scene and play its scripts.
pub struct Empty;

impl Project for Empty {
    const CONTENT_ONLY: bool = true;

    fn write_diagnostics(
        &self,
        _ctx: &DiagnosticsContext<'_>,
        _out: &mut Vec<u8>,
    ) -> Result<StateCoverage, &'static str> {
        Ok(StateCoverage::NotApplicable)
    }
}

/// Adapts a [`Project`] to [`physics::TickHook`], so `app` can hand it to `physics.advance_with`
/// without `physics` knowing about projects.
pub struct ProjectHook<'a, P: Project> {
    pub project: &'a mut P,
    /// Deterministic project state the tick phase reads and writes; persists across ticks.
    pub resources: &'a mut crate::Resources,
}

impl<P: Project> physics::TickHook for ProjectHook<'_, P> {
    fn tick(
        &mut self,
        sim: &physics::SimView<'_>,
        scene: scene::TickAccess<'_>,
        commands: &mut scene::CommandBuffer,
        out: &mut Vec<physics::BodyCommand>,
    ) {
        let mut ctx = TickContext {
            tick: sim.tick,
            physics: sim.physics,
            scene,
            resources: &mut self.resources,
            commands,
            out,
        };
        self.project.tick(&mut ctx);
    }
}
