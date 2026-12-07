//! Drain/poll idempotency, reconciliation, and enrollment tests.

use super::*;

#[test]
fn drain_and_poll_enforce_two_layer_idempotency_and_reply_reconciliation() {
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

    let body1 = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "issue": {"number": 50, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
        "comment": {"id": 5001, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h1 = sign(
        &body1,
        "issue_comment",
        "00000000-0000-0000-0000-000000000101",
    );
    queue
        .record(&h1.delivery, &h1.event, &h1.signature, &body1, 1)
        .unwrap_or_else(|_| unreachable!());

    let mut gh = MockGithub::same_repo();
    let mut disp = MockDispatcher::default();
    let sum1 = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 1000,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (sum1.dispatched, sum1.comments_posted, sum1.replayed),
        (1, 1, 0)
    );
    assert_eq!(disp.dispatches.len(), 1);
    assert_eq!(gh.posted_comments.len(), 1);
    let comment_text = &gh
        .posted_comments
        .first()
        .unwrap_or_else(|| unreachable!())
        .1;
    assert!(
        comment_text
            .contains("https://kiln.example.invalid/?page=runs&run=web-run-1&view=pipeline")
    );
    assert!(comment_text.contains("<!-- kiln-runbook-dispatch:gh-rb-"));
    assert!(!comment_text.contains("routing-webhook-secret-token"));
    assert!(!comment_text.contains("secret_path"));

    // Distinct delivery_id for the exact same comment_id -> replayed, zero new dispatches/comments!
    let h2 = sign(
        &body1,
        "issue_comment",
        "00000000-0000-0000-0000-000000000102",
    );
    queue
        .record(&h2.delivery, &h2.event, &h2.signature, &body1, 2)
        .unwrap_or_else(|_| unreachable!());
    let sum2 = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 1001,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (sum2.dispatched, sum2.replayed, sum2.comments_posted),
        (0, 1, 0)
    );
    assert_eq!(disp.dispatches.len(), 1);
    assert_eq!(gh.posted_comments.len(), 1);

    // Polling the same comment also replays without dispatching or reposting!
    gh.polled_comments.push(IssueCommentPollRecord {
        comment_id: 5001,
        issue_number: 50,
        body: "/runbook flake-update".to_string(),
        actor: "maintainer".to_string(),
        actor_type: Some("User".to_string()),
        author_association: Some("OWNER".to_string()),
        created_at_ms: 100,
        updated_at_ms: 100,
        is_pull_request: false,
    });
    let poll_sum = poll_runbooks(&policy, &enroll, &mut store, &mut gh, &mut disp, 0, 1, 1002)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (
            poll_sum.dispatched,
            poll_sum.replayed,
            poll_sum.comments_posted
        ),
        (0, 1, 0)
    );

    // Same delivery_id with modified body -> audited & dequeued as github_delivery_conflict!
    let mut modified = body1.clone();
    modified.push(b' ');
    let h_conflict = sign(
        &modified,
        "issue_comment",
        "00000000-0000-0000-0000-000000000101",
    );
    queue
        .record(
            &h_conflict.delivery,
            &h_conflict.event,
            &h_conflict.signature,
            &modified,
            3,
        )
        .unwrap_or_else(|_| unreachable!());
    let conflict = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 1003,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!((conflict.refused, conflict.drained), (1, 1));
    assert!(queue.is_empty().unwrap_or_else(|_| unreachable!()));
    let audit = store.list_audit(20).unwrap_or_else(|_| unreachable!());
    assert!(
        audit
            .iter()
            .any(|entry| entry.decision_code == "github_delivery_conflict")
    );
}

#[test]
fn ambiguous_comment_post_reconciles_read_only_without_duplicate_comment() {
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
        "repository": {"id": 42, "name": "kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer"},
        "issue": {"number": 51, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
        "comment": {"id": 5002, "body": "/runbook flake-update", "user": {"login": "maintainer"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h1 = sign(
        &body,
        "issue_comment",
        "00000000-0000-0000-0000-000000000201",
    );
    queue
        .record(&h1.delivery, &h1.event, &h1.signature, &body, 1)
        .unwrap_or_else(|_| unreachable!());

    let mut gh = MockGithub::same_repo();
    gh.fail_post_unknown = true;
    let mut disp = MockDispatcher::default();
    let sum1 = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 2000,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!((sum1.dispatched, sum1.comment_errors), (1, 1));

    // On subsequent replay, provider actually already created the comment;
    // reconcile finds it via marker and does NOT post a second comment!
    gh.fail_post_unknown = false;
    gh.reconcile_found = Some(PostedIssueComment { comment_id: 9999 });
    let h2 = sign(
        &body,
        "issue_comment",
        "00000000-0000-0000-0000-000000000202",
    );
    queue
        .record(&h2.delivery, &h2.event, &h2.signature, &body, 2)
        .unwrap_or_else(|_| unreachable!());
    let sum2 = drain_runbooks_queue(
        &queue_cfg, SECRET, &policy, &enroll, &mut store, &mut gh, &mut disp, 8, 2001,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (sum2.dispatched, sum2.replayed, sum2.comments_posted),
        (0, 1, 0)
    );
    assert!(gh.posted_comments.is_empty());
}

#[test]
fn loopback_clients_exercise_real_http_headers_and_payloads() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let addr = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let handle = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap_or_else(|_| unreachable!());
            let req = crate::tests::read_http_request(&mut stream);
            let resp = if req.starts_with("GET /repos/OnixResearch/kiln/pulls/12 ") {
                r#"{"head":{"repo":{"id":42,"name":"kiln","full_name":"OnixResearch/kiln","owner":{"login":"OnixResearch"},"fork":false}}}"#
            } else if req.starts_with("POST /repos/OnixResearch/kiln/issues/12/comments ") {
                r#"{"id":12345}"#
            } else {
                r#"{"request_id":"gh-rb-test","replayed":false,"runbook_id":"flake-update","target":"OnixResearch/kiln@refs/heads/main","source_revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","run_id":"web-run-1"}"#
            };
            let status = if req.contains("POST ") {
                "201 Created"
            } else {
                "200 OK"
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp}",
                resp.len()
            );
            stream
                .write_all(reply.as_bytes())
                .unwrap_or_else(|_| unreachable!());
            requests.push(req);
        }
        requests
    });

    let origin = format!("http://{addr}");
    let gh_token =
        ResolvedSecret::from_bytes(b"gh-secret".to_vec()).unwrap_or_else(|_| unreachable!());
    let mut gh = GithubCommentClient::new_fixture(gh_token, 5_000, &origin)
        .unwrap_or_else(|_| unreachable!());
    let head = gh
        .check_pull_request_head("OnixResearch", "kiln", 12)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(head.repo.as_ref().map(|r| r.id), Some(42));
    let posted = gh
        .post_issue_comment("OnixResearch", "kiln", 12, "Kiln dispatched")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(posted.comment_id, 12345);

    let web_token =
        ResolvedSecret::from_bytes(b"web-secret".to_vec()).unwrap_or_else(|_| unreachable!());
    let mut web = WebRunbookDispatchClient::new_fixture(
        WebDispatchConfig {
            service_origin: origin.clone(),
            timeout_ms: 5_000,
            maximum_response_bytes: 65_536,
        },
        web_token,
    )
    .unwrap_or_else(|_| unreachable!());
    let out = web
        .dispatch_runbook(
            "flake-update",
            &RunbookDispatchPayload {
                request_id: "gh-rb-test".to_string(),
                target: "OnixResearch/kiln@refs/heads/main".to_string(),
                params: BTreeMap::new(),
            },
        )
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(out.run_id, "web-run-1");

    let recorded = handle.join().unwrap_or_else(|_| unreachable!());
    assert_eq!(recorded.len(), 3);
    let web_req = recorded.get(2).unwrap_or_else(|| unreachable!());
    assert!(web_req.contains("Authorization: Bearer web-secret"));
    assert!(web_req.contains(&format!("Origin: {origin}")));
}

#[test]
fn drain_and_poll_refuse_unenrolled_repository() {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let queue_path = dir.path().join("queue.sqlite");
    let routing_path = dir.path().join("routing.sqlite");
    let queue_cfg = crate::profile::ImplementationQueueConfig {
        path: queue_path.clone(),
        maximum_deliveries: 8,
    };
    let mut queue =
        kiln_implementer::DeliveryQueue::open(&queue_path, 8).unwrap_or_else(|_| unreachable!());
    let body = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "User"},
        "issue": {"number": 52, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
        "comment": {"id": 5052, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h = sign(
        &body,
        "issue_comment",
        "00000000-0000-0000-0000-000000000301",
    );
    queue
        .record(&h.delivery, &h.event, &h.signature, &body, 1)
        .unwrap_or_else(|_| unreachable!());
    let mut store = RunbookRoutingStore::open(&routing_path, 8).unwrap_or_else(|_| unreachable!());
    let policy = routing_policy();
    let unenrolled = kiln_impl_core::Enrollment {
        repositories: BTreeSet::from(["onixresearch/other".to_string()]),
        actors: enrolled(),
    };
    let mut gh = MockGithub::same_repo();
    let mut disp = MockDispatcher::default();

    let drain_err = drain_runbooks_queue(
        &queue_cfg,
        SECRET,
        &policy,
        &unenrolled,
        &mut store,
        &mut gh,
        &mut disp,
        8,
        3000,
    );
    assert!(
        matches!(drain_err, Err(PortFailure::Domain(ref d)) if d.code == "implementation_unenrolled"),
        "expected implementation_unenrolled, got {drain_err:?}"
    );
    assert_eq!(queue.len().unwrap_or_else(|_| unreachable!()), 1);
    assert!(disp.dispatches.is_empty());

    let poll_err = poll_runbooks(
        &policy,
        &unenrolled,
        &mut store,
        &mut gh,
        &mut disp,
        0,
        1,
        3001,
    );
    assert!(
        matches!(poll_err, Err(PortFailure::Domain(ref d)) if d.code == "implementation_unenrolled"),
        "expected implementation_unenrolled, got {poll_err:?}"
    );
    assert!(disp.dispatches.is_empty());
}

#[test]
fn bot_sender_spoofing_is_refused_for_comment_and_label_events() {
    let policy = routing_policy();
    let actors = enrolled();
    let mut gh = MockGithub::same_repo();

    // issue_comment with sender.type == "Bot" and comment.user.type == "User" must be refused.
    let comment_body = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "Bot"},
        "issue": {"number": 16, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
        "comment": {"id": 9101, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let comment_outcome = admit_runbook_routing_event(
        &policy,
        &actors,
        &sign(
            &comment_body,
            "issue_comment",
            "00000000-0000-0000-0000-000000000311",
        ),
        &comment_body,
        SECRET,
        &mut gh,
        300,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(
        matches!(comment_outcome, RoutingOutcome::Refused(ref r) if r.code == "github_actor_denied"),
        "expected github_actor_denied, got {comment_outcome:?}"
    );

    // issues labeled with sender.type == "Bot" must also be refused.
    let label_body = serde_json::to_vec(&serde_json::json!({
        "action": "labeled",
        "repository": {"id": 42, "name": "kiln", "full_name": "OnixResearch/kiln", "owner": {"login": "OnixResearch"}},
        "sender": {"login": "maintainer", "type": "Bot"},
        "label": {"name": "runbook:flake-update"},
        "issue": {"number": 16, "state": "open", "updated_at": "2026-11-11T10:00:00Z", "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let label_outcome = admit_runbook_routing_event(
        &policy,
        &actors,
        &sign(
            &label_body,
            "issues",
            "00000000-0000-0000-0000-000000000312",
        ),
        &label_body,
        SECRET,
        &mut gh,
        301,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(
        matches!(label_outcome, RoutingOutcome::Refused(ref r) if r.code == "github_actor_denied"),
        "expected github_actor_denied, got {label_outcome:?}"
    );
}

#[test]
fn poll_runbooks_skips_comment_listing_when_commands_empty() {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let routing_path = dir.path().join("routing.sqlite");
    let mut store = RunbookRoutingStore::open(&routing_path, 8).unwrap_or_else(|_| unreachable!());
    let mut policy = routing_policy();
    policy
        .runbook_routing
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .commands
        .clear();
    let enroll = enrollment();

    let mut gh = MockGithub::same_repo();
    gh.fail_list_comments = true;
    gh.polled_issues.push(IssueRoutingPollRecord {
        number: 25,
        state: "open".to_string(),
        updated_at_ms: 1000,
        actor: "maintainer".to_string(),
        actor_type: Some("User".to_string()),
        author_association: Some("OWNER".to_string()),
        labels: vec!["runbook:flake-update".to_string()],
    });
    let mut disp = MockDispatcher::default();
    let sum = poll_runbooks(&policy, &enroll, &mut store, &mut gh, &mut disp, 0, 1, 2000)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(sum.polled_comments, 0);
    assert_eq!(sum.polled_issues, 1);
    assert_eq!(sum.dispatched, 1);
    assert_eq!(sum.comments_posted, 1);
}
