//! Shell error types for the bounded cache.

use std::error::Error;
use std::fmt;

/// A lookup could not complete because a shard lock was poisoned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupError {
    /// A shard mutex was poisoned by a panicking holder.
    Poisoned,
}

impl fmt::Display for LookupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Poisoned => write!(formatter, "a shard mutex is poisoned"),
        }
    }
}

impl Error for LookupError {}

/// A cache could not be placed because its explicit inputs are invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceError {
    /// A supplied bound or sizing input is invalid.
    InvalidBounds(String),
    /// A shard mutex was poisoned during the shard setup path.
    Poisoned,
}

impl fmt::Display for PlaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBounds(message) => write!(formatter, "invalid cache bounds: {message}"),
            Self::Poisoned => write!(formatter, "a shard mutex is poisoned"),
        }
    }
}

impl Error for PlaceError {}
