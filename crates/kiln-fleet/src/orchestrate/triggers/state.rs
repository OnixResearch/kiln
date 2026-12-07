//! Durable trigger state: ledger journal, poller cursors, tick marks, `Force`
//! parameter bindings and terminal parent results.

use std::io::{Read as _, Write as _};

use kiln_ci_core::ci_scheduler::{ForceParamValue, LogicalStartRequest, PollerCursor};
use kiln_ci_core::types::{CandidateId, EvaluationId};

/// Current persisted schema version.
pub const STATE_SCHEMA_VERSION: u32 = 1;
/// Upper bound on a persisted state file; larger files are refused as corrupt.
pub const MAX_STATE_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Terminal result of an upstream evaluation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParentStatus {
    Succeeded,
    Failed,
    Cancelled,
}

/// One recorded terminal parent result, keyed by `(upstream_scheduler, evaluation_id)`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParentRecord {
    pub upstream_scheduler: String,
    pub evaluation_id: EvaluationId,
    pub candidate_id: CandidateId,
    pub status: ParentStatus,
}

/// Everything the coordinator must survive a restart with.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerState {
    pub schema: u32,
    /// Chronological state-changing start requests; replaying them rebuilds the ledger.
    #[serde(default)]
    pub journal: Vec<LogicalStartRequest>,
    /// Latest cursor per `(repository, ref_name)`.
    #[serde(default)]
    pub cursors: Vec<PollerCursor>,
    /// Last observed UTC second per periodic/nightly scheduler id.
    #[serde(default)]
    pub tick_marks: std::collections::BTreeMap<String, u64>,
    /// Resolved `Force` parameters per dedup digest.
    #[serde(default)]
    pub force_params:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, ForceParamValue>>,
    /// Terminal upstream results already observed.
    #[serde(default)]
    pub parent_results: Vec<ParentRecord>,
}

impl Default for TriggerState {
    fn default() -> Self {
        Self {
            schema: STATE_SCHEMA_VERSION,
            journal: Vec::new(),
            cursors: Vec::new(),
            tick_marks: std::collections::BTreeMap::new(),
            force_params: std::collections::BTreeMap::new(),
            parent_results: Vec::new(),
        }
    }
}

/// Atomic JSON persistence for [`TriggerState`].
#[derive(Clone, Debug)]
pub struct StateFile {
    path: std::path::PathBuf,
}

impl StateFile {
    /// State file at `path`.
    #[must_use]
    pub const fn new(path: std::path::PathBuf) -> Self {
        Self { path }
    }

    /// Path of the state file.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Load the persisted state; a missing file is the empty state, an
    /// unreadable, oversized, malformed or wrong-version file is an error
    /// (fail closed: never silently forget cursors and dedup history).
    ///
    /// # Errors
    /// Returns a diagnostic for any unreadable or corrupt state.
    pub fn load(&self) -> Result<TriggerState, String> {
        let file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(TriggerState::default());
            }
            Err(error) => {
                return Err(format!("cannot open {}: {error}", self.path.display()));
            }
        };
        let mut bytes = Vec::new();
        file.take(MAX_STATE_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {}: {error}", self.path.display()))?;
        if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_STATE_FILE_BYTES) {
            return Err(format!(
                "{} exceeds {MAX_STATE_FILE_BYTES} bytes",
                self.path.display()
            ));
        }
        let state: TriggerState = serde_json::from_slice(&bytes)
            .map_err(|error| format!("cannot decode {}: {error}", self.path.display()))?;
        if state.schema != STATE_SCHEMA_VERSION {
            return Err(format!(
                "{} has unsupported schema {}",
                self.path.display(),
                state.schema
            ));
        }
        Ok(state)
    }

    /// Atomically replace the state file: write a sibling temp file, fsync it,
    /// rename over the destination and fsync the parent directory.
    ///
    /// # Errors
    /// Returns a diagnostic when any step fails; the previous file is intact.
    pub fn persist(&self, state: &TriggerState) -> Result<(), String> {
        let encoded = serde_json::to_vec(state)
            .map_err(|error| format!("cannot encode trigger state: {error}"))?;
        if u64::try_from(encoded.len()).map_or(true, |len| len > MAX_STATE_FILE_BYTES) {
            return Err(format!(
                "trigger state exceeds {MAX_STATE_FILE_BYTES} bytes"
            ));
        }
        let leaf = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{} has no valid file name", self.path.display()))?;
        let temp = self.path.with_file_name(format!(".{leaf}.tmp"));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)
            .map_err(|error| format!("cannot create {}: {error}", temp.display()))?;
        file.write_all(&encoded)
            .and_then(|()| file.sync_all())
            .map_err(|error| format!("cannot write {}: {error}", temp.display()))?;
        drop(file);
        std::fs::rename(&temp, &self.path).map_err(|error| {
            format!(
                "cannot rename {} over {}: {error}",
                temp.display(),
                self.path.display()
            )
        })?;
        let parent = match self.path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => std::path::Path::new("."),
        };
        std::fs::File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| format!("cannot sync {}: {error}", parent.display()))
    }
}
