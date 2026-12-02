use alloc::string::ToString;

fn paused_author_run(
    checkpoint: alloc::string::String,
    attempt_id: crate::types::ContentId,
) -> (super::super::SwarmRun, super::super::SwarmRun, u64) {
    let run = super::create_run(super::base_config());
    let claims = crate::claims::FleetClaimRegistry::default();
    let mut author_req = super::spawn_request(
        "author",
        super::super::SwarmRole::Author,
        Some("OnixResearch/kiln crates/kiln-core/src/fleet"),
    );
    author_req.attempt = Some(attempt_id);
    let (run, _, _) = super::super::admit_spawn(&run, None, author_req, &claims, 1_100)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (run, post) = super::super::post_to_board(
        &run,
        super::super::BoardPostInput {
            sender: "author".to_string(),
            kind: super::super::BoardPostKind::Status,
            mentions: alloc::vec![super::super::MentionTarget::All],
            body: "Halfway through core types".to_string(),
            in_reply_to: None,
            candidate_commit: None,
            now_ms: 1_200,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (paused, _) = super::super::update_member_state(
        &run,
        "author",
        super::super::SwarmMemberState::PausedQuota {
            checkpoint_commit: Some(checkpoint),
            board_cursor: post.seq,
            reason: "429 quota exhausted".to_string(),
            paused_ms: 1_300,
        },
        25,
        1_300,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    (run, paused, post.seq)
}

#[test]
// r[verify kiln.fleet.swarm.watchdog]
// r[verify kiln.fleet.swarm.watchdog.scenario.quota_failover]
fn quota_failover_preserves_cursor_checkpoint_and_attempt_lineage() {
    let claims = crate::claims::FleetClaimRegistry::default();
    let attempt_id = super::content('e');
    let checkpoint = super::commit('f');
    let (working, paused, post_seq) = paused_author_run(checkpoint.clone(), attempt_id.clone());

    let err = super::super::apply_quota_failover(
        &working,
        super::super::QuotaFailoverRequest {
            member: "author".to_string(),
            replacement_model: "claude-opus-4-6".to_string(),
            replacement_harness: Some("claude-code".to_string()),
            replacement_host: Some("aspen2".to_string()),
            reason: None,
        },
        1_250,
    )
    .err()
    .unwrap_or_else(|| unreachable!("expected failover state refusal"));
    assert_eq!(err.code, "fleet_swarm_failover_state");

    let actions = super::super::evaluate_watchdog(&paused, &claims, 1_350);
    assert!(matches!(
        actions.as_slice(),
        [super::super::WatchdogAction::QuotaFailoverCandidate {
            member,
            checkpoint_commit,
            board_cursor,
            ..
        }] if member == "author"
            && checkpoint_commit.as_deref() == Some(checkpoint.as_str())
            && *board_cursor == post_seq
    ));

    let (resumed, updated_member, failover_post) = super::super::apply_quota_failover(
        &paused,
        super::super::QuotaFailoverRequest {
            member: "author".to_string(),
            replacement_model: "claude-opus-4-6".to_string(),
            replacement_harness: Some("claude-code".to_string()),
            replacement_host: Some("aspen2".to_string()),
            reason: Some("failover to backup provider".to_string()),
        },
        1_400,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));

    assert_eq!(
        updated_member.state,
        super::super::SwarmMemberState::Working
    );
    assert_eq!(updated_member.model, "claude-opus-4-6");
    assert_eq!(updated_member.harness, "claude-code");
    assert_eq!(updated_member.host, "aspen2");
    assert_eq!(updated_member.last_read_seq, post_seq);
    assert_eq!(updated_member.attempt_lineage, alloc::vec![attempt_id]);
    assert_eq!(updated_member.failover_count, 1);
    assert_eq!(updated_member.budget_draw, 25);
    assert_eq!(failover_post.kind, super::super::BoardPostKind::Failover);
    assert_eq!(
        failover_post.candidate_commit.as_deref(),
        Some(checkpoint.as_str())
    );
    assert_eq!(resumed.board.head_seq(), failover_post.seq);
}

#[test]
// r[verify kiln.fleet.swarm.watchdog]
// r[verify kiln.fleet.swarm.watchdog.scenario.quota_failover]
fn quota_failover_refuses_cross_host_move_when_holding_bound_claim() {
    let (claims_with_grant, bound_claim) = super::acquire_claim(
        "OnixResearch/kiln crates/kiln-core/src/fleet",
        "antigravity",
        "aspen3",
        "claimed-author",
        600_000,
    );
    let mut claimed_req = super::spawn_request(
        "claimed-author",
        super::super::SwarmRole::Author,
        Some("OnixResearch/kiln crates/kiln-core/src/fleet"),
    );
    claimed_req.claim_identity = Some(bound_claim.identity);
    claimed_req.claim_fence = Some(bound_claim.fence);
    let run = super::create_run(super::base_config());
    let (run, _, _) = super::super::admit_spawn(&run, None, claimed_req, &claims_with_grant, 1_100)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (run, _) = super::super::update_member_state(
        &run,
        "claimed-author",
        super::super::SwarmMemberState::PausedQuota {
            checkpoint_commit: Some(super::commit('f')),
            board_cursor: 1,
            reason: "429 quota".to_string(),
            paused_ms: 1_200,
        },
        10,
        1_200,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));

    let cross_host_err = super::super::apply_quota_failover(
        &run,
        super::super::QuotaFailoverRequest {
            member: "claimed-author".to_string(),
            replacement_model: "claude-opus-4-6".to_string(),
            replacement_harness: Some("claude-code".to_string()),
            replacement_host: Some("aspen2".to_string()),
            reason: None,
        },
        1_300,
    )
    .err()
    .unwrap_or_else(|| unreachable!("expected cross-host claim failover refusal"));
    assert_eq!(cross_host_err.code, "fleet_swarm_failover_claim_host");

    let (_, same_host_member, _) = super::super::apply_quota_failover(
        &run,
        super::super::QuotaFailoverRequest {
            member: "claimed-author".to_string(),
            replacement_model: "claude-opus-4-6".to_string(),
            replacement_harness: Some("claude-code".to_string()),
            replacement_host: Some("aspen3".to_string()),
            reason: None,
        },
        1_300,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(same_host_member.host, "aspen3");
    assert_eq!(same_host_member.model, "claude-opus-4-6");
}
