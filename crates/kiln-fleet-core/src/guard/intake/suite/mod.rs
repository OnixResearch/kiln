mod parta;
mod partb;
mod partc;
mod partd;

pub(super) fn context_with_budget() -> super::AdmissionContext {
    super::AdmissionContext {
        head_rv: 42,
        budgets: alloc::vec![crate::scheduling::FleetDisruptionBudget {
            name: alloc::string::String::from("aspen-pool"),
            hosts: alloc::vec![
                alloc::string::String::from("aspen1"),
                alloc::string::String::from("aspen3"),
            ],
            max_unavailable: 1,
        }],
        unavailable_hosts: alloc::collections::BTreeSet::from([alloc::string::String::from(
            "aspen1",
        )]),
    }
}

pub(super) fn replay_input(
    kind: super::AdmissionMutationKind,
    payload: &[u8],
    attempt_id: &str,
    slot_observation: replay_ledger_core::SlotObservation,
) -> super::MutationReplayInput {
    super::MutationReplayInput {
        tenant: alloc::string::String::from("onix-prod"),
        actor: alloc::string::String::from("britton-desktop"),
        kind,
        payload_canonical: payload.to_vec(),
        nonce: alloc::string::String::from("nonce-2026-001"),
        authority_generation: 3,
        ledger_namespace: alloc::string::String::from("fleet.mutations"),
        attempt_id: alloc::string::String::from(attempt_id),
        slot_observation,
    }
}

pub(super) fn test_snapshot(
    generation: u64,
    revoked: &[&str],
) -> Result<revocation_view_core::RevocationSnapshot, super::AdmissionRejection> {
    super::admit_revocation_snapshot(&super::RevocationSnapshotInput {
        source_id: "primary",
        generation,
        observed_at_secs: 1_700_000_100,
        effective_from_secs: 1_700_000_000,
        expires_at_secs: 1_700_003_600,
        completeness: revocation_view_core::CompletenessObservation::Complete,
        authenticity: revocation_view_core::AuthenticityObservation::Verified,
        revoked_actors: revoked,
        max_entries: 64,
        current_rv: 42,
    })
}
