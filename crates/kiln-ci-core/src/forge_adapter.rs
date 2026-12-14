//! Pure `#![no_std]` contract types and bounded codec helpers shared across
//! forge adapters (`kiln-adapter-gitea`, `kiln-adapter-github`, and peers).

use alloc::string::String;
use alloc::vec::Vec;

use kiln_types::{ContentId, Diagnostic, RunId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::domain::Outcome;
use crate::operations::JournalRecord;
use crate::source::GitSnapshotLimits;
use crate::workflow::WorkflowSourceContext;

/// Schema version for SQLite forge replay databases.
pub const REPLAY_DATABASE_VERSION: i64 = 1;
/// SQLite WAL autocheckpoint page threshold for forge replay databases.
pub const REPLAY_WAL_AUTOCHECKPOINT_PAGES: i64 = 100;
/// Schema version for supervised forge job profiles.
pub const JOB_SCHEMA_VERSION: u32 = 1;
/// Maximum byte length of an exported forge observation JSON document (`16 MiB`).
pub const MAXIMUM_OBSERVATION_EXPORT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum byte length for canonical event identity encoding (`4 MiB`).
pub const MAXIMUM_EVENT_IDENTITY_BYTES: usize = 4 * 1024 * 1024;

/// Bounded retention limits for a durable forge replay store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayStoreLimits {
    pub maximum_runs: usize,
    pub maximum_deliveries: usize,
    pub maximum_record_bytes: usize,
}

/// Reservation outcome for one verified webhook delivery in a replay store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplayReservation {
    pub run_identity: ContentId,
    pub inserted: bool,
}

/// Pure error classification for bounded JSON record encoding/decoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayCodecError {
    CodecFailed,
    ExceedsBound,
}

/// Convert a `usize` retention bound into SQLite's `i64` count domain.
pub fn sqlite_bounded_count(
    value: usize,
    code: &str,
    field: &str,
    message: &str,
) -> Result<i64, Diagnostic> {
    i64::try_from(value).map_err(|_| Diagnostic::new(code, field, message))
}

/// Validate forge replay store path/limit invariants before opening SQLite.
pub fn validate_replay_store_limits(
    path_is_absolute: bool,
    limits: ReplayStoreLimits,
    profile_code: &str,
    bound_code: &str,
    field: &str,
    profile_message: &str,
    bound_message: &str,
) -> Result<(), Diagnostic> {
    if !path_is_absolute
        || limits.maximum_runs == 0
        || limits.maximum_deliveries < limits.maximum_runs
        || limits.maximum_record_bytes == 0
    {
        return Err(Diagnostic::new(profile_code, field, profile_message));
    }
    for value in [
        limits.maximum_runs,
        limits.maximum_deliveries,
        limits.maximum_record_bytes,
    ] {
        sqlite_bounded_count(value, bound_code, field, bound_message)?;
    }
    Ok(())
}

/// Serialize a replay record to JSON and enforce its byte bound.
pub fn encode_bounded_json<T: Serialize>(
    value: &T,
    maximum_bytes: usize,
) -> Result<Vec<u8>, ReplayCodecError> {
    let bytes = serde_json::to_vec(value).map_err(|_| ReplayCodecError::CodecFailed)?;
    if bytes.len() > maximum_bytes {
        return Err(ReplayCodecError::ExceedsBound);
    }
    Ok(bytes)
}

/// Enforce the durable byte bound and deserialize a stored replay record.
pub fn decode_bounded_json<T: DeserializeOwned>(
    bytes: &[u8],
    maximum_bytes: usize,
) -> Result<T, ReplayCodecError> {
    if bytes.len() > maximum_bytes {
        return Err(ReplayCodecError::ExceedsBound);
    }
    serde_json::from_slice(bytes).map_err(|_| ReplayCodecError::CodecFailed)
}

/// Lifecycle phase of a durable forge CI run record.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    Queued,
    DispatchReserved,
    Active,
    Unknown,
    Unresolved,
    Terminal,
}

impl RunPhase {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::DispatchReserved => "dispatch_reserved",
            Self::Active => "active",
            Self::Unknown => "unknown",
            Self::Unresolved => "unresolved",
            Self::Terminal => "terminal",
        }
    }
}

/// Delivery phase for one planned forge status publication.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationPhase {
    Ready,
    Reserved,
    Published,
    Failed,
    Unknown,
    Superseded,
}

/// Bounded request/response sizes for a forge workflow adapter profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterLimits {
    pub maximum_request_bytes: usize,
    pub maximum_response_bytes: usize,
}

/// Directed workflow edge declared in a forge adapter configuration file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigEdge {
    pub source: String,
    pub target: String,
}

/// Source repository and commit revision passed to a supervised forge job.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceContext {
    pub repository: String,
    pub revision: String,
}

/// Bounded termination classification for a supervised forge job.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum JobTermination {
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
    },
    TimedOut,
    Cancelled,
    OutputLimitExceeded,
}

/// Verified outcome emitted by a supervised forge job runner.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobOutcome {
    pub revision: String,
    pub canonical_tree: ContentId,
    pub termination: JobTermination,
}

impl JobOutcome {
    #[must_use]
    pub const fn successful(&self) -> bool {
        matches!(
            self.termination,
            JobTermination::Exited {
                code: Some(0),
                signal: None,
            }
        )
    }
}

/// Strict (`deny_unknown_fields`) serde deserializer for [`GitSnapshotLimits`].
pub fn deserialize_snapshot_limits<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<GitSnapshotLimits, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Limits {
        max_entries: usize,
        max_path_bytes: usize,
        max_file_bytes: usize,
        max_total_bytes: usize,
    }
    let limits = Limits::deserialize(deserializer)?;
    Ok(GitSnapshotLimits {
        max_entries: limits.max_entries,
        max_path_bytes: limits.max_path_bytes,
        max_file_bytes: limits.max_file_bytes,
        max_total_bytes: limits.max_total_bytes,
    })
}

/// Canonical observation export envelope shared across forge adapters.
#[derive(Debug, Serialize)]
pub struct ForgeObservation<'a> {
    pub schema: &'static str,
    pub identity: &'a ContentId,
    pub run_identity: &'a ContentId,
    pub profile_identity: &'a ContentId,
    pub run_id: &'a RunId,
    pub phase: RunPhase,
    pub outcome: Outcome,
    pub declared_source: &'a Option<WorkflowSourceContext>,
    pub records: Vec<JournalRecord>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_limits_and_bounded_json_enforce_bounds() -> Result<(), ReplayCodecError> {
        let valid = ReplayStoreLimits {
            maximum_runs: 10,
            maximum_deliveries: 20,
            maximum_record_bytes: 256,
        };
        assert!(validate_replay_store_limits(true, valid, "p", "b", "f", "pm", "bm").is_ok());
        assert!(validate_replay_store_limits(false, valid, "p", "b", "f", "pm", "bm").is_err());
        assert!(
            validate_replay_store_limits(
                true,
                ReplayStoreLimits {
                    maximum_runs: 10,
                    maximum_deliveries: 5,
                    maximum_record_bytes: 256,
                },
                "p",
                "b",
                "f",
                "pm",
                "bm",
            )
            .is_err()
        );

        let edge = ConfigEdge {
            source: String::from("a"),
            target: String::from("b"),
        };
        let encoded = encode_bounded_json(&edge, 64)?;
        assert_eq!(
            encode_bounded_json(&edge, 4),
            Err(ReplayCodecError::ExceedsBound)
        );
        let decoded: ConfigEdge = decode_bounded_json(&encoded, 64)?;
        assert_eq!(decoded, edge);
        assert_eq!(
            decode_bounded_json::<ConfigEdge>(&encoded, 4),
            Err(ReplayCodecError::ExceedsBound)
        );
        Ok(())
    }

    #[test]
    fn run_phase_and_job_outcome_semantics_hold() -> Result<(), kiln_types::Diagnostic> {
        assert_eq!(RunPhase::Queued.as_str(), "queued");
        assert_eq!(RunPhase::DispatchReserved.as_str(), "dispatch_reserved");
        assert_eq!(RunPhase::Active.as_str(), "active");
        assert_eq!(RunPhase::Unknown.as_str(), "unknown");
        assert_eq!(RunPhase::Unresolved.as_str(), "unresolved");
        assert_eq!(RunPhase::Terminal.as_str(), "terminal");

        let tree = ContentId::from_blake3_hex(String::from(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ))?;
        let ok = JobOutcome {
            revision: String::from("abc"),
            canonical_tree: tree.clone(),
            termination: JobTermination::Exited {
                code: Some(0),
                signal: None,
            },
        };
        assert!(ok.successful());
        let fail = JobOutcome {
            revision: String::from("abc"),
            canonical_tree: tree,
            termination: JobTermination::TimedOut,
        };
        assert!(!fail.successful());
        Ok(())
    }
}
