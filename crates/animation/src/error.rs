use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Math(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Math(message) => write!(f, "animation math: {message}"),
        }
    }
}

impl std::error::Error for Error {}
