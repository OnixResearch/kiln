//! Canonical typed `kiln://` buffer URIs, perspectives, and bijective URL projection.

mod codec;
mod render;

/// Exact lowercase hexadecimal length of a BLAKE3 content identity.
pub const BLAKE3_HEX_LEN: usize = 64;
/// Maximum admitted UTF-8 byte length of a named path/slug/change segment.
pub const MAX_SEGMENT_BYTES: usize = 256;
/// Maximum admitted UTF-8 byte length of an entire serialized query string.
pub const MAX_QUERY_BYTES: usize = 2048;

/// Top-level workspace perspective (`1`–`4` in `NORMAL` mode).
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Perspective {
    /// `1`: 5-second factory pulse, priority attention triage, delivery spine, fleet pulse.
    #[default]
    Cockpit,
    /// `2`: Multi-agent live Herdr mosaic, swarm board, single-target steering bar.
    Mosaic,
    /// `3`: `jj` stack rail, unified/split diff, inline threads, exact-candidate CI & merge queue.
    Review,
    /// `4`: Failure-first CI DAG & logs, machines, active claim fences.
    CiFleet,
}

impl Perspective {
    /// Canonical lowercase slug used in URL query state and modeline.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Cockpit => "cockpit",
            Self::Mosaic => "mosaic",
            Self::Review => "review",
            Self::CiFleet => "ci-fleet",
        }
    }

    /// Number key (`1`..=`4`) bound to this perspective.
    #[must_use]
    pub const fn number(self) -> u8 {
        match self {
            Self::Cockpit => 1,
            Self::Mosaic => 2,
            Self::Review => 3,
            Self::CiFleet => 4,
        }
    }

    /// Parse a perspective from its canonical URL slug.
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "cockpit" => Some(Self::Cockpit),
            "mosaic" => Some(Self::Mosaic),
            "review" => Some(Self::Review),
            "ci-fleet" => Some(Self::CiFleet),
            _ => None,
        }
    }

    /// Default primary collection buffer for this perspective.
    #[must_use]
    pub fn default_buffer(self) -> BufferUri {
        match self {
            Self::Cockpit => BufferUri::Triage,
            Self::Mosaic => BufferUri::Attempts,
            Self::Review => BufferUri::Queue {
                repo: alloc::string::String::new(),
            },
            Self::CiFleet => BufferUri::Runs,
        }
    }
}

/// Exact domain object kind carried on every typed selection and cross-jump.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Escalation,
    Decision,
    Claim,
    Attempt,
    HerdrPane,
    CairnChange,
    JjChange,
    CiRun,
    Machine,
    Repository,
    Swarm,
}

/// Rejection error for malformed `kiln://` URIs or query parameters.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UriError {
    TooLong,
    InvalidCharacters,
    InvalidBlake3,
    InvalidFence,
    UnknownSchemeOrKind,
    MissingField(&'static str),
}

/// Addressable buffer inside the Kiln workspace (collections and exact-identity objects).
#[derive(Clone, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BufferUri {
    // Collections
    Triage,
    Fleet,
    Claims,
    Attempts,
    Runs,
    Repos,
    CairnIndex {
        repo: alloc::string::String,
    },
    Queue {
        repo: alloc::string::String,
    },
    SwarmBoard {
        board: alloc::string::String,
    },
    // Exact-identity objects
    HerdrPane {
        machine: alloc::string::String,
        pane_id: alloc::string::String,
    },
    Attempt {
        id: alloc::string::String,
    },
    Claim {
        id: alloc::string::String,
        fence: u64,
    },
    CairnChange {
        repo: alloc::string::String,
        change: alloc::string::String,
    },
    JjChange {
        repo: alloc::string::String,
        change_id: alloc::string::String,
        rev: alloc::string::String,
    },
    CiRun {
        id: alloc::string::String,
    },
    Decision {
        id: alloc::string::String,
    },
    Machine {
        name: alloc::string::String,
    },
}

/// Returns `true` iff `value` is a valid 64-character lowercase hexadecimal BLAKE3 digest.
#[must_use]
pub fn is_valid_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Validates a non-empty bounded segment free of control characters and path separators.
pub fn validate_segment(value: &str, allow_slash: bool) -> Result<(), UriError> {
    if value.len() > MAX_SEGMENT_BYTES {
        return Err(UriError::TooLong);
    }
    if value
        .bytes()
        .any(|b| b < 0x20 || b == 0x7f || b == b'&' || b == b'=' || b == b'#')
    {
        return Err(UriError::InvalidCharacters);
    }
    if !allow_slash && value.contains('/') {
        return Err(UriError::InvalidCharacters);
    }
    Ok(())
}

/// Safe 8-character prefix for displaying exact BLAKE3 digests without slice indexing panics.
#[must_use]
pub fn short_id(value: &str) -> &str {
    value.get(..8).unwrap_or(value)
}
