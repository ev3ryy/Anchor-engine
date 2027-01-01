mod animation;
mod api;
mod audio;
mod bridge;
mod command;
mod host;
mod input;
mod particles;
mod query;
mod ui;

#[cfg(test)]
mod tests;

pub use animation::{
    AnimationCatalog, AnimationCommand, AnimationIkGoal, AnimationLayerId,
    MAX_ANIMATION_COMMANDS, MAX_ANIMATION_SPEED, MAX_FADE_SECONDS, MAX_LAYER_WEIGHT,
    MAX_LIVE_ANIMATION_LAYERS, MAX_TWIST,
};
pub use api::resolve_module;
pub use audio::{AudioCommand, MAX_AUDIO_COMMANDS, MAX_LIVE_SOUNDS, SoundId};
pub use bridge::{BridgeCall, BridgeValue, GameApi};
pub use command::{
    CharacterDescriptor, ColliderDescriptor, Command, LightDescriptor, LightKind, MeshDescriptor,
    PrefabSpawnDescriptor,
    RigidBodyDescriptor, SpawnDescriptor, Target, component_id,
};
pub use host::{DEFAULT_ROOT, Error, Frame, GLOBAL_MODULE, Instance, SandboxConfig, ScriptHost};
pub use input::{InputState, KEY_NAMES, MOUSE_NAMES, key_index, mouse_index};
pub use particles::{
    MAX_LIVE_PARTICLE_EFFECTS, MAX_PARTICLE_COMMANDS, MAX_RATE_SCALE, MAX_SIZE_SCALE,
    MAX_TIME_SCALE, ParticleCommand, ParticleEffectId,
};
pub use query::Query;
pub use ui::{
    hash_ui_id, hash_ui_id_with, UiAlign, UiCommand, UiCommandFrame, UiId, UiOutline, UiPointerMode,
    UiSnapshot, UiText, UiTextShadow, UiWeight, UiWidgetFlags, UiWidgetSnapshot,
    UiWorldMarkerOptions, MAX_HUD_IMAGES, MAX_UI_COMMANDS, MAX_UI_STRING_BYTES, MAX_UI_TEXT_BYTES,
    UI_HASH_OFFSET, UI_HASH_PRIME,
};
