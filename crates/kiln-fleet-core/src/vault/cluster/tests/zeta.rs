use alloc::string::ToString;

fn working_author_run(attempt_id: crate::types::ContentId) -> (super::super::SwarmRun, u64) {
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
            body: "Initial analysis complete".to_string(),
            in_reply_to: None,
            candidate_commit: None,
            now_ms: 1_200,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let run = super::super::advance_read_cursor(&run, "author", post.seq)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    (run, post.seq)
}

#[test]
fn transient_503_errors_below_threshold_remain_retryable_then_auto_failover_at_bound() {
    assert_eq!(super::super::MAX_CONSECUTIVE_CAPACITY_ERRORS, 3);
    let claims = crate::claims::FleetClaimRegistry::default();
    let attempt_id = super::content('a');
    let checkpoint = super::commit('b');
    let (run, cursor_seq) = working_author_run(attempt_id.clone());

    // 1st transient 503: retryable, no premature failover.
    let (run1, member1, outcome1) = super::super::record_capacity_failure(
        &run,
        super::super::CapacityFailureInput {
            member: "author".to_string(),
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            checkpoint_commit: None,
            detail: Some("503 UNAVAILABLE (no capacity)".to_string()),
            now_ms: 1_300,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(member1.state, super::super::SwarmMemberState::Working);
    assert_eq!(member1.consecutive_capacity_errors, 1);
    assert_eq!(
        member1.last_capacity_failure,
        Some(super::super::CapacityFailureKind::Http503Unavailable)
    );
    assert!(!member1.capacity_failover_due());
    assert_eq!(
        outcome1,
        super::super::CapacityFailureOutcome::Retryable {
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            consecutive_errors: 1,
            remaining_before_failover: 2,
        }
    );
    assert!(super::super::evaluate_watchdog(&run1, &claims, 1_350).is_empty());

    // Premature capacity failover must be refused after only 1 error.
    let early_err = super::super::apply_capacity_failover(
        &run1,
        super::super::QuotaFailoverRequest {
            member: "author".to_string(),
            replacement_model: "claude-opus-4-6".to_string(),
            replacement_harness: None,
            replacement_host: None,
            reason: None,
        },
        1_360,
    )
    .err()
    .unwrap_or_else(|| unreachable!("expected refusal below capacity error bound"));
    assert_eq!(early_err.code, "fleet_swarm_failover_state");

    // 2nd transient 503: still retryable, no premature failover.
    let (run2, member2, outcome2) = super::super::record_capacity_failure(
        &run1,
        super::super::CapacityFailureInput {
            member: "author".to_string(),
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            checkpoint_commit: None,
            detail: Some("503 UNAVAILABLE (no capacity)".to_string()),
            now_ms: 1_400,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(member2.state, super::super::SwarmMemberState::Working);
    assert_eq!(member2.consecutive_capacity_errors, 2);
    assert!(!member2.capacity_failover_due());
    assert_eq!(
        outcome2,
        super::super::CapacityFailureOutcome::Retryable {
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            consecutive_errors: 2,
            remaining_before_failover: 1,
        }
    );
    assert!(super::super::evaluate_watchdog(&run2, &claims, 1_450).is_empty());

    // 3rd transient 503 (== MAX_CONSECUTIVE_CAPACITY_ERRORS): triggers failover!
    let (run3, member3, outcome3) = super::super::record_capacity_failure(
        &run2,
        super::super::CapacityFailureInput {
            member: "author".to_string(),
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            checkpoint_commit: Some(checkpoint.clone()),
            detail: Some("503 UNAVAILABLE (no capacity)".to_string()),
            now_ms: 1_500,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(member3.consecutive_capacity_errors, 3);
    assert!(member3.capacity_failover_due());
    assert!(matches!(
        &member3.state,
        super::super::SwarmMemberState::PausedQuota {
            checkpoint_commit,
            board_cursor,
            paused_ms: 1_500,
            ..
        } if checkpoint_commit.as_deref() == Some(checkpoint.as_str())
            && *board_cursor == cursor_seq
    ));
    assert!(matches!(
        outcome3,
        super::super::CapacityFailureOutcome::FailoverRequired {
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            consecutive_errors: 3,
            board_cursor,
            ..
        } if board_cursor == cursor_seq
    ));

    let actions = super::super::evaluate_watchdog(&run3, &claims, 1_550);
    assert!(matches!(
        actions.as_slice(),
        [super::super::WatchdogAction::CapacityFailoverCandidate {
            member,
            failure_kind: super::super::CapacityFailureKind::Http503Unavailable,
            consecutive_errors: 3,
            checkpoint_commit,
            board_cursor,
            ..
        }] if member == "author"
            && checkpoint_commit.as_deref() == Some(checkpoint.as_str())
            && *board_cursor == cursor_seq
    ));

    // Apply failover: preserves board_cursor, checkpoint, and attempt_lineage,
    // and clears consecutive capacity error counters.
    let (resumed, updated, failover_post) = super::super::apply_capacity_failover(
        &run3,
        super::super::QuotaFailoverRequest {
            member: "author".to_string(),
            replacement_model: "claude-sonnet-4-6".to_string(),
            replacement_harness: Some("claude-code".to_string()),
            replacement_host: None,
            reason: Some("auto-failover after repeated 503 capacity errors".to_string()),
        },
        1_600,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(updated.state, super::super::SwarmMemberState::Working);
    assert_eq!(updated.model, "claude-sonnet-4-6");
    assert_eq!(updated.harness, "claude-code");
    assert_eq!(updated.last_read_seq, cursor_seq);
    assert_eq!(updated.attempt_lineage, alloc::vec![attempt_id]);
    assert_eq!(updated.failover_count, 1);
    assert_eq!(updated.consecutive_capacity_errors, 0);
    assert_eq!(updated.last_capacity_failure, None);
    assert_eq!(failover_post.kind, super::super::BoardPostKind::Failover);
    assert_eq!(
        failover_post.candidate_commit.as_deref(),
        Some(checkpoint.as_str())
    );
    assert!(super::super::evaluate_watchdog(&resumed, &claims, 1_650).is_empty());
}

#[test]
fn quota_exhausted_triggers_immediate_failover_on_first_occurrence() {
    let claims = crate::claims::FleetClaimRegistry::default();
    let attempt_id = super::content('c');
    let checkpoint = super::commit('d');
    let (run, cursor_seq) = working_author_run(attempt_id.clone());

    let (paused, member, outcome) = super::super::record_capacity_failure(
        &run,
        super::super::CapacityFailureInput {
            member: "author".to_string(),
            kind: super::super::CapacityFailureKind::QuotaExhausted,
            checkpoint_commit: Some(checkpoint.clone()),
            detail: None,
            now_ms: 1_300,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(member.consecutive_capacity_errors, 1);
    assert!(member.capacity_failover_due());
    assert!(matches!(
        outcome,
        super::super::CapacityFailureOutcome::FailoverRequired {
            kind: super::super::CapacityFailureKind::QuotaExhausted,
            consecutive_errors: 1,
            board_cursor,
            ..
        } if board_cursor == cursor_seq
    ));

    let actions = super::super::evaluate_watchdog(&paused, &claims, 1_350);
    assert!(matches!(
        actions.as_slice(),
        [super::super::WatchdogAction::CapacityFailoverCandidate {
            member,
            failure_kind: super::super::CapacityFailureKind::QuotaExhausted,
            consecutive_errors: 1,
            checkpoint_commit,
            board_cursor,
            ..
        }] if member == "author"
            && checkpoint_commit.as_deref() == Some(checkpoint.as_str())
            && *board_cursor == cursor_seq
    ));

    // Existing apply_quota_failover also seamlessly handles capacity-paused members.
    let (_, resumed_member, post) = super::super::apply_quota_failover(
        &paused,
        super::super::QuotaFailoverRequest {
            member: "author".to_string(),
            replacement_model: "claude-opus-4-6".to_string(),
            replacement_harness: None,
            replacement_host: None,
            reason: None,
        },
        1_400,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(resumed_member.consecutive_capacity_errors, 0);
    assert_eq!(resumed_member.last_capacity_failure, None);
    assert_eq!(resumed_member.last_read_seq, cursor_seq);
    assert_eq!(resumed_member.attempt_lineage, alloc::vec![attempt_id]);
    assert_eq!(post.candidate_commit.as_deref(), Some(checkpoint.as_str()));
}

#[test]
fn board_progress_resets_transient_capacity_counter_and_watchdog_pass_pauses_due_working_member() {
    let claims = crate::claims::FleetClaimRegistry::default();
    let attempt_id = super::content('e');
    let (run, cursor_seq) = working_author_run(attempt_id.clone());

    // Two 429 rate-limit errors, followed by a successful Status post, must reset the counter.
    let (run, _, _) = super::super::record_capacity_failure(
        &run,
        super::super::CapacityFailureInput {
            member: "author".to_string(),
            kind: super::super::CapacityFailureKind::RateLimited,
            checkpoint_commit: None,
            detail: None,
            now_ms: 1_300,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (run, _, _) = super::super::record_capacity_failure(
        &run,
        super::super::CapacityFailureInput {
            member: "author".to_string(),
            kind: super::super::CapacityFailureKind::RateLimited,
            checkpoint_commit: None,
            detail: None,
            now_ms: 1_400,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (run, status_post) = super::super::post_to_board(
        &run,
        super::super::BoardPostInput {
            sender: "author".to_string(),
            kind: super::super::BoardPostKind::Status,
            mentions: alloc::vec![],
            body: "Recovered after transient rate limit".to_string(),
            in_reply_to: None,
            candidate_commit: None,
            now_ms: 1_500,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let recovered = run
        .members
        .get("author")
        .unwrap_or_else(|| unreachable!("author must exist"));
    assert_eq!(recovered.consecutive_capacity_errors, 0);
    assert_eq!(recovered.last_capacity_failure, None);

    // If a working member already reached the threshold directly (e.g. from imported state),
    // evaluate_watchdog emits CapacityFailoverCandidate and record_watchdog_pass pauses it cleanly.
    let mut due_run = super::super::advance_read_cursor(&run, "author", status_post.seq)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    if let Some(member) = due_run.members.get_mut("author") {
        member.consecutive_capacity_errors = super::super::MAX_CONSECUTIVE_CAPACITY_ERRORS;
        member.last_capacity_failure = Some(super::super::CapacityFailureKind::Http503Unavailable);
    }

    let (applied_run, actions, wd_post) =
        super::super::record_watchdog_pass(&due_run, &claims, true, 1_600)
            .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert!(matches!(
        actions.as_slice(),
        [super::super::WatchdogAction::CapacityFailoverCandidate {
            member,
            failure_kind: super::super::CapacityFailureKind::Http503Unavailable,
            consecutive_errors: 3,
            board_cursor,
            ..
        }] if member == "author" && *board_cursor == status_post.seq && *board_cursor > cursor_seq
    ));
    assert_eq!(
        wd_post.map(|post| post.kind),
        Some(super::super::BoardPostKind::Watchdog)
    );
    let paused_member = applied_run
        .members
        .get("author")
        .unwrap_or_else(|| unreachable!("author must exist"));
    assert!(matches!(
        paused_member.state,
        super::super::SwarmMemberState::PausedQuota { board_cursor, .. }
            if board_cursor == status_post.seq
    ));
    assert_eq!(paused_member.attempt_lineage, alloc::vec![attempt_id]);
}

#[test]
fn capacity_failure_refuses_invalid_inputs_and_deserializes_legacy_member_json() {
    let attempt_id = super::content('1');
    let (run, _) = working_author_run(attempt_id);

    // Unknown member refused.
    let unknown_err = super::super::record_capacity_failure(
        &run,
        super::super::CapacityFailureInput {
            member: "ghost".to_string(),
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            checkpoint_commit: None,
            detail: None,
            now_ms: 1_300,
        },
    )
    .err()
    .unwrap_or_else(|| unreachable!("expected unknown member refusal"));
    assert_eq!(unknown_err.code, "fleet_swarm_member_unknown");

    // Invalid checkpoint commit refused.
    let bad_commit_err = super::super::record_capacity_failure(
        &run,
        super::super::CapacityFailureInput {
            member: "author".to_string(),
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            checkpoint_commit: Some("not-a-sha".to_string()),
            detail: None,
            now_ms: 1_300,
        },
    )
    .err()
    .unwrap_or_else(|| unreachable!("expected invalid commit refusal"));
    assert_eq!(bad_commit_err.code, "fleet_swarm_commit");

    // Control characters in detail refused.
    let bad_detail_err = super::super::record_capacity_failure(
        &run,
        super::super::CapacityFailureInput {
            member: "author".to_string(),
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            checkpoint_commit: None,
            detail: Some("503\ninjected".to_string()),
            now_ms: 1_300,
        },
    )
    .err()
    .unwrap_or_else(|| unreachable!("expected invalid detail refusal"));
    assert_eq!(bad_detail_err.code, "fleet_swarm_pause_reason");

    // Retired member refused.
    let (retired_run, _) = super::super::update_member_state(
        &run,
        "author",
        super::super::SwarmMemberState::Retired,
        0,
        1_300,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let ended_err = super::super::record_capacity_failure(
        &retired_run,
        super::super::CapacityFailureInput {
            member: "author".to_string(),
            kind: super::super::CapacityFailureKind::Http503Unavailable,
            checkpoint_commit: None,
            detail: None,
            now_ms: 1_400,
        },
    )
    .err()
    .unwrap_or_else(|| unreachable!("expected ended member refusal"));
    assert_eq!(ended_err.code, "fleet_swarm_member_ended");

    // Legacy SwarmMember JSON without capacity tracking fields deserializes cleanly.
    let legacy_json = r#"{
        "name": "author",
        "role": "author",
        "state": {"state": "working"},
        "host": "aspen3",
        "harness": "antigravity",
        "model": "gemini-4-neon-high",
        "scope": null,
        "claim_identity": null,
        "claim_fence": null,
        "attempt_lineage": [],
        "budget_draw": 0,
        "last_read_seq": 2,
        "last_post_seq": 2,
        "spawned_ms": 1000,
        "observed_ms": 1200,
        "failover_count": 0
    }"#;
    let decoded: super::super::SwarmMember = serde_json::from_str(legacy_json)
        .unwrap_or_else(|error| unreachable!("legacy SwarmMember JSON must deserialize: {error}"));
    assert_eq!(decoded.consecutive_capacity_errors, 0);
    assert_eq!(decoded.last_capacity_failure, None);
    assert!(!decoded.capacity_failover_due());
}
