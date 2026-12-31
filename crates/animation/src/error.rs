use std::fmt;

use crate::rig::MAX_JOINTS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RigError {
    Empty,
    MultipleRoots,
    TooManyJoints,
    Cycle,
    DuplicateName(String),
    MissingParent(String),
    InvalidName(String),
    InvalidGuid(String),
    InvalidVersion(u32),
    NonFinite(String),
    InvalidRotation(String),
    DegenerateBind(usize),
    BindMismatch(usize),
    HashMismatch { stored: u64, computed: u64 },
    Parse(String),
    Format(String),
    InvalidInput(String),
}

impl fmt::Display for RigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "rig has no joints"),
            Self::MultipleRoots => write!(f, "rig must have exactly one root joint"),
            Self::TooManyJoints => write!(f, "rig has more than {MAX_JOINTS} joints"),
            Self::Cycle => write!(
                f,
                "rig joint hierarchy contains a cycle or unreachable joint"
            ),
            Self::DuplicateName(name) => write!(f, "duplicate joint name {name:?}"),
            Self::MissingParent(name) => write!(f, "missing parent joint {name:?}"),
            Self::InvalidName(reason) => write!(f, "invalid joint name: {reason}"),
            Self::InvalidGuid(guid) => write!(f, "invalid rig guid {guid:?}"),
            Self::InvalidVersion(version) => {
                write!(f, "unsupported rig document version {version}")
            }
            Self::NonFinite(field) => write!(f, "non-finite value in {field}"),
            Self::InvalidRotation(field) => write!(f, "invalid rotation quaternion in {field}"),
            Self::DegenerateBind(joint) => {
                write!(f, "joint {joint} has a degenerate bind matrix")
            }
            Self::BindMismatch(joint) => {
                write!(f, "joint {joint} inverse bind does not match the rest pose")
            }
            Self::HashMismatch { stored, computed } => write!(
                f,
                "stored rig hash {stored:#018x} does not match content hash {computed:#018x}"
            ),
            Self::Parse(message) => write!(f, "parse rig document: {message}"),
            Self::Format(message) => write!(f, "rig format: {message}"),
            Self::InvalidInput(message) => write!(f, "invalid rig input: {message}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipError {
    Parse(String),
    Format(String),
    InvalidGuid(String),
    InvalidVersion(u32),
    InvalidName(String),
    InvalidDuration(String),
    InvalidInput(String),
    InvalidTrack(String),
    InvalidKey(String),
    InvalidEvent { index: usize, reason: String },
    TooManyKeys(String),
    TooManyEvents,
    TooLarge(usize),
    Quantization(String),
    F16Overflow(String),
    RigHashMismatch { stored: u64, expected: u64 },
    JointCountMismatch { clip: usize, rig: usize },
    InvalidStream { stream: &'static str, reason: String },
    InvalidSnapshot { stream: &'static str, index: usize, reason: String },
    InvalidTime { time: u32, duration: u32 },
}

impl fmt::Display for ClipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(message) => write!(f, "parse clip document: {message}"),
            Self::Format(message) => write!(f, "clip format: {message}"),
            Self::InvalidGuid(guid) => write!(f, "invalid clip guid {guid:?}"),
            Self::InvalidVersion(version) => {
                write!(f, "unsupported clip document version {version}")
            }
            Self::InvalidName(name) => write!(f, "invalid clip name: {name}"),
            Self::InvalidDuration(message) => write!(f, "invalid clip duration: {message}"),
            Self::InvalidInput(message) => write!(f, "invalid clip input: {message}"),
            Self::InvalidTrack(message) => write!(f, "invalid clip track: {message}"),
            Self::InvalidKey(message) => write!(f, "invalid clip key: {message}"),
            Self::InvalidEvent { index, reason } => {
                write!(f, "invalid clip event {index}: {reason}")
            }
            Self::TooManyKeys(message) => write!(f, "too many clip keys: {message}"),
            Self::TooManyEvents => write!(f, "clip has too many events"),
            Self::TooLarge(size) => write!(f, "cooked clip is {size} bytes, exceeds the limit"),
            Self::Quantization(message) => write!(f, "clip quantization: {message}"),
            Self::F16Overflow(message) => write!(f, "f16 overflow: {message}"),
            Self::RigHashMismatch { stored, expected } => write!(
                f,
                "clip rig hash {stored:#018x} does not match rig hash {expected:#018x}"
            ),
            Self::JointCountMismatch { clip, rig } => {
                write!(f, "clip has {clip} joints, rig has {rig}")
            }
            Self::InvalidStream { stream, reason } => {
                write!(f, "invalid {stream} stream: {reason}")
            }
            Self::InvalidSnapshot {
                stream,
                index,
                reason,
            } => write!(f, "invalid {stream} snapshot {index}: {reason}"),
            Self::InvalidTime { time, duration } => {
                write!(f, "time {time} is outside 0..={duration}")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlendError {
    InvalidInput(String),
    NonFinite(String),
    JointCountMismatch { pose: usize, expected: usize },
    MaskLengthMismatch { mask: usize, expected: usize },
    PoseBlockCount { pose: usize, expected: usize },
    WeightOutOfRange(String),
    OutputJointCount { output: usize, expected: usize },
    BlockRange { start: usize, end: usize, block_count: usize },
}

impl fmt::Display for BlendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(message) => write!(f, "invalid blend input: {message}"),
            Self::NonFinite(field) => write!(f, "non-finite value in {field}"),
            Self::JointCountMismatch { pose, expected } => {
                write!(f, "pose has {pose} joints, expected {expected}")
            }
            Self::MaskLengthMismatch { mask, expected } => {
                write!(f, "mask has {mask} joints, expected {expected}")
            }
            Self::PoseBlockCount { pose, expected } => {
                write!(f, "pose has {pose} SoA4 blocks, expected {expected}")
            }
            Self::WeightOutOfRange(message) => write!(f, "layer weight out of range: {message}"),
            Self::OutputJointCount { output, expected } => {
                write!(f, "output pose has {output} joints, expected {expected}")
            }
            Self::BlockRange {
                start,
                end,
                block_count,
            } => write!(
                f,
                "block range {start}..{end} exceeds 0..{block_count}"
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeError {
    InvalidInput(String),
    NonFinite(String),
    QueueFull,
    TooManyInstances,
    UnknownInstance,
    UnknownRig,
    UnknownClip,
    UnknownMask,
    IncompatibleClip,
    NoLayerSlot,
    TooManyIkGoals,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(message) => write!(f, "invalid runtime input: {message}"),
            Self::NonFinite(field) => write!(f, "non-finite value in {field}"),
            Self::QueueFull => write!(f, "animation command queue is full"),
            Self::TooManyInstances => write!(f, "animation instance budget is exhausted"),
            Self::UnknownInstance => write!(f, "animation instance is stale or unknown"),
            Self::UnknownRig => write!(f, "unknown animation rig handle"),
            Self::UnknownClip => write!(f, "unknown animation clip handle"),
            Self::UnknownMask => write!(f, "unknown animation mask handle"),
            Self::IncompatibleClip => write!(f, "clip is incompatible with the instance rig"),
            Self::NoLayerSlot => write!(f, "no free animation layer slot"),
            Self::TooManyIkGoals => write!(f, "animation IK goal budget is exhausted"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Math(String),
    Rig(RigError),
    Clip(ClipError),
    Blend(BlendError),
    Runtime(RuntimeError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Math(message) => write!(f, "animation math: {message}"),
            Self::Rig(error) => write!(f, "rig: {error}"),
            Self::Clip(error) => write!(f, "clip: {error}"),
            Self::Blend(error) => write!(f, "blend: {error}"),
            Self::Runtime(error) => write!(f, "runtime: {error}"),
        }
    }
}

impl From<BlendError> for Error {
    fn from(value: BlendError) -> Self {
        Self::Blend(value)
    }
}

impl From<RuntimeError> for Error {
    fn from(value: RuntimeError) -> Self {
        Self::Runtime(value)
    }
}

impl std::error::Error for Error {}

impl From<RigError> for Error {
    fn from(value: RigError) -> Self {
        Self::Rig(value)
    }
}

impl From<ClipError> for Error {
    fn from(value: ClipError) -> Self {
        Self::Clip(value)
    }
}
