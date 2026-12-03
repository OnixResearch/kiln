mod alpha;
mod beta;
mod delta;
mod epsilon;
mod gamma;
mod zeta;

use alloc::string::ToString;

pub(super) fn scope(text: &str) -> crate::scope::FleetScope {
    crate::scope::parse_scope_text(text).unwrap_or_else(|error| unreachable!("{error:?}"))
}

pub(super) fn content(ch: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(ch.to_string().repeat(64))
        .unwrap_or_else(|error| unreachable!("{error:?}"))
}

pub(super) fn commit(ch: char) -> alloc::string::String {
    ch.to_string().repeat(40)
}

pub(super) fn base_config() -> super::SwarmRunConfig {
    super::SwarmRunConfig {
        title: "Implement Kiln #118".to_string(),
        envelope: super::SwarmEnvelope {
            allowed_scopes: alloc::vec![scope("OnixResearch/kiln crates/kiln-core")],
        },
        max_concurrency: 4,
        max_repair_rounds: 2,
        budget_ceiling_units: 1_000,
        stale_after_ms: 60_000,
    }
}

pub(super) fn create_run(config: super::SwarmRunConfig) -> super::SwarmRun {
    let (_, run) = super::create_swarm_run(&super::SwarmLedger::default(), config, 1_000)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    run
}

pub(super) fn spawn_request(
    name: &str,
    role: super::SwarmRole,
    member_scope: Option<&str>,
) -> super::SpawnMemberRequest {
    super::SpawnMemberRequest {
        name: name.to_string(),
        role,
        host: "aspen3".to_string(),
        harness: "antigravity".to_string(),
        model: "gemini-3.1-pro".to_string(),
        scope: member_scope.map(scope),
        brief: alloc::format!("Assignment for {name}"),
        attempt: None,
        claim_identity: None,
        claim_fence: None,
    }
}

pub(super) fn acquire_claim(
    scope_text: &str,
    tool: &str,
    host: &str,
    session: &str,
    lease_ms: u64,
) -> (crate::claims::FleetClaimRegistry, crate::claims::FleetClaim) {
    let ctx = crate::claims::ClaimContext {
        now_ms: 1_000,
        attempts: &[],
        foreign: &[],
        coordinator: "britton-desktop",
    };
    let (claims, outcome, _) = crate::claims::decide(
        &crate::claims::FleetClaimRegistry::default(),
        crate::claims::ClaimCommand::Acquire {
            scope: scope(scope_text),
            holder: crate::claims::FleetAgent {
                tool: tool.to_string(),
                host: host.to_string(),
                session: session.to_string(),
            },
            purpose: "swarm test claim".to_string(),
            lease_ms,
            attempt: None,
        },
        &ctx,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let crate::claims::ClaimOutcome::Granted(granted_claim) = outcome else {
        unreachable!("expected granted claim");
    };
    (claims, granted_claim)
}

pub(super) fn spawn_trio(config: super::SwarmRunConfig) -> super::SwarmRun {
    let run = create_run(config);
    let claims = crate::claims::FleetClaimRegistry::default();
    let (run, _, _) = super::admit_spawn(
        &run,
        None,
        spawn_request("coord", super::SwarmRole::Coordinator, None),
        &claims,
        1_100,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (run, _, _) = super::admit_spawn(
        &run,
        Some("coord"),
        spawn_request(
            "author",
            super::SwarmRole::Author,
            Some("OnixResearch/kiln crates/kiln-core/src/fleet"),
        ),
        &claims,
        1_200,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (run, _, _) = super::admit_spawn(
        &run,
        Some("coord"),
        spawn_request("verifier", super::SwarmRole::Verifier, None),
        &claims,
        1_300,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    run
}

pub(super) fn verdict_input(
    verifier: &str,
    author: &str,
    commit_id: alloc::string::String,
    decision: super::VerdictDecision,
    now_ms: u64,
) -> super::SubmitVerdictInput {
    super::SubmitVerdictInput {
        verifier: verifier.to_string(),
        author: author.to_string(),
        commit: commit_id,
        decision,
        now_ms,
    }
}
