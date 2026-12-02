//! Unit tests for Linear issue intake, filtering, blockers, and error classification.

struct IssueSpec<'a> {
    id: &'a str,
    identifier: &'a str,
    title: &'a str,
    priority: u8,
    state_name: &'a str,
    state_type: &'a str,
    team_key: &'a str,
    labels: &'a [&'a str],
    updated_at: &'a str,
}

fn graphql_issue(spec: &IssueSpec<'_>) -> serde_json::Value {
    serde_json::json!({
        "id": spec.id,
        "identifier": spec.identifier,
        "title": spec.title,
        "description": "Bounded issue description",
        "priority": spec.priority,
        "url": format!("https://linear.app/onix/issue/{}", spec.identifier),
        "branchName": format!("eng/{}", spec.identifier.to_ascii_lowercase()),
        "updatedAt": spec.updated_at,
        "team": { "id": format!("team-{}", spec.team_key), "key": spec.team_key },
        "state": { "name": spec.state_name, "type": spec.state_type },
        "labels": {
            "nodes": spec.labels.iter().map(|name| serde_json::json!({ "name": name })).collect::<Vec<_>>()
        },
        "relations": { "nodes": [] },
        "inverseRelations": { "nodes": [] }
    })
}

fn sample_snapshot_issues() -> serde_json::Value {
    serde_json::json!({
        "schema": super::LINEAR_SNAPSHOT_SCHEMA,
        "issues": [
            graphql_issue(&IssueSpec { id: "id-1", identifier: "ENG-101", title: "Urgent task", priority: 1, state_name: "Todo", state_type: "unstarted", team_key: "ENG", labels: &["kiln"], updated_at: "2026-12-02T10:00:00.000Z" }),
            graphql_issue(&IssueSpec { id: "id-2", identifier: "ENG-102", title: "Low task", priority: 4, state_name: "In Progress", state_type: "started", team_key: "ENG", labels: &["kiln", "backend"], updated_at: "2026-12-02T10:01:00.000Z" }),
            graphql_issue(&IssueSpec { id: "id-3", identifier: "ENG-103", title: "Missing label", priority: 2, state_name: "Todo", state_type: "unstarted", team_key: "ENG", labels: &["other"], updated_at: "2026-12-02T10:02:00.000Z" }),
            graphql_issue(&IssueSpec { id: "id-4", identifier: "ENG-104", title: "Excluded label", priority: 2, state_name: "Todo", state_type: "unstarted", team_key: "ENG", labels: &["kiln", "wontfix"], updated_at: "2026-12-02T10:03:00.000Z" }),
            graphql_issue(&IssueSpec { id: "id-5", identifier: "ENG-105", title: "Wrong state", priority: 2, state_name: "Backlog", state_type: "backlog", team_key: "ENG", labels: &["kiln"], updated_at: "2026-12-02T10:04:00.000Z" }),
            graphql_issue(&IssueSpec { id: "id-6", identifier: "OPS-106", title: "Wrong team", priority: 1, state_name: "Todo", state_type: "unstarted", team_key: "OPS", labels: &["kiln"], updated_at: "2026-12-02T10:05:00.000Z" }),
            graphql_issue(&IssueSpec { id: "id-7", identifier: "ENG-107", title: "Done issue", priority: 1, state_name: "Done", state_type: "completed", team_key: "ENG", labels: &["kiln"], updated_at: "2026-12-02T10:06:00.000Z" }),
        ]
    })
}

fn verify_snapshot_works_and_ranking(works: &[&kiln_core::implementation::ImplementationWork]) {
    let first = works.first().unwrap_or_else(|| unreachable!());
    let second = works.get(1).unwrap_or_else(|| unreachable!());
    assert_eq!(first.title, "ENG-101: Urgent task");
    assert_eq!(first.priority, 100);
    assert_eq!(second.title, "ENG-102: Low task");
    assert_eq!(second.priority, 25);

    let alias = first.aliases.first().unwrap_or_else(|| unreachable!());
    assert_eq!(
        alias.kind,
        kiln_core::implementation::WorkSourceKind::LinearIssue
    );
    assert_eq!(alias.native_id, "ENG-101");
    assert_eq!(alias.source.provider_namespace.as_str(), "linear");
    assert_eq!(alias.source.native_kind.as_str(), "issue");
    assert_eq!(alias.source.native_id.as_str(), "ENG-101");

    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let mut ledger = crate::defaults::empty_work_ledger().unwrap_or_else(|_| unreachable!());
    for work in works {
        assert!(matches!(
            ledger.admit(work, None, &enrollment),
            Ok(kiln_core::implementation::AdmissionDecision::Admitted {
                eligibility: kiln_core::implementation::Eligibility::Ready,
                ..
            })
        ));
        assert!(matches!(
            ledger.admit(work, None, &enrollment),
            Ok(kiln_core::implementation::AdmissionDecision::Duplicate { .. })
        ));
    }
    let ranked = ledger.ranked();
    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked.first().map(|r| r.priority), Some(100));
    assert_eq!(ranked.get(1).map(|r| r.priority), Some(25));
}

#[test]
fn snapshot_admission_projects_work_maps_priority_filters_team_state_labels_and_dedups() {
    let mut policy = crate::rules::tests::sample_intake_policy();
    policy.labels = std::collections::BTreeSet::from(["kiln".to_owned()]);
    policy.exclude_labels = std::collections::BTreeSet::from(["wontfix".to_owned()]);
    policy.state_types =
        std::collections::BTreeSet::from(["unstarted".to_owned(), "started".to_owned()]);

    let bytes = serde_json::to_vec(&sample_snapshot_issues()).unwrap_or_else(|_| unreachable!());
    let admission = super::admit_linear_snapshot(&policy, 7, &bytes)
        .unwrap_or_else(|error| unreachable!("{error:?}"));

    let works: Vec<&kiln_core::implementation::ImplementationWork> = admission
        .admissions
        .iter()
        .filter_map(|item| match item {
            super::LinearIssueAdmission::Work(w) => Some(w.as_ref()),
            super::LinearIssueAdmission::Closed { .. }
            | super::LinearIssueAdmission::Unselected { .. } => None,
        })
        .collect();
    let closed_count = admission
        .admissions
        .iter()
        .filter(|item| matches!(item, super::LinearIssueAdmission::Closed { .. }))
        .count();
    let unselected_count = admission
        .admissions
        .iter()
        .filter(|item| matches!(item, super::LinearIssueAdmission::Unselected { .. }))
        .count();

    assert_eq!(works.len(), 2);
    assert_eq!(closed_count, 1);
    assert_eq!(unselected_count, 4);
    verify_snapshot_works_and_ranking(&works);
}

fn blocker_snapshot_bytes(blocker_state_type: &str, updated_at: &str) -> Vec<u8> {
    let mut issue = graphql_issue(&IssueSpec {
        id: "id-10",
        identifier: "ENG-200",
        title: "Dependent issue",
        priority: 2,
        state_name: "Todo",
        state_type: "unstarted",
        team_key: "ENG",
        labels: &[],
        updated_at,
    });
    issue
        .as_object_mut()
        .unwrap_or_else(|| unreachable!())
        .insert(
            "inverseRelations".to_owned(),
            serde_json::json!({
                "nodes": [{
                    "type": "blocks",
                    "issue": {
                        "id": "id-9",
                        "identifier": "ENG-199",
                        "state": { "type": blocker_state_type }
                    }
                }]
            }),
        );
    serde_json::to_vec(&serde_json::json!({
        "data": { "issues": { "nodes": [issue], "pageInfo": { "hasNextPage": false, "endCursor": null } } }
    }))
    .unwrap_or_else(|_| unreachable!())
}

#[test]
fn blocked_by_relations_block_work_until_blocker_completes() {
    let policy = crate::rules::tests::sample_intake_policy();
    let bytes_v1 = blocker_snapshot_bytes("started", "2026-12-02T11:00:00.000Z");
    let first =
        super::admit_linear_snapshot(&policy, 1, &bytes_v1).unwrap_or_else(|_| unreachable!());
    let super::LinearIssueAdmission::Work(work_v1) =
        first.admissions.first().unwrap_or_else(|| unreachable!())
    else {
        unreachable!("expected Work");
    };
    assert_eq!(work_v1.dependencies.len(), 1);

    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let mut ledger = crate::defaults::empty_work_ledger().unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        ledger.admit(work_v1, None, &enrollment),
        Ok(kiln_core::implementation::AdmissionDecision::Admitted {
            eligibility: kiln_core::implementation::Eligibility::Blocked { .. },
            ..
        })
    ));

    let bytes_v2 = blocker_snapshot_bytes("completed", "2026-12-02T12:00:00.000Z");
    let second =
        super::admit_linear_snapshot(&policy, 2, &bytes_v2).unwrap_or_else(|_| unreachable!());
    let super::LinearIssueAdmission::Work(work_v2) =
        second.admissions.first().unwrap_or_else(|| unreachable!())
    else {
        unreachable!("expected Work");
    };
    assert!(work_v2.dependencies.is_empty());
    assert!(matches!(
        ledger.admit(work_v2, None, &enrollment),
        Ok(kiln_core::implementation::AdmissionDecision::Superseded { .. })
    ));
    assert_eq!(ledger.ranked().len(), 1);
}

#[test]
fn refuses_graphql_errors_malformed_json_oversized_fields_and_http_error_classes() {
    let policy = crate::rules::tests::sample_intake_policy();
    assert!(super::admit_linear_snapshot(&policy, 1, b"not json").is_err());
    assert!(super::admit_linear_snapshot(&policy, 1, b"").is_err());
    let gql_err = br#"{"errors":[{"message":"Authentication required"}]}"#;
    assert!(matches!(
        super::parse_graphql_issues_page(gql_err, 50),
        Err(kiln_provider_api::PortFailure::Domain(diag)) if diag.code == "linear_graphql_error"
    ));

    let oversized_title = "x".repeat(super::MAX_ISSUE_TITLE_BYTES + 1);
    let bad = serde_json::json!({
        "schema": super::LINEAR_SNAPSHOT_SCHEMA,
        "issues": [graphql_issue(&IssueSpec {
            id: "id-1",
            identifier: "ENG-1",
            title: &oversized_title,
            priority: 1,
            state_name: "Todo",
            state_type: "unstarted",
            team_key: "ENG",
            labels: &[],
            updated_at: "2026-12-02T10:00:00Z",
        })]
    });
    assert!(
        super::admit_linear_snapshot(
            &policy,
            1,
            &serde_json::to_vec(&bad).unwrap_or_else(|_| unreachable!())
        )
        .is_err()
    );

    assert!(matches!(
        super::classify_http_status(401),
        kiln_provider_api::PortFailure::Domain(diag) if diag.code == "linear_unauthorized"
    ));
    assert!(matches!(
        super::classify_http_status(403),
        kiln_provider_api::PortFailure::Domain(diag) if diag.code == "linear_unauthorized"
    ));
    assert!(matches!(
        super::classify_http_status(429),
        kiln_provider_api::PortFailure::Unknown(err) if err.code == "linear_rate_limited"
    ));
    assert!(matches!(
        super::classify_http_status(503),
        kiln_provider_api::PortFailure::Infrastructure(err) if err.code == "linear_server_error"
    ));
}
