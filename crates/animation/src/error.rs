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
pub enum Error {
    Math(String),
    Rig(RigError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Math(message) => write!(f, "animation math: {message}"),
            Self::Rig(error) => write!(f, "rig: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<RigError> for Error {
    fn from(value: RigError) -> Self {
        Self::Rig(value)
    }
}
