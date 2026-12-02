//! Durable guest-move journal persistence and active-identity queries.

use std::io::Write;

const JOURNAL_SCHEMA: &str = "kiln.fleet-guest-move-journal.v1";
const MAX_JOURNAL_BYTES: u64 = 1_048_576;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JournalEntry {
    pub(super) state: kiln_fleet_core::guest_move::GuestMoveState,
    pub(super) updated_ms: u64,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JournalFile {
    pub(super) schema: String,
    pub(super) moves: std::collections::BTreeMap<String, JournalEntry>,
}

impl Default for JournalFile {
    fn default() -> Self {
        Self {
            schema: JOURNAL_SCHEMA.to_string(),
            moves: std::collections::BTreeMap::new(),
        }
    }
}

pub(super) fn journal_path(service: &crate::api::Service) -> std::path::PathBuf {
    service
        .config
        .implementer
        .database
        .with_extension("guest-moves.json")
}

pub(super) fn load_journal(path: &std::path::Path) -> Result<JournalFile, String> {
    if !path.exists() {
        return Ok(JournalFile::default());
    }
    let bytes = crate::config::read_bounded(path, MAX_JOURNAL_BYTES)?;
    let journal: JournalFile =
        serde_json::from_slice(&bytes).map_err(|e| format!("guest move journal malformed: {e}"))?;
    if journal.schema != JOURNAL_SCHEMA {
        return Err("guest move journal schema mismatch".into());
    }
    Ok(journal)
}

pub(super) fn save_journal(path: &std::path::Path, journal: &JournalFile) -> Result<(), String> {
    let encoded = serde_json::to_vec_pretty(journal).map_err(|e| e.to_string())?;
    let temp = path.with_extension("guest-moves.json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temp)
        .map_err(|e| e.to_string())?;
    file.write_all(&encoded)
        .and_then(|()| file.sync_all())
        .map_err(|e| e.to_string())?;
    std::fs::rename(&temp, path).map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn persist_entry(
    path: &std::path::Path,
    journal: &mut JournalFile,
    state: &kiln_fleet_core::guest_move::GuestMoveState,
    updated_ms: u64,
) -> Result<(), String> {
    journal.moves.insert(
        state.plan.identity.as_str().to_string(),
        JournalEntry {
            state: state.clone(),
            updated_ms,
        },
    );
    save_journal(path, journal)
}

pub(super) fn active_source_identities(journal: &JournalFile) -> Vec<kiln_types::ContentId> {
    journal
        .moves
        .values()
        .filter(|entry| {
            matches!(
                entry.state.outcome,
                kiln_fleet_core::guest_move::GuestMoveOutcome::Planned
                    | kiln_fleet_core::guest_move::GuestMoveOutcome::InProgress
                    | kiln_fleet_core::guest_move::GuestMoveOutcome::Uncertain
            )
        })
        .flat_map(|entry| {
            [
                entry.state.plan.request.attempt.clone(),
                entry.state.plan.request.session.clone(),
            ]
        })
        .collect()
}
