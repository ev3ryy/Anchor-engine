//! Headless deterministic simulation: exact fixed tick, shared phases, resources and the
//! contracts a project implements once for both server and client.
//!
//! `sim` never depends on scripting, audio, UI, rendering or windowing. It sits directly on
//! `scene`, `physics`, the headless parts of `animation`/`particles` and `profile`.

mod animation;
mod combat;
mod hash;
mod input;
mod lag;
mod movement;
mod net;
mod particles;
mod resources;
mod root_motion;
mod schedule;
mod simulation;
mod world;

pub use animation::{
    AnimationCommand, AnimationFrame, AnimationIkGoal, AnimationSync, AnimationTick,
    TickAnimationEvent,
};
pub use combat::{
    ActionClock, BlockReason, HitResult, HitShape, Hitbox, HitscanRequest, LagCompMode,
    ShotOutcome,
};
pub use hash::{StateHasher, scene_hash, state_hash};
pub use input::{
    BUTTON_CROUCH, BUTTON_FIRE, BUTTON_INTERACT, BUTTON_JUMP, BUTTON_RELOAD, BUTTON_SPRINT,
    BUTTON_USE, DEFAULT_MAX_INPUT_AHEAD, DEFAULT_MAX_INPUT_PENDING, DEFAULT_MISSING_WAIT_TICKS,
    InputAccept, InputError, InputPacket, InputQueue, MAX_COMMANDS_PER_PACKET, UserCmd, ViewTime,
    encode_input_packet,
};
pub use lag::{LagConfig, LagHistory, LagMetrics};
pub use movement::{
    MovementConfig, MovementInput, MovementSimulation, movement_system,
};
pub use net::{Epoch, NetId, NetIds, NetState};
pub use particles::{ParticleRuntime, ParticleTick};
pub use resources::{Resources, Rng};
pub use root_motion::{RootMotionApplied, apply_root_motion, character_root_motion_velocity};
pub use schedule::{Schedule, SystemContext, TickContext, TickPhase};
pub use simulation::{ServerGame, Simulation, TickBoundary};
pub use world::{Error, SimWorld, register};
