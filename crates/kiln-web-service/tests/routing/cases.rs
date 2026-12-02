fn has_comment_matching(comments: &[(u64, String)], issue: u64, needle: &str) -> bool {
    comments
        .iter()
        .any(|(number, body)| *number == issue && body.contains(needle))
}

fn assert_posted_comments(gh: &super::mock::LoopbackGithub, origin: &str, op_token: &str) {
    for (_, comment) in &gh.posted_comments {
        assert!(comment.contains(origin));
        assert!(comment.contains("<!-- kiln-runbook-dispatch:gh-rb-"));
        assert!(!comment.contains(op_token));
        assert!(!comment.contains("live-routing-webhook-secret"));
        assert!(!comment.contains("LATTICE_PARAM_"));
    }
    assert!(has_comment_matching(
        &gh.posted_comments,
        10,
        "/?page=runs&run="
    ));
    assert!(has_comment_matching(
        &gh.posted_comments,
        11,
        "/?page=runbooks&runbook=security-audit&fanout="
    ));
}

fn assert_live_service_state(addr: std::net::SocketAddr, op_token: &str) -> super::TestResult {
    let (runs_status, runs_body) = super::tls::http_get(addr, "/api/runs", op_token)?;
    assert_eq!(runs_status, 200);
    let runs_arr = runs_body
        .get("runs")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing runs array")?;
    assert_eq!(
        runs_arr.len(),
        2,
        "expected 2 direct live runs, got {runs_body}"
    );
    let (fanout_status, fanout_body) =
        super::tls::http_get(addr, "/api/runbooks/fanouts", op_token)?;
    assert_eq!(fanout_status, 200);
    let fanouts = fanout_body
        .get("fanouts")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing fanouts array")?;
    assert_eq!(fanouts.len(), 1);
    let fanout_children = fanouts
        .first()
        .and_then(|f| f.get("children"))
        .and_then(serde_json::Value::as_array)
        .ok_or("missing fanout children")?;
    assert_eq!(fanout_children.len(), 1);
    assert_eq!(
        fanout_children.first().and_then(|c| c.get("project_id")),
        Some(&serde_json::json!("kiln"))
    );
    assert_eq!(
        fanout_children.first().and_then(|c| c.get("status")),
        Some(&serde_json::json!("pending"))
    );
    Ok(())
}

fn assert_audit_records(store: &kiln_implementer::RunbookRoutingStore) -> super::TestResult {
    let audit = store
        .list_audit(20)
        .map_err(|err| format!("list audit: {err:?}"))?;
    assert_eq!(audit.len(), 5);
    assert!(
        audit
            .iter()
            .any(|a| a.decision_code == "github_fork_denied")
    );
    assert!(
        audit
            .iter()
            .any(|a| a.decision_code == "runbook_grant_required")
    );
    Ok(())
}

fn build_dispatcher(
    origin: &str,
    op_token: &str,
) -> super::TestResult<kiln_adapter_github::runbook_dispatch::WebRunbookDispatchClient> {
    let web_token =
        kiln_adapter_github::secret::ResolvedSecret::from_bytes(op_token.as_bytes().to_vec())
            .map_err(|err| format!("resolved secret: {err:?}"))?;
    kiln_adapter_github::runbook_dispatch::WebRunbookDispatchClient::new(
        kiln_adapter_github::runbook_dispatch::WebDispatchConfig {
            service_origin: origin.to_string(),
            timeout_ms: 10_000,
            maximum_response_bytes: 1_048_576,
        },
        web_token,
        super::tls::CA,
    )
    .map_err(|err| format!("dispatch client: {err:?}").into())
}

pub fn run_end_to_end() -> super::TestResult {
    let fixture = super::setup::start_live_fixture()?;
    let queue_cfg = kiln_adapter_github::profile::ImplementationQueueConfig {
        path: fixture.queue_path.clone(),
        maximum_deliveries: 32,
    };
    let policy = super::events::build_policy(&fixture.origin)?;
    super::events::record_deliveries(&fixture.queue_path)?;
    let mut gh = super::mock::default_stub();
    let mut dispatcher = build_dispatcher(&fixture.origin, &fixture.op_token)?;
    let mut store = kiln_implementer::RunbookRoutingStore::open(&fixture.routing_path, 32)
        .map_err(|err| format!("routing store: {err:?}"))?;
    let enrolled = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".into()]),
        actors: std::collections::BTreeSet::from(["maintainer".into()]),
    };
    let summary = kiln_adapter_github::runbook_routing::drain_runbooks_queue(
        &queue_cfg,
        super::WEBHOOK_SECRET,
        &policy,
        &enrolled,
        &mut store,
        &mut gh,
        &mut dispatcher,
        16,
        10_000,
    )
    .map_err(|err| format!("drain queue: {err:?}"))?;
    assert_eq!(summary.drained, 5, "{summary:?}");
    assert_eq!(summary.matched, 4, "{summary:?}");
    assert_eq!(summary.dispatched, 3, "{summary:?}");
    assert_eq!(summary.refused, 2, "{summary:?}");
    assert_eq!(summary.dispatch_errors, 1, "{summary:?}");
    assert_eq!(summary.comments_posted, 3, "{summary:?}");
    assert_posted_comments(&gh, &fixture.origin, &fixture.op_token);
    let poll_sum = kiln_adapter_github::runbook_routing::poll_runbooks(
        &policy,
        &enrolled,
        &mut store,
        &mut gh,
        &mut dispatcher,
        0,
        1,
        10_001,
    )
    .map_err(|err| format!("poll runbooks: {err:?}"))?;
    assert_eq!(poll_sum.dispatched, 0);
    assert_eq!(poll_sum.replayed, 1);
    assert_eq!(poll_sum.comments_posted, 0);
    assert_eq!(gh.posted_comments.len(), 3);
    assert_live_service_state(fixture.addr, &fixture.op_token)?;
    assert_audit_records(&store)
}
