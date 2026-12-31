//! Runtime animation clip: three quantized key streams, events, flags and
//! cooked `ANM1` encoding entry points.

use serde::{Deserialize, Serialize};

use crate::error::{ClipError, Error};
use crate::quantization::{Float3Key, QuatKey};
use crate::rig::Rig;
use crate::root_motion::RootMotionTrack;

pub const TIME_HZ: u32 = 65_536;
pub const MAX_TIMEPOINTS: usize = 65_535;
pub const MAX_KEYS_PER_STREAM: usize = 524_288;
pub const MAX_EVENTS: usize = 4096;
pub const MAX_DURATION_SECONDS: f32 = 3600.0;
pub const MAX_DURATION_UNITS: u32 = 3600 * TIME_HZ;
pub const MAX_COOKED_CLIP_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_SNAPSHOT_SECTION_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CLIP_NAME_BYTES: usize = 128;
pub const MAX_EVENT_NAME_BYTES: usize = 128;

pub const TRACK_MASK: u16 = 0x03FF;
pub const STEP_BIT: u16 = 0x8000;
pub const TRACK_RESERVED_MASK: u16 = 0x7C00;
pub const NEXT_NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Looping {
    #[default]
    Once,
    Loop,
    PingPong,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootMotionMode {
    #[default]
    None,
    Extract,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipEvent {
    pub time_units: u32,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    left: Vec<u32>,
    cursor: u32,
}

impl Snapshot {
    pub(crate) fn new(left: Vec<u32>, cursor: u32) -> Self {
        Self { left, cursor }
    }

    pub fn left(&self) -> &[u32] {
        &self.left
    }

    pub fn cursor(&self) -> u32 {
        self.cursor
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamKey<V> {
    time_index: u16,
    track_step: u16,
    next_same_track: u32,
    value: V,
}

impl<V: Copy> StreamKey<V> {
    pub(crate) fn new(time_index: u16, track_step: u16, next_same_track: u32, value: V) -> Self {
        Self {
            time_index,
            track_step,
            next_same_track,
            value,
        }
    }

    pub fn time_index(&self) -> u16 {
        self.time_index
    }

    pub fn track_step(&self) -> u16 {
        self.track_step
    }

    pub fn track(&self) -> u16 {
        self.track_step & TRACK_MASK
    }

    pub fn is_step(&self) -> bool {
        self.track_step & STEP_BIT != 0
    }

    pub fn next_same_track(&self) -> u32 {
        self.next_same_track
    }

    pub fn value(&self) -> V {
        self.value
    }

    pub(crate) fn set_next_same_track(&mut self, next: u32) {
        self.next_same_track = next;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipStream<V> {
    timepoints: Vec<u32>,
    keys: Vec<StreamKey<V>>,
    snapshots: Vec<Snapshot>,
}

impl<V> ClipStream<V> {
    pub(crate) fn from_parts(
        timepoints: Vec<u32>,
        keys: Vec<StreamKey<V>>,
        snapshots: Vec<Snapshot>,
    ) -> Self {
        Self {
            timepoints,
            keys,
            snapshots,
        }
    }

    pub fn timepoints(&self) -> &[u32] {
        &self.timepoints
    }

    pub fn keys(&self) -> &[StreamKey<V>] {
        &self.keys
    }

    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    name: String,
    rig_hash: u64,
    duration_units: u32,
    joint_count: usize,
    looping: Looping,
    additive: bool,
    root_motion: RootMotionMode,
    snapshot_stride_units: u32,
    translation: ClipStream<Float3Key>,
    rotation: ClipStream<QuatKey>,
    scale: ClipStream<Float3Key>,
    events: Vec<ClipEvent>,
    root_motion_track: Option<RootMotionTrack>,
}

impl Clip {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_parts(
        name: String,
        rig_hash: u64,
        duration_units: u32,
        joint_count: usize,
        looping: Looping,
        additive: bool,
        root_motion: RootMotionMode,
        snapshot_stride_units: u32,
        translation: ClipStream<Float3Key>,
        rotation: ClipStream<QuatKey>,
        scale: ClipStream<Float3Key>,
        events: Vec<ClipEvent>,
        root_motion_track: Option<RootMotionTrack>,
    ) -> Self {
        Self {
            name,
            rig_hash,
            duration_units,
            joint_count,
            looping,
            additive,
            root_motion,
            snapshot_stride_units,
            translation,
            rotation,
            scale,
            events,
            root_motion_track,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn rig_hash(&self) -> u64 {
        self.rig_hash
    }

    pub fn duration_units(&self) -> u32 {
        self.duration_units
    }

    pub fn joint_count(&self) -> usize {
        self.joint_count
    }

    pub fn looping(&self) -> Looping {
        self.looping
    }

    pub fn is_additive(&self) -> bool {
        self.additive
    }

    pub fn root_motion(&self) -> RootMotionMode {
        self.root_motion
    }

    pub fn root_motion_track(&self) -> Option<&RootMotionTrack> {
        self.root_motion_track.as_ref()
    }

    pub fn snapshot_stride_units(&self) -> u32 {
        self.snapshot_stride_units
    }

    pub fn translation(&self) -> &ClipStream<Float3Key> {
        &self.translation
    }

    pub fn rotation(&self) -> &ClipStream<QuatKey> {
        &self.rotation
    }

    pub fn scale(&self) -> &ClipStream<Float3Key> {
        &self.scale
    }

    pub fn events(&self) -> &[ClipEvent] {
        &self.events
    }

    pub fn check_rig(&self, rig: &Rig) -> Result<(), Error> {
        if rig.joint_count() != self.joint_count {
            return Err(ClipError::JointCountMismatch {
                clip: self.joint_count,
                rig: rig.joint_count(),
            }
            .into());
        }
        if rig.rig_hash() != self.rig_hash {
            return Err(ClipError::RigHashMismatch {
                stored: self.rig_hash,
                expected: rig.rig_hash(),
            }
            .into());
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        crate::format::clip::encode_anm(self)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        crate::format::clip::decode_anm(bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipWarning {
    LargeRotationGap {
        joint: usize,
        joint_name: String,
        left_time_units: u32,
        right_time_units: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct CookedClip {
    pub clip: Clip,
    pub warnings: Vec<ClipWarning>,
}
