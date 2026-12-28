//! The chained state identity: each state identity frames only the previous state identity and
//! the applied control event identity, so applying an event never re-hashes the frontier.

/// Versioned label of the state-identity chain.
pub(super) const LABEL_FRONTIER_STATE_CHAIN: &[u8] = b"frontier-state-chain-v1";

/// Identity of the admission state: the chain framing of exactly the admission event identity.
// r[impl campaign.frontier.chained_identity]
pub(super) fn admission_state_id(admission_event_id: crate::identity::Id) -> crate::identity::Id {
    debug_assert_eq!(admission_event_id.kind, crate::identity::IdKind::Event);
    crate::identity::derive_id(
        crate::identity::IdKind::State,
        LABEL_FRONTIER_STATE_CHAIN,
        &[admission_event_id],
    )
}

/// Identity of the state after `event_id` is applied to the state `previous_state_id`: the chain
/// framing of exactly those two identities, in that order.
// r[impl campaign.frontier.chained_identity]
pub(super) fn next_state_id(
    previous_state_id: crate::identity::Id,
    event_id: crate::identity::Id,
) -> crate::identity::Id {
    debug_assert_eq!(previous_state_id.kind, crate::identity::IdKind::State);
    debug_assert_eq!(event_id.kind, crate::identity::IdKind::Event);
    crate::identity::derive_id(
        crate::identity::IdKind::State,
        LABEL_FRONTIER_STATE_CHAIN,
        &[previous_state_id, event_id],
    )
}

#[cfg(test)]
mod tests;
