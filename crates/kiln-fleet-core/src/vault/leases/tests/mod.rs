mod alpha;
mod beta;
mod delta;
mod epsilon;
mod gamma;
mod liveness;
mod resources;
mod zeta;

use alloc::string::ToString;

pub(super) const NOW: u64 = 1_800_000_000_000;
pub(super) const COORDINATOR: &str = "britton-desktop";

pub(super) fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn scope(text: &str) -> crate::scope::FleetScope {
    crate::scope::parse_scope_text(text).unwrap_or_else(|_| unreachable!())
}

pub(super) fn agent(tool: &str, host: &str, session: &str) -> super::FleetAgent {
    super::FleetAgent {
        tool: tool.to_string(),
        host: host.to_string(),
        session: session.to_string(),
    }
}

pub(super) fn context<'a>(
    now_ms: u64,
    attempts: &'a [super::AttemptScope],
    foreign: &'a [super::ForeignClaim],
) -> super::ClaimContext<'a> {
    super::ClaimContext {
        now_ms,
        attempts,
        foreign,
        coordinator: COORDINATOR,
    }
}

pub(super) fn acquire_command(text: &str, holder: &super::FleetAgent) -> super::ClaimCommand {
    let parsed = scope(text);
    let lease_ms = super::default_lease_for(&parsed);
    super::ClaimCommand::Acquire {
        scope: parsed,
        holder: holder.clone(),
        purpose: "fleet slice".to_string(),
        lease_ms,
        attempt: None,
    }
}

pub(super) fn granted(
    registry: &super::FleetClaimRegistry,
    command: super::ClaimCommand,
    context: &super::ClaimContext<'_>,
) -> (
    super::FleetClaimRegistry,
    super::FleetClaim,
    alloc::vec::Vec<super::ClaimEffect>,
) {
    match super::decide(registry, command, context) {
        Ok((next, super::ClaimOutcome::Granted(claim), effects)) => (next, claim, effects),
        other => unreachable!("{other:?}"),
    }
}

pub(super) fn outcome(
    registry: &super::FleetClaimRegistry,
    command: super::ClaimCommand,
    context: &super::ClaimContext<'_>,
) -> super::ClaimOutcome {
    super::decide(registry, command, context)
        .map(|(_, outcome, _)| outcome)
        .unwrap_or_else(|diagnostic| unreachable!("{diagnostic:?}"))
}

pub(super) fn refused_code(
    registry: &super::FleetClaimRegistry,
    command: super::ClaimCommand,
    context: &super::ClaimContext<'_>,
) -> alloc::string::String {
    super::decide(registry, command, context)
        .err()
        .map(|diagnostic| diagnostic.code)
        .unwrap_or_else(|| unreachable!())
}

#[test]
// r[verify kiln.fleet.claims] r[verify kiln.fleet.claims.scenario.conflict]
fn conflicts_name_their_source() {
    let other = agent("codex", "aspen1", "s-other");
    let mine = agent("omp", "aspen3", "s-mine");
    let (registry, held, _) = granted(
        &super::FleetClaimRegistry::default(),
        acquire_command("OnixResearch/kiln crates", &other),
        &context(NOW, &[], &[]),
    );
    let attempts = [super::AttemptScope {
        attempt: content('a'),
        scope: scope("OnixResearch/kiln crates/kiln-fleet"),
    }];
    let foreign = [super::ForeignClaim {
        scope: scope("aspen3 system"),
        message_id: "<claim@aspen3>".to_string(),
        author: "aspen3 <aspen3@swarm.local>".to_string(),
        date_unix_ms: NOW - 1_000,
    }];
    let ctx = context(NOW, &attempts, &foreign);

    assert_eq!(
        outcome(
            &registry,
            acquire_command("OnixResearch/kiln crates/kiln-core", &mine),
            &ctx
        ),
        super::ClaimOutcome::Conflict(super::ClaimConflict::Claim {
            identity: held.identity.clone(),
            holder: "codex on aspen1, session s-other".to_string(),
            scope: "onixresearch/kiln crates".to_string(),
        })
    );
    assert_eq!(
        outcome(
            &super::FleetClaimRegistry::default(),
            acquire_command("OnixResearch/kiln crates/kiln-fleet/src", &mine),
            &ctx
        ),
        super::ClaimOutcome::Conflict(super::ClaimConflict::Attempt {
            attempt: content('a'),
            scope: "onixresearch/kiln crates/kiln-fleet".to_string(),
        })
    );
    assert_eq!(
        outcome(
            &registry,
            acquire_command("aspen3 kiln.service", &mine),
            &ctx
        ),
        super::ClaimOutcome::Conflict(super::ClaimConflict::Foreign {
            message_id: "<claim@aspen3>".to_string(),
            author: "aspen3 <aspen3@swarm.local>".to_string(),
            scope: "aspen3 system".to_string(),
        })
    );
    let (_, docs, effects) = granted(
        &registry,
        acquire_command("OnixResearch/kiln docs", &mine),
        &ctx,
    );
    assert_eq!(docs.scope, scope("onixresearch/kiln docs"));
    assert_eq!(effects.len(), 1);
}
