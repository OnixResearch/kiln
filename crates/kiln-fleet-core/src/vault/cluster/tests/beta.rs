use alloc::string::ToString;

#[test]
// r[verify kiln.fleet.swarm.verdict]
// r[verify kiln.fleet.swarm.verdict.scenario.repair_and_escalation]
fn verifier_separation_refuses_non_verifier_submitters() {
    let mut config = super::base_config();
    config.max_repair_rounds = 1;
    let run = super::spawn_trio(config);

    for fake in ["author", "coord"] {
        let err = super::super::submit_verdict(
            &run,
            super::verdict_input(
                fake,
                "author",
                super::commit('a'),
                super::super::VerdictDecision::Approve,
                1_400,
            ),
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected non-verifier refusal for {fake}"));
        assert_eq!(err.code, "fleet_swarm_verifier_only");
    }
}

fn run_round_one_changes() -> (
    super::super::SwarmRun,
    super::super::VerifierVerdict,
    super::super::VerdictOutcome,
    super::super::BoardPost,
) {
    let mut config = super::base_config();
    config.max_repair_rounds = 1;
    let run = super::spawn_trio(config);
    let head = run.board.head_seq();
    let (run, _) = super::super::update_member_state(
        &run,
        "author",
        super::super::SwarmMemberState::Waiting { since_seq: head },
        10,
        1_450,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    super::super::submit_verdict(
        &run,
        super::verdict_input(
            "verifier",
            "author",
            super::commit('a'),
            super::super::VerdictDecision::RequestChanges {
                findings: alloc::vec!["missing bounds test".to_string()],
            },
            1_500,
        ),
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"))
}

#[test]
// r[verify kiln.fleet.swarm.verdict]
// r[verify kiln.fleet.swarm.verdict.scenario.repair_and_escalation]
fn verifier_round_one_wake_and_publication_readiness() {
    let (run_r1, verdict1, outcome1, post1) = run_round_one_changes();
    assert_eq!(
        outcome1,
        super::super::VerdictOutcome::WakeAuthor {
            author: "author".to_string(),
            repair_round: 1,
        }
    );
    assert_eq!(verdict1.repair_round, 1);
    assert_eq!(post1.kind, super::super::BoardPostKind::Verdict);
    assert_eq!(
        run_r1.members.get("author").map(|member| &member.state),
        Some(&super::super::SwarmMemberState::Working)
    );
    assert_eq!(run_r1.phase, super::super::SwarmRunPhase::Active);

    let (approved, _, outcome_ok, _) = super::super::submit_verdict(
        &run_r1,
        super::verdict_input(
            "verifier",
            "author",
            super::commit('b'),
            super::super::VerdictDecision::Approve,
            1_600,
        ),
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(
        approved.phase,
        super::super::SwarmRunPhase::ReadyForPublication
    );
    assert_eq!(
        approved.approved_commit.as_deref(),
        Some(super::commit('b').as_str())
    );
    assert_eq!(
        outcome_ok,
        super::super::VerdictOutcome::ReadyForPublication {
            commit: super::commit('b'),
        }
    );
}

#[test]
// r[verify kiln.fleet.swarm.verdict]
// r[verify kiln.fleet.swarm.verdict.scenario.repair_and_escalation]
fn verifier_request_changes_beyond_max_rounds_escalates() {
    let (run_r1, _, _, _) = run_round_one_changes();

    let (escalated, _, outcome_esc, post_esc) = super::super::submit_verdict(
        &run_r1,
        super::verdict_input(
            "verifier",
            "author",
            super::commit('c'),
            super::super::VerdictDecision::RequestChanges {
                findings: alloc::vec!["still failing clippy".to_string()],
            },
            1_650,
        ),
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(escalated.phase, super::super::SwarmRunPhase::Escalated);
    assert!(escalated.escalation_reason.is_some());
    assert_eq!(post_esc.kind, super::super::BoardPostKind::Decision);
    assert!(matches!(
        outcome_esc,
        super::super::VerdictOutcome::Escalated {
            repair_round: 2,
            ..
        }
    ));
}

#[test]
// r[verify kiln.fleet.swarm.verdict]
fn max_sized_verdict_findings_truncate_board_summary_without_self_dos() {
    let run = super::create_run(super::base_config());
    let claims = crate::claims::FleetClaimRegistry::default();
    let (run, _, _) = super::super::admit_spawn(
        &run,
        None,
        super::spawn_request(
            "author",
            super::super::SwarmRole::Author,
            Some("OnixResearch/kiln crates/kiln-core/src/fleet"),
        ),
        &claims,
        1_100,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (run, _, _) = super::super::admit_spawn(
        &run,
        None,
        super::spawn_request("verifier", super::super::SwarmRole::Verifier, None),
        &claims,
        1_200,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let huge_findings: alloc::vec::Vec<alloc::string::String> = (0
        ..super::super::MAX_VERDICT_FINDINGS)
        .map(|index| alloc::format!("finding-{index}-{}", "x".repeat(900)))
        .collect();
    let (_, verdict, _, post) = super::super::submit_verdict(
        &run,
        super::verdict_input(
            "verifier",
            "author",
            super::commit('9'),
            super::super::VerdictDecision::RequestChanges {
                findings: huge_findings.clone(),
            },
            1_300,
        ),
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert!(post.body.len() <= super::super::MAX_POST_BODY_BYTES);
    assert!(post.body.ends_with("..."));
    assert_eq!(
        verdict.decision,
        super::super::VerdictDecision::RequestChanges {
            findings: huge_findings,
        }
    );
}
