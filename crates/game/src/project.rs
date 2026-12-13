use std::fmt;

use scene::{Entity, Scene};

use crate::{Game, GameSettings};

/// One debug line a project draws for the current frame, in world space.
pub type DebugLine = (scene::Vec3, scene::Vec3, [f32; 4]);

/// Everything a project may touch during one frame of the engine loop.
///
/// The engine owns the scene, the physics world and the script host; a project reads the scene and
/// queues writes the same way a script does. Deterministic gameplay belongs in [`TickHook`], not
/// here: this runs once per frame with a variable `dt`.
pub struct Context<'a> {
    pub scene: &'a mut Scene,
    pub physics: Option<&'a mut physics::Physics>,
    pub input: &'a input::Input,
    pub scripts: &'a mut Game,
    /// Bridge calls scripts made last frame, in call order. Empty without a bridge.
    pub calls: &'a [script::BridgeCall],
    /// The physics tick the next step will simulate, from [`physics::Physics::tick`]. `0` when the
    /// app has no physics backend. Frame count lives on [`Game::tick`], not here.
    pub tick: u64,
    pub playing: bool,
}

/// A game built on the engine. The binary the project ships implements this and hands itself to
/// `app::run`; the engine never names a concrete project.
///
/// Every method has a default, so an empty project is a valid engine build. Gameplay state lives
/// in the project, not in the scene: the scene holds what the editor and the renderer need.
pub trait Project: Sized + 'static {
    /// Gameplay settings this project starts with. A `project.ron` overrides them.
    fn settings(&self) -> GameSettings {
        GameSettings::default()
    }

    /// Called once, after the window and renderer exist and before the project's scene loads.
    /// Register project components and load project-owned data here.
    fn init(&mut self, ctx: &mut Context<'_>) -> Result<(), Error> {
        let _ = ctx;
        Ok(())
    }

    /// Per-frame layer: input-driven state, HUD data, script bridge calls. Runs before scripts.
    fn update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        let _ = (ctx, dt);
    }

    /// Play was pressed: the scene snapshot was taken and scripts are about to start.
    fn play(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx;
    }

    /// Play stopped: scripts are stopped and the scene is about to be restored.
    fn stop(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx;
    }

    /// Entity local input drives. `None` leaves every character idle.
    fn local_player(&self, scene: &Scene) -> Option<Entity> {
        crate::first_character(scene)
    }

    /// Key bindings and look sensitivity for the local player's [`physics::UserCmd`].
    fn bindings(&self) -> Bindings {
        Bindings::default()
    }

    /// The Rust → Lua bridge, when the project exposes one.
    fn bridge(&self) -> Option<&dyn script::GameApi> {
        None
    }

    /// Debug lines drawn with the scripts' lines this frame. Runs while playing.
    fn debug_draw(&self, out: &mut Vec<DebugLine>) {
        let _ = out;
    }

    /// Fixed-tick gameplay: runs at 64 Hz, before the world advances, with its body writes applied
    /// in the same tick. This is the only place deterministic logic belongs; `update` is per frame.
    ///
    /// `sim.scene` is the frame's snapshot, so read moving bodies through `sim.physics`.
    fn tick(&mut self, sim: &physics::SimView<'_>, out: &mut Vec<physics::BodyCommand>) {
        let _ = (sim, out);
    }
}

/// Which keys drive the local character. Defaults match the engine's built-in controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bindings {
    pub forward: input::Key,
    pub back: input::Key,
    pub left: input::Key,
    pub right: input::Key,
    pub jump: input::Key,
    pub sprint: input::Key,
    /// Radians of view per mouse pixel.
    pub look_sensitivity: f32,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            forward: input::Key::W,
            back: input::Key::S,
            left: input::Key::A,
            right: input::Key::D,
            jump: input::Key::Space,
            sprint: input::Key::ShiftLeft,
            look_sensitivity: crate::LOOK_SENSITIVITY,
        }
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

impl Project for Empty {}

/// Adapts a [`Project`] to [`physics::TickHook`], so `app` can hand it to `physics.advance_with`
/// without `physics` knowing about projects.
pub struct ProjectHook<'a, P: Project> {
    pub project: &'a mut P,
}

impl<P: Project> physics::TickHook for ProjectHook<'_, P> {
    fn tick(&mut self, sim: &physics::SimView<'_>, out: &mut Vec<physics::BodyCommand>) {
        self.project.tick(sim, out);
    }
}
