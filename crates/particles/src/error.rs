use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Parse(String),
    Guid(String),
    Validation(String),
    Curve(String),
    Cook(String),
    Format(String),
    Io(String),
    Scene(scene::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(message) => write!(f, "parse particle effect: {message}"),
            Self::Guid(message) => write!(f, "particle guid: {message}"),
            Self::Validation(message) => write!(f, "particle effect: {message}"),
            Self::Curve(message) => write!(f, "particle curve: {message}"),
            Self::Cook(message) => write!(f, "particle cook: {message}"),
            Self::Format(message) => write!(f, "ptcl: {message}"),
            Self::Io(message) => write!(f, "particles io: {message}"),
            Self::Scene(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<scene::Error> for Error {
    fn from(value: scene::Error) -> Self {
        Self::Scene(value)
    }
}
