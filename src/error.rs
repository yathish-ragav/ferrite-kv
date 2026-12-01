use std::fmt;
use std::io;

use crate::config::ConfigError;
use crate::protocol::{DecodeError, EncodeError};

/// Application-level error type used across FerriteKV subsystems.
#[derive(Debug)]
pub enum FerriteError {
    Configuration(ConfigError),
    Io(io::Error),
    ProtocolDecode(DecodeError),
    ProtocolEncode(EncodeError),
}

impl fmt::Display for FerriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration(error) => {
                write!(f, "configuration error: {error}")
            }
            Self::Io(error) => {
                write!(f, "I/O error: {error}")
            }
            Self::ProtocolDecode(error) => {
                write!(f, "protocol decoding error: {error}")
            }
            Self::ProtocolEncode(error) => {
                write!(f, "protocol encoding error: {error}")
            }
        }
    }
}

impl std::error::Error for FerriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Configuration(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::ProtocolDecode(error) => Some(error),
            Self::ProtocolEncode(error) => Some(error),
        }
    }
}

impl From<ConfigError> for FerriteError {
    fn from(error: ConfigError) -> Self {
        Self::Configuration(error)
    }
}

impl From<io::Error> for FerriteError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<DecodeError> for FerriteError {
    fn from(error: DecodeError) -> Self {
        Self::ProtocolDecode(error)
    }
}

impl From<EncodeError> for FerriteError {
    fn from(error: EncodeError) -> Self {
        Self::ProtocolEncode(error)
    }
}
