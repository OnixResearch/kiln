use kiln_forge_shell::test_suites::events::{
    EVENT_SECRET, EVENT_SHA, default_policy, rejection_code, sample_pull_request, sample_push,
    signed_headers,
};
use kiln_provider_api::PortResult;
use serde_json::{Value, json};

use super::*;

// r[verify kiln.gitea.authentication]
// r[verify kiln.gitea.events]
// r[verify kiln.untrusted.policy]
// r[verify kiln.untrusted.policy.scenario.deny]
// r[verify kiln.untrusted.classification]
// r[verify kiln.gitea.replay]
// r[verify kiln.triggers.evaluate]
// r[verify kiln.triggers.replay]
kiln_forge_shell::define_forge_event_tests!(
    prefix: "gitea",
    admit_closed: |policy, headers, body, secret, max_bytes| {
        super::admit_event_with(
            policy,
            headers,
            body,
            secret,
            max_bytes,
            EventAdmission {
                closed_pull_requests: true,
                ..EventAdmission::default()
            },
        )
    },
);

fn admit(policy: &EventPolicy, event: &str, body: &Value) -> PortResult<Option<VerifiedEvent>> {
    let body = serde_json::to_vec(body)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    admit_event(
        policy,
        &signed_headers(event, &body),
        &body,
        EVENT_SECRET,
        64 * 1024,
    )
}

fn run(result: PortResult<Option<VerifiedEvent>>) -> VerifiedEvent {
    match result.unwrap_or_else(|error| unreachable!("event fixture rejected: {error:?}")) {
        Some(event) => event,
        None => unreachable!("expected executable event"),
    }
}

fn pull_request_with_labels(action: &str, base_ref: &str, labels: Value) -> Value {
    let mut payload = sample_pull_request("gitea");
    *payload
        .get_mut("action")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(action);
    *payload
        .pointer_mut("/pull_request/base/ref")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(base_ref);
    payload
        .pointer_mut("/pull_request")
        .and_then(Value::as_object_mut)
        .unwrap_or_else(|| unreachable!("event fixture field exists"))
        .insert("labels".to_owned(), labels);
    payload
}

fn admit_labels(event: &str, body: &Value) -> PortResult<Option<VerifiedEvent>> {
    let body = serde_json::to_vec(body)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    admit_event_with(
        &default_policy(),
        &signed_headers(event, &body),
        &body,
        EVENT_SECRET,
        64 * 1024,
        EventAdmission {
            pull_request_labels: true,
            ..EventAdmission::default()
        },
    )
}

// r[verify kiln.gitea.events]
#[test]
fn gitea_synchronized_action_and_pull_request_sync_event_use_the_exact_head() {
    let mut payload = sample_pull_request("gitea");
    *payload
        .get_mut("action")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("synchronized");
    let event = run(admit(&default_policy(), "pull_request", &payload));
    assert_eq!(event.revision(), EVENT_SHA);
    assert_eq!(
        event.pull_request_action(),
        Some(kiln_ci_core::trigger_filter::PullRequestType::Synchronize)
    );

    let event = run(admit(&default_policy(), "pull_request_sync", &payload));
    assert_eq!(event.revision(), EVENT_SHA);
    assert_eq!(
        event.pull_request_action(),
        Some(kiln_ci_core::trigger_filter::PullRequestType::Synchronize)
    );
}

// r[verify kiln.gitea.authentication]
#[test]
fn gitea_raw_signature_alias_is_accepted() {
    let body = serde_json::to_vec(&sample_push("gitea"))
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let mut headers = signed_headers("push", &body);
    headers.signature = headers
        .signature
        .strip_prefix("sha256=")
        .unwrap_or_else(|| unreachable!("signed fixture uses the prefixed form"))
        .to_owned();
    let event = run(admit_event(
        &default_policy(),
        &headers,
        &body,
        EVENT_SECRET,
        64 * 1024,
    ));
    assert_eq!(event.revision(), EVENT_SHA);
}

// r[verify kiln.gitea.events]
#[test]
fn pull_request_label_and_sync_events_are_opt_in_and_carry_exact_facts() {
    let updated_payload = pull_request_with_labels(
        "label_updated",
        "dev",
        json!([
            {"id": 10, "name": "merge-train"},
            {"id": 11, "name": "priority"}
        ]),
    );
    // Default admission ignores pull_request_label and labeled/unlabeled events.
    assert!(matches!(
        admit(&default_policy(), "pull_request_label", &updated_payload),
        Ok(None)
    ));
    let labeled_payload =
        pull_request_with_labels("labeled", "dev", json!([{"id": 10, "name": "merge-train"}]));
    assert!(matches!(
        admit(&default_policy(), "pull_request", &labeled_payload),
        Ok(None)
    ));

    // Opt-in admits pull_request_label (label_updated / label_cleared).
    let updated = run(admit_labels("pull_request_label", &updated_payload));
    assert_eq!(updated.revision(), EVENT_SHA);
    assert_eq!(updated.pull_request_action(), None);
    assert_eq!(
        updated.pull_request_label_action(),
        Some(PullRequestLabelAction::LabelUpdated)
    );
    assert_eq!(
        updated.pull_request_labels(),
        &["merge-train".to_owned(), "priority".to_owned()]
    );
    assert_eq!(
        updated.pull_request_label_event(),
        Some(PullRequestLabelEvent {
            pr_number: 7,
            head_sha: EVENT_SHA,
            base_ref: "dev",
            action: PullRequestLabelAction::LabelUpdated,
            labels: &["merge-train".to_owned(), "priority".to_owned()],
        })
    );

    // Label ordering in JSON does not alter candidate identity.
    let reordered_payload = pull_request_with_labels(
        "label_updated",
        "dev",
        json!([
            {"id": 11, "name": "priority"},
            {"id": 10, "name": "merge-train"}
        ]),
    );
    let reordered = run(admit_labels("pull_request_label", &reordered_payload));
    assert_eq!(updated.candidate_identity(), reordered.candidate_identity());

    // label_cleared with Gitea's null labels or empty array admits cleanly.
    for cleared_labels in [Value::Null, json!([])] {
        let cleared_payload = pull_request_with_labels("label_cleared", "dev", cleared_labels);
        let cleared = run(admit_labels("pull_request_label", &cleared_payload));
        assert_eq!(
            cleared.pull_request_label_action(),
            Some(PullRequestLabelAction::LabelCleared)
        );
        assert!(cleared.pull_request_labels().is_empty());
        assert_ne!(cleared.candidate_identity(), updated.candidate_identity());
    }

    // pull_request labeled / unlabeled also admit with exact facts.
    let labeled = run(admit_labels("pull_request", &labeled_payload));
    assert_eq!(
        labeled.pull_request_label_action(),
        Some(PullRequestLabelAction::Labeled)
    );
    assert_eq!(labeled.pull_request_labels(), &["merge-train".to_owned()]);

    let unlabeled_payload = pull_request_with_labels("unlabeled", "dev", json!([]));
    let unlabeled = run(admit_labels("pull_request", &unlabeled_payload));
    assert_eq!(
        unlabeled.pull_request_label_action(),
        Some(PullRequestLabelAction::Unlabeled)
    );
    assert!(unlabeled.pull_request_labels().is_empty());

    // pull_request_sync also preserves current labels while staying a Synchronize lifecycle event.
    let sync_payload = pull_request_with_labels(
        "synchronized",
        "dev",
        json!([{"id": 10, "name": "merge-train"}]),
    );
    let synced = run(admit_labels("pull_request_sync", &sync_payload));
    assert_eq!(
        synced.pull_request_action(),
        Some(kiln_ci_core::trigger_filter::PullRequestType::Synchronize)
    );
    assert_eq!(synced.pull_request_label_action(), None);
    assert_eq!(synced.pull_request_labels(), &["merge-train".to_owned()]);
    assert_eq!(synced.pull_request_label_event(), None);
    // Label events never collide with lifecycle sync candidate identity.
    assert_ne!(updated.candidate_identity(), synced.candidate_identity());
    assert_ne!(labeled.candidate_identity(), synced.candidate_identity());
}

// r[verify kiln.gitea.authentication]
// r[verify kiln.gitea.events]
#[test]
fn pull_request_label_events_reject_tampered_oversized_malformed_and_wrong_events() {
    let valid_payload = pull_request_with_labels(
        "label_updated",
        "dev",
        json!([{"id": 10, "name": "merge-train"}]),
    );
    let valid_bytes = serde_json::to_vec(&valid_payload)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let admission = EventAdmission {
        pull_request_labels: true,
        ..EventAdmission::default()
    };

    // Tampered signature fails authentication before decode.
    let mut bad_sig = signed_headers("pull_request_label", &valid_bytes);
    bad_sig.signature = format!("sha256={}", "0".repeat(64));
    assert_eq!(
        rejection_code(admit_event_with(
            &default_policy(),
            &bad_sig,
            &valid_bytes,
            EVENT_SECRET,
            64 * 1024,
            admission,
        )),
        "gitea_authentication"
    );

    // Oversized body fails body bound before authentication.
    let ok_headers = signed_headers("pull_request_label", &valid_bytes);
    assert_eq!(
        rejection_code(admit_event_with(
            &default_policy(),
            &ok_headers,
            &valid_bytes,
            EVENT_SECRET,
            valid_bytes.len() - 1,
            admission,
        )),
        "gitea_body_bound"
    );

    // Oversized label count fails closed.
    let too_many: Vec<Value> = (0..=MAX_PULL_REQUEST_LABELS)
        .map(|idx| json!({"id": idx + 1, "name": format!("label-{idx}")}))
        .collect();
    let too_many_payload = pull_request_with_labels("label_updated", "dev", Value::Array(too_many));
    assert_eq!(
        rejection_code(admit_labels("pull_request_label", &too_many_payload)),
        "gitea_event_labels_bound"
    );

    // Malformed or oversized label names fail closed.
    let too_long_label = "x".repeat(MAX_LABEL_NAME_BYTES + 1);
    for bad_name in [
        "",
        " merge-train",
        "merge-train ",
        "merge\ntrain",
        "merge\0train",
        too_long_label.as_str(),
    ] {
        let payload =
            pull_request_with_labels("label_updated", "dev", json!([{"id": 1, "name": bad_name}]));
        assert_eq!(
            rejection_code(admit_labels("pull_request_label", &payload)),
            "gitea_event_label_invalid"
        );
    }

    // Wrong event/action pairings are ignored (never falsely admitted).
    for (event, action) in [
        ("pull_request_label", "opened"),
        ("pull_request_label", "synchronized"),
        ("pull_request_label", "closed"),
        ("pull_request", "label_updated"),
        ("pull_request", "label_cleared"),
        ("issues", "labeled"),
    ] {
        let payload =
            pull_request_with_labels(action, "dev", json!([{"id": 1, "name": "merge-train"}]));
        assert!(matches!(admit_labels(event, &payload), Ok(None)));
    }

    // Closed PR label event is ignored.
    let mut closed = valid_payload.clone();
    if let Some(pull) = closed
        .get_mut("pull_request")
        .and_then(Value::as_object_mut)
    {
        pull.insert("state".into(), json!("closed"));
    }
    assert!(matches!(
        admit_labels("pull_request_label", &closed),
        Ok(None)
    ));

    // Malformed head SHA on a label event is rejected.
    let mut bad_sha = valid_payload;
    *bad_sha
        .pointer_mut("/pull_request/head/sha")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("not-a-sha");
    assert_eq!(
        rejection_code(admit_labels("pull_request_label", &bad_sha)),
        "gitea_event_payload"
    );
}
