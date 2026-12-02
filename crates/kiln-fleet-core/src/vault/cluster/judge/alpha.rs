/// Structured decision emitted by a separated `@verifier`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum VerdictDecision {
    Approve,
    RequestChanges {
        findings: alloc::vec::Vec<alloc::string::String>,
    },
    Blocked {
        reason: alloc::string::String,
    },
}

/// Recorded verifier verdict bound to an exact candidate commit and author.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifierVerdict {
    pub seq: u64,
    pub verifier: alloc::string::String,
    pub author: alloc::string::String,
    pub commit: alloc::string::String,
    pub repair_round: u32,
    pub decision: VerdictDecision,
    pub recorded_ms: u64,
}

/// Control-plane transition produced by admitting one verifier verdict.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum VerdictOutcome {
    ReadyForPublication {
        commit: alloc::string::String,
    },
    WakeAuthor {
        author: alloc::string::String,
        repair_round: u32,
    },
    Escalated {
        reason: alloc::string::String,
        repair_round: u32,
    },
}

/// Input parameters for admitting one verifier verdict via [`super::submit_verdict`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubmitVerdictInput {
    pub verifier: alloc::string::String,
    pub author: alloc::string::String,
    pub commit: alloc::string::String,
    pub decision: VerdictDecision,
    pub now_ms: u64,
}

pub(super) fn validate_verdict_actors(
    run: &super::super::model::SwarmRun,
    input: &SubmitVerdictInput,
) -> crate::types::CoreResult<()> {
    if run.phase != super::super::model::SwarmRunPhase::Active {
        return Err(crate::support::refusal(
            "fleet_swarm_phase",
            "phase",
            "verdicts may only be submitted for an active swarm run",
        ));
    }
    let verifier_member = run.members.get(&input.verifier).ok_or_else(|| {
        crate::support::refusal(
            "fleet_swarm_member_unknown",
            "verifier",
            "no such verifier member in this swarm run",
        )
    })?;
    if !verifier_member.state.is_active()
        || verifier_member.role != super::super::model::SwarmRole::Verifier
    {
        return Err(crate::support::refusal(
            "fleet_swarm_verifier_only",
            "verifier",
            "only an active verifier member may submit verification verdicts",
        ));
    }
    if input.verifier == input.author {
        return Err(crate::support::refusal(
            "fleet_swarm_verifier_only",
            "author",
            "a verifier cannot verify its own work",
        ));
    }
    let author_member = run.members.get(&input.author).ok_or_else(|| {
        crate::support::refusal(
            "fleet_swarm_member_unknown",
            "author",
            "no such author member in this swarm run",
        )
    })?;
    if author_member.role != super::super::model::SwarmRole::Author {
        return Err(crate::support::refusal(
            "fleet_swarm_verdict_target",
            "author",
            "verdict target must be an author member",
        ));
    }
    if !super::super::model::gamma::valid_commit_sha(&input.commit) {
        return Err(crate::support::refusal(
            "fleet_swarm_commit",
            "commit",
            "verdict commit must be a 40- or 64-character lowercase hex id",
        ));
    }
    validate_decision(&input.decision)
}

pub(super) fn validate_decision(decision: &VerdictDecision) -> crate::types::CoreResult<()> {
    match decision {
        VerdictDecision::Approve => Ok(()),
        VerdictDecision::RequestChanges { findings } => {
            if findings.is_empty() || findings.len() > super::super::model::MAX_VERDICT_FINDINGS {
                return Err(crate::support::refusal(
                    "fleet_swarm_verdict",
                    "findings",
                    "request_changes requires between 1 and 64 findings",
                ));
            }
            for finding in findings {
                if !super::super::model::gamma::valid_body_text(
                    finding,
                    super::super::model::MAX_VERDICT_FINDING_BYTES,
                ) {
                    return Err(crate::support::refusal(
                        "fleet_swarm_verdict",
                        "findings",
                        "verdict finding is empty, oversized, or contains NUL",
                    ));
                }
            }
            Ok(())
        }
        VerdictDecision::Blocked { reason } => {
            if !super::super::model::gamma::valid_body_text(
                reason,
                super::super::model::MAX_ESCALATION_REASON_BYTES,
            ) {
                return Err(crate::support::refusal(
                    "fleet_swarm_verdict",
                    "reason",
                    "blocked verdict reason is empty, oversized, or contains NUL",
                ));
            }
            Ok(())
        }
    }
}
