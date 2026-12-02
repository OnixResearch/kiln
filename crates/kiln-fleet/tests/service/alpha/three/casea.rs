fn create_swarm_and_assert_list(fixture: &crate::support::harness::Fixture) -> String {
    let coord = crate::support::harness::COORDINATOR;
    let created = fixture.call(
        coord,
        "POST",
        "/v1/swarms",
        Some(serde_json::json!({
            "title": "Kiln #118 control plane",
            "allowed_scopes": ["OnixResearch/kiln crates/kiln-core"],
            "max_concurrency": 3,
            "max_repair_rounds": 1,
            "budget_ceiling_units": 500,
            "stale_after_ms": 60_000
        })),
    );
    assert_eq!(created.status, 201, "{}", created.body);
    let swarm_id = crate::support::harness::text(&created.body, "/swarm/identity").to_owned();
    assert_eq!(swarm_id.len(), 64);

    let listed = fixture.call(coord, "GET", "/v1/swarms", None);
    assert_eq!(listed.status, 200);
    assert_eq!(
        listed
            .body
            .pointer("/swarms")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let fetched = fixture.call(coord, "GET", &format!("/v1/swarms/{swarm_id}"), None);
    assert_eq!(fetched.status, 200);
    swarm_id
}

fn assert_delegation_refusals(fixture: &crate::support::harness::Fixture, swarm_id: &str) {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let members = format!("/v1/swarms/{swarm_id}/members");
    let widened = fixture.call(
        coord,
        "POST",
        &members,
        Some(serde_json::json!({
            "name": "bad-author",
            "role": "author",
            "harness": "omp",
            "model": "gpt-5",
            "scope": "OnixResearch/kiln .",
            "brief": "Try widening"
        })),
    );
    assert_eq!(widened.status, 403, "{}", widened.body);

    let bad_verifier = fixture.call(
        coord,
        "POST",
        &members,
        Some(serde_json::json!({
            "name": "bad-verifier",
            "role": "verifier",
            "harness": "claude-code",
            "model": "claude-opus-4-6",
            "scope": "OnixResearch/kiln crates/kiln-core/src/fleet",
            "brief": "Should fail"
        })),
    );
    assert_eq!(bad_verifier.status, 403, "{}", bad_verifier.body);

    let peer_create = fixture.call(
        peer,
        "POST",
        "/v1/swarms",
        Some(serde_json::json!({
            "title": "Unauthorized",
            "allowed_scopes": ["OnixResearch/kiln crates/kiln-core"]
        })),
    );
    assert_eq!(peer_create.status, 403, "{}", peer_create.body);

    let peer_spawn = fixture.call(
        peer,
        "POST",
        &members,
        Some(serde_json::json!({
            "name": "rogue",
            "role": "author",
            "harness": "omp",
            "model": "gpt-5",
            "scope": "OnixResearch/kiln crates/kiln-core/src/fleet",
            "brief": "Unauthorized spawn"
        })),
    );
    assert_eq!(peer_spawn.status, 403, "{}", peer_spawn.body);
}

fn assert_spawn_and_overlap(fixture: &crate::support::harness::Fixture, swarm_id: &str) {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let members = format!("/v1/swarms/{swarm_id}/members");
    let author = fixture.call(
        coord,
        "POST",
        &members,
        Some(serde_json::json!({
            "name": "author-1",
            "role": "author",
            "host": peer,
            "harness": "antigravity",
            "model": "gemini-3.1-pro",
            "scope": "OnixResearch/kiln crates/kiln-core/src/fleet",
            "brief": "Implement swarm core"
        })),
    );
    assert_eq!(author.status, 201, "{}", author.body);
    assert_eq!(
        crate::support::harness::text(&author.body, "/member/host"),
        peer
    );

    let overlap = fixture.call(
        coord,
        "POST",
        &members,
        Some(serde_json::json!({
            "name": "author-2",
            "role": "author",
            "harness": "omp",
            "model": "gpt-5",
            "scope": "OnixResearch/kiln crates/kiln-core/src/fleet/swarm",
            "brief": "Overlaps author-1"
        })),
    );
    assert_eq!(overlap.status, 409, "{}", overlap.body);

    let verifier = fixture.call(
        coord,
        "POST",
        &members,
        Some(serde_json::json!({
            "name": "verifier-1",
            "role": "verifier",
            "harness": "claude-code",
            "model": "claude-opus-4-6",
            "brief": "Audit author-1"
        })),
    );
    assert_eq!(verifier.status, 201, "{}", verifier.body);
}

fn assert_forged_and_parked(fixture: &crate::support::harness::Fixture, swarm_id: &str) {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let forged = fixture.call(
        peer,
        "POST",
        &format!("/v1/swarms/{swarm_id}/board"),
        Some(serde_json::json!({
            "sender": "author-1",
            "kind": "verdict",
            "mentions": [],
            "body": "APPROVE"
        })),
    );
    assert_eq!(forged.status, 403, "{}", forged.body);

    let parked = fixture.call(
        coord,
        "POST",
        &format!("/v1/swarms/{swarm_id}/members"),
        Some(serde_json::json!({
            "action": "update_state",
            "member": "verifier-1",
            "state": { "state": "waiting", "since_seq": 2 },
            "budget_draw_delta": 5
        })),
    );
    assert_eq!(parked.status, 200, "{}", parked.body);
}

fn assert_handoff_and_watchdog(
    fixture: &crate::support::harness::Fixture,
    swarm_id: &str,
    commit_sha: &str,
) {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let handoff = fixture.call(
        peer,
        "POST",
        &format!("/v1/swarms/{swarm_id}/board"),
        Some(serde_json::json!({
            "sender": "author-1",
            "kind": "handoff",
            "mentions": [{ "kind": "member", "target": "verifier-1" }],
            "body": "Ready for audit",
            "candidate_commit": commit_sha
        })),
    );
    assert_eq!(handoff.status, 201, "{}", handoff.body);
    let handoff_seq = handoff
        .body
        .pointer("/post/seq")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    assert_eq!(handoff_seq, 3);

    let wd = fixture.call(
        coord,
        "POST",
        &format!("/v1/swarms/{swarm_id}/watchdog"),
        Some(serde_json::json!({ "apply": true })),
    );
    assert_eq!(wd.status, 200, "{}", wd.body);
    assert_eq!(
        crate::support::harness::text(&wd.body, "/actions/0/action"),
        "wake_member"
    );
    assert_eq!(
        crate::support::harness::text(&wd.body, "/actions/0/member"),
        "verifier-1"
    );
}

#[test]
// r[verify kiln.fleet.swarm.surface]
// r[verify kiln.fleet.swarm.surface.scenario.http_and_mcp]
fn swarm_http_api_enforces_delegation_verdicts_watchdog_failover_and_graph()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let swarm_id = create_swarm_and_assert_list(&fixture);
    assert_delegation_refusals(&fixture, &swarm_id);
    assert_spawn_and_overlap(&fixture, &swarm_id);
    let commit_sha = "a".repeat(40);
    assert_forged_and_parked(&fixture, &swarm_id);
    assert_handoff_and_watchdog(&fixture, &swarm_id, &commit_sha);
    super::caseb::assert_spoofing_refusals(&fixture, &swarm_id, &commit_sha);
    super::caseb::assert_failover_and_verdict(&fixture, &swarm_id, &commit_sha);
    super::caseb::assert_board_graph_and_method(&fixture, &swarm_id);
    Ok(())
}
