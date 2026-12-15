//! Unit tests for Linear claim mirroring.

fn enabled_config() -> super::LinearMirrorConfig {
    super::LinearMirrorConfig {
        enabled: true,
        endpoint: Some("http://127.0.0.1:18080/graphql".to_owned()),
        secret_file: Some(std::path::PathBuf::from("/run/secrets/linear-api-key")),
        timeout_ms: 5_000,
        in_progress_state: Some("In Progress".to_owned()),
        in_review_state: Some("In Review".to_owned()),
        todo_state: Some("Todo".to_owned()),
        claim_label_id: Some("label-claimed".to_owned()),
        team_keys: std::collections::BTreeSet::from(["ENG".to_owned()]),
    }
}

struct MockTransport {
    responses: std::sync::Mutex<Vec<kiln_provider_api::PortResult<Vec<u8>>>>,
    requests: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

impl super::LinearMirrorTransport for MockTransport {
    fn post_graphql(&self, payload: &serde_json::Value) -> kiln_provider_api::PortResult<Vec<u8>> {
        if let Ok(mut reqs) = self.requests.lock() {
            reqs.push(payload.clone());
        }
        let mut guard = self.responses.lock().unwrap_or_else(|_| unreachable!());
        if guard.is_empty() {
            return Err(crate::infrastructure("mock_empty", "no scripted response"));
        }
        guard.remove(0)
    }
}

fn lookup_ok() -> kiln_provider_api::PortResult<Vec<u8>> {
    Ok(serde_json::to_vec(&serde_json::json!({
        "data": {
            "issue": {
                "id": "uuid-eng-123",
                "identifier": "ENG-123",
                "labelIds": ["label-existing"],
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
    .unwrap_or_else(|_| unreachable!()))
}

fn graphql_ok(payload: serde_json::Value) -> kiln_provider_api::PortResult<Vec<u8>> {
    Ok(serde_json::to_vec(&payload).unwrap_or_else(|_| unreachable!()))
}

fn update_ok() -> kiln_provider_api::PortResult<Vec<u8>> {
    graphql_ok(serde_json::json!({
        "data": { "issueUpdate": { "success": true, "issue": { "id": "uuid-eng-123", "identifier": "ENG-123" } } }
    }))
}

fn comment_ok(id: &str) -> kiln_provider_api::PortResult<Vec<u8>> {
    graphql_ok(serde_json::json!({
        "data": { "commentCreate": { "success": true, "comment": { "id": id } } }
    }))
}

fn assert_mirrored(
    outcome: kiln_provider_api::PortResult<super::LinearMirrorOutcome>,
    expected_state_updated: bool,
    expected_comment_id: &str,
) {
    assert_eq!(
        outcome.unwrap_or_else(|err| unreachable!("{err:?}")),
        super::LinearMirrorOutcome::Mirrored {
            issue_id: "uuid-eng-123".to_owned(),
            state_updated: expected_state_updated,
            comment_id: expected_comment_id.to_owned(),
        }
    );
}

#[test]
fn extracts_linear_issue_identifiers_safely() {
    let empty = std::collections::BTreeSet::new();
    assert_eq!(
        super::extract_linear_issue_identifier("ENG-123: implement intake", &empty),
        Some("ENG-123".to_owned())
    );
    assert_eq!(
        super::extract_linear_issue_identifier("work on [ONIX-42] claim mirror", &empty),
        Some("ONIX-42".to_owned())
    );
    assert_eq!(
        super::extract_linear_issue_identifier("no issue here foo-123", &empty),
        None
    );
    let eng_only = std::collections::BTreeSet::from(["ENG".to_owned()]);
    assert_eq!(
        super::extract_linear_issue_identifier("OPS-99 deploy", &eng_only),
        None
    );
    assert_eq!(
        super::extract_linear_issue_identifier("linear:ENG-77 fix", &eng_only),
        Some("ENG-77".to_owned())
    );
}

#[test]
fn disabled_by_default_and_rejects_missing_state_mappings_when_enabled() {
    let default_cfg = super::LinearMirrorConfig::disabled();
    assert!(!default_cfg.enabled);
    assert!(default_cfg.validate().is_ok());

    let mut missing_state = enabled_config();
    missing_state.in_review_state = None;
    assert!(missing_state.validate().is_err());

    let mut missing_secret = enabled_config();
    missing_secret.secret_file = None;
    assert!(missing_secret.validate().is_err());
}

fn build_lifecycle_mirror() -> (
    super::LinearClaimMirror,
    std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
) {
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let transport = MockTransport {
        responses: std::sync::Mutex::new(vec![
            lookup_ok(),
            update_ok(),
            comment_ok("c-1"),
            lookup_ok(),
            comment_ok("c-2"),
            lookup_ok(),
            update_ok(),
            comment_ok("c-3"),
            lookup_ok(),
            update_ok(),
            comment_ok("c-4"),
        ]),
        requests: std::sync::Arc::clone(&requests),
    };
    let mirror = super::LinearClaimMirror::with_transport(enabled_config(), Box::new(transport));
    (mirror, requests)
}

#[test]
fn grant_renew_handoff_and_release_sync_cleanly_and_suppress_identical_ttl_renew() {
    let (mirror, requests) = build_lifecycle_mirror();
    let scope = "onixresearch/kiln crates/kiln-adapter-linear".to_owned();
    let holder = "antigravity@desktop/s1".to_owned();

    assert_mirrored(
        mirror.mirror_event(&super::LinearClaimMirrorEvent::Grant {
            issue_identifier: "ENG-123".to_owned(),
            holder: holder.clone(),
            scope: scope.clone(),
            fence: 10,
            expires_ms: 1_796_226_000_000,
            purpose: "ENG-123 implement linear intake".to_owned(),
        }),
        true,
        "c-1",
    );

    let noop_renew = mirror
        .mirror_event(&super::LinearClaimMirrorEvent::Renew {
            issue_identifier: "ENG-123".to_owned(),
            holder: holder.clone(),
            scope: scope.clone(),
            fence: 11,
            previous_expires_ms: 1_796_226_000_000,
            expires_ms: 1_796_226_000_000,
        })
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(noop_renew, super::LinearMirrorOutcome::Skipped);

    assert_mirrored(
        mirror.mirror_event(&super::LinearClaimMirrorEvent::Renew {
            issue_identifier: "ENG-123".to_owned(),
            holder: holder.clone(),
            scope: scope.clone(),
            fence: 12,
            previous_expires_ms: 1_796_226_000_000,
            expires_ms: 1_796_229_600_000,
        }),
        false,
        "c-2",
    );

    assert_mirrored(
        mirror.mirror_event(&super::LinearClaimMirrorEvent::Handoff {
            issue_identifier: "ENG-123".to_owned(),
            holder: holder.clone(),
            scope: scope.clone(),
            fence: 12,
            commit: "a".repeat(40),
            attempt: "b".repeat(64),
        }),
        true,
        "c-3",
    );

    assert_mirrored(
        mirror.mirror_event(&super::LinearClaimMirrorEvent::Release {
            issue_identifier: "ENG-123".to_owned(),
            holder,
            scope,
            fence: 13,
            reason: "operator released".to_owned(),
            expired: false,
        }),
        true,
        "c-4",
    );
    verify_lifecycle_requests(&requests);
}

fn verify_lifecycle_requests(requests: &std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
    let sent = requests.lock().unwrap_or_else(|_| unreachable!());
    assert_eq!(sent.len(), 11);
    let grant_update = sent.get(1).unwrap_or_else(|| unreachable!());
    assert_eq!(
        grant_update.pointer("/variables/input/stateId"),
        Some(&serde_json::json!("st-prog"))
    );
    assert_eq!(
        grant_update.pointer("/variables/input/labelIds"),
        Some(&serde_json::json!(["label-existing", "label-claimed"]))
    );
    let grant_comment = sent
        .get(2)
        .and_then(|v| v.pointer("/variables/input/body"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(grant_comment.starts_with(
        "CLAIM holder=antigravity@desktop/s1 scope=onixresearch/kiln crates/kiln-adapter-linear fence=10 eta="
    ));
    let handoff_update = sent.get(6).unwrap_or_else(|| unreachable!());
    assert_eq!(
        handoff_update.pointer("/variables/input/stateId"),
        Some(&serde_json::json!("st-rev"))
    );
    let release_update = sent.get(9).unwrap_or_else(|| unreachable!());
    assert_eq!(
        release_update.pointer("/variables/input/stateId"),
        Some(&serde_json::json!("st-todo"))
    );
}

#[test]
fn fails_closed_on_missing_team_state_and_graphql_errors() {
    let mut bad_state_cfg = enabled_config();
    bad_state_cfg.in_progress_state = Some("Nonexistent State".to_owned());
    let transport = MockTransport {
        responses: std::sync::Mutex::new(vec![lookup_ok()]),
        requests: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    };
    let mirror = super::LinearClaimMirror::with_transport(bad_state_cfg, Box::new(transport));
    let err = mirror.mirror_event(&super::LinearClaimMirrorEvent::Grant {
        issue_identifier: "ENG-123".to_owned(),
        holder: "agent".to_owned(),
        scope: "onixresearch/kiln .".to_owned(),
        fence: 1,
        expires_ms: 1_796_226_000_000,
        purpose: "ENG-123".to_owned(),
    });
    assert!(err.is_err());

    let gql_err_transport = MockTransport {
        responses: std::sync::Mutex::new(vec![Ok(
            br#"{"errors":[{"message":"Issue not found"}]}"#.to_vec(),
        )]),
        requests: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
    };
    let mirror =
        super::LinearClaimMirror::with_transport(enabled_config(), Box::new(gql_err_transport));
    let err = mirror.mirror_event(&super::LinearClaimMirrorEvent::Grant {
        issue_identifier: "ENG-999".to_owned(),
        holder: "agent".to_owned(),
        scope: "onixresearch/kiln .".to_owned(),
        fence: 1,
        expires_ms: 1_796_226_000_000,
        purpose: "ENG-999".to_owned(),
    });
    assert!(err.is_err());
}
