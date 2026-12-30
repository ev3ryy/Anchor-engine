use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidArgument(String),
    TextureLimit,
    TextureData(String),
    Font(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument(message) => write!(f, "ui: invalid argument: {message}"),
            Self::TextureLimit => write!(f, "ui: texture slot limit reached"),
            Self::TextureData(message) => write!(f, "ui: texture data: {message}"),
            Self::Font(message) => write!(f, "ui: font: {message}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
