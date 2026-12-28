mod api;
mod audio;
mod bridge;
mod command;
mod host;
mod input;
mod query;

#[cfg(test)]
mod tests;

pub use api::resolve_module;
pub use audio::{AudioCommand, MAX_AUDIO_COMMANDS, MAX_LIVE_SOUNDS, SoundId};
pub use bridge::{BridgeCall, BridgeValue, GameApi};
pub use command::{
    CharacterDescriptor, ColliderDescriptor, Command, LightDescriptor, LightKind, MeshDescriptor,
    RigidBodyDescriptor, SpawnDescriptor, Target, component_id,
};
pub use host::{DEFAULT_ROOT, Error, Frame, GLOBAL_MODULE, Instance, SandboxConfig, ScriptHost};
pub use input::{InputState, KEY_NAMES, MOUSE_NAMES, key_index, mouse_index};
pub use query::Query;
