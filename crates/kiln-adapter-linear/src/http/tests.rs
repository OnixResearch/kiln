//! Integration-style unit tests for the Linear GraphQL HTTP transport.

use kiln_provider_api::issue_tracker::IssueTrackerPort as _;

fn key() -> crate::secret::ResolvedSecret {
    crate::secret::ResolvedSecret::from_bytes(b"lin_api_fixture_secret".to_vec())
        .unwrap_or_else(|_| unreachable!())
}

struct PageFixture<'a> {
    id: &'a str,
    identifier: &'a str,
    title: &'a str,
    priority: u8,
    has_next: bool,
    cursor: Option<&'a str>,
}

fn issue_page_json(fixture: &PageFixture<'_>) -> String {
    let state_name = if fixture.has_next {
        "Todo"
    } else {
        "In Progress"
    };
    let state_type = if fixture.has_next {
        "unstarted"
    } else {
        "started"
    };
    serde_json::to_string(&serde_json::json!({
        "data": {
            "issues": {
                "nodes": [{
                    "id": fixture.id,
                    "identifier": fixture.identifier,
                    "title": fixture.title,
                    "description": "page body",
                    "priority": fixture.priority,
                    "url": format!("https://linear.app/onix/issue/{}", fixture.identifier),
                    "updatedAt": "2026-12-02T10:00:00.000Z",
                    "team": { "id": "t-1", "key": "ENG" },
                    "state": { "name": state_name, "type": state_type },
                    "labels": { "nodes": [] },
                    "relations": { "nodes": [] },
                    "inverseRelations": { "nodes": [] }
                }],
                "pageInfo": { "hasNextPage": fixture.has_next, "endCursor": fixture.cursor }
            }
        }
    }))
    .unwrap_or_else(|_| unreachable!())
}

#[test]
fn paginated_graphql_poll_works_against_local_mock_and_redacts_secret_in_debug() {
    let page1 = issue_page_json(&PageFixture {
        id: "uuid-1",
        identifier: "ENG-10",
        title: "First page issue",
        priority: 1,
        has_next: true,
        cursor: Some("cursor-page-2"),
    });
    let page2 = issue_page_json(&PageFixture {
        id: "uuid-2",
        identifier: "ENG-11",
        title: "Second page issue",
        priority: 3,
        has_next: false,
        cursor: None,
    });
    let (endpoint, handle) = super::mock::spawn_server(vec![("200 OK", page1), ("200 OK", page2)]);
    let mut client =
        super::LinearGraphQlClient::new(key(), &endpoint, 5_000).unwrap_or_else(|_| unreachable!());
    assert!(!format!("{client:?}").contains("lin_api_fixture_secret"));

    let admissions = crate::intake::poll_linear_issues(
        &crate::rules::tests::sample_intake_policy(),
        &mut client,
        5,
        None,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(admissions.len(), 2);
    assert!(matches!(
        admissions.first(),
        Some(crate::intake::LinearIssueAdmission::Work(w))
            if w.title == "ENG-10: First page issue" && w.priority == 100
    ));
    assert!(matches!(
        admissions.get(1),
        Some(crate::intake::LinearIssueAdmission::Work(w))
            if w.title == "ENG-11: Second page issue" && w.priority == 50
    ));

    let requests = handle.join().unwrap_or_else(|_| unreachable!());
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .first()
            .is_some_and(|r| r.contains("Authorization: lin_api_fixture_secret"))
    );
    assert!(
        requests
            .get(1)
            .is_some_and(|r| r.contains("\"after\":\"cursor-page-2\""))
    );
}

#[test]
fn status_401_429_500_and_graphql_errors_classify_cleanly() {
    let cases = [
        ("401 Unauthorized", "{}", "linear_unauthorized"),
        ("429 Too Many Requests", "{}", "linear_rate_limited"),
        ("500 Internal Server Error", "{}", "linear_server_error"),
        (
            "200 OK",
            r#"{"errors":[{"message":"Invalid query"}]}"#,
            "linear_graphql_error",
        ),
    ];
    for (status, body, expected_code) in cases {
        let (endpoint, handle) = super::mock::spawn_server(vec![(status, body.to_owned())]);
        let mut client = super::LinearGraphQlClient::new(key(), &endpoint, 5_000)
            .unwrap_or_else(|_| unreachable!());
        let err = crate::intake::poll_linear_issues(
            &crate::rules::tests::sample_intake_policy(),
            &mut client,
            2,
            None,
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected error for {status}"));
        let actual_code = match err {
            kiln_provider_api::PortFailure::Domain(d) => d.code,
            kiln_provider_api::PortFailure::Infrastructure(i)
            | kiln_provider_api::PortFailure::Retryable(i)
            | kiln_provider_api::PortFailure::TimedOut(i)
            | kiln_provider_api::PortFailure::Cancelled(i)
            | kiln_provider_api::PortFailure::Unknown(i) => i.code,
        };
        assert_eq!(actual_code, expected_code);
        assert!(handle.join().is_ok());
    }
}

fn port_mock_responses() -> Vec<(&'static str, String)> {
    let poll_page = issue_page_json(&PageFixture {
        id: "uuid-99",
        identifier: "ENG-99",
        title: "Port-based Linear issue",
        priority: 2,
        has_next: false,
        cursor: None,
    });
    let lookup = serde_json::to_string(&serde_json::json!({
        "data": {
            "issue": {
                "id": "uuid-99",
                "identifier": "ENG-99",
                "labelIds": [],
                "team": {
                    "states": {
                        "nodes": [
                            { "id": "st-todo", "name": "Todo" },
                            { "id": "st-prog", "name": "In Progress" },
                            { "id": "st-rev", "name": "In Review" }
                        ]
                    }
                }
            }
        }
    }))
    .unwrap_or_else(|_| unreachable!());
    let update_ok = serde_json::to_string(&serde_json::json!({
        "data": { "issueUpdate": { "success": true, "issue": { "id": "uuid-99", "identifier": "ENG-99" } } }
    }))
    .unwrap_or_else(|_| unreachable!());
    let comment_ok = serde_json::to_string(&serde_json::json!({
        "data": { "commentCreate": { "success": true, "comment": { "id": "c-port-1" } } }
    }))
    .unwrap_or_else(|_| unreachable!());
    vec![
        ("200 OK", poll_page),
        ("200 OK", lookup.clone()),
        ("200 OK", update_ok),
        ("200 OK", lookup),
        ("200 OK", comment_ok),
    ]
}

#[test]
fn linear_client_implements_generic_issue_tracker_port_for_intake_and_mirroring() {
    let (endpoint, handle) = super::mock::spawn_server(port_mock_responses());
    let mut client =
        super::LinearGraphQlClient::new(key(), &endpoint, 5_000).unwrap_or_else(|_| unreachable!());

    let admissions = crate::intake::poll_via_issue_tracker(
        &crate::rules::tests::sample_intake_policy(),
        &mut client,
        2,
        None,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(admissions.len(), 1);
    assert!(matches!(
        admissions.first(),
        Some(crate::intake::LinearIssueAdmission::Work(w))
            if w.title == "ENG-99: Port-based Linear issue" && w.priority == 75
    ));

    let mirror_cfg = crate::mirror::LinearMirrorConfig {
        enabled: true,
        endpoint: Some(endpoint),
        secret_file: Some(std::path::PathBuf::from("/run/secrets/linear-api-key")),
        timeout_ms: 5_000,
        in_progress_state: Some("In Progress".to_owned()),
        in_review_state: Some("In Review".to_owned()),
        todo_state: Some("Todo".to_owned()),
        claim_label_id: Some("lbl-1".to_owned()),
        team_keys: std::collections::BTreeSet::from(["ENG".to_owned()]),
    };
    let mirrored = crate::mirror::mirror_claim_via_port(
        &mirror_cfg,
        &crate::mirror::LinearClaimMirrorEvent::Grant {
            issue_identifier: "ENG-99".to_owned(),
            holder: "agent@host/s1".to_owned(),
            scope: "onixresearch/kiln crates".to_owned(),
            fence: 5,
            expires_ms: 1_796_226_000_000,
            purpose: "ENG-99 port test".to_owned(),
        },
        &mut client,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(
        mirrored,
        crate::mirror::LinearMirrorOutcome::Mirrored {
            issue_id: "ENG-99".to_owned(),
            state_updated: true,
            comment_id: "c-port-1".to_owned(),
        }
    );

    let wrong_ref = kiln_core::types::ExternalRef::new("github", "issue", "owner/repo#1")
        .unwrap_or_else(|_| unreachable!());
    assert!(
        client
            .post_comment(
                &wrong_ref,
                &kiln_provider_api::issue_tracker::IssueComment {
                    body: "nope".to_owned(),
                },
            )
            .is_err()
    );
    assert_eq!(handle.join().unwrap_or_else(|_| unreachable!()).len(), 5);
}
