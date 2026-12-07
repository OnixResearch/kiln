//! HTTP reader and concurrent process serialization tests.

use super::*;

#[test]
fn mock_http_reader_reassembles_multi_segment_header_and_body_writes() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let addr = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let body = r#"{"request_id":"gh-rb-split"}"#;
    let client = std::thread::spawn(move || {
        let mut stream = std::net::TcpStream::connect(addr).unwrap_or_else(|_| unreachable!());
        let seg1 = b"POST /api/runbooks/flake-update/dispatch HTTP/1.1\r\nHost: 127.0.0.1\r\n";
        let seg2 = b"Content-Type: application/json\r\ncOnTeNt-LeNgTh: ";
        let seg3 = format!("{}\r\n\r\n{{\"request_id\":", body.len());
        let seg4 = b"\"gh-rb-split\"}";
        for segment in [
            seg1.as_slice(),
            seg2.as_slice(),
            seg3.as_bytes(),
            seg4.as_slice(),
        ] {
            stream.write_all(segment).unwrap_or_else(|_| unreachable!());
            stream.flush().unwrap_or_else(|_| unreachable!());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });

    let (mut stream, _) = listener.accept().unwrap_or_else(|_| unreachable!());
    let raw = crate::tests::read_http_request(&mut stream);
    client.join().unwrap_or_else(|_| unreachable!());
    let json_str = raw
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or_else(|| unreachable!());
    let val: serde_json::Value = serde_json::from_str(json_str).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        val.get("request_id").and_then(|v| v.as_str()),
        Some("gh-rb-split")
    );
}

struct SharedSlowGithub {
    inner: std::sync::Arc<std::sync::Mutex<MockGithub>>,
    post_delay: std::time::Duration,
    entered_post_tx: std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>>,
}

impl PullRequestOriginCheck for SharedSlowGithub {
    fn check_pull_request_head(
        &mut self,
        owner: &str,
        repository: &str,
        pull_request_number: u64,
    ) -> PortResult<PullRequestHead> {
        self.inner
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .check_pull_request_head(owner, repository, pull_request_number)
    }
}

impl GithubCommentPort for SharedSlowGithub {
    fn list_issue_comments(
        &mut self,
        owner: &str,
        repository: &str,
        since_ms: u64,
        page: u32,
        per_page: u8,
    ) -> PortResult<IssueCommentPollPage> {
        self.inner
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .list_issue_comments(owner, repository, since_ms, page, per_page)
    }

    fn list_issues_for_routing(
        &mut self,
        owner: &str,
        repository: &str,
        since_ms: u64,
        page: u32,
        per_page: u8,
    ) -> PortResult<IssueRoutingPollPage> {
        self.inner
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .list_issues_for_routing(owner, repository, since_ms, page, per_page)
    }

    fn post_issue_comment(
        &mut self,
        owner: &str,
        repository: &str,
        issue_number: u64,
        body: &str,
    ) -> PortResult<PostedIssueComment> {
        if let Some(tx) = self
            .entered_post_tx
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .take()
        {
            let _ = tx.send(());
        }
        std::thread::sleep(self.post_delay);
        self.inner
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .post_issue_comment(owner, repository, issue_number, body)
    }

    fn find_issue_comment_by_marker(
        &mut self,
        owner: &str,
        repository: &str,
        issue_number: u64,
        marker: &str,
    ) -> PortResult<Option<PostedIssueComment>> {
        self.inner
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .find_issue_comment_by_marker(owner, repository, issue_number, marker)
    }
}

struct SharedSlowDispatcher {
    inner: std::sync::Arc<std::sync::Mutex<MockDispatcher>>,
}

impl RunbookDispatchPort for SharedSlowDispatcher {
    fn dispatch_runbook(
        &mut self,
        runbook_id: &str,
        payload: &RunbookDispatchPayload,
    ) -> PortResult<RunbookDispatchOutcome> {
        self.inner
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .dispatch_runbook(runbook_id, payload)
    }

    fn dispatch_fanout(
        &mut self,
        runbook_id: &str,
        payload: &RunbookFanoutPayload,
    ) -> PortResult<RunbookFanoutOutcome> {
        self.inner
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .dispatch_fanout(runbook_id, payload)
    }
}

#[test]
fn concurrent_drain_runbooks_processes_serialize_without_double_dispatch_or_double_comment() {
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
        "issue": {"number": 61, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
        "comment": {"id": 6101, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h = sign(
        &body,
        "issue_comment",
        "00000000-0000-0000-0000-000000000801",
    );
    queue
        .record(&h.delivery, &h.event, &h.signature, &body, 1)
        .unwrap_or_else(|_| unreachable!());
    drop(queue);

    let gh_state = std::sync::Arc::new(std::sync::Mutex::new(MockGithub::same_repo()));
    let disp_state = std::sync::Arc::new(std::sync::Mutex::new(MockDispatcher::default()));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let entered_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(entered_tx)));

    let policy1 = routing_policy();
    let enroll1 = enrollment();
    let qcfg1 = queue_cfg.clone();
    let rpath1 = routing_path.clone();
    let mut gh1 = SharedSlowGithub {
        inner: std::sync::Arc::clone(&gh_state),
        post_delay: std::time::Duration::from_millis(200),
        entered_post_tx: std::sync::Arc::clone(&entered_slot),
    };
    let mut disp1 = SharedSlowDispatcher {
        inner: std::sync::Arc::clone(&disp_state),
    };
    let t1 = std::thread::spawn(move || {
        let mut store = RunbookRoutingStore::open(&rpath1, 16).unwrap_or_else(|_| unreachable!());
        drain_runbooks_queue(
            &qcfg1, SECRET, &policy1, &enroll1, &mut store, &mut gh1, &mut disp1, 8, 8000,
        )
        .unwrap_or_else(|_| unreachable!())
    });

    entered_rx.recv().unwrap_or_else(|_| unreachable!());
    let policy2 = routing_policy();
    let enroll2 = enrollment();
    let qcfg2 = queue_cfg;
    let rpath2 = routing_path.clone();
    let mut gh2 = SharedSlowGithub {
        inner: std::sync::Arc::clone(&gh_state),
        post_delay: std::time::Duration::from_millis(200),
        entered_post_tx: std::sync::Arc::clone(&entered_slot),
    };
    let mut disp2 = SharedSlowDispatcher {
        inner: std::sync::Arc::clone(&disp_state),
    };
    let t2 = std::thread::spawn(move || {
        let mut store = RunbookRoutingStore::open(&rpath2, 16).unwrap_or_else(|_| unreachable!());
        drain_runbooks_queue(
            &qcfg2, SECRET, &policy2, &enroll2, &mut store, &mut gh2, &mut disp2, 8, 8001,
        )
        .unwrap_or_else(|_| unreachable!())
    });

    let sum1 = t1.join().unwrap_or_else(|_| unreachable!());
    let sum2 = t2.join().unwrap_or_else(|_| unreachable!());
    assert_eq!(sum1.dispatched + sum2.dispatched, 1);
    assert_eq!(sum1.comments_posted + sum2.comments_posted, 1);
    assert_eq!(sum1.dispatch_errors + sum2.dispatch_errors, 0);
    assert_eq!(sum1.comment_errors + sum2.comment_errors, 0);
    assert_eq!(
        disp_state
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .dispatches
            .len(),
        1
    );
    assert_eq!(
        gh_state
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .posted_comments
            .len(),
        1
    );
    let store = RunbookRoutingStore::open(&routing_path, 16).unwrap_or_else(|_| unreachable!());
    let audit = store.list_audit(10).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        audit
            .iter()
            .filter(|entry| entry.decision_code == "dispatched")
            .count(),
        1
    );
}

#[test]
fn concurrent_drain_and_poll_serialize_without_double_dispatch_or_double_comment() {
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
        "issue": {"number": 62, "state": "open", "updated_at": "2026-11-11T10:00:00Z"},
        "comment": {"id": 6201, "body": "/runbook flake-update", "user": {"login": "maintainer", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let h = sign(
        &body,
        "issue_comment",
        "00000000-0000-0000-0000-000000000802",
    );
    queue
        .record(&h.delivery, &h.event, &h.signature, &body, 1)
        .unwrap_or_else(|_| unreachable!());
    drop(queue);

    let mut mock_gh = MockGithub::same_repo();
    mock_gh.polled_comments.push(IssueCommentPollRecord {
        comment_id: 6201,
        issue_number: 62,
        body: "/runbook flake-update".to_string(),
        actor: "maintainer".to_string(),
        actor_type: Some("User".to_string()),
        author_association: Some("OWNER".to_string()),
        created_at_ms: 1000,
        updated_at_ms: 1000,
        is_pull_request: false,
    });
    let gh_state = std::sync::Arc::new(std::sync::Mutex::new(mock_gh));
    let disp_state = std::sync::Arc::new(std::sync::Mutex::new(MockDispatcher::default()));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let entered_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(entered_tx)));

    let policy1 = routing_policy();
    let enroll1 = enrollment();
    let rpath1 = routing_path.clone();
    let mut gh1 = SharedSlowGithub {
        inner: std::sync::Arc::clone(&gh_state),
        post_delay: std::time::Duration::from_millis(200),
        entered_post_tx: std::sync::Arc::clone(&entered_slot),
    };
    let mut disp1 = SharedSlowDispatcher {
        inner: std::sync::Arc::clone(&disp_state),
    };
    let t_drain = std::thread::spawn(move || {
        let mut store = RunbookRoutingStore::open(&rpath1, 16).unwrap_or_else(|_| unreachable!());
        drain_runbooks_queue(
            &queue_cfg, SECRET, &policy1, &enroll1, &mut store, &mut gh1, &mut disp1, 8, 9000,
        )
        .unwrap_or_else(|_| unreachable!())
    });

    entered_rx.recv().unwrap_or_else(|_| unreachable!());
    let policy2 = routing_policy();
    let enroll2 = enrollment();
    let rpath2 = routing_path.clone();
    let mut gh2 = SharedSlowGithub {
        inner: std::sync::Arc::clone(&gh_state),
        post_delay: std::time::Duration::from_millis(200),
        entered_post_tx: std::sync::Arc::clone(&entered_slot),
    };
    let mut disp2 = SharedSlowDispatcher {
        inner: std::sync::Arc::clone(&disp_state),
    };
    let t_poll = std::thread::spawn(move || {
        let mut store = RunbookRoutingStore::open(&rpath2, 16).unwrap_or_else(|_| unreachable!());
        poll_runbooks(
            &policy2, &enroll2, &mut store, &mut gh2, &mut disp2, 0, 1, 9001,
        )
        .unwrap_or_else(|_| unreachable!())
    });

    let drain_sum = t_drain.join().unwrap_or_else(|_| unreachable!());
    let poll_sum = t_poll.join().unwrap_or_else(|_| unreachable!());
    assert_eq!(
        (
            drain_sum.dispatched,
            drain_sum.replayed,
            drain_sum.comments_posted,
            drain_sum.dispatch_errors,
            drain_sum.comment_errors
        ),
        (1, 0, 1, 0, 0)
    );
    assert_eq!(
        (
            poll_sum.dispatched,
            poll_sum.replayed,
            poll_sum.comments_posted,
            poll_sum.dispatch_errors,
            poll_sum.comment_errors
        ),
        (0, 1, 0, 0, 0)
    );
    assert_eq!(
        disp_state
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .dispatches
            .len(),
        1
    );
    assert_eq!(
        gh_state
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .posted_comments
            .len(),
        1
    );
    let store = RunbookRoutingStore::open(&routing_path, 16).unwrap_or_else(|_| unreachable!());
    let audit = store.list_audit(20).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        audit
            .iter()
            .filter(|entry| entry.decision_code == "dispatched")
            .count(),
        1
    );
}
