fn assert_verdict_spoof_refusals(
    fixture: &crate::support::harness::Fixture,
    swarm_id: &str,
    commit_sha: &str,
) {
    let peer = crate::support::harness::PEER;
    let verdicts = format!("/v1/swarms/{swarm_id}/verdicts");
    let bad_verdict = fixture.call(
        peer,
        "POST",
        &verdicts,
        Some(serde_json::json!({
            "verifier": "author-1",
            "author": "author-1",
            "commit": commit_sha,
            "verdict": "approve"
        })),
    );
    assert_eq!(bad_verdict.status, 403, "{}", bad_verdict.body);

    let spoof_verdict = fixture.call(
        peer,
        "POST",
        &verdicts,
        Some(serde_json::json!({
            "verifier": "verifier-1",
            "author": "author-1",
            "commit": commit_sha,
            "verdict": "approve"
        })),
    );
    assert_eq!(spoof_verdict.status, 403, "{}", spoof_verdict.body);
    assert_eq!(
        crate::support::harness::text(&spoof_verdict.body, "/code"),
        "fleet_swarm_host_mismatch"
    );
}

pub(super) fn assert_spoofing_refusals(
    fixture: &crate::support::harness::Fixture,
    swarm_id: &str,
    commit_sha: &str,
) {
    assert_verdict_spoof_refusals(fixture, swarm_id, commit_sha);
    let peer = crate::support::harness::PEER;
    let spoof_post = fixture.call(
        peer,
        "POST",
        &format!("/v1/swarms/{swarm_id}/board"),
        Some(serde_json::json!({
            "sender": "verifier-1",
            "kind": "status",
            "mentions": [],
            "body": "spoofed verifier status"
        })),
    );
    assert_eq!(spoof_post.status, 403, "{}", spoof_post.body);
    assert_eq!(
        crate::support::harness::text(&spoof_post.body, "/code"),
        "fleet_swarm_host_mismatch"
    );

    let spoof_state = fixture.call(
        peer,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(serde_json::json!({
            "action": "update_state",
            "member": "verifier-1",
            "state": { "state": "retired" }
        })),
    );
    assert_eq!(spoof_state.status, 403, "{}", spoof_state.body);
    assert_eq!(
        crate::support::harness::text(&spoof_state.body, "/code"),
        "fleet_swarm_host_mismatch"
    );
}

fn assert_peer_watchdog_and_failover_refusals(
    fixture: &crate::support::harness::Fixture,
    swarm_id: &str,
) {
    let peer = crate::support::harness::PEER;
    let wd_path = format!("/v1/swarms/{swarm_id}/watchdog");
    let peer_wd_apply = fixture.call(
        peer,
        "POST",
        &wd_path,
        Some(serde_json::json!({ "apply": true })),
    );
    assert_eq!(peer_wd_apply.status, 403, "{}", peer_wd_apply.body);
    let peer_wd_read = fixture.call(
        peer,
        "POST",
        &wd_path,
        Some(serde_json::json!({ "apply": false })),
    );
    assert_eq!(peer_wd_read.status, 200, "{}", peer_wd_read.body);

    let peer_failover = fixture.call(
        peer,
        "POST",
        &format!("/v1/swarms/{swarm_id}/failover"),
        Some(serde_json::json!({
            "member": "author-1",
            "replacement_model": "claude-opus-4-6"
        })),
    );
    assert_eq!(peer_failover.status, 403, "{}", peer_failover.body);
}

pub(super) fn assert_failover_and_verdict(
    fixture: &crate::support::harness::Fixture,
    swarm_id: &str,
    commit_sha: &str,
) {
    assert_peer_watchdog_and_failover_refusals(fixture, swarm_id);
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let paused = fixture.call(
        peer,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(serde_json::json!({
            "action": "update_state",
            "member": "author-1",
            "state": {
                "state": "paused_quota",
                "checkpoint_commit": commit_sha,
                "board_cursor": 3,
                "reason": "quota exhausted",
                "paused_ms": 1_000
            },
            "budget_draw_delta": 20
        })),
    );
    assert_eq!(paused.status, 200, "{}", paused.body);

    let failover = fixture.call(
        coord,
        "POST",
        &format!("/v1/swarms/{swarm_id}/failover"),
        Some(serde_json::json!({
            "member": "author-1",
            "replacement_model": "claude-opus-4-6",
            "replacement_harness": "claude-code",
            "reason": "switched provider"
        })),
    );
    assert_eq!(failover.status, 200, "{}", failover.body);
    assert_eq!(
        crate::support::harness::text(&failover.body, "/member/model"),
        "claude-opus-4-6"
    );
    assert_eq!(
        failover.body.pointer("/member/last_read_seq"),
        Some(&serde_json::json!(3))
    );
    assert_eq!(
        crate::support::harness::text(&failover.body, "/post/candidate_commit"),
        commit_sha
    );

    let approved = fixture.call(
        coord,
        "POST",
        &format!("/v1/swarms/{swarm_id}/verdicts"),
        Some(serde_json::json!({
            "verifier": "verifier-1",
            "author": "author-1",
            "commit": commit_sha,
            "verdict": "approve"
        })),
    );
    assert_eq!(approved.status, 201, "{}", approved.body);
    assert_eq!(
        crate::support::harness::text(&approved.body, "/outcome/outcome"),
        "ready_for_publication"
    );
}

pub(super) fn assert_board_graph_and_method(
    fixture: &crate::support::harness::Fixture,
    swarm_id: &str,
) {
    let coord = crate::support::harness::COORDINATOR;
    let board = fixture.call(
        coord,
        "GET",
        &format!("/v1/swarms/{swarm_id}/board?since=2&limit=10"),
        None,
    );
    assert_eq!(board.status, 200, "{}", board.body);
    assert!(
        board
            .body
            .pointer("/posts")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|posts| posts.len() >= 3)
    );

    let graph_early = fixture.call(
        coord,
        "GET",
        &format!("/v1/swarms/{swarm_id}/graph?up_to_seq=2"),
        None,
    );
    assert_eq!(graph_early.status, 200, "{}", graph_early.body);
    assert_eq!(
        graph_early.body.pointer("/graph/up_to_seq"),
        Some(&serde_json::json!(2))
    );
    let graph_after_handoff = fixture.call(
        coord,
        "GET",
        &format!("/v1/swarms/{swarm_id}/graph?up_to_seq=3"),
        None,
    );
    assert_eq!(graph_after_handoff.status, 200);
    assert!(
        graph_after_handoff
            .body
            .pointer("/graph/edges")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|edges| edges.iter().any(|edge| {
                crate::support::harness::text(edge, "/from") == "author-1"
                    && crate::support::harness::text(edge, "/to") == "verifier-1"
                    && edge.pointer("/weight") == Some(&serde_json::json!(1))
            }))
    );

    let bad_method = fixture.call(coord, "DELETE", &format!("/v1/swarms/{swarm_id}"), None);
    assert_eq!(bad_method.status, 405);
}
