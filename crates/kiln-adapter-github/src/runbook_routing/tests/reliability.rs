//! Poison deliveries, retryable failures, and poll/webhook overlap tests.

use super::*;

#[test]
fn drain_isolates_poison_deliveries_and_short_circuits_settled_pr_deliveries() {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let queue_path = dir.path().join("queue.sqlite");
    let routing_path = dir.path().join("routing.sqlite");
    let queue_cfg = crate::profile::ImplementationQueueConfig {
        path: queue_path.clone(),
        maximum_deliveries: 16,
    };
    let mut queue =
        kiln_implementer::DeliveryQueue::open(&queue_path, 16).unwrap_or_else(|_| unreachable!());
    let mut store = RunbookRoutingStore::open(&routing_path, 16).unwrap_or_else(|_| unreachable!());
    let policy = routing_policy();
    let enroll = enrollment();

    // Pre-seed a settled PR comment delivery in store so we can test both:
    // (1) malformed conflicting body under same delivery_id
    // (2) exact replay of the settled PR comment when PR head lookup fails
    let pr_body = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "issue": {"number": 88, "state": "open", "updated_at": "2026-11-11T10:00:00Z", "pull_request": {}},
        "comment": {"id": 8801, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let pr_headers = sign(
        &pr_body,
        "issue_comment",
        "00000000-0000-0000-0000-000000000401",
    );
    queue
        .record(
            &pr_headers.delivery,
            &pr_headers.event,
            &pr_headers.signature,
            &pr_body,
            1,
        )
        .unwrap_or_else(|_| unreachable!());
    let mut gh = MockGithub::same_repo();
    let mut disp = MockDispatcher::default();
    let seed_sum = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 4000,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(seed_sum.dispatched, 1);

    // Now queue 4 deliveries in order:
    // 1) Bad HMAC delivery
    queue
        .record(
            "00000000-0000-0000-0000-000000000402",
            "issue_comment",
            &format!("sha256={}", "0".repeat(64)),
            b"{}",
            2,
        )
        .unwrap_or_else(|_| unreachable!());
    // 2) Valid HMAC, malformed JSON delivery
    let malformed = b"{not-json";
    let h_malformed = sign(
        malformed,
        "issue_comment",
        "00000000-0000-0000-0000-000000000403",
    );
    queue
        .record(
            &h_malformed.delivery,
            &h_malformed.event,
            &h_malformed.signature,
            malformed,
            3,
        )
        .unwrap_or_else(|_| unreachable!());
    // 3) Valid HMAC, malformed JSON conflicting with settled delivery ...401
    let h_conflict = sign(
        malformed,
        "issue_comment",
        "00000000-0000-0000-0000-000000000401",
    );
    queue
        .record(
            &h_conflict.delivery,
            &h_conflict.event,
            &h_conflict.signature,
            malformed,
            4,
        )
        .unwrap_or_else(|_| unreachable!());
    // 4) Valid deliverable behind the poison rows
    let valid_body = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "issue": {"number": 89, "state": "open", "updated_at": "2026-11-11T10:01:00Z"},
        "comment": {"id": 8901, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h_valid = sign(
        &valid_body,
        "issue_comment",
        "00000000-0000-0000-0000-000000000404",
    );
    queue
        .record(
            &h_valid.delivery,
            &h_valid.event,
            &h_valid.signature,
            &valid_body,
            5,
        )
        .unwrap_or_else(|_| unreachable!());

    let batch_sum = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 4001,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(batch_sum.refused, 3);
    assert_eq!(batch_sum.dispatched, 1);
    assert_eq!(batch_sum.drained, 4);
    assert!(queue.is_empty().unwrap_or_else(|_| unreachable!()));

    let audits = store.list_audit(20).unwrap_or_else(|_| unreachable!());
    assert!(
        audits
            .iter()
            .any(|a| a.decision_code == "github_authentication")
    );
    assert!(
        audits
            .iter()
            .any(|a| a.decision_code == "github_event_payload")
    );
    assert!(
        audits
            .iter()
            .any(|a| a.decision_code == "github_delivery_conflict")
    );

    // Re-queueing the settled PR delivery ...401 when GET /pulls/{n} fails MUST
    // short-circuit locally without calling check_pull_request_head!
    gh.pr_head = Err(infrastructure(
        "github_comment_transport",
        "should not be called",
    ));
    queue
        .record(
            &pr_headers.delivery,
            &pr_headers.event,
            &pr_headers.signature,
            &pr_body,
            6,
        )
        .unwrap_or_else(|_| unreachable!());
    let settled_sum = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 4002,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(settled_sum.ignored, 1);
    assert_eq!(settled_sum.drained, 1);
    assert_eq!(settled_sum.refused, 0);
    assert!(queue.is_empty().unwrap_or_else(|_| unreachable!()));
}

#[test]
fn drain_keeps_delivery_queued_on_408_unknown_and_429_retryable_and_replays_same_request_id() {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let queue_path = dir.path().join("queue.sqlite");
    let routing_path = dir.path().join("routing.sqlite");
    let queue_cfg = crate::profile::ImplementationQueueConfig {
        path: queue_path.clone(),
        maximum_deliveries: 8,
    };
    let mut queue =
        kiln_implementer::DeliveryQueue::open(&queue_path, 8).unwrap_or_else(|_| unreachable!());
    let mut store = RunbookRoutingStore::open(&routing_path, 8).unwrap_or_else(|_| unreachable!());
    let policy = routing_policy();
    let enroll = enrollment();

    let body = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "issue": {"number": 60, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
        "comment": {"id": 6001, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h = sign(
        &body,
        "issue_comment",
        "00000000-0000-0000-0000-000000000501",
    );
    queue
        .record(&h.delivery, &h.event, &h.signature, &body, 1)
        .unwrap_or_else(|_| unreachable!());

    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let addr = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let handle = std::thread::spawn(move || {
        let mut bodies = Vec::new();
        let responses = [
            ("408 Request Timeout", r#"{"code":"timeout"}"#),
            ("429 Too Many Requests", r#"{"code":"rate_limited"}"#),
            (
                "201 Created",
                r#"{"request_id":"gh-rb-replayed","replayed":false,"runbook_id":"flake-update","target":"OnixResearch/kiln@refs/heads/main","source_revision":"1111111111111111111111111111111111111111","run_id":"web-run-408-429"}"#,
            ),
        ];
        for (status, resp_body) in responses {
            let (mut stream, _) = listener.accept().unwrap_or_else(|_| unreachable!());
            let req = crate::tests::read_http_request(&mut stream);
            bodies.push(req);
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            stream
                .write_all(reply.as_bytes())
                .unwrap_or_else(|_| unreachable!());
        }
        bodies
    });

    let token =
        ResolvedSecret::from_bytes(b"web-secret".to_vec()).unwrap_or_else(|_| unreachable!());
    let mut dispatcher = WebRunbookDispatchClient::new_fixture(
        WebDispatchConfig {
            service_origin: format!("http://{addr}"),
            timeout_ms: 5_000,
            maximum_response_bytes: 65_536,
        },
        token,
    )
    .unwrap_or_else(|_| unreachable!());
    let mut gh = MockGithub::same_repo();

    let sum_408 = drain_runbooks_queue(
        &queue_cfg,
        SECRET,
        &policy,
        &enroll,
        &mut store,
        &mut gh,
        &mut dispatcher,
        8,
        5000,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!((sum_408.dispatch_errors, sum_408.drained), (1, 0));
    assert_eq!(queue.len().unwrap_or_else(|_| unreachable!()), 1);

    let sum_429 = drain_runbooks_queue(
        &queue_cfg,
        SECRET,
        &policy,
        &enroll,
        &mut store,
        &mut gh,
        &mut dispatcher,
        8,
        5001,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!((sum_429.dispatch_errors, sum_429.drained), (1, 0));
    assert_eq!(queue.len().unwrap_or_else(|_| unreachable!()), 1);

    let sum_201 = drain_runbooks_queue(
        &queue_cfg,
        SECRET,
        &policy,
        &enroll,
        &mut store,
        &mut gh,
        &mut dispatcher,
        8,
        5002,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (sum_201.dispatched, sum_201.comments_posted, sum_201.drained),
        (1, 1, 1)
    );
    assert!(queue.is_empty().unwrap_or_else(|_| unreachable!()));

    let reqs = handle.join().unwrap_or_else(|_| unreachable!());
    let parsed_ids: Vec<String> = reqs
        .iter()
        .map(|raw| {
            let json_str = raw
                .split_once("\r\n\r\n")
                .map(|(_, b)| b)
                .unwrap_or_else(|| unreachable!());
            let val: serde_json::Value =
                serde_json::from_str(json_str).unwrap_or_else(|_| unreachable!());
            val.get("request_id")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| unreachable!())
                .to_string()
        })
        .collect();
    assert_eq!(parsed_ids.len(), 3);
    assert_eq!(parsed_ids.first(), parsed_ids.get(1));
    assert_eq!(parsed_ids.first(), parsed_ids.get(2));
}

#[test]
fn needs_reconciliation_get_failure_and_timed_out_post_keep_reserved_and_avoid_double_post() {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let queue_path = dir.path().join("queue.sqlite");
    let routing_path = dir.path().join("routing.sqlite");
    let queue_cfg = crate::profile::ImplementationQueueConfig {
        path: queue_path.clone(),
        maximum_deliveries: 8,
    };
    let mut queue =
        kiln_implementer::DeliveryQueue::open(&queue_path, 8).unwrap_or_else(|_| unreachable!());
    let mut store = RunbookRoutingStore::open(&routing_path, 8).unwrap_or_else(|_| unreachable!());
    let policy = routing_policy();
    let enroll = enrollment();

    // Scenario A: POST persists comment on GitHub then returns Unknown; next pass
    // marker GET fails with 500; third pass marker GET succeeds -> total 1 comment!
    let body_a = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "issue": {"number": 21, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
        "comment": {"id": 2101, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h_a1 = sign(
        &body_a,
        "issue_comment",
        "00000000-0000-0000-0000-000000000601",
    );
    queue
        .record(&h_a1.delivery, &h_a1.event, &h_a1.signature, &body_a, 1)
        .unwrap_or_else(|_| unreachable!());

    let mut gh = MockGithub::same_repo();
    gh.fail_post_unknown = true;
    gh.persist_on_ambiguous_post = true;
    let mut disp = MockDispatcher::default();
    let pass1 = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 6000,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!((pass1.dispatched, pass1.comment_errors), (1, 1));
    assert_eq!(gh.posted_comments.len(), 1);

    // Pass 2: NeedsReconciliation GET fails with HTTP 500 -> reply_phase stays Reserved!
    gh.fail_post_unknown = false;
    gh.fail_find_marker = true;
    let h_a2 = sign(
        &body_a,
        "issue_comment",
        "00000000-0000-0000-0000-000000000602",
    );
    queue
        .record(&h_a2.delivery, &h_a2.event, &h_a2.signature, &body_a, 2)
        .unwrap_or_else(|_| unreachable!());
    let pass2 = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 6001,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (pass2.replayed, pass2.comment_errors, pass2.comments_posted),
        (1, 1, 0)
    );
    let source_key_a = comment_source_key(42, 2101, "flake-update");
    let rec_a = store
        .get_dispatch(&source_key_a)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        rec_a.reply_phase,
        kiln_implementer::runbook_routing::ReplyPhase::Reserved
    );

    // Pass 3: marker lookup succeeds -> reconciles without posting a second comment!
    gh.fail_find_marker = false;
    let h_a3 = sign(
        &body_a,
        "issue_comment",
        "00000000-0000-0000-0000-000000000603",
    );
    queue
        .record(&h_a3.delivery, &h_a3.event, &h_a3.signature, &body_a, 3)
        .unwrap_or_else(|_| unreachable!());
    let pass3 = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 6002,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (pass3.replayed, pass3.comment_errors, pass3.comments_posted),
        (1, 0, 0)
    );
    assert_eq!(gh.posted_comments.len(), 1);

    // Scenario B: TimedOut on post_issue_comment also keeps reply_phase == Reserved.
    let body_b = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "issue": {"number": 22, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
        "comment": {"id": 2201, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h_b = sign(
        &body_b,
        "issue_comment",
        "00000000-0000-0000-0000-000000000604",
    );
    queue
        .record(&h_b.delivery, &h_b.event, &h_b.signature, &body_b, 4)
        .unwrap_or_else(|_| unreachable!());
    gh.fail_post_timed_out = true;
    let pass_b = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 6003,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!((pass_b.dispatched, pass_b.comment_errors), (1, 1));
    let source_key_b = comment_source_key(42, 2201, "flake-update");
    let rec_b = store
        .get_dispatch(&source_key_b)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        rec_b.reply_phase,
        kiln_implementer::runbook_routing::ReplyPhase::Reserved
    );
}

#[test]
fn poll_label_and_webhook_overlap_survive_updated_at_advancement() {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let queue_path = dir.path().join("queue.sqlite");
    let routing_path = dir.path().join("routing.sqlite");
    let queue_cfg = crate::profile::ImplementationQueueConfig {
        path: queue_path.clone(),
        maximum_deliveries: 8,
    };
    let mut queue =
        kiln_implementer::DeliveryQueue::open(&queue_path, 8).unwrap_or_else(|_| unreachable!());
    let mut store = RunbookRoutingStore::open(&routing_path, 8).unwrap_or_else(|_| unreachable!());
    let policy = routing_policy();
    let enroll = enrollment();

    let mut gh = MockGithub::same_repo();
    let mut disp = MockDispatcher::default();

    // 1. Poll open issue #30 with mapped label at updated_at_ms = 1000.
    gh.polled_issues = vec![IssueRoutingPollRecord {
        number: 30,
        state: "open".to_string(),
        updated_at_ms: 1000,
        actor: "maintainer".to_string(),
        actor_type: Some("User".to_string()),
        author_association: Some("OWNER".to_string()),
        labels: vec!["runbook:flake-update".to_string()],
    }];
    let poll1 = poll_runbooks(&policy, &enroll, &mut store, &mut gh, &mut disp, 0, 1, 7000)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!((poll1.dispatched, poll1.comments_posted), (1, 1));

    // 2. Advance updated_at_ms (reply comment / issue edit) and re-poll -> zero new dispatches/comments!
    gh.polled_issues = vec![IssueRoutingPollRecord {
        number: 30,
        state: "open".to_string(),
        updated_at_ms: 2000,
        actor: "maintainer".to_string(),
        actor_type: Some("User".to_string()),
        author_association: Some("OWNER".to_string()),
        labels: vec!["runbook:flake-update".to_string()],
    }];
    let poll2 = poll_runbooks(&policy, &enroll, &mut store, &mut gh, &mut disp, 0, 1, 7001)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (poll2.dispatched, poll2.replayed, poll2.comments_posted),
        (0, 1, 0)
    );
    assert_eq!(disp.dispatches.len(), 1);
    assert_eq!(gh.posted_comments.len(), 1);

    // 3. Webhook `issues` `labeled` for issue #30 with another timestamp -> replays!
    let label30_body = serde_json::to_vec(&serde_json::json!({
        "action": "labeled",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "label": {"name": "runbook:flake-update"},
        "issue": {"number": 30, "state": "open", "updated_at": "2026-11-11T10:05:00Z", "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h30 = sign(
        &label30_body,
        "issues",
        "00000000-0000-0000-0000-000000000701",
    );
    queue
        .record(&h30.delivery, &h30.event, &h30.signature, &label30_body, 1)
        .unwrap_or_else(|_| unreachable!());
    let drain30 = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 7002,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (
            drain30.dispatched,
            drain30.replayed,
            drain30.comments_posted
        ),
        (0, 1, 0)
    );

    // 4. Reverse order on issue #31: webhook first, then poll with newer updated_at_ms -> replays!
    let label31_body = serde_json::to_vec(&serde_json::json!({
        "action": "labeled",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "label": {"name": "runbook:flake-update"},
        "issue": {"number": 31, "state": "open", "updated_at": "2026-11-11T10:06:00Z", "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h31 = sign(
        &label31_body,
        "issues",
        "00000000-0000-0000-0000-000000000702",
    );
    queue
        .record(&h31.delivery, &h31.event, &h31.signature, &label31_body, 2)
        .unwrap_or_else(|_| unreachable!());
    let drain31 = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 7003,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!((drain31.dispatched, drain31.comments_posted), (1, 1));

    gh.polled_issues = vec![IssueRoutingPollRecord {
        number: 31,
        state: "open".to_string(),
        updated_at_ms: 9999,
        actor: "maintainer".to_string(),
        actor_type: Some("User".to_string()),
        author_association: Some("OWNER".to_string()),
        labels: vec!["runbook:flake-update".to_string()],
    }];
    let poll31 = poll_runbooks(&policy, &enroll, &mut store, &mut gh, &mut disp, 0, 1, 7004)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (poll31.dispatched, poll31.replayed, poll31.comments_posted),
        (0, 1, 0)
    );
    assert_eq!(disp.dispatches.len(), 2);
    assert_eq!(gh.posted_comments.len(), 2);
}
