//! Holder liveness evaluation and grace-window orphan reaping.

use alloc::collections::BTreeSet;
use alloc::string::ToString;

/// Default grace period before an orphaned claim is reaped (`60_000` ms = 60s).
pub const DEFAULT_ORPHAN_GRACE_MS: u64 = 60_000;
/// Release note recorded when an orphaned claim is automatically reaped.
pub const ORPHANED_RELEASE_REASON: &str = "holder_orphaned";
/// Maximum live PIDs accepted in one host liveness report.
pub const MAX_LIVENESS_PIDS: usize = 4_096;
/// Maximum live Rex block IDs accepted in one host liveness report.
pub const MAX_LIVENESS_REX_BLOCKS: usize = 1_024;

/// Summary of evaluating one host's live holder snapshot against open claims.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LivenessEvaluation {
    /// Host whose claims were evaluated.
    pub host: alloc::string::String,
    /// Open claims confirmed alive during this evaluation.
    pub alive: alloc::vec::Vec<crate::types::ContentId>,
    /// Open claims currently marked orphaned and still within the grace window.
    pub orphaned: alloc::vec::Vec<crate::types::ContentId>,
    /// Claims reaped because their holder remained missing past the grace window.
    pub reaped: alloc::vec::Vec<crate::types::ContentId>,
}

/// Host liveness report inputs evaluated by [`evaluate_liveness`].
pub(super) struct LivenessReport<'a> {
    pub(super) host: &'a str,
    pub(super) live_pids: &'a [u32],
    pub(super) live_rex_blocks: &'a [alloc::string::String],
    pub(super) grace_ms: Option<u64>,
}

/// Validate optional claim-holder liveness identity fields (`holder_pid`, `rex_block_id`).
///
/// # Errors
/// Refuses PID `0` or empty/oversized/non-ASCII/whitespace-bearing `rex_block_id`.
pub fn validate_liveness_identity(
    holder_pid: Option<u32>,
    rex_block_id: Option<&str>,
) -> crate::types::CoreResult<()> {
    if holder_pid == Some(0) {
        return Err(crate::support::refusal(
            "fleet_claim_liveness",
            "holder_pid",
            "holder_pid must be a positive process id",
        ));
    }
    if let Some(block_id) = rex_block_id
        && !crate::support::bounded_token(block_id, super::MAX_REX_BLOCK_ID_BYTES)
    {
        return Err(crate::support::refusal(
            "fleet_claim_liveness",
            "rex_block_id",
            "rex_block_id is empty, oversized, non-ASCII or contains whitespace",
        ));
    }
    Ok(())
}

pub(super) fn evaluate_liveness(
    registry: &super::FleetClaimRegistry,
    report: &LivenessReport<'_>,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    validate_report(report)?;
    let now_ms = context.now_ms;
    let grace_ms = report.grace_ms.unwrap_or(DEFAULT_ORPHAN_GRACE_MS);

    let live_pids: BTreeSet<u32> = report.live_pids.iter().copied().collect();
    let live_blocks: BTreeSet<&str> = report
        .live_rex_blocks
        .iter()
        .map(alloc::string::String::as_str)
        .collect();

    let mut next = registry.clone();
    let mut evaluation = LivenessEvaluation {
        host: report.host.to_string(),
        alive: alloc::vec::Vec::new(),
        orphaned: alloc::vec::Vec::new(),
        reaped: alloc::vec::Vec::new(),
    };
    let mut effects = alloc::vec::Vec::new();
    let mut reaped_ids: BTreeSet<crate::types::ContentId> = BTreeSet::new();

    for claim in next.claims.values_mut() {
        if !claim.is_live(now_ms)
            || claim.holder.host != report.host
            || !claim.has_liveness_identity()
        {
            continue;
        }
        let pid_alive = claim.holder_pid.is_some_and(|pid| live_pids.contains(&pid));
        let block_alive = claim
            .rex_block_id
            .as_deref()
            .is_some_and(|block_id| live_blocks.contains(block_id));
        if pid_alive || block_alive {
            claim.last_heartbeat_ms = Some(now_ms);
            claim.orphaned_since_ms = None;
            evaluation.alive.push(claim.identity.clone());
        } else {
            let orphaned_since = *claim.orphaned_since_ms.get_or_insert(now_ms);
            if now_ms.saturating_sub(orphaned_since) >= grace_ms {
                claim.state = super::ClaimState::Released {
                    at_ms: now_ms,
                    note: ORPHANED_RELEASE_REASON.to_string(),
                };
                claim.release_mirror = super::MirrorStatus::Pending;
                effects.extend(super::checks::release_effect(claim, context.coordinator)?);
                reaped_ids.insert(claim.identity.clone());
                evaluation.reaped.push(claim.identity.clone());
            } else {
                evaluation.orphaned.push(claim.identity.clone());
            }
        }
    }

    if !reaped_ids.is_empty() {
        next.waiters
            .retain(|waiter| !reaped_ids.contains(&waiter.claim_identity));
    }

    Ok((
        next,
        super::ClaimOutcome::LivenessEvaluated(evaluation),
        effects,
    ))
}

fn validate_report(report: &LivenessReport<'_>) -> crate::types::CoreResult<()> {
    if !crate::support::bounded_token(report.host, super::MAX_AGENT_FIELD_BYTES) {
        return Err(crate::support::refusal(
            "fleet_claim_liveness",
            "host",
            "host is empty, oversized, non-ASCII or contains whitespace",
        ));
    }
    if report.live_pids.len() > MAX_LIVENESS_PIDS {
        return Err(crate::support::refusal(
            "fleet_claim_liveness",
            "live_pids",
            "live_pids exceeds maximum report bound",
        ));
    }
    if report.live_rex_blocks.len() > MAX_LIVENESS_REX_BLOCKS {
        return Err(crate::support::refusal(
            "fleet_claim_liveness",
            "live_rex_blocks",
            "live_rex_blocks exceeds maximum report bound",
        ));
    }
    for block_id in report.live_rex_blocks {
        if !crate::support::bounded_token(block_id, super::MAX_REX_BLOCK_ID_BYTES) {
            return Err(crate::support::refusal(
                "fleet_claim_liveness",
                "live_rex_blocks",
                "rex block id is empty, oversized, non-ASCII or contains whitespace",
            ));
        }
    }
    Ok(())
}
