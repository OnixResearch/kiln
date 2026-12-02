//! Bounded, pure parser and rewriter for Git AI Authorship Log v3.0.0 notes
//! (`refs/notes/ai`, schema `authorship/3.0.0`).
//!
//! Preservation is observation-only metadata attached after rematerialization
//! when the exported tree equals the agent commit's tree. Presence, absence,
//! or incompatibility of a Git AI note never grants verification, ownership,
//! or publication authority.

mod decode;
mod encode;
#[cfg(test)]
mod tests;

pub use self::decode::parse_git_ai_note;
pub use self::encode::rewrite_git_ai_note;

/// Standard Git notes reference for Git AI authorship logs.
pub const GIT_AI_NOTES_REF: &str = "refs/notes/ai";
/// Required `schema_version` in the JSON metadata section.
pub const GIT_AI_SCHEMA_VERSION: &str = "authorship/3.0.0";
/// Maximum raw byte length of a single Git AI note read from an untrusted repo.
pub const MAX_GIT_AI_NOTE_BYTES: usize = 256 * 1024;
pub const MAX_GIT_AI_FILES: usize = 4096;
pub const MAX_GIT_AI_ENTRIES_PER_FILE: usize = 1024;
pub const MAX_GIT_AI_RANGES_PER_ENTRY: usize = 4096;
pub const MAX_GIT_AI_PATH_BYTES: usize = 1024;
pub const MAX_GIT_AI_HASH_BYTES: usize = 128;
const GIT_SHA1_HEX_LEN: usize = 40;
const GIT_SHA256_HEX_LEN: usize = 64;

/// A single 1-based line number or inclusive line span (`start-end`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitAiLineRange {
    Single(u32),
    Span { start: u32, end: u32 },
}

impl GitAiLineRange {
    #[must_use]
    pub fn render(self) -> alloc::string::String {
        match self {
            Self::Single(line) => alloc::format!("{line}"),
            Self::Span { start, end } => alloc::format!("{start}-{end}"),
        }
    }
}

/// One attestation entry under a file path: `<prompt_hash> <ranges>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitAiEntry {
    pub hash: alloc::string::String,
    pub ranges: alloc::vec::Vec<GitAiLineRange>,
}

/// All attestation entries for one repository-relative file path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitAiFileAttestation {
    pub path: alloc::string::String,
    pub entries: alloc::vec::Vec<GitAiEntry>,
}

/// Parsed, validated `authorship/3.0.0` log bound to one exact commit SHA.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitAiAuthorshipLog {
    pub attestations: alloc::vec::Vec<GitAiFileAttestation>,
    pub schema_version: alloc::string::String,
    pub base_commit_sha: alloc::string::String,
    pub metadata: serde_json::Map<alloc::string::String, serde_json::Value>,
}

impl GitAiAuthorshipLog {
    /// Total number of attestation entries across all files.
    #[must_use]
    pub fn entry_count(&self) -> u64 {
        self.attestations
            .iter()
            .map(|file| u64::try_from(file.entries.len()).unwrap_or(0))
            .sum()
    }
}

/// Observation-only outcome of optional Git AI note preservation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum GitAiNoteOutcome {
    Disabled,
    Absent,
    Preserved {
        source_commit: alloc::string::String,
        candidate_commit: alloc::string::String,
        files: u32,
        entries: u32,
    },
    Incompatible {
        reason: alloc::string::String,
    },
}

/// Why an untrusted Git AI note was refused as incompatible.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitAiNoteError {
    pub reason: alloc::string::String,
}

impl GitAiNoteError {
    pub(super) fn new(reason: impl Into<alloc::string::String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

pub(super) fn is_commit_sha(value: &str) -> bool {
    matches!(value.len(), GIT_SHA1_HEX_LEN | GIT_SHA256_HEX_LEN)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
