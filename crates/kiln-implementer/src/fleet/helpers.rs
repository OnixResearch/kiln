//! Fleet error constructors, attempt views and rejection mappers.

use std::collections::BTreeSet;

use kiln_fleet_core::admission::{AdmissionContext, AdmissionRejection};
use kiln_fleet_core::drift::SpecUpdateError;
use kiln_fleet_core::finalizers::FinalizerError;
use kiln_fleet_core::scheduling::PauseState;
use kiln_fleet_core::{
    self as fleet, AttemptScope, AttemptView, AttemptViewState, FleetSession, SessionLedger,
    WHOLE_REPOSITORY_PATH,
};
use kiln_impl_core::{
    AttemptLedger, INTERACTIVE_PROVIDER_PROFILE, ImplementationAttempt, WorkLedger,
};
use kiln_types::Diagnostic;

use super::{FleetState, Ledgers, READINESS_PROBE_LEASE_MS};
use crate::authority_bridge::{self, DispatchGate};
use crate::diagnostic;

pub(super) fn unknown_session(field: &str) -> String {
    diagnostic(Diagnostic::new(
        "fleet_session_unknown",
        field,
        "no such fleet session",
    ))
}

pub(super) fn unknown_swarm() -> String {
    diagnostic(Diagnostic::new(
        "fleet_swarm_unknown",
        "swarm",
        "no such swarm run",
    ))
}

pub(super) fn fence_stale() -> String {
    diagnostic(Diagnostic::new(
        "implementation_fence_stale",
        "attempt.fence",
        "attempt does not own the current unexpired claim",
    ))
}

/// Admit the exact `Dispatch` request of one session's launch: the
/// attempt's reservation effect and plan, and the session's machine and
/// agent kind, over the attempt's frozen work.
pub(super) fn authorize_launch(
    gate: &mut DispatchGate<'_>,
    ledgers: &Ledgers,
    attempt: &ImplementationAttempt,
    session: &FleetSession,
) -> Result<(), String> {
    let work = authority_bridge::frozen_work(&ledgers.work, attempt).ok_or_else(|| {
        diagnostic(Diagnostic::new(
            "fleet_session_bind",
            "placement.work",
            "the attempt's frozen work is not retained",
        ))
    })?;
    let plan = attempt
        .dispatch
        .as_ref()
        .map(|dispatch| dispatch.plan.as_str())
        .unwrap_or_default();
    authority_bridge::authorize_dispatch(
        gate,
        work,
        attempt,
        &[plan, session.machine.as_str(), session.kind.as_str()],
    )
}

/// Scopes of every current, unexpired, active attempt.
///
/// Implementation paths are admitted under the implementation path rules,
/// which allow text the fleet scope grammar refuses (whitespace, non-ASCII, a
/// subject over the swarm bound). Such a path cannot be compared by
/// containment, so it is widened to the whole repository rather than dropped:
/// a fleet claim must never be granted inside a live attempt's paths. A
/// repository the fleet grammar refuses is skipped, because no fleet scope can
/// name it and so none can overlap it.
pub(super) fn attempt_scopes(
    work: &WorkLedger,
    attempts: &AttemptLedger,
    now_ms: u64,
) -> Vec<AttemptScope> {
    let mut scopes = Vec::new();
    for attempt in attempts
        .attempts()
        .filter(|attempt| attempts.is_current(&attempt.identity, attempt.fence, now_ms))
    {
        let Some(frozen) = authority_bridge::frozen_work(work, attempt) else {
            continue;
        };
        let defaults = [WHOLE_REPOSITORY_PATH]
            .into_iter()
            .filter(|_| frozen.permitted_paths.is_empty());
        for path in frozen
            .permitted_paths
            .iter()
            .map(String::as_str)
            .chain(defaults)
        {
            let Ok(scope) = fleet::parse_scope(&frozen.repository, path)
                .or_else(|_| fleet::parse_scope(&frozen.repository, WHOLE_REPOSITORY_PATH))
            else {
                continue;
            };
            scopes.push(AttemptScope {
                attempt: attempt.identity.clone(),
                scope,
            });
        }
    }
    scopes
}

pub(super) fn attempt_views(
    attempts: &AttemptLedger,
    sessions: &SessionLedger,
    now_ms: u64,
) -> Vec<AttemptView> {
    attempts
        .attempts()
        .filter_map(|attempt| {
            let followed = sessions.for_attempt(&attempt.identity).is_some();
            if !followed && !attempts.is_current(&attempt.identity, attempt.fence, now_ms) {
                return None;
            }
            let interactive = attempts
                .dispatch_plan(&attempt.identity)
                .is_some_and(|plan| plan.provider_profile.as_str() == INTERACTIVE_PROVIDER_PROFILE);
            Some(AttemptView {
                attempt: attempt.identity.clone(),
                fence: attempt.fence,
                state: AttemptViewState::from_phase(attempt.phase),
                lease_expires_ms: attempt.lease_until_ms,
                held_by_fleet: interactive || followed,
            })
        })
        .collect()
}

/// Count ranked ready work whose claim would be admitted now. Each candidate
/// is probed with the ledger's own claim rule on one scratch copy, so held,
/// budget-exhausted, verified and unreconciled work is excluded exactly as
/// `claim_next` skips it. Candidates are distinct canonical keys, so earlier
/// probes cannot change a later one's outcome.
pub(super) fn ready_work(work: &WorkLedger, attempts: &AttemptLedger, now_ms: u64) -> u32 {
    let mut probe = attempts.clone();
    let mut ready: u32 = 0;
    for row in work.ranked() {
        let Some(candidate) = work.get(&row.canonical_key) else {
            continue;
        };
        if probe
            .claim(candidate, now_ms, READINESS_PROBE_LEASE_MS)
            .is_ok()
        {
            ready = ready.saturating_add(1);
        }
    }
    ready
}

pub(super) fn unavailable_hosts(fleet: &FleetState, now_ms: u64) -> BTreeSet<String> {
    let mut unavailable = BTreeSet::new();
    for (host, pause) in &fleet.machine_pauses {
        if matches!(pause, PauseState::Paused { .. }) {
            unavailable.insert(host.clone());
        }
    }
    for claim in fleet.claims.live(now_ms) {
        if claim.scope.is_whole_machine() {
            unavailable.insert(claim.scope.target_text().to_owned());
        }
    }
    unavailable
}

pub(super) fn admission_context(fleet: &FleetState) -> AdmissionContext {
    let mut unavailable = BTreeSet::new();
    for (host, pause) in &fleet.machine_pauses {
        if matches!(pause, PauseState::Paused { .. }) {
            unavailable.insert(host.clone());
        }
    }
    AdmissionContext {
        head_rv: fleet.watch.head_rv(),
        budgets: fleet.disruption_budgets.clone(),
        unavailable_hosts: unavailable,
    }
}

pub(super) fn admission_error(rejection: AdmissionRejection) -> String {
    format!("{}: {}", rejection.code, rejection.message)
}

pub(super) fn spec_error(error: SpecUpdateError) -> String {
    match error {
        SpecUpdateError::GenerationConflict { expected, actual } => {
            format!(
                "fleet_drift_generation_stale: spec generation conflict: expected {expected}, actual {actual}"
            )
        }
        SpecUpdateError::InvalidInput { field, message } => {
            format!("fleet_drift_invalid: {field}: {message}")
        }
    }
}

pub(super) fn finalizer_error(error: FinalizerError) -> String {
    match error {
        FinalizerError::InvalidPhaseForAttach
        | FinalizerError::InvalidPhaseForComplete
        | FinalizerError::InvalidPhaseForFailAttempt
        | FinalizerError::InvalidPhaseForForceClear => {
            format!("fleet_finalizer_phase: {error}")
        }
        FinalizerError::FinalizerNotPending { .. } => {
            format!("fleet_finalizer_not_pending: {error}")
        }
        FinalizerError::InvalidErrorMessage
        | FinalizerError::InvalidForceClearOperator
        | FinalizerError::InvalidForceClearReason => {
            format!("fleet_finalizer_invalid: {error}")
        }
    }
}
