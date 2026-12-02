mod alpha;
mod beta;
mod delta;
mod epsilon;
mod gamma;
mod zeta;

use alloc::string::ToString;

pub(super) const NOW: u64 = 10_000_000_000;
pub(super) const MINUTE: u64 = 60 * 1_000;
pub(super) const HOUR: u64 = 60 * MINUTE;

pub(super) fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn placing(attempt: char, fence: u64) -> super::FleetSession {
    super::FleetSession::placing(
        super::Placement {
            attempt: content(attempt),
            fence,
            work: content('f'),
            work_revision: 1,
            machine: "aspen3".to_string(),
            kind: "omp".to_string(),
        },
        NOW - HOUR,
    )
    .unwrap_or_else(|_| unreachable!())
}

pub(super) fn workspace() -> super::SessionWorkspace {
    super::SessionWorkspace::new(
        "kiln-attempt",
        "pane-1",
        "/srv/worktrees/attempt",
        "kiln/impl-ffffffffffff-111111111111",
        &"3".repeat(super::GIT_SHA1_HEX_BYTES),
    )
    .unwrap_or_else(|_| unreachable!())
}

pub(super) fn started() -> super::Observation {
    super::Observation::Started {
        agent_name: "kiln-omp-1".to_string(),
        workspace: workspace(),
    }
}

pub(super) fn status(status: super::AgentStatus) -> super::Observation {
    super::Observation::Status { status }
}

/// Bind a session and apply observations at the given times.
pub(super) fn bind_with(
    ledger: &super::SessionLedger,
    attempt: char,
    observations: &[(super::Observation, u64)],
) -> (super::SessionLedger, crate::types::ContentId) {
    let session = placing(attempt, 1);
    let identity = session.identity.clone();
    let mut ledger = super::bind(ledger, session).unwrap_or_else(|_| unreachable!());
    for (observation, at_ms) in observations {
        ledger = super::observe(&ledger, &identity, observation.clone(), *at_ms)
            .unwrap_or_else(|diagnostic| unreachable!("{diagnostic:?}"));
    }
    (ledger, identity)
}

pub(super) fn working(at_ms: u64) -> alloc::vec::Vec<(super::Observation, u64)> {
    alloc::vec![
        (started(), at_ms),
        (super::Observation::Prompted, at_ms),
        (status(super::AgentStatus::Working), at_ms),
    ]
}

pub(super) fn view(
    attempt: char,
    state: super::AttemptViewState,
    lease_expires_ms: u64,
) -> super::AttemptView {
    super::AttemptView {
        attempt: content(attempt),
        fence: 1,
        state,
        lease_expires_ms,
        held_by_fleet: true,
    }
}

pub(super) fn entry_of<'a>(
    ledger: &'a super::SessionLedger,
    identity: &crate::types::ContentId,
) -> &'a super::FleetSession {
    ledger
        .sessions
        .get(identity)
        .unwrap_or_else(|| unreachable!())
}

pub(super) fn refused(
    ledger: &super::SessionLedger,
    identity: &crate::types::ContentId,
    observation: super::Observation,
) -> alloc::string::String {
    super::observe(ledger, identity, observation, NOW)
        .err()
        .map(|diagnostic| diagnostic.code)
        .unwrap_or_else(|| unreachable!())
}

pub(super) fn tick_at<'a>(
    now_ms: u64,
    ledger: &'a super::SessionLedger,
    attempts: &'a [super::AttemptView],
    decisions: &'a crate::decision::DecisionLedger,
) -> super::TickInput<'a> {
    super::TickInput {
        now_ms,
        ledger,
        attempts,
        free_slots: 0,
        ready_work: 0,
        decisions,
    }
}

pub(super) fn answer_choice(
    decisions: &crate::decision::DecisionLedger,
    identity: &crate::types::ContentId,
    text: &str,
    now_ms: u64,
) -> crate::decision::DecisionLedger {
    crate::decision::answer(
        decisions,
        &crate::decision::DecisionAnswerInput {
            identity,
            text,
            by: "britton-desktop",
            is_operator: true,
            now_ms,
        },
    )
    .unwrap_or_else(|_| unreachable!())
    .0
}

pub(super) fn assert_answer_prompt_settled(
    recorded: &super::SessionLedger,
    session: &crate::types::ContentId,
    attempts: &[super::AttemptView],
    answered: &crate::decision::DecisionLedger,
    policy: &super::FleetPolicy,
) {
    assert!(super::plan_tick(&tick_at(NOW, recorded, attempts, answered), policy).is_empty());
    let prompted = super::observe(recorded, session, super::Observation::Prompted, NOW)
        .unwrap_or_else(|_| unreachable!());
    let worked = super::observe(&prompted, session, status(super::AgentStatus::Working), NOW)
        .unwrap_or_else(|_| unreachable!());
    assert!(!entry_of(&worked, session).prompt_pending);
    assert!(super::plan_tick(&tick_at(NOW, &worked, attempts, answered), policy).is_empty());
}
