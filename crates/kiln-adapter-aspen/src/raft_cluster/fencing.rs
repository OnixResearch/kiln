//! Leader fencing tokens bound to Raft term and term-start log index.
//!
//! A leader may admit writes only after its current-term no-op commits. At that
//! point it issues a `molten-coordination-core` fencing token whose numeric
//! value packs `(term, term_start_index)` so tokens strictly increase across
//! leader transitions, and whose commit receipt is the canonical ref of the
//! committed no-op entry. Every replica re-checks, when applying a committed
//! entry, that the batch's fence term equals the Raft term that committed it.

use molten_coordination_core::tokens::{fencing_token_value, parse_fencing_token};
use molten_raft_core::identity::ReplicaIdentity;
use molten_raft_core::model::ReplicatedEntry;
use serde::{Deserialize, Serialize};

use super::RaftClusterError;
use crate::fleet_replication::FleetReplRaftIdentity;

/// Coordination key naming the fleet replication leader election.
pub const FLEET_LEADER_FENCE_KEY: &str = "kiln-fleet-raft-leader";
const TERM_SHIFT_BITS: u32 = 32;
const INDEX_MASK: u64 = 0xFFFF_FFFF;

/// Pack `(term, term_start_index)` into a token ordered first by term.
pub fn leader_fencing_token(term: u64, term_start_index: u64) -> Result<u64, RaftClusterError> {
    if term == 0 || term > u64::from(u32::MAX) || term_start_index > INDEX_MASK {
        return Err(RaftClusterError::Fence(format!(
            "fence term {term} or index {term_start_index} exceeds the 32-bit token field"
        )));
    }
    Ok((term << TERM_SHIFT_BITS) | term_start_index)
}

/// The Raft term a fencing token was issued for.
#[must_use]
pub const fn fencing_token_term(token: u64) -> u64 {
    token >> TERM_SHIFT_BITS
}

/// A leader's issued fencing token.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LeaderFence {
    pub owner: String,
    pub term: u64,
    pub term_start_index: u64,
    pub token: u64,
    /// Canonical ref of the `molten-coordination-core` `fencing-token-v1` record.
    pub token_ref: String,
    /// Canonical ref of the committed term-start no-op the token is bound to.
    pub commit_receipt_ref: String,
}

/// Issue the fencing token for `owner` leading `term` once `term_start` (its
/// current-term no-op) has committed.
pub fn issue_leader_fence(
    owner: &str,
    term: u64,
    term_start: &ReplicatedEntry,
) -> Result<LeaderFence, RaftClusterError> {
    if term_start.term != term {
        return Err(RaftClusterError::Fence(format!(
            "term-start entry {} belongs to term {}, not {term}",
            term_start.index, term_start.term
        )));
    }
    let token = leader_fencing_token(term, term_start.index)?;
    let commit_receipt_ref = FleetReplRaftIdentity
        .entry_ref(term_start)
        .map_err(|err| RaftClusterError::Fence(format!("term-start entry ref: {err:?}")))?;
    let value = fencing_token_value(
        FLEET_LEADER_FENCE_KEY,
        owner,
        token,
        term,
        &commit_receipt_ref,
    )
    .map_err(|err| RaftClusterError::Fence(format!("fencing token record: {err:?}")))?;
    let parsed = parse_fencing_token(&value)
        .map_err(|err| RaftClusterError::Fence(format!("fencing token parse: {err:?}")))?;
    Ok(LeaderFence {
        owner: parsed.owner,
        term: parsed.lease_epoch,
        term_start_index: term_start.index,
        token: parsed.token,
        token_ref: parsed.token_ref,
        commit_receipt_ref: parsed.commit_receipt_ref,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_order_by_term_before_index_and_round_trip_the_term() -> Result<(), RaftClusterError> {
        let early = leader_fencing_token(1, 4_000)?;
        let later = leader_fencing_token(2, 1)?;
        assert!(later > early);
        assert_eq!(fencing_token_term(early), 1);
        assert_eq!(fencing_token_term(later), 2);
        assert!(leader_fencing_token(0, 1).is_err());
        assert!(leader_fencing_token(1, INDEX_MASK + 1).is_err());
        Ok(())
    }

    #[test]
    fn issued_fence_is_bound_to_the_committed_term_start_entry() -> Result<(), RaftClusterError> {
        let noop = ReplicatedEntry::leader_noop(3, 2);
        let fence = issue_leader_fence("aspen-b", 2, &noop)?;
        assert_eq!(fence.token, leader_fencing_token(2, 3)?);
        assert_eq!(fence.owner, "aspen-b");
        assert!(fence.token_ref.starts_with("blake3:"));
        assert!(issue_leader_fence("aspen-b", 3, &noop).is_err());
        Ok(())
    }
}
