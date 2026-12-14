//! Bounded, structured `kiln.failure-trace.v1` JSON builders and emitter for
//! deterministic replay of terminal dispatch and merge-train failures in `kiln-sim`.

/// Versioned schema identifier matching `kiln-sim::failure_trace::FAILURE_TRACE_SCHEMA_V1`.
pub const FAILURE_TRACE_SCHEMA_V1: &str = "kiln.failure-trace.v1";
/// Maximum UTF-8 byte length of trace identifier fields (`trace_id`, `host`, `holder`, etc.).
pub const MAX_FAILURE_TRACE_ID_LEN: usize = 128;
/// Maximum UTF-8 byte length of scope/path fields.
pub const MAX_FAILURE_TRACE_PATH_LEN: usize = 256;
/// Maximum number of conflicted paths attached to a merge-train kickback trace event.
pub const MAX_CONFLICTED_PATHS_PER_EVENT: usize = 32;

const FAILURE_TRACE_ID_DOMAIN: &str = "kiln.failure-trace.id.v1";
const TRACE_ID_HEX_CHARS: usize = 16;

/// Merge-train kickback reason tag matching `kiln-sim::failure_trace::KickbackReason`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureTraceKickbackReason {
    LogicConflict,
    MechanicalConflict,
    BatchCiFailure,
    StaleGreenCi,
    ForbiddenTargetBranch,
}

impl FailureTraceKickbackReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LogicConflict => "logic_conflict",
            Self::MechanicalConflict => "mechanical_conflict",
            Self::BatchCiFailure => "batch_ci_failure",
            Self::StaleGreenCi => "stale_green_ci",
            Self::ForbiddenTargetBranch => "forbidden_target_branch",
        }
    }
}

/// Inputs for building a bounded `claim_conflict_orphan_race` failure trace.
#[derive(Clone, Copy, Debug)]
pub struct ClaimConflictTraceInput<'a> {
    pub repository: &'a str,
    pub host: &'a str,
    pub scope: &'a str,
    pub holder: &'a str,
    pub competing_holder: &'a str,
    pub fence: u64,
    pub orphaned: bool,
    pub at_ms: u64,
}

/// Inputs for building a bounded `attempt_lease_expiry` failure trace.
#[derive(Clone, Copy, Debug)]
pub struct AttemptFailureTraceInput<'a> {
    pub repository: &'a str,
    pub host: &'a str,
    pub attempt_id: &'a str,
    pub work_id: &'a str,
    pub holder: &'a str,
    pub lease_expired_by_ms: u64,
    pub at_ms: u64,
}

/// Inputs for building a bounded `merge_train_kickback` failure trace.
#[derive(Clone, Copy, Debug)]
pub struct MergeTrainKickbackTraceInput<'a> {
    pub repository: &'a str,
    pub host: &'a str,
    pub candidate_id: &'a str,
    pub target_branch: &'a str,
    pub reason: FailureTraceKickbackReason,
    pub conflicted_paths: &'a [String],
    pub at_ms: u64,
}

fn wrap_single_event_failure_trace(
    trace_kind: &str,
    repository: String,
    host: String,
    id_parts: &[&str],
    at_ms: u64,
    event_kind: serde_json::Value,
) -> serde_json::Value {
    let mut parts = Vec::with_capacity(id_parts.len() + 2);
    parts.push(repository.as_str());
    parts.push(host.as_str());
    parts.extend_from_slice(id_parts);
    let trace_id = deterministic_trace_id(trace_kind, &parts, at_ms);
    serde_json::json!({
        "schema": FAILURE_TRACE_SCHEMA_V1,
        "trace_id": trace_id,
        "repository": repository,
        "hosts": [host.clone()],
        "captured_at_ms": at_ms,
        "events": [
            {
                "seq": 1u64,
                "at_ms": at_ms,
                "host": host,
                "kind": event_kind,
            }
        ]
    })
}

fn build_sanitized_single_event_trace<const N: usize>(
    category: &str,
    raw_repository: &str,
    raw_host: &str,
    at_ms: u64,
    fields: [(&str, usize, &str); N],
    build_kind: impl FnOnce(&[String; N]) -> serde_json::Value,
) -> serde_json::Value {
    let repository = sanitize_repository(raw_repository);
    let host = sanitize_host(raw_host, "unknown-host");
    let sanitized =
        fields.map(|(value, max_len, fallback)| sanitize_text(value, max_len, fallback));
    let kind = build_kind(&sanitized);
    let key_refs: Vec<&str> = sanitized.iter().map(String::as_str).collect();
    wrap_single_event_failure_trace(category, repository, host, &key_refs, at_ms, kind)
}

/// Build a bounded `kiln.failure-trace.v1` JSON record for a terminal claim conflict
/// or orphan race observed during dispatch acquisition.
#[must_use]
pub fn build_claim_conflict_failure_trace(
    input: &ClaimConflictTraceInput<'_>,
) -> serde_json::Value {
    build_sanitized_single_event_trace(
        "claim_conflict",
        input.repository,
        input.host,
        input.at_ms,
        [
            (input.scope, MAX_FAILURE_TRACE_PATH_LEN, "unknown-scope"),
            (input.holder, MAX_FAILURE_TRACE_ID_LEN, "unknown-holder"),
            (
                input.competing_holder,
                MAX_FAILURE_TRACE_ID_LEN,
                "unknown-competitor",
            ),
        ],
        |[scope, holder, competing_holder]| {
            serde_json::json!({
                "type": "claim_conflict_orphan_race",
                "scope": scope,
                "holder": holder,
                "competing_holder": competing_holder,
                "fence": input.fence.max(1),
                "orphaned": input.orphaned,
            })
        },
    )
}

/// Build a bounded `kiln.failure-trace.v1` JSON record for a terminal attempt
/// dispatch failure / lease abandonment.
#[must_use]
pub fn build_attempt_failure_trace(input: &AttemptFailureTraceInput<'_>) -> serde_json::Value {
    build_sanitized_single_event_trace(
        "attempt_failure",
        input.repository,
        input.host,
        input.at_ms,
        [
            (
                input.attempt_id,
                MAX_FAILURE_TRACE_ID_LEN,
                "unknown-attempt",
            ),
            (input.work_id, MAX_FAILURE_TRACE_ID_LEN, "unknown-work"),
            (input.holder, MAX_FAILURE_TRACE_ID_LEN, "unknown-holder"),
        ],
        |[attempt_id, work_id, holder]| {
            serde_json::json!({
                "type": "attempt_lease_expiry",
                "attempt_id": attempt_id,
                "work_id": work_id,
                "holder": holder,
                "lease_expired_by_ms": input.lease_expired_by_ms.max(1),
            })
        },
    )
}

/// Build a bounded `kiln.failure-trace.v1` JSON record for a terminal merge-train
/// candidate eviction or landing kickback.
#[must_use]
pub fn build_merge_train_kickback_failure_trace(
    input: &MergeTrainKickbackTraceInput<'_>,
) -> serde_json::Value {
    let repository = sanitize_repository(input.repository);
    let host = sanitize_host(input.host, "merge-train");
    let candidate_id = sanitize_text(
        input.candidate_id,
        MAX_FAILURE_TRACE_ID_LEN,
        "unknown-candidate",
    );
    let target_branch = sanitize_text(
        input.target_branch,
        MAX_FAILURE_TRACE_ID_LEN,
        kiln_review_core::merge_train::DEFAULT_TARGET_BRANCH,
    );
    let conflicted_paths: Vec<String> = input
        .conflicted_paths
        .iter()
        .take(MAX_CONFLICTED_PATHS_PER_EVENT)
        .filter_map(|raw| {
            let cleaned = strip_controls_and_truncate(raw, MAX_FAILURE_TRACE_PATH_LEN);
            (!cleaned.is_empty()).then_some(cleaned)
        })
        .collect();
    let kind = serde_json::json!({
        "type": "merge_train_kickback",
        "candidate_id": candidate_id,
        "target_branch": target_branch,
        "reason": input.reason.as_str(),
        "conflicted_paths": conflicted_paths,
    });
    wrap_single_event_failure_trace(
        "merge_train_kickback",
        repository,
        host,
        &[&candidate_id, &target_branch, input.reason.as_str()],
        input.at_ms,
        kind,
    )
}

/// Emit a structured, bounded `kiln.failure-trace.v1` JSON log event so
/// production dispatch and merge-train failures can be deterministically replayed
/// by `kiln-sim`.
pub fn emit_failure_trace(record: &serde_json::Value) {
    crate::log::warn(FAILURE_TRACE_SCHEMA_V1, record.clone());
}

fn deterministic_trace_id(kind_tag: &str, parts: &[&str], at_ms: u64) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(FAILURE_TRACE_ID_DOMAIN.as_bytes());
    hasher.update(b"\0");
    hasher.update(kind_tag.as_bytes());
    hasher.update(&at_ms.to_be_bytes());
    for part in parts {
        hasher.update(b"\0");
        hasher.update(part.as_bytes());
    }
    let hex = hasher.finalize().to_hex();
    let short: String = hex.as_str().chars().take(TRACE_ID_HEX_CHARS).collect();
    format!("ft-{short}")
}

fn sanitize_repository(raw: &str) -> String {
    let cleaned = strip_controls_and_truncate(raw, MAX_FAILURE_TRACE_ID_LEN);
    if let Some((owner, repo)) = cleaned.split_once('/')
        && !owner.is_empty()
        && !repo.is_empty()
        && !repo.contains('/')
        && !owner.chars().any(char::is_whitespace)
        && !repo.chars().any(char::is_whitespace)
    {
        return cleaned;
    }
    "unknown/unknown".to_owned()
}

fn sanitize_host(raw: &str, fallback: &str) -> String {
    let filtered: String = raw
        .chars()
        .filter(|ch| !ch.is_control() && !ch.is_whitespace())
        .collect();
    if filtered.is_empty() {
        return fallback.to_owned();
    }
    if filtered.len() <= MAX_FAILURE_TRACE_ID_LEN {
        return filtered;
    }
    let mut end = MAX_FAILURE_TRACE_ID_LEN;
    while end > 0 && !filtered.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    let truncated = filtered.get(..end).unwrap_or("");
    if truncated.is_empty() {
        fallback.to_owned()
    } else {
        truncated.to_owned()
    }
}

fn sanitize_text(raw: &str, max_bytes: usize, fallback: &str) -> String {
    let cleaned = strip_controls_and_truncate(raw, max_bytes);
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned
    }
}

fn strip_controls_and_truncate(raw: &str, max_bytes: usize) -> String {
    let stripped: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = stripped.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    trimmed
        .get(..end)
        .map_or_else(String::new, |slice| slice.trim().to_owned())
}
