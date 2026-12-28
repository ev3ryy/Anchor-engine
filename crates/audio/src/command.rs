use std::sync::Arc;

use scene::{AudioBus, Vec3};

use crate::MAX_VOLUME;
use crate::clip::{Clip, ClipId, ClipMeta};
use crate::resample::{MAX_PITCH, MIN_PITCH};
use crate::spatial::SpatialParams;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VoiceId {
    pub(crate) index: u32,
    pub(crate) generation: u32,
}

impl VoiceId {
    pub(crate) const INERT: Self = Self {
        index: u32::MAX,
        generation: 0,
    };

    pub(crate) fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    pub fn index(self) -> u32 {
        self.index
    }

    pub fn generation(self) -> u32 {
        self.generation
    }

    pub fn is_inert(self) -> bool {
        self.index == Self::INERT.index && self.generation == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopMode {
    None,
    Whole,
    Markers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceGroup {
    Game,
    Preview,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceParams {
    pub bus: AudioBus,
    pub volume: f32,
    pub pitch: f32,
    pub loop_mode: LoopMode,
    pub spatial: SpatialParams,
    pub position: Vec3,
    pub priority: u32,
    pub group: VoiceGroup,
}

impl Default for VoiceParams {
    fn default() -> Self {
        Self {
            bus: AudioBus::Sfx,
            volume: 1.0,
            pitch: 1.0,
            loop_mode: LoopMode::None,
            spatial: SpatialParams::default(),
            position: Vec3::ZERO,
            priority: 0,
            group: VoiceGroup::Game,
        }
    }
}

impl VoiceParams {
    pub(crate) fn sanitized(self) -> Self {
        let volume = if self.volume.is_finite() {
            self.volume.clamp(0.0, MAX_VOLUME)
        } else {
            0.0
        };
        let pitch = if self.pitch.is_finite() {
            self.pitch.clamp(MIN_PITCH, MAX_PITCH)
        } else {
            1.0
        };
        let position = if self.position.is_finite() {
            self.position
        } else {
            Vec3::ZERO
        };
        Self {
            bus: self.bus,
            volume,
            pitch,
            loop_mode: self.loop_mode,
            spatial: self.spatial.sanitized(),
            position,
            priority: self.priority,
            group: self.group,
        }
    }
}

pub(crate) enum ClipUploadData {
    Resident(Arc<Clip>),
    Stream(ClipMeta),
}

pub(crate) struct ClipUpload {
    pub clip: ClipId,
    pub data: ClipUploadData,
}

pub(crate) struct RetiredClip {
    pub clip: ClipId,
    pub data: Option<Arc<Clip>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Command {
    Play {
        voice: VoiceId,
        clip: ClipId,
        params: VoiceParams,
        start_cursor: u64,
    },
    PlayStream {
        voice: VoiceId,
        clip: ClipId,
        slot: u32,
        generation: u32,
        start_source: u32,
        params: VoiceParams,
    },
    Seek {
        voice: VoiceId,
        frame: u32,
    },
    StreamSeek {
        voice: VoiceId,
        slot: u32,
        generation: u32,
        start_source: u32,
    },
    Stop {
        voice: VoiceId,
    },
    StopGroup {
        group: Option<VoiceGroup>,
    },
    SetVolume {
        voice: VoiceId,
        volume: f32,
    },
    SetPitch {
        voice: VoiceId,
        pitch: f32,
    },
    SetBus {
        voice: VoiceId,
        bus: AudioBus,
    },
    SetLoopMode {
        voice: VoiceId,
        loop_mode: LoopMode,
    },
    SetPosition {
        voice: VoiceId,
        position: Vec3,
    },
    SetSpatial {
        voice: VoiceId,
        spatial: SpatialParams,
    },
    SetBusVolume {
        bus: AudioBus,
        volume: f32,
    },
    SetBusMute {
        bus: AudioBus,
        mute: bool,
    },
    SetListener {
        position: Vec3,
        forward: Vec3,
        up: Vec3,
    },
    PauseGame {
        paused: bool,
    },
    RemoveClip {
        clip: ClipId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    VoiceStarted { voice: VoiceId },
    VoiceEnded { voice: VoiceId },
    StreamError { clip: ClipId, voice: VoiceId },
}
