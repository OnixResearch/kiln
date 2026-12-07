//! Durable `RetryHistory` persistence, Mneme precedent loading, and
//! structured repair-work handoff / `kiln-fleet` submission for the jobrunner.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use kiln_ci_core::ci_scheduler::AttemptLineageRecord;
use kiln_ci_core::failure_triage::{FailureClass, RepairPriority, RepairWorkSpec, RetryHistory};
use kiln_ci_core::mneme_recall::{EnrichedRepairDispatch, MnemeRepairMemoryEntry};
use kiln_ci_core::monorepo::blake3_framed_identity;
use kiln_types::ContentId;

use crate::jobrunner::exec::cfg::WorkerProfile;
use crate::jobrunner::rpc::http::RunBinding;
use crate::jobrunner::slice_and_triage::EnrichedJobTriageAction;

const RETRY_HISTORY_SCHEMA: &str = "kiln.jobrunner.retry-history.v1";
const FAILURE_HANDOFF_SCHEMA: &str = "kiln.jobrunner.failure-handoff.v1";
const RETRY_KEY_DOMAIN: &str = "kiln.jobrunner.retry_key.v1";
const MAX_RETRY_LEDGER_ENTRIES: usize = 512;
const MAX_RETRY_LEDGER_BYTES: usize = 1_048_576;
const MAX_MNEME_FILE_BYTES: usize = 1_048_576;
const MAX_MNEME_FILE_ENTRIES: usize = 256;
const MAX_HANDOFF_BYTES: usize = 1_048_576;
const RETRY_HISTORY_FILE: &str = "retry-history.json";
const MNEME_MEMORIES_FILE: &str = "mneme-memories.json";
const REPAIR_HANDOFFS_DIR: &str = "repair-handoffs";

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryHistoryEntry {
    history: RetryHistory,
    updated_at_ms: u64,
    last_exit_code: Option<i32>,
    last_triage_class: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryHistoryLedger {
    schema: String,
    entries: BTreeMap<String, RetryHistoryEntry>,
}

impl Default for RetryHistoryLedger {
    fn default() -> Self {
        Self {
            schema: RETRY_HISTORY_SCHEMA.to_owned(),
            entries: BTreeMap::new(),
        }
    }
}

/// Outcome of attempting to submit a repair handoff item to `kiln-fleet`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FleetSubmissionStatus {
    NotConfigured,
    Submitted { status_code: u16 },
    Failed { detail: String },
}

/// Structured durable handoff record emitted on terminal/non-retryable step failure.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct JobFailureHandoffRecord {
    pub schema: String,
    pub run_id: String,
    pub attempt_id: String,
    pub node_id: String,
    pub source_revision: String,
    pub stack_identity: ContentId,
    pub action_kind: String,
    pub failure_class: FailureClass,
    pub triage_identity: ContentId,
    pub dispatch_digest: Option<ContentId>,
    pub enriched_dispatch: Option<EnrichedRepairDispatch>,
    pub work_spec: RepairWorkSpec,
    pub escalation_reason: Option<String>,
    pub retry_history: RetryHistory,
    pub attempt_lineage: Vec<AttemptLineageRecord>,
    pub fleet_work_admit: serde_json::Value,
    pub fleet_submission: FleetSubmissionStatus,
}

/// Compute a canonical 64-hex key for durable `RetryHistory` lookup.
#[must_use]
pub(crate) fn retry_history_key(
    candidate_id: &str,
    gate_id: &str,
    stack_identity: &ContentId,
) -> String {
    blake3_framed_identity(
        RETRY_KEY_DOMAIN,
        &[
            ("candidate_id", candidate_id.as_bytes()),
            ("gate_id", gate_id.as_bytes()),
            ("stack_identity", stack_identity.as_str().as_bytes()),
        ],
    )
    .as_str()
    .to_owned()
}

/// Resolve the jobrunner's durable state directory without touching the filesystem.
pub(crate) fn resolve_state_dir(profile: &WorkerProfile) -> Result<PathBuf, String> {
    if let Some(dir) = &profile.state_dir {
        return Ok(dir.clone());
    }
    if let Some(raw) = crate::host::env_var("KILN_JOBRUNNER_STATE_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if !path.is_absolute()
                || path.components().any(|part| {
                    matches!(
                        part,
                        std::path::Component::ParentDir | std::path::Component::CurDir
                    )
                })
                || path.starts_with(&profile.repository_path)
            {
                return Err("jobrunner state directory outside admitted bounds".into());
            }
            return Ok(path);
        }
    }
    Ok(profile.work_root.join("jobrunner-state"))
}

/// Load persisted [`RetryHistory`] for `(candidate_id, gate_id, stack_identity)`
/// or initialize a fresh record bounded by `default_max_auto_retries`.
pub(crate) fn load_retry_history(
    state_dir: &Path,
    key: &str,
    default_max_auto_retries: u8,
) -> Result<RetryHistory, String> {
    let ledger = load_ledger(state_dir)?;
    let bounded_max = default_max_auto_retries.min(kiln_ci_core::failure_triage::MAX_AUTO_RETRIES);
    match ledger.entries.get(key) {
        Some(entry) => Ok(RetryHistory {
            prior_attempts: entry.history.prior_attempts,
            max_auto_retries: entry
                .history
                .max_auto_retries
                .max(bounded_max)
                .min(kiln_ci_core::failure_triage::MAX_AUTO_RETRIES),
            previously_passed_on_same_snapshot: entry.history.previously_passed_on_same_snapshot,
        }),
        None => Ok(RetryHistory {
            prior_attempts: 0,
            max_auto_retries: bounded_max,
            previously_passed_on_same_snapshot: false,
        }),
    }
}

/// Persist updated [`RetryHistory`] atomically inside `state_dir`.
pub(crate) fn persist_retry_history(
    state_dir: &Path,
    key: &str,
    history: RetryHistory,
    exit_code: Option<i32>,
    triage_class: Option<&str>,
) -> Result<(), String> {
    let mut ledger = load_ledger(state_dir)?;
    let now_ms = crate::host::wall_ms();
    ledger.entries.insert(
        key.to_owned(),
        RetryHistoryEntry {
            history,
            updated_at_ms: now_ms,
            last_exit_code: exit_code,
            last_triage_class: triage_class.map(str::to_owned),
        },
    );
    while ledger.entries.len() > MAX_RETRY_LEDGER_ENTRIES {
        let oldest_key = ledger
            .entries
            .iter()
            .min_by_key(|(entry_key, entry)| (entry.updated_at_ms, (*entry_key).clone()))
            .map(|(entry_key, _)| entry_key.clone());
        let Some(remove_key) = oldest_key else {
            break;
        };
        ledger.entries.remove(&remove_key);
    }
    let encoded = serde_json::to_vec_pretty(&ledger)
        .map_err(|_| "retry history serialization failed".to_owned())?;
    if encoded.len() > MAX_RETRY_LEDGER_BYTES {
        return Err("retry history exceeds bounded size".into());
    }
    write_atomic_file(&state_dir.join(RETRY_HISTORY_FILE), &encoded)
}

/// Load candidate Mneme repair memories from profile and optional durable file.
pub(crate) fn load_mneme_memories(
    profile: &WorkerProfile,
    state_dir: &Path,
) -> Result<Vec<MnemeRepairMemoryEntry>, String> {
    let mut memories = profile.mneme_memories.clone();
    let candidate_path = crate::host::env_var("KILN_MNEME_MEMORIES_FILE")
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state_dir.join(MNEME_MEMORIES_FILE));
    match std::fs::symlink_metadata(&candidate_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err("mneme memories file must not be a symlink".into());
            }
            let bytes =
                crate::worker::files::regular(&candidate_path, MAX_MNEME_FILE_BYTES, false)?;
            let extra: Vec<MnemeRepairMemoryEntry> = serde_json::from_slice(&bytes)
                .map_err(|_| "mneme memories JSON invalid".to_owned())?;
            if memories.len().saturating_add(extra.len()) > MAX_MNEME_FILE_ENTRIES {
                return Err("mneme memories count exceeds bound".into());
            }
            memories.extend(extra);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("mneme memories file unavailable".into()),
    }
    Ok(memories)
}

/// Input context required to emit and optionally submit a failure handoff.
pub(crate) struct FailureHandoffRequest<'a> {
    pub(crate) profile: &'a WorkerProfile,
    pub(crate) binding: &'a RunBinding,
    pub(crate) node_id: &'a str,
    pub(crate) stack_identity: &'a ContentId,
    pub(crate) action: &'a EnrichedJobTriageAction,
    pub(crate) retry_history: RetryHistory,
    pub(crate) attempt_lineage: Vec<AttemptLineageRecord>,
    pub(crate) state_dir: &'a Path,
}

/// Persist a structured failure handoff record and optionally submit a work item
/// to `kiln-fleet` (`POST /v1/work/admit`).
pub(crate) fn emit_and_submit_failure_handoff(
    req: FailureHandoffRequest<'_>,
) -> Result<JobFailureHandoffRecord, String> {
    let profile = req.profile;
    let binding = req.binding;
    let node_id = req.node_id;
    let stack_identity = req.stack_identity;
    let action = req.action;
    let retry_history = req.retry_history;
    let attempt_lineage = req.attempt_lineage;
    let state_dir = req.state_dir;
    let spec = action.spec().clone();
    let (dispatch_digest, enriched_dispatch, escalation_reason) = match action {
        EnrichedJobTriageAction::DispatchEnrichedRepair(dispatch) => (
            Some(dispatch.dispatch_digest.clone()),
            Some(dispatch.clone()),
            None,
        ),
        EnrichedJobTriageAction::Escalate { reason, .. } => (None, None, Some(reason.clone())),
        EnrichedJobTriageAction::AutoRebase { .. } | EnrichedJobTriageAction::AutoRetry { .. } => {
            (None, None, None)
        }
    };

    let fleet_work_admit = build_fleet_work_admit_payload(
        profile,
        binding,
        node_id,
        &spec,
        enriched_dispatch.as_ref(),
        escalation_reason.as_deref(),
    );

    let fleet_submission = submit_to_fleet_if_configured(profile, &fleet_work_admit);

    let record = JobFailureHandoffRecord {
        schema: FAILURE_HANDOFF_SCHEMA.to_owned(),
        run_id: binding.id.clone(),
        attempt_id: binding.attempt_id.clone(),
        node_id: node_id.to_owned(),
        source_revision: binding.source_revision.clone(),
        stack_identity: stack_identity.clone(),
        action_kind: action.kind_label().to_owned(),
        failure_class: spec.failure_class,
        triage_identity: spec.triage_identity.clone(),
        dispatch_digest: dispatch_digest.clone(),
        enriched_dispatch,
        work_spec: spec.clone(),
        escalation_reason,
        retry_history,
        attempt_lineage,
        fleet_work_admit,
        fleet_submission,
    };

    let file_identity = dispatch_digest
        .as_ref()
        .unwrap_or(&spec.triage_identity)
        .as_str()
        .to_owned();
    let handoff_dir = state_dir.join(REPAIR_HANDOFFS_DIR);
    let handoff_path = handoff_dir.join(format!("{file_identity}.json"));
    let encoded = serde_json::to_vec_pretty(&record)
        .map_err(|_| "failure handoff serialization failed".to_owned())?;
    if encoded.len() > MAX_HANDOFF_BYTES {
        return Err("failure handoff exceeds bounded size".into());
    }
    write_atomic_file(&handoff_path, &encoded)?;
    Ok(record)
}

fn load_ledger(state_dir: &Path) -> Result<RetryHistoryLedger, String> {
    let path = state_dir.join(RETRY_HISTORY_FILE);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err("retry history file must not be a symlink".into());
            }
            let bytes = crate::worker::files::regular(&path, MAX_RETRY_LEDGER_BYTES, false)?;
            let ledger: RetryHistoryLedger = serde_json::from_slice(&bytes)
                .map_err(|_| "retry history ledger JSON invalid".to_owned())?;
            if ledger.schema != RETRY_HISTORY_SCHEMA {
                return Err("retry history ledger schema mismatch".into());
            }
            Ok(ledger)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(RetryHistoryLedger::default()),
        Err(_) => Err("retry history ledger unavailable".into()),
    }
}

fn write_atomic_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "state file parent directory missing".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|_| "state directory creation failed".to_owned())?;
    if let Ok(meta) = std::fs::symlink_metadata(parent)
        && meta.file_type().is_symlink()
    {
        return Err("state directory must not be a symlink".into());
    }
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "state file name invalid".to_owned())?;
    let nonce = crate::host::mono_ms();
    let tmp_path = parent.join(format!(".{file_name}.{nonce}.tmp"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options
        .open(&tmp_path)
        .map_err(|_| "state temp file creation failed".to_owned())?;
    if file.write_all(bytes).is_err() || file.sync_all().is_err() {
        let _ignored = std::fs::remove_file(&tmp_path);
        return Err("state temp file write failed".into());
    }
    drop(file);
    if std::fs::rename(&tmp_path, path).is_err() {
        let _ignored = std::fs::remove_file(&tmp_path);
        return Err("state file rename failed".into());
    }
    Ok(())
}

fn build_fleet_work_admit_payload(
    profile: &WorkerProfile,
    binding: &RunBinding,
    node_id: &str,
    spec: &RepairWorkSpec,
    enriched: Option<&EnrichedRepairDispatch>,
    escalation_reason: Option<&str>,
) -> serde_json::Value {
    let priority: u8 = match spec.priority {
        RepairPriority::Critical => 240,
        RepairPriority::High => 180,
        RepairPriority::Normal => 100,
        RepairPriority::Low => 40,
    };
    let short_triage = spec
        .triage_identity
        .as_str()
        .get(..12)
        .unwrap_or(spec.triage_identity.as_str());
    let title = format!(
        "[jobrunner:{}] {} ({})",
        spec.failure_class.as_str(),
        node_id,
        short_triage
    );
    let precedent_note = enriched
        .and_then(|d| d.recalled_precedents.first())
        .map(|top| {
            format!(
                " | mneme_precedent={} ({}, commit={}): {}",
                top.entry.memory_id,
                top.match_kind.as_str(),
                top.entry.winning_commit_sha,
                top.entry.fix_summary
            )
        })
        .unwrap_or_default();
    let digest_note = enriched
        .map(|d| format!(" | dispatch_digest={}", d.dispatch_digest.as_str()))
        .unwrap_or_default();
    let escalation_note = escalation_reason
        .map(|r| format!(" | escalation={r}"))
        .unwrap_or_default();
    let requested_outcome = format!(
        "Repair {} failure on run {} (rev {}): signal=`{}` reproducer=`{}`{}{}{}",
        spec.failure_class.as_str(),
        binding.id,
        binding.source_revision,
        spec.matched_signal,
        spec.reproducer_command,
        digest_note,
        precedent_note,
        escalation_note
    );
    let repository = resolve_fleet_repo_slug(profile, binding);
    serde_json::json!({
        "repository": repository,
        "title": title,
        "requested_outcome": requested_outcome,
        "priority": priority,
        "permitted_paths": [spec.claim_unit],
        "interactive": true,
        "budget_attempts": 2u32,
    })
}

fn resolve_fleet_repo_slug(profile: &WorkerProfile, binding: &RunBinding) -> String {
    if let Some(slug) = crate::host::env_var("KILN_FLEET_REPOSITORY") {
        let trimmed = slug.trim();
        if is_valid_repo_slug(trimmed) {
            return trimmed.to_owned();
        }
    }
    if let Some(native_id) = binding
        .repository
        .get("native_id")
        .and_then(serde_json::Value::as_str)
        && is_valid_repo_slug(native_id)
    {
        return native_id.to_owned();
    }
    format!("kiln/{}", profile.project_id)
}

fn is_valid_repo_slug(slug: &str) -> bool {
    let Some((owner, repo)) = slug.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && !repo.is_empty()
        && !repo.contains('/')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn submit_to_fleet_if_configured(
    profile: &WorkerProfile,
    payload: &serde_json::Value,
) -> FleetSubmissionStatus {
    let origin = profile
        .fleet_origin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            crate::host::env_var("KILN_FLEET_ORIGIN")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });
    let Some(origin) = origin else {
        return FleetSubmissionStatus::NotConfigured;
    };

    let Ok(url) = reqwest::Url::parse(&origin) else {
        return FleetSubmissionStatus::Failed {
            detail: "fleet origin URL invalid".into(),
        };
    };
    let timeout = std::time::Duration::from_millis(profile.http_timeout_ms.max(100));
    let client_result = if url.scheme() == "https" {
        let ca_bytes = match crate::worker::files::regular(&profile.tls_ca_path, 1_048_576, false) {
            Ok(bytes) => bytes,
            Err(_) => {
                return FleetSubmissionStatus::Failed {
                    detail: "fleet TLS CA unavailable".into(),
                };
            }
        };
        let ca = match reqwest::Certificate::from_pem(&ca_bytes) {
            Ok(cert) => cert,
            Err(_) => {
                return FleetSubmissionStatus::Failed {
                    detail: "fleet TLS CA invalid".into(),
                };
            }
        };
        reqwest::blocking::Client::builder()
            .https_only(true)
            .tls_built_in_root_certs(false)
            .add_root_certificate(ca)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(timeout)
            .build()
    } else if url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1"))
    {
        reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(timeout)
            .build()
    } else {
        return FleetSubmissionStatus::Failed {
            detail: "fleet origin scheme/host refused".into(),
        };
    };

    let client = match client_result {
        Ok(c) => c,
        Err(_) => {
            return FleetSubmissionStatus::Failed {
                detail: "fleet HTTP client initialization failed".into(),
            };
        }
    };

    let encoded = match serde_json::to_vec(payload) {
        Ok(bytes) => bytes,
        Err(_) => {
            return FleetSubmissionStatus::Failed {
                detail: "fleet work payload encoding failed".into(),
            };
        }
    };

    let endpoint = format!("{}/v1/work/admit", origin.trim_end_matches('/'));
    let mut req = client
        .post(endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(encoded);

    let token_path = crate::host::env_var("KILN_FLEET_TOKEN_FILE")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    if let Some(path) = token_path
        && let Ok(bytes) = crate::worker::files::regular(&path, 256, true)
        && let Ok(token) = std::str::from_utf8(&bytes)
    {
        let trimmed = token.trim();
        if !trimmed.is_empty() {
            req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {trimmed}"));
        }
    }

    match req.send() {
        Ok(resp) => {
            let status_code = resp.status().as_u16();
            if resp.status().is_success() {
                FleetSubmissionStatus::Submitted { status_code }
            } else {
                FleetSubmissionStatus::Failed {
                    detail: format!("fleet rejected work admit with HTTP {status_code}"),
                }
            }
        }
        Err(_) => FleetSubmissionStatus::Failed {
            detail: "fleet work admit request failed".into(),
        },
    }
}
