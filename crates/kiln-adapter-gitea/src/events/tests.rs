use super::*;
use hmac::{Hmac, Mac};
use kiln_provider_api::PortFailure;
use serde_json::{Value, json};
use sha2::Sha256;

const SECRET: &[u8] = b"fixture webhook secret";
const SHA: &str = "1234567890abcdef1234567890abcdef12345678";
const BASE_SHA: &str = "abcdef1234567890abcdef1234567890abcdef12";
const DELIVERY: &str = "72d3162e-cc78-11e3-81ab-4c9367dc0958";

fn policy() -> EventPolicy {
    EventPolicy {
        owner: "Example".to_owned(),
        repository: "Project".to_owned(),
        repository_id: 42,
        allow_fork_pull_requests: false,
        untrusted_pull_requests: Default::default(),
    }
}

fn repository() -> Value {
    json!({
        "id": 42,
        "name": "Project",
        "full_name": "Example/Project",
        "owner": {"login": "Example", "other_gitea_field": true},
        "ignored_gitea_field": [1, 2, 3]
    })
}

fn push() -> Value {
    json!({
        "repository": repository(),
        "ref": "refs/heads/main",
        "after": SHA,
        "before": BASE_SHA,
        "deleted": false,
        "commits": []
    })
}

fn pull_request() -> Value {
    json!({
        "action": "opened",
        "repository": repository(),
        "number": 7,
        "pull_request": {
            "number": 7,
            "state": "open",
            "merge_commit_sha": BASE_SHA,
            "head": {"sha": SHA, "ref": "feature", "repo": repository()},
            "base": {"sha": BASE_SHA, "ref": "main", "repo": repository()}
        }
    })
}

fn signed(event: &str, body: &[u8]) -> DeliveryHeaders {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    mac.update(body);
    let digest = mac.finalize().into_bytes();
    let mut signature = String::from("sha256=");
    use std::fmt::Write;
    for byte in digest {
        write!(&mut signature, "{byte:02x}")
            .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    }
    DeliveryHeaders {
        delivery: DELIVERY.to_owned(),
        event: event.to_owned(),
        signature,
    }
}

fn admit(policy: &EventPolicy, event: &str, body: &Value) -> PortResult<Option<VerifiedEvent>> {
    let body = serde_json::to_vec(body)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    admit_event(policy, &signed(event, &body), &body, SECRET, 64 * 1024)
}

fn run(result: PortResult<Option<VerifiedEvent>>) -> VerifiedEvent {
    match result.unwrap_or_else(|error| unreachable!("event fixture rejected: {error:?}")) {
        Some(event) => event,
        None => unreachable!("expected executable event"),
    }
}

fn code(result: PortResult<Option<VerifiedEvent>>) -> String {
    match result {
        Err(PortFailure::Domain(diagnostic)) => diagnostic.code,
        other => unreachable!("expected domain rejection: {other:?}"),
    }
}

// r[verify kiln.gitea.authentication]
#[test]
fn hmac_matches_rfc4231_vector_and_rejects_modified_bytes() {
    let signature = "sha256=b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7";
    assert!(authenticate(signature, b"Hi There", &[0x0b; 20]).is_ok());
    assert!(authenticate(signature, b"Hi there", &[0x0b; 20]).is_err());
}

// r[verify kiln.gitea.events]
#[test]
fn push_retains_native_facts_but_dispatches_exact_sha_and_canonical_repository() {
    let event = run(admit(&policy(), "push", &push()));
    assert_eq!(event.revision(), SHA);
    assert_eq!(event.repository(), "example/project");
    assert_eq!(event.repository_id(), 42);
    assert_eq!(event.native_repository().owner, "Example");
    assert_eq!(event.native_repository().name, "Project");
    assert_eq!(event.delivery_id(), DELIVERY);
    assert_eq!(
        event.selector(),
        &EventSelector::Push {
            reference: "refs/heads/main".to_owned()
        }
    );
    let body = serde_json::to_vec(&push())
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    assert_eq!(
        event.body_identity(),
        &ContentId::from_blake3_hex(blake3::hash(&body).to_hex().to_string())
            .unwrap_or_else(|error| unreachable!("fixture body identity is valid: {error:?}"))
    );
}

// r[verify kiln.gitea.events]
#[test]
fn all_selected_pr_actions_use_head_not_base_or_merge_sha() {
    for action in ["opened", "reopened", "synchronize"] {
        let mut payload = pull_request();
        *payload
            .get_mut("action")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(action);
        let event = run(admit(&policy(), "pull_request", &payload));
        assert_eq!(event.revision(), SHA);
        assert_eq!(
            event.selector(),
            &EventSelector::PullRequest {
                number: 7,
                head_repository: NativeRepository {
                    owner: "Example".to_owned(),
                    name: "Project".to_owned(),
                    id: 42
                },
                head_reference: "feature".to_owned(),
                base_reference: "main".to_owned()
            }
        );
    }
}

// r[verify kiln.gitea.events]
#[test]
fn gitea_synchronized_action_and_pull_request_sync_event_use_the_exact_head() {
    let mut payload = pull_request();
    *payload
        .get_mut("action")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("synchronized");
    let event = run(admit(&policy(), "pull_request", &payload));
    assert_eq!(event.revision(), SHA);
    assert_eq!(
        event.pull_request_action(),
        Some(kiln_ci_core::trigger_filter::PullRequestType::Synchronize)
    );

    let event = run(admit(&policy(), "pull_request_sync", &payload));
    assert_eq!(event.revision(), SHA);
    assert_eq!(
        event.pull_request_action(),
        Some(kiln_ci_core::trigger_filter::PullRequestType::Synchronize)
    );
}

// r[verify kiln.gitea.authentication]
#[test]
fn gitea_raw_signature_alias_is_accepted() {
    let body = serde_json::to_vec(&push())
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let mut headers = signed("push", &body);
    headers.signature = headers
        .signature
        .strip_prefix("sha256=")
        .unwrap_or_else(|| unreachable!("signed fixture uses the prefixed form"))
        .to_owned();
    let event = run(admit_event(&policy(), &headers, &body, SECRET, 64 * 1024));
    assert_eq!(event.revision(), SHA);
}

// r[verify kiln.gitea.authentication]
#[test]
fn authentication_precedes_json_decode_and_failure_does_not_reveal_payload() {
    let body = b"secret-bearing malformed JSON";
    let mut headers = signed("push", body);
    headers.signature.replace_range(7..8, "f");
    // Guarantee a changed signature regardless of the original first nibble.
    headers.signature.replace_range(8..9, "z");
    let result = admit_event(&policy(), &headers, body, SECRET, 4096);
    assert_eq!(code(result), "gitea_authentication");
    let valid_headers = signed("push", body);
    assert_eq!(
        code(admit_event(&policy(), &valid_headers, body, SECRET, 4096)),
        "gitea_event_payload"
    );
    let body = serde_json::to_vec(&push())
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let headers = signed("push", &body);
    let mut tampered = body.clone();
    tampered.push(b' ');
    assert_eq!(
        code(admit_event(&policy(), &headers, &tampered, SECRET, 4096)),
        "gitea_authentication"
    );
}

// r[verify kiln.gitea.authentication]
#[test]
fn malformed_signature_forms_fail_closed() {
    let body = serde_json::to_vec(&push())
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    for signature in [
        String::new(),
        format!("sha1={}", "0".repeat(64)),
        format!("SHA256={}", "0".repeat(64)),
        format!("sha256={}", "A".repeat(64)),
        format!("sha256={}", "0".repeat(63)),
        format!("sha256={} ", "0".repeat(64)),
        format!("sha256={},sha256={}", "0".repeat(64), "0".repeat(64)),
    ] {
        let mut headers = signed("push", &body);
        headers.signature = signature;
        assert_eq!(
            code(admit_event(&policy(), &headers, &body, SECRET, 4096)),
            "gitea_authentication"
        );
    }
    assert!(authenticate(&signed("push", &body).signature, &body, b"").is_err());
}

// r[verify kiln.gitea.authentication]
#[test]
fn body_and_header_bounds_and_delivery_guid_are_enforced() {
    let body = serde_json::to_vec(&push())
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let headers = signed("push", &body);
    for bound in [0, body.len() - 1] {
        assert_eq!(
            code(admit_event(&policy(), &headers, &body, SECRET, bound)),
            "gitea_body_bound"
        );
    }
    assert!(matches!(
        admit_event(&policy(), &headers, &body, SECRET, body.len()),
        Ok(Some(_))
    ));
    for delivery in [
        "",
        "not-a-guid",
        "72d3162ecc7811e381ab4c9367dc0958",
        "72d3162e-cc78-11e3-81ab-4c9367dc095x",
        "72d3162e-cc78-11e3-81ab-4c9367dc0958\n",
    ] {
        let mut headers = headers.clone();
        headers.delivery = delivery.to_owned();
        assert_eq!(
            code(admit_event(&policy(), &headers, &body, SECRET, 4096)),
            "gitea_event_headers"
        );
    }
    for event in ["", "Push", "push,push", "push\r\n", "push "] {
        let mut headers = headers.clone();
        headers.event = event.to_owned();
        assert_eq!(
            code(admit_event(&policy(), &headers, &body, SECRET, 4096)),
            "gitea_event_headers"
        );
    }
}

// r[verify kiln.gitea.events]
#[test]
fn repository_name_id_and_internal_name_consistency_are_required() {
    for replacement in [
        json!({"id": 43, "name": "Project", "full_name": "Example/Project", "owner": {"login": "Example"}}),
        json!({"id": 42, "name": "Other", "full_name": "Example/Other", "owner": {"login": "Example"}}),
        json!({"id": 42, "name": "Project", "full_name": "Other/Project", "owner": {"login": "Other"}}),
        json!({"id": 42, "name": "Project", "full_name": "Example/Other", "owner": {"login": "Example"}}),
        json!({"id": 0, "name": "Project", "full_name": "Example/Project", "owner": {"login": "Example"}}),
    ] {
        let mut payload = push();
        *payload
            .get_mut("repository")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = replacement;
        assert!(admit(&policy(), "push", &payload).is_err());
    }
}

// r[verify kiln.gitea.events]
#[test]
fn malformed_sha_and_reference_never_become_executable_candidates() {
    for revision in [
        "",
        "main",
        "1234",
        "0000000000000000000000000000000000000000",
        "1234567890ABCDEF1234567890ABCDEF12345678",
        "1234567890abcdef1234567890abcdef1234567g",
        "1234567890abcdef1234567890abcdef12345678901234567890abcdef12345678",
    ] {
        let mut payload = push();
        *payload
            .get_mut("after")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(revision);
        assert!(admit(&policy(), "push", &payload).is_err());
        let mut payload = pull_request();
        *payload
            .get_mut("pull_request")
            .and_then(|value| value.get_mut("head"))
            .and_then(|value| value.get_mut("sha"))
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(revision);
        assert!(admit(&policy(), "pull_request", &payload).is_err());
    }
    for reference in [
        "main",
        "refs/heads/",
        "refs/heads/a..b",
        "refs/heads/a.lock",
        "refs/heads/a b",
        "refs/heads/a@{b",
        "refs/heads/.hidden",
        "refs/heads/a//b",
    ] {
        let mut payload = push();
        *payload
            .get_mut("ref")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(reference);
        assert!(admit(&policy(), "push", &payload).is_err());
    }
    let mut payload = push();
    *payload
        .get_mut("ref")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("refs/tags/v1.0");
    assert!(matches!(admit(&policy(), "push", &payload), Ok(Some(_))));
}

// r[verify kiln.gitea.events]
#[test]
fn deleted_pushes_closed_prs_and_unselected_events_are_ignored() {
    let mut payload = push();
    *payload
        .get_mut("deleted")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(true);
    *payload
        .get_mut("after")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("0".repeat(40));
    assert!(matches!(admit(&policy(), "push", &payload), Ok(None)));
    *payload
        .get_mut("after")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(SHA);
    assert!(admit(&policy(), "push", &payload).is_err());
    for action in ["closed", "labeled", "edited", "ready_for_review"] {
        let mut payload = pull_request();
        *payload
            .get_mut("action")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(action);
        assert!(matches!(
            admit(&policy(), "pull_request", &payload),
            Ok(None)
        ));
    }
    let mut payload = pull_request();
    *payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("state"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("closed");
    assert!(matches!(
        admit(&policy(), "pull_request", &payload),
        Ok(None)
    ));
    for event in ["ping", "issues", "pull_request_target", "future_event"] {
        assert!(matches!(admit(&policy(), event, &push()), Ok(None)));
    }
}

// r[verify kiln.gitea.events]
#[test]
fn pr_base_number_and_head_repository_consistency_are_enforced() {
    for pointer in [
        "/repository/id",
        "/pull_request/base/repo/id",
        "/pull_request/head/repo/id",
        "/pull_request/number",
    ] {
        let mut payload = pull_request();
        *payload
            .pointer_mut(pointer)
            .unwrap_or_else(|| unreachable!("event fixture pointer exists")) = json!(99);
        let mut enabled = policy();
        enabled.untrusted_pull_requests = kiln_ci_core::untrusted::UntrustedPullRequests::Approve;
        assert!(admit(&enabled, "pull_request", &payload).is_err());
    }
    let mut payload = pull_request();
    *payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("head"))
        .and_then(|value| value.get_mut("repo"))
        .and_then(|value| value.get_mut("full_name"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("Other/Project");
    assert!(admit(&policy(), "pull_request", &payload).is_err());
    let mut payload = pull_request();
    *payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("base"))
        .and_then(|value| value.get_mut("sha"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("main");
    assert!(admit(&policy(), "pull_request", &payload).is_err());
}

// r[verify kiln.gitea.events]
// r[verify kiln.untrusted.policy]
// r[verify kiln.untrusted.policy.scenario.deny]
// r[verify kiln.untrusted.classification]
#[test]
fn forks_require_explicit_policy_and_retain_exact_source_facts() {
    use kiln_ci_core::untrusted::{UntrustedPullRequests, UntrustedReason};
    let mut payload = pull_request();
    *payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("head"))
        .and_then(|value| value.get_mut("repo"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!({
        "id": 99, "name": "Fork", "full_name": "Contributor/Fork",
        "owner": {"login": "Contributor"}
    });
    // Deny (default): refused exactly as before, even from an owner.
    assert_eq!(
        code(admit(&policy(), "pull_request", &payload)),
        "gitea_fork_denied"
    );
    associate(&mut payload, "OWNER");
    assert_eq!(
        code(admit(&policy(), "pull_request", &payload)),
        "gitea_fork_denied"
    );
    // The retired constant can no longer grant trusted fork execution.
    let mut retired = policy();
    retired.allow_fork_pull_requests = true;
    assert!(admit(&retired, "pull_request", &payload).is_err());
    let mut enabled = policy();
    enabled.untrusted_pull_requests = UntrustedPullRequests::Approve;
    let event = run(admit(&enabled, "pull_request", &payload));
    assert_eq!(event.untrusted(), Some(UntrustedReason::Fork));
    assert_eq!(event.repository(), "example/project");
    assert_eq!(event.revision(), SHA);
    match event.selector() {
        EventSelector::PullRequest {
            head_repository, ..
        } => {
            assert_eq!(head_repository.id, 99);
            assert_eq!(head_repository.owner, "Contributor");
            assert_eq!(head_repository.name, "Fork");
        }
        _ => unreachable!("expected pull request selector"),
    }
    // The untrusted marker never changes the candidate identity.
    let deny_same = run(admit(&policy(), "pull_request", &pull_request()));
    assert_eq!(deny_same.untrusted(), None);
    let mut collaborator = pull_request();
    associate(&mut collaborator, "COLLABORATOR");
    let approve_same = run(admit(&enabled, "pull_request", &collaborator));
    assert_eq!(approve_same.untrusted(), None);
    assert_eq!(
        approve_same.candidate_identity(),
        deny_same.candidate_identity()
    );
    // Same repository without signed push-access evidence is untrusted.
    for association in [None, Some("CONTRIBUTOR"), Some("NONE")] {
        let mut outsider = pull_request();
        if let Some(value) = association {
            associate(&mut outsider, value);
        }
        let event = run(admit(&enabled, "pull_request", &outsider));
        assert_eq!(
            event.untrusted(),
            Some(UntrustedReason::AuthorWithoutPushAccess)
        );
        assert_eq!(event.candidate_identity(), deny_same.candidate_identity());
    }
    // Deny ignores the association for same-repository branches (today).
    let mut outsider = pull_request();
    associate(&mut outsider, "NONE");
    assert_eq!(
        run(admit(&policy(), "pull_request", &outsider)).untrusted,
        None
    );
    // Wire compatibility: deny policies serialize exactly as before.
    let decoded: EventPolicy = serde_json::from_value(json!({
        "owner": "Example", "repository": "Project", "repository_id": 42
    }))
    .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    assert!(!decoded.allow_fork_pull_requests);
    assert!(decoded.untrusted_pull_requests.is_deny());
    let legacy = r#"{"owner":"Example","repository":"Project","repository_id":42,"allow_fork_pull_requests":false}"#;
    let replayed: EventPolicy = serde_json::from_str(legacy)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    assert_eq!(serde_json::to_string(&replayed).unwrap_or_default(), legacy);
    assert_eq!(
        serde_json::to_value(&enabled)
            .unwrap_or_default()
            .get("untrusted_pull_requests"),
        Some(&json!("approve"))
    );
    assert!(
        serde_json::from_value::<EventPolicy>(json!({
            "owner": "Example", "repository": "Project", "repository_id": 42,
            "untrusted_pull_requests": "allow"
        }))
        .is_err()
    );
    // The admitted type is intentionally not serializable; trusted events carry
    // no untrusted marker, which the field assertion above already proves.
}

/// Sets the signed `pull_request.author_association` fact of a fixture event.
fn associate(payload: &mut Value, association: &str) {
    payload
        .pointer_mut("/pull_request")
        .and_then(Value::as_object_mut)
        .unwrap_or_else(|| unreachable!("event fixture field exists"))
        .insert("author_association".to_owned(), json!(association));
}

// r[verify kiln.gitea.authentication]
// r[verify kiln.gitea.events]
#[test]
fn malformed_json_missing_fields_and_duplicate_critical_fields_are_rejected() {
    let original = serde_json::to_string(&push())
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let duplicate_repository =
        original.replacen("\"repository\":", "\"repository\":{},\"repository\":", 1);
    let duplicate_sha = original.replacen("\"after\":", "\"after\":\"bad\",\"after\":", 1);
    let duplicate_owner = original.replacen("\"login\":", "\"login\":\"Other\",\"login\":", 1);
    let original_pr = serde_json::to_string(&pull_request())
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let duplicate_action =
        original_pr.replacen("\"action\":", "\"action\":\"closed\",\"action\":", 1);
    let duplicate_head = original_pr.replacen("\"head\":", "\"head\":{},\"head\":", 1);
    for (event, body) in [
        ("push", "{".to_owned()),
        ("push", "{}".to_owned()),
        ("push", format!("{original} true")),
        ("push", duplicate_repository),
        ("push", duplicate_sha),
        ("push", duplicate_owner),
        ("pull_request", duplicate_action),
        ("pull_request", duplicate_head),
    ] {
        let body = body.as_bytes();
        assert_eq!(
            code(admit_event(
                &policy(),
                &signed(event, body),
                body,
                SECRET,
                64 * 1024
            )),
            "gitea_event_payload"
        );
    }
}

// r[verify kiln.gitea.replay]
#[test]
fn delivery_and_incidental_payload_changes_do_not_change_semantic_candidate() {
    let first = run(admit(&policy(), "push", &push()));
    let mut payload = push();
    payload
        .as_object_mut()
        .unwrap_or_else(|| unreachable!("event fixture is an object"))
        .insert("sender".into(), json!({"login": "another-actor"}));
    let bytes = serde_json::to_vec(&payload)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let mut headers = signed("push", &bytes);
    headers.delivery = "82d3162e-cc78-11e3-81ab-4c9367dc0958".to_owned();
    let second = run(admit_event(&policy(), &headers, &bytes, SECRET, 64 * 1024));
    assert_ne!(first.delivery_id(), second.delivery_id());
    assert_ne!(first.body_identity(), second.body_identity());
    assert_eq!(first.candidate_identity(), second.candidate_identity());

    let mut payload = push();
    *payload
        .get_mut("ref")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("refs/heads/other");
    let other_branch = run(admit(&policy(), "push", &payload));
    assert_ne!(
        first.candidate_identity(),
        other_branch.candidate_identity()
    );
    let mut payload = push();
    *payload
        .get_mut("after")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(BASE_SHA);
    let other_revision = run(admit(&policy(), "push", &payload));
    assert_ne!(
        first.candidate_identity(),
        other_revision.candidate_identity()
    );
}

// r[verify kiln.gitea.replay]
#[test]
fn pr_action_redelivery_deduplicates_but_distinct_prs_and_event_kinds_do_not() {
    let first = run(admit(&policy(), "pull_request", &pull_request()));
    let mut payload = pull_request();
    *payload
        .get_mut("action")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("synchronize");
    let second = run(admit(&policy(), "pull_request", &payload));
    assert_eq!(first.candidate_identity(), second.candidate_identity());
    *payload
        .get_mut("number")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(8);
    *payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("number"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(8);
    let other_pr = run(admit(&policy(), "pull_request", &payload));
    assert_ne!(first.candidate_identity(), other_pr.candidate_identity());
    let push = run(admit(&policy(), "push", &push()));
    assert_ne!(first.candidate_identity(), push.candidate_identity());
}

// r[verify kiln.gitea.replay]
#[test]
fn case_normalization_preserves_native_spelling_without_dedup_bypass() {
    let first = run(admit(&policy(), "push", &push()));
    let mut payload = push();
    *payload
        .get_mut("repository")
        .and_then(|value| value.get_mut("owner"))
        .and_then(|value| value.get_mut("login"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("EXAMPLE");
    *payload
        .get_mut("repository")
        .and_then(|value| value.get_mut("name"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("PROJECT");
    *payload
        .get_mut("repository")
        .and_then(|value| value.get_mut("full_name"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("EXAMPLE/PROJECT");
    let bytes = serde_json::to_vec(&payload)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let mut headers = signed("push", &bytes);
    headers.delivery = DELIVERY.to_ascii_uppercase();
    let second = run(admit_event(&policy(), &headers, &bytes, SECRET, 64 * 1024));
    assert_eq!(first.delivery_id(), second.delivery_id());
    assert_eq!(first.candidate_identity(), second.candidate_identity());
    assert_eq!(second.native_repository().owner, "EXAMPLE");
    assert_eq!(second.native_repository().name, "PROJECT");
}

// r[verify kiln.gitea.events]
#[test]
fn repository_policy_respects_core_native_identity_boundary() {
    let mut admitted = policy();
    admitted.owner = "o".repeat(39);
    admitted.repository = "r".repeat(88);
    assert!(admit_event_policy(&admitted).is_ok());
    admitted.repository.push('r');
    assert!(admit_event_policy(&admitted).is_err());

    let body = serde_json::to_vec(&push())
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    assert_eq!(
        code(admit_event(
            &admitted,
            &signed("push", &body),
            &body,
            SECRET,
            4096
        )),
        "gitea_event_policy"
    );
}

fn closed_pull_request(merged: bool) -> Value {
    let mut payload = pull_request();
    *payload
        .get_mut("action")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("closed");
    let pull = payload
        .get_mut("pull_request")
        .and_then(Value::as_object_mut)
        .unwrap_or_else(|| unreachable!("event fixture field exists"));
    pull.insert("state".into(), json!("closed"));
    pull.insert("merged".into(), json!(merged));
    payload
}

fn admit_closed(body: &Value) -> PortResult<Option<VerifiedEvent>> {
    let body = serde_json::to_vec(body)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    admit_event_with(
        &policy(),
        &signed("pull_request", &body),
        &body,
        SECRET,
        64 * 1024,
        EventAdmission {
            closed_pull_requests: true,
            ..EventAdmission::default()
        },
    )
}

// r[verify kiln.triggers.evaluate]
// r[verify kiln.triggers.replay]
#[test]
fn closed_and_merged_pull_requests_are_opt_in_with_distinct_candidates() {
    use kiln_ci_core::trigger_filter::PullRequestType;
    // Default admission is unchanged: closed pull requests are ignored.
    assert!(matches!(
        admit(&policy(), "pull_request", &closed_pull_request(true)),
        Ok(None)
    ));
    let opened = run(admit(&policy(), "pull_request", &pull_request()));
    assert_eq!(opened.pull_request_action(), Some(PullRequestType::Opened));
    // Opting in admits them with the exact head and the merged flag.
    let merged = run(admit_closed(&closed_pull_request(true)));
    let closed = run(admit_closed(&closed_pull_request(false)));
    assert_eq!(merged.pull_request_action(), Some(PullRequestType::Merged));
    assert_eq!(closed.pull_request_action(), Some(PullRequestType::Closed));
    assert_eq!(merged.revision(), SHA);
    // Closing candidates never replay the opened candidate of the same head.
    assert_ne!(merged.candidate_identity(), opened.candidate_identity());
    assert_ne!(merged.candidate_identity(), closed.candidate_identity());
    assert_ne!(closed.candidate_identity(), opened.candidate_identity());
    // Opening actions keep their identity whether or not closing is admitted.
    let reopened_default = run(admit(&policy(), "pull_request", &pull_request()));
    let opened_opt_in = run(admit_closed(&pull_request()));
    assert_eq!(
        opened_opt_in.candidate_identity(),
        reopened_default.candidate_identity()
    );
    // A closed action whose payload still claims an open state is malformed.
    let mut inconsistent = closed_pull_request(true);
    if let Some(pull) = inconsistent
        .get_mut("pull_request")
        .and_then(Value::as_object_mut)
    {
        pull.insert("state".into(), json!("open"));
    }
    assert_eq!(code(admit_closed(&inconsistent)), "gitea_event_payload");
}

fn pull_request_with_labels(action: &str, base_ref: &str, labels: Value) -> Value {
    let mut payload = pull_request();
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
        &policy(),
        &signed(event, &body),
        &body,
        SECRET,
        64 * 1024,
        EventAdmission {
            pull_request_labels: true,
            ..EventAdmission::default()
        },
    )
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
        admit(&policy(), "pull_request_label", &updated_payload),
        Ok(None)
    ));
    let labeled_payload =
        pull_request_with_labels("labeled", "dev", json!([{"id": 10, "name": "merge-train"}]));
    assert!(matches!(
        admit(&policy(), "pull_request", &labeled_payload),
        Ok(None)
    ));

    // Opt-in admits pull_request_label (label_updated / label_cleared).
    let updated = run(admit_labels("pull_request_label", &updated_payload));
    assert_eq!(updated.revision(), SHA);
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
            head_sha: SHA,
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
    let mut bad_sig = signed("pull_request_label", &valid_bytes);
    bad_sig.signature = format!("sha256={}", "0".repeat(64));
    assert_eq!(
        code(admit_event_with(
            &policy(),
            &bad_sig,
            &valid_bytes,
            SECRET,
            64 * 1024,
            admission,
        )),
        "gitea_authentication"
    );

    // Oversized body fails body bound before authentication.
    let ok_headers = signed("pull_request_label", &valid_bytes);
    assert_eq!(
        code(admit_event_with(
            &policy(),
            &ok_headers,
            &valid_bytes,
            SECRET,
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
        code(admit_labels("pull_request_label", &too_many_payload)),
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
            code(admit_labels("pull_request_label", &payload)),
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
        code(admit_labels("pull_request_label", &bad_sha)),
        "gitea_event_payload"
    );
}
