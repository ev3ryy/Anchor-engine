//! Everything a game project needs from the engine, behind one dependency.
//!
//! A project's `Cargo.toml` names this crate by path and nothing else; the modules below are the
//! engine crates it may reach. `ENGINE_ROOT` is where the engine's workspace lives, which a
//! scaffolded project uses to write its own manifest.

pub use animation;
pub use app;
pub use asset;
pub use audio;
pub use client;
pub use game;
pub use input;
pub use net;
pub use particles;
pub use physics;
pub use profile;
pub use render;
pub use replication;
pub use scene;
pub use scene_macros;
pub use script;
pub use server;
pub use sim;
pub use ui;
pub use window;

/// The engine workspace root, recorded when the engine was built.
pub const ENGINE_ROOT: &str = env!("ANCHOR_ENGINE_ROOT");
