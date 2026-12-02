fn label_routes() -> Vec<kiln_adapter_github::runbook_routing::LabelRunbookRoute> {
    vec![
        kiln_adapter_github::runbook_routing::LabelRunbookRoute {
            label: "runbook:security-audit".into(),
            runbook_id: "security-audit".into(),
            target: Some("OnixResearch/kiln@refs/heads/main".into()),
            target_ref: None,
            params: std::collections::BTreeMap::from([(
                "dry_run".into(),
                kiln_adapter_github::runbook_routing::RoutingParamValue::Bool(false),
            )]),
            mode: kiln_adapter_github::runbook_routing::RunbookRoutingMode::Dispatch,
            fanout: None,
        },
        kiln_adapter_github::runbook_routing::LabelRunbookRoute {
            label: "runbook:security-fanout".into(),
            runbook_id: "security-audit".into(),
            target: None,
            target_ref: None,
            params: std::collections::BTreeMap::new(),
            mode: kiln_adapter_github::runbook_routing::RunbookRoutingMode::Fanout,
            fanout: Some(kiln_adapter_github::runbook_routing::RoutingFanoutOptions {
                targets: vec!["OnixResearch/kiln@refs/heads/main".into()],
                target_globs: Vec::new(),
                max_concurrency: Some(1),
                budget_cap: Some(4),
                claim_policy: Some(
                    kiln_adapter_github::runbook_routing::RoutingClaimPolicy::Refuse,
                ),
                scope_path: None,
            }),
        },
    ]
}

fn command_routes() -> Vec<kiln_adapter_github::runbook_routing::CommandRunbookRoute> {
    vec![
        kiln_adapter_github::runbook_routing::CommandRunbookRoute {
            command: "granted-mutating".into(),
            runbook_id: "granted-mutating".into(),
            target: None,
            target_ref: Some("refs/heads/main".into()),
            params: std::collections::BTreeMap::new(),
            mode: kiln_adapter_github::runbook_routing::RunbookRoutingMode::Dispatch,
            fanout: None,
        },
        kiln_adapter_github::runbook_routing::CommandRunbookRoute {
            command: "ungranted-mutating".into(),
            runbook_id: "ungranted-mutating".into(),
            target: Some("OnixResearch/kiln@refs/heads/main".into()),
            target_ref: None,
            params: std::collections::BTreeMap::new(),
            mode: kiln_adapter_github::runbook_routing::RunbookRoutingMode::Dispatch,
            fanout: None,
        },
        kiln_adapter_github::runbook_routing::CommandRunbookRoute {
            command: "security-audit".into(),
            runbook_id: "security-audit".into(),
            target: Some("OnixResearch/kiln@refs/heads/main".into()),
            target_ref: None,
            params: std::collections::BTreeMap::new(),
            mode: kiln_adapter_github::runbook_routing::RunbookRoutingMode::Dispatch,
            fanout: None,
        },
    ]
}

pub fn build_policy(
    origin: &str,
) -> super::TestResult<kiln_adapter_github::implementation::ImplementationIssuePolicy> {
    let verification_profile = kiln_core::types::ContentId::from_blake3_hex("a".repeat(64))
        .map_err(|err| format!("verification profile hex: {err:?}"))?;
    Ok(
        kiln_adapter_github::implementation::ImplementationIssuePolicy {
            repository: kiln_adapter_github::events::EventPolicy {
                owner: "OnixResearch".into(),
                repository: "kiln".into(),
                repository_id: 42,
                allow_fork_pull_requests: false,
                untrusted_pull_requests: kiln_core::untrusted::UntrustedPullRequests::Deny,
            },
            project: "kiln".into(),
            base: None,
            requested_outcome: "implement".into(),
            acceptance: vec![kiln_core::implementation::AcceptanceObligation {
                id: "accepted".into(),
                statement: "verified".into(),
            }],
            dependencies: Vec::new(),
            permitted_paths: vec!["crates".into()],
            permitted_effects: std::collections::BTreeSet::from(["write_source".into()]),
            verification_profile,
            budget: kiln_core::implementation::WorkBudget {
                attempts: 2,
                minutes_per_attempt: 60,
            },
            terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
            priority: 1,
            selection: None,
            runbook_routing: Some(kiln_adapter_github::runbook_routing::RunbookRoutingPolicy {
                allowed_actors: vec!["maintainer".into()],
                allow_issue_comments: true,
                allow_pull_request_comments: true,
                require_push_association: true,
                console_base_url: Some(origin.to_string()),
                labels: label_routes(),
                commands: command_routes(),
            }),
        },
    )
}

fn record_one(
    queue: &mut kiln_implementer::DeliveryQueue,
    delivery: &str,
    event: &str,
    value: &serde_json::Value,
    ts: u64,
) -> super::TestResult {
    let bytes = serde_json::to_vec(value)?;
    let headers = super::mock::sign(&bytes, event, delivery)?;
    queue
        .record(
            &headers.delivery,
            &headers.event,
            &headers.signature,
            &bytes,
            ts,
        )
        .map_err(|err| format!("record delivery: {err:?}"))?;
    Ok(())
}

fn repo_json() -> serde_json::Value {
    serde_json::json!({
        "id": 42,
        "name": "kiln",
        "full_name": "OnixResearch/kiln",
        "owner": {"login": "OnixResearch"}
    })
}

pub fn record_deliveries(queue_path: &std::path::Path) -> super::TestResult {
    let mut queue = kiln_implementer::DeliveryQueue::open(queue_path, 32)
        .map_err(|err| format!("open delivery queue: {err:?}"))?;
    let repo = repo_json();
    let sender = serde_json::json!({"login": "maintainer", "type": "User"});
    record_one(
        &mut queue,
        "00000000-0000-0000-0000-000000000001",
        "issues",
        &serde_json::json!({
            "action": "labeled", "repository": repo, "sender": sender,
            "label": {"name": "runbook:security-audit"},
            "issue": {"number": 10, "state": "open", "updated_at": "2026-11-11T10:00:00Z", "author_association": "OWNER"}
        }),
        1,
    )?;
    record_one(
        &mut queue,
        "00000000-0000-0000-0000-000000000002",
        "issues",
        &serde_json::json!({
            "action": "labeled", "repository": repo, "sender": sender,
            "label": {"name": "runbook:security-fanout"},
            "issue": {"number": 11, "state": "open", "updated_at": "2026-11-11T10:01:00Z", "author_association": "MEMBER"}
        }),
        2,
    )?;
    record_comment_deliveries(&mut queue, &repo, &sender)
}

fn record_comment_deliveries(
    queue: &mut kiln_implementer::DeliveryQueue,
    repo: &serde_json::Value,
    sender: &serde_json::Value,
) -> super::TestResult {
    record_one(
        queue,
        "00000000-0000-0000-0000-000000000003",
        "issue_comment",
        &serde_json::json!({
            "action": "created", "repository": repo, "sender": sender,
            "issue": {"number": 12, "state": "open", "updated_at": "2026-11-11T10:02:00Z"},
            "comment": {"id": 3001, "body": "/runbook granted-mutating", "user": sender, "author_association": "COLLABORATOR"}
        }),
        3,
    )?;
    record_one(
        queue,
        "00000000-0000-0000-0000-000000000004",
        "issue_comment",
        &serde_json::json!({
            "action": "created", "repository": repo, "sender": sender,
            "issue": {"number": 13, "state": "open", "updated_at": "2026-11-11T10:03:00Z", "pull_request": {}},
            "comment": {"id": 3002, "body": "/runbook ungranted-mutating", "user": sender, "author_association": "OWNER"}
        }),
        4,
    )?;
    record_one(
        queue,
        "00000000-0000-0000-0000-000000000005",
        "issue_comment",
        &serde_json::json!({
            "action": "created", "repository": repo, "sender": sender,
            "issue": {"number": 14, "state": "open", "updated_at": "2026-11-11T10:04:00Z", "pull_request": {}},
            "comment": {"id": 3003, "body": "/runbook security-audit", "user": sender, "author_association": "OWNER"}
        }),
        5,
    )
}
