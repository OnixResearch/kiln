//! Atomic Kiln claim `holder.host` transfer for migrating live agent sessions.
//!
//! Migrates an open claim's `holder.host` onto a healthy destination host under
//! a strictly higher monotonic fencing token without releasing the scope fence
//! or opening a race window for competing agents.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::types::{ContentId, CoreResult};

/// Schema identifier for atomic claim host transfer commands.
pub const CLAIM_HOST_TRANSFER_COMMAND_SCHEMA: &str = "kiln.fleet-claim-host-transfer-command.v1";

/// Maximum claims allowed in one atomic host-transfer batch.
pub const MAX_CLAIM_HOST_TRANSFER_BATCH: usize = 64;

/// Atomic command to transfer an active Kiln claim's `holder.host` onto a
/// destination host under a strictly higher fencing token without releasing
/// its scope fences.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimHostTransferCommand {
    pub identity: ContentId,
    pub fence: u64,
    pub source_host: String,
    pub destination_host: String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub new_holder_pid: Option<u32>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub new_rex_block_id: Option<String>,
}

/// Deterministic receipt returned when an atomic claim `holder.host` transfer succeeds.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimHostTransferOutcome {
    pub claim: super::FleetClaim,
    pub previous_host: String,
    pub destination_host: String,
    pub previous_fence: u64,
    pub new_fence: u64,
}

/// Atomically transfer one live Kiln claim's `holder.host` from `source_host`
/// to `destination_host`, bumping its fencing token monotonically without
/// releasing any held scope fences or dropping active waiters.
///
/// # Errors
/// Fails closed when:
/// - `identity`, `source_host`, `destination_host`, or optional liveness metadata are invalid;
/// - `source_host == destination_host`;
/// - the claim does not exist, is no longer `Open` (released/revoked/expired), or is expired at `now_ms`;
/// - `fence` does not match the claim's current fencing token (stale fence);
/// - `claim.holder.host != source_host`;
/// - monotonic fence allocation overflows or holder bounds on `destination_host` are exceeded.
// r[impl cairn.developer_experience.orchestrate_zero_downtime_host_drain.core]
pub fn transfer_claim_host(
    registry: &super::FleetClaimRegistry,
    command: &ClaimHostTransferCommand,
    now_ms: u64,
) -> CoreResult<(super::FleetClaimRegistry, ClaimHostTransferOutcome)> {
    command.identity.validate()?;
    if !crate::support::bounded_token(&command.source_host, super::MAX_AGENT_FIELD_BYTES) {
        return Err(crate::support::refusal(
            "fleet_claim_transfer_host",
            "source_host",
            "source_host must be a bounded ASCII token",
        ));
    }
    if !crate::support::bounded_token(&command.destination_host, super::MAX_AGENT_FIELD_BYTES) {
        return Err(crate::support::refusal(
            "fleet_claim_transfer_host",
            "destination_host",
            "destination_host must be a bounded ASCII token",
        ));
    }
    if command.source_host == command.destination_host {
        return Err(crate::support::refusal(
            "fleet_claim_transfer_same_host",
            "destination_host",
            "destination_host must differ from source_host",
        ));
    }
    super::liveness::validate_liveness_identity(
        command.new_holder_pid,
        command.new_rex_block_id.as_deref(),
    )?;

    let claim = super::checks::current_claim(registry, &command.identity, command.fence)?;
    if claim.expires_ms <= now_ms {
        return Err(super::checks::stale("claim lease has already expired"));
    }
    if claim.holder.host != command.source_host {
        return Err(crate::support::refusal(
            "fleet_claim_transfer_holder_mismatch",
            "source_host",
            "claim holder.host does not match expected source_host",
        ));
    }

    let new_fence = registry.next_fence;
    if new_fence <= claim.fence {
        return Err(crate::support::refusal(
            "fleet_claim_fence",
            "next_fence",
            "registry next_fence is not strictly greater than current claim fence",
        ));
    }
    let next_registry_fence = new_fence.checked_add(1).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_fence",
            "next_fence",
            "fleet claim fences are exhausted",
        )
    })?;

    let new_holder = super::FleetAgent {
        tool: claim.holder.tool.clone(),
        host: command.destination_host.clone(),
        session: claim.holder.session.clone(),
    };
    new_holder.validate()?;
    super::checks::admit_holder_bounds(
        registry,
        &new_holder,
        &claim.scope,
        Some(&command.identity),
        now_ms,
    )?;

    let previous_host = claim.holder.host.clone();
    let previous_fence = claim.fence;

    let mut transferred = claim.clone();
    transferred.holder = new_holder;
    transferred.initial_fence = Some(claim.initial_fence());
    transferred.fence = new_fence;
    transferred.holder_pid = command.new_holder_pid;
    transferred.rex_block_id = command
        .new_rex_block_id
        .clone()
        .or_else(|| claim.rex_block_id.clone());
    transferred.last_heartbeat_ms = Some(now_ms);
    transferred.orphaned_since_ms = None;

    let mut next = registry.clone();
    next.next_fence = next_registry_fence;
    next.claims
        .insert(command.identity.clone(), transferred.clone());

    Ok((
        next,
        ClaimHostTransferOutcome {
            claim: transferred,
            previous_host,
            destination_host: command.destination_host.clone(),
            previous_fence,
            new_fence,
        },
    ))
}

/// Atomically transfer a batch of open claims' `holder.host` fields.
///
/// All-or-nothing: if any command in `commands` fails validation, fence checks,
/// or state checks, returns an error and leaves the caller's registry untouched.
///
/// # Errors
/// Fails closed on oversized batches, duplicate claim identities in the batch,
/// or any refusal from [`transfer_claim_host`].
pub fn transfer_claim_hosts_batch(
    registry: &super::FleetClaimRegistry,
    commands: &[ClaimHostTransferCommand],
    now_ms: u64,
) -> CoreResult<(super::FleetClaimRegistry, Vec<ClaimHostTransferOutcome>)> {
    if commands.len() > MAX_CLAIM_HOST_TRANSFER_BATCH {
        return Err(crate::support::refusal(
            "fleet_claim_transfer_batch_bounds",
            "commands",
            "claim host transfer batch exceeds maximum allowed size",
        ));
    }
    let mut seen_identities = BTreeSet::new();
    let mut working = registry.clone();
    let mut outcomes = Vec::with_capacity(commands.len());
    for command in commands {
        if !seen_identities.insert(command.identity.as_str().to_string()) {
            return Err(crate::support::refusal(
                "fleet_claim_transfer_duplicate",
                "commands",
                "duplicate claim identity in host transfer batch",
            ));
        }
        let (next, outcome) = transfer_claim_host(&working, command, now_ms)?;
        working = next;
        outcomes.push(outcome);
    }
    Ok((working, outcomes))
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use super::*;
    use crate::vault::leases::{
        ClaimCommand, ClaimContext, ClaimOutcome, ClaimState, DEFAULT_CLAIM_LEASE_MS, FleetAgent,
        FleetClaimRegistry, decide,
    };

    fn ctx(now_ms: u64) -> ClaimContext<'static> {
        ClaimContext {
            now_ms,
            attempts: &[],
            foreign: &[],
            coordinator: "britton-desktop",
        }
    }

    fn acquire_claim(
        registry: &FleetClaimRegistry,
        scope_text: &str,
        host: &str,
        session: &str,
        now_ms: u64,
    ) -> (FleetClaimRegistry, crate::vault::leases::FleetClaim) {
        let scope =
            crate::scope::parse_scope_text(scope_text).unwrap_or_else(|e| unreachable!("{e:?}"));
        let holder = FleetAgent {
            tool: "rex".to_string(),
            host: host.to_string(),
            session: session.to_string(),
        };
        let (next, outcome, _) = decide(
            registry,
            ClaimCommand::AcquireSet {
                scopes: vec![scope],
                holder,
                purpose: "interactive agent migration test".to_string(),
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
                attempt: None,
                force_whole: false,
                whole_reason: None,
                pinned: vec![],
                known_units: vec![],
                holder_pid: Some(4242),
                rex_block_id: Some("rex-blk-1".to_string()),
            },
            &ctx(now_ms),
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        let ClaimOutcome::Granted(claim) = outcome else {
            unreachable!("expected Granted");
        };
        (next, claim)
    }

    #[test]
    fn atomic_host_transfer_preserves_scope_fence_and_bumps_monotonic_fence() {
        let now = 1_800_000_000_000u64;
        let (reg, claim) = acquire_claim(
            &FleetClaimRegistry::default(),
            "OnixResearch/kiln crates/kiln-fleet-core",
            "aspen1",
            "sess-rex-1",
            now,
        );
        let original_fence = claim.fence;

        let (after, outcome) = transfer_claim_host(
            &reg,
            &ClaimHostTransferCommand {
                identity: claim.identity.clone(),
                fence: original_fence,
                source_host: "aspen1".to_string(),
                destination_host: "aspen2".to_string(),
                new_holder_pid: Some(9001),
                new_rex_block_id: Some("rex-blk-migrated".to_string()),
            },
            now.saturating_add(5_000),
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));

        assert_eq!(outcome.previous_host, "aspen1");
        assert_eq!(outcome.destination_host, "aspen2");
        assert_eq!(outcome.previous_fence, original_fence);
        assert!(outcome.new_fence > original_fence);
        assert_eq!(outcome.claim.identity, claim.identity);
        assert_eq!(outcome.claim.scope, claim.scope);
        assert_eq!(outcome.claim.state, ClaimState::Open);
        assert_eq!(outcome.claim.holder.host, "aspen2");
        assert_eq!(outcome.claim.holder.session, "sess-rex-1");
        assert_eq!(outcome.claim.initial_fence, Some(original_fence));
        assert_eq!(outcome.claim.holder_pid, Some(9001));
        assert_eq!(
            outcome.claim.rex_block_id.as_deref(),
            Some("rex-blk-migrated")
        );
        assert!(after.next_fence > outcome.new_fence);

        // Competing agent STILL conflicts — scope fence was never dropped!
        let rival_scope =
            crate::scope::parse_scope_text("OnixResearch/kiln crates/kiln-fleet-core")
                .unwrap_or_else(|e| unreachable!("{e:?}"));
        let (_, rival_outcome, _) = decide(
            &after,
            ClaimCommand::Acquire {
                scope: rival_scope,
                holder: FleetAgent {
                    tool: "omp".to_string(),
                    host: "aspen3".to_string(),
                    session: "rival-sess".to_string(),
                },
                purpose: "rival edit".to_string(),
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
                attempt: None,
            },
            &ctx(now.saturating_add(6_000)),
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(matches!(rival_outcome, ClaimOutcome::Conflict(_)));

        // Old fence is rejected for renew/release AND re-transfer!
        let stale_renew = decide(
            &after,
            ClaimCommand::Renew {
                identity: claim.identity.clone(),
                fence: original_fence,
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
            },
            &ctx(now.saturating_add(7_000)),
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected stale fence refusal"));
        assert_eq!(stale_renew.code, "fleet_claim_stale");

        // New fence works cleanly for renew!
        let (_, renewed_outcome, _) = decide(
            &after,
            ClaimCommand::Renew {
                identity: claim.identity.clone(),
                fence: outcome.new_fence,
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
            },
            &ctx(now.saturating_add(8_000)),
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(matches!(renewed_outcome, ClaimOutcome::Renewed(_)));

        // Liveness sweep on old source host does NOT orphan/reap the migrated claim.
        let (_, liveness_out, _) = decide(
            &after,
            ClaimCommand::ReportLiveness {
                host: "aspen1".to_string(),
                live_pids: vec![],
                live_rex_blocks: vec![],
                grace_ms: Some(0),
            },
            &ctx(now.saturating_add(9_000)),
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        let ClaimOutcome::LivenessEvaluated(eval) = liveness_out else {
            unreachable!("expected LivenessEvaluated");
        };
        assert!(eval.orphaned.is_empty());
        assert!(eval.reaped.is_empty());
    }

    #[test]
    fn host_transfer_refuses_stale_fence_revoked_expired_and_wrong_host() {
        let now = 1_800_000_000_000u64;
        let (reg, claim) = acquire_claim(
            &FleetClaimRegistry::default(),
            "OnixResearch/kiln crates/kiln-cli",
            "aspen1",
            "sess-neg",
            now,
        );

        // Stale fence refused.
        let err = transfer_claim_host(
            &reg,
            &ClaimHostTransferCommand {
                identity: claim.identity.clone(),
                fence: claim.fence.saturating_add(99),
                source_host: "aspen1".to_string(),
                destination_host: "aspen2".to_string(),
                new_holder_pid: None,
                new_rex_block_id: None,
            },
            now.saturating_add(1_000),
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "fleet_claim_stale");

        // Wrong source_host refused.
        let err = transfer_claim_host(
            &reg,
            &ClaimHostTransferCommand {
                identity: claim.identity.clone(),
                fence: claim.fence,
                source_host: "aspen3".to_string(),
                destination_host: "aspen2".to_string(),
                new_holder_pid: None,
                new_rex_block_id: None,
            },
            now.saturating_add(1_000),
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "fleet_claim_transfer_holder_mismatch");

        // Same host refused.
        let err = transfer_claim_host(
            &reg,
            &ClaimHostTransferCommand {
                identity: claim.identity.clone(),
                fence: claim.fence,
                source_host: "aspen1".to_string(),
                destination_host: "aspen1".to_string(),
                new_holder_pid: None,
                new_rex_block_id: None,
            },
            now.saturating_add(1_000),
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "fleet_claim_transfer_same_host");

        // Expired claim refused even before Sweep.
        let err = transfer_claim_host(
            &reg,
            &ClaimHostTransferCommand {
                identity: claim.identity.clone(),
                fence: claim.fence,
                source_host: "aspen1".to_string(),
                destination_host: "aspen2".to_string(),
                new_holder_pid: None,
                new_rex_block_id: None,
            },
            claim.expires_ms,
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "fleet_claim_stale");

        // Released/revoked claim refused.
        let (released_reg, _, _) = decide(
            &reg,
            ClaimCommand::Release {
                identity: claim.identity.clone(),
                fence: claim.fence,
                note: "revoked".to_string(),
            },
            &ctx(now.saturating_add(2_000)),
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        let err = transfer_claim_host(
            &released_reg,
            &ClaimHostTransferCommand {
                identity: claim.identity,
                fence: claim.fence,
                source_host: "aspen1".to_string(),
                destination_host: "aspen2".to_string(),
                new_holder_pid: None,
                new_rex_block_id: None,
            },
            now.saturating_add(3_000),
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "fleet_claim_stale");
    }

    #[test]
    fn batch_host_transfer_is_atomic_all_or_nothing() {
        let now = 1_800_000_000_000u64;
        let (reg1, claim1) = acquire_claim(
            &FleetClaimRegistry::default(),
            "OnixResearch/kiln crates/kiln-cli",
            "aspen1",
            "sess-batch",
            now,
        );
        let (reg2, claim2) = acquire_claim(
            &reg1,
            "OnixResearch/onix-core modules/aspen",
            "aspen1",
            "sess-batch",
            now.saturating_add(100),
        );

        // Second claim has stale fence -> entire batch refuses.
        let bad_err = transfer_claim_hosts_batch(
            &reg2,
            &[
                ClaimHostTransferCommand {
                    identity: claim1.identity.clone(),
                    fence: claim1.fence,
                    source_host: "aspen1".to_string(),
                    destination_host: "aspen2".to_string(),
                    new_holder_pid: None,
                    new_rex_block_id: None,
                },
                ClaimHostTransferCommand {
                    identity: claim2.identity.clone(),
                    fence: claim2.fence.saturating_add(50),
                    source_host: "aspen1".to_string(),
                    destination_host: "aspen2".to_string(),
                    new_holder_pid: None,
                    new_rex_block_id: None,
                },
            ],
            now.saturating_add(500),
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(bad_err.code, "fleet_claim_stale");

        // Valid batch migrates both claims monotonically.
        let (reg3, outcomes) = transfer_claim_hosts_batch(
            &reg2,
            &[
                ClaimHostTransferCommand {
                    identity: claim1.identity.clone(),
                    fence: claim1.fence,
                    source_host: "aspen1".to_string(),
                    destination_host: "aspen2".to_string(),
                    new_holder_pid: Some(1234),
                    new_rex_block_id: None,
                },
                ClaimHostTransferCommand {
                    identity: claim2.identity.clone(),
                    fence: claim2.fence,
                    source_host: "aspen1".to_string(),
                    destination_host: "aspen2".to_string(),
                    new_holder_pid: Some(1234),
                    new_rex_block_id: None,
                },
            ],
            now.saturating_add(500),
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(outcomes.len(), 2);
        let first = outcomes.first().unwrap_or_else(|| unreachable!());
        let second = outcomes.get(1).unwrap_or_else(|| unreachable!());
        assert!(first.new_fence < second.new_fence);
        assert!(reg3.next_fence > second.new_fence);
        assert_eq!(
            reg3.claims
                .get(&claim1.identity)
                .map(|c| c.holder.host.as_str()),
            Some("aspen2")
        );
        assert_eq!(
            reg3.claims
                .get(&claim2.identity)
                .map(|c| c.holder.host.as_str()),
            Some("aspen2")
        );
    }
}
