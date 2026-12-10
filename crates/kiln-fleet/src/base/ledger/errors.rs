/// How the API reports one store refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    Invalid,
    Forbidden,
    NotFound,
    Conflict,
    Internal,
}

impl ErrorClass {
    #[must_use]
    pub const fn status(self) -> u16 {
        match self {
            Self::Invalid => 400,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Conflict => 409,
            Self::Internal => 500,
        }
    }
}

const NOT_FOUND: &[&str] = &[
    "fleet_claim_unknown",
    "fleet_session_unknown",
    "fleet_decision_unknown",
    "fleet_swarm_unknown",
    "fleet_swarm_member_unknown",
    "implementation_attempt_missing",
    "fleet_attempt_unknown",
    "fleet_placement_unknown",
];
const CONFLICT: &[&str] = &[
    "fleet_claim_stale",
    "fleet_claim_limit",
    "fleet_claim_waiter_blocked",
    "fleet_claim_waiter_limit",
    "fleet_claim_whole_refused",
    "fleet_claim_whole_reason",
    "fleet_claim_whole_renew_limit",
    "fleet_claim_whole_untouched",
    "fleet_decision_answered",
    "fleet_decision_closed",
    "fleet_decision_open",
    "fleet_decision_session",
    "fleet_session_transition",
    "fleet_session_bind",
    "fleet_session_limit",
    "fleet_swarm_concurrency",
    "fleet_swarm_budget",
    "fleet_swarm_scope_conflict",
    "fleet_swarm_claim_conflict",
    "fleet_swarm_member_exists",
    "fleet_swarm_member_ended",
    "fleet_swarm_phase",
    "fleet_swarm_failover_state",
    "fleet_swarm_failover_claim_host",
    "fleet_swarm_limit",
    "implementation_fence_stale",
    "implementation_attempt_phase",
    "implementation_frozen_work_stale",
    "implementation_candidate_handoff",
    "fleet_handoff_session",
    "fleet_placement_stale",
    "fleet_placement_source",
    "fleet_placement_dependencies",
    "fleet_placement_overlap",
    "fleet_placement_unavailable",
    "fleet_placement_changed",
    "fleet_drift_generation_stale",
    "fleet_resource_version_conflict",
    "fleet_disruption_budget_exceeded",
    "fleet_machine_degraded",
    "fleet_machine_active_claim",
    "fleet_machine_active_attempt",
    "fleet_finalizer_phase",
    "fleet_finalizer_not_pending",
];
const FORBIDDEN: [&str; 8] = [
    "fleet_decision_operator",
    "fleet_operator_required",
    "fleet_swarm_scope_widening",
    "fleet_swarm_verifier_scope",
    "fleet_swarm_verifier_only",
    "fleet_swarm_coordinator_only",
    "fleet_swarm_post_kind",
    "fleet_swarm_host_mismatch",
];

/// The diagnostic code of a `"code: message"` store error, if it has one.
#[must_use]
pub fn error_code(error: &str) -> Option<&str> {
    let (code, _) = error.split_once(": ")?;
    (!code.is_empty()
        && code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_'))
    .then_some(code)
}

/// Classify one store error: unknown identities are 404, stale or
/// conflicting state 409, other diagnostics 400, and errors without a
/// diagnostic code (SQLite, I/O) 500.
#[must_use]
pub fn classify(error: &str) -> ErrorClass {
    match error_code(error) {
        Some(code) if NOT_FOUND.contains(&code) => ErrorClass::NotFound,
        Some(code) if CONFLICT.contains(&code) => ErrorClass::Conflict,
        Some(code) if FORBIDDEN.contains(&code) => ErrorClass::Forbidden,
        Some(code) if code.starts_with("fleet_") || code.starts_with("implementation_") => {
            ErrorClass::Invalid
        }
        _ => ErrorClass::Internal,
    }
}
