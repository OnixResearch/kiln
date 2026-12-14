//! Shared webhook event admission conformance suite for forge adapters
//! (`kiln-adapter-gitea` and `kiln-adapter-github`).

use kiln_ci_core::trigger_filter::PullRequestType;
use kiln_ci_core::untrusted::{UntrustedPullRequests, UntrustedReason};
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;
use serde_json::{Value, json};

use crate::events_runtime::{
    DeliveryHeaders, EventPolicy, EventSelector, NativeRepository, VerifiedEventCore,
};
use crate::webhook;

/// Standard webhook signing secret used by the shared event test suite.
pub const EVENT_SECRET: &[u8] = b"fixture webhook secret";
/// Standard head revision SHA used by the shared event test suite.
pub const EVENT_SHA: &str = "1234567890abcdef1234567890abcdef12345678";
/// Standard base revision SHA used by the shared event test suite.
pub const EVENT_BASE_SHA: &str = "abcdef1234567890abcdef1234567890abcdef12";
/// Standard lowercase UUID delivery identifier used by the shared event test suite.
pub const EVENT_DELIVERY: &str = "72d3162e-cc78-11e3-81ab-4c9367dc0958";

/// Function signature for invoking one forge crate's webhook event admission.
pub type AdmitEventFn = fn(
    &EventPolicy,
    &DeliveryHeaders,
    &[u8],
    &[u8],
    usize,
) -> PortResult<Option<VerifiedEventCore>>;

/// Adapter hooks connecting one forge crate's `events` API to the shared
/// webhook event conformance suite.
#[derive(Clone, Copy)]
pub struct EventTestAdapter {
    pub prefix: &'static str,
    pub admit_policy: fn(&EventPolicy) -> PortResult<()>,
    pub authenticate: fn(&str, &[u8], &[u8]) -> PortResult<()>,
    pub admit_default: AdmitEventFn,
    pub admit_closed: AdmitEventFn,
}

impl std::fmt::Debug for EventTestAdapter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EventTestAdapter")
            .field("prefix", &self.prefix)
            .finish()
    }
}

/// Construct the canonical `Example/Project` (`id = 42`) test [`EventPolicy`].
#[must_use]
pub fn default_policy() -> EventPolicy {
    EventPolicy {
        owner: "Example".to_owned(),
        repository: "Project".to_owned(),
        repository_id: 42,
        allow_fork_pull_requests: false,
        untrusted_pull_requests: UntrustedPullRequests::default(),
    }
}

/// Construct a sample repository payload object carrying extra ignored forge fields.
#[must_use]
pub fn sample_repository(prefix: &str) -> Value {
    let owner_extra = format!("other_{prefix}_field");
    let repo_extra = format!("ignored_{prefix}_field");
    let mut owner = serde_json::Map::new();
    owner.insert("login".to_owned(), json!("Example"));
    owner.insert(owner_extra, json!(true));
    let mut repo = serde_json::Map::new();
    repo.insert("id".to_owned(), json!(42));
    repo.insert("name".to_owned(), json!("Project"));
    repo.insert("full_name".to_owned(), json!("Example/Project"));
    repo.insert("owner".to_owned(), Value::Object(owner));
    repo.insert(repo_extra, json!([1, 2, 3]));
    Value::Object(repo)
}

/// Construct a sample push webhook JSON payload.
#[must_use]
pub fn sample_push(prefix: &str) -> Value {
    json!({
        "repository": sample_repository(prefix),
        "ref": "refs/heads/main",
        "after": EVENT_SHA,
        "before": EVENT_BASE_SHA,
        "deleted": false,
        "commits": []
    })
}

/// Construct a sample open pull-request webhook JSON payload.
#[must_use]
pub fn sample_pull_request(prefix: &str) -> Value {
    json!({
        "action": "opened",
        "repository": sample_repository(prefix),
        "number": 7,
        "pull_request": {
            "number": 7,
            "state": "open",
            "merge_commit_sha": EVENT_BASE_SHA,
            "head": {"sha": EVENT_SHA, "ref": "feature", "repo": sample_repository(prefix)},
            "base": {"sha": EVENT_BASE_SHA, "ref": "main", "repo": sample_repository(prefix)}
        }
    })
}

/// Construct a closed (optionally merged) pull-request webhook JSON payload.
#[must_use]
pub fn closed_pull_request(prefix: &str, merged: bool) -> Value {
    let mut payload = sample_pull_request(prefix);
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

/// Sign `body` with [`EVENT_SECRET`] using the `sha256=` prefix and [`EVENT_DELIVERY`].
#[must_use]
pub fn signed_headers(event: &str, body: &[u8]) -> DeliveryHeaders {
    let signature = webhook::sign_hmac_sha256_hex(body, EVENT_SECRET, true)
        .unwrap_or_else(|| unreachable!("fixture signing secret is valid"));
    DeliveryHeaders {
        delivery: EVENT_DELIVERY.to_owned(),
        event: event.to_owned(),
        signature,
    }
}

/// Set `pull_request.author_association` on a pull-request webhook payload.
pub fn associate(payload: &mut Value, association: &str) {
    payload
        .pointer_mut("/pull_request")
        .and_then(Value::as_object_mut)
        .unwrap_or_else(|| unreachable!("event fixture field exists"))
        .insert("author_association".to_owned(), json!(association));
}

/// Extract a domain rejection diagnostic code from an admission result.
#[must_use]
pub fn rejection_code<T: std::fmt::Debug>(result: PortResult<Option<T>>) -> String {
    match result {
        Err(PortFailure::Domain(diagnostic)) => diagnostic.code,
        Ok(value) => unreachable!("expected domain rejection, got Ok({value:?})"),
        Err(
            err @ (PortFailure::Infrastructure(_)
            | PortFailure::Retryable(_)
            | PortFailure::TimedOut(_)
            | PortFailure::Cancelled(_)
            | PortFailure::Unknown(_)),
        ) => unreachable!("expected domain rejection, got {err:?}"),
    }
}

fn admit(
    adapter: &EventTestAdapter,
    policy: &EventPolicy,
    event: &str,
    body: &Value,
) -> PortResult<Option<VerifiedEventCore>> {
    let bytes = serde_json::to_vec(body)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    (adapter.admit_default)(
        policy,
        &signed_headers(event, &bytes),
        &bytes,
        EVENT_SECRET,
        65_536,
    )
}

fn admit_with_closed(
    adapter: &EventTestAdapter,
    body: &Value,
) -> PortResult<Option<VerifiedEventCore>> {
    let bytes = serde_json::to_vec(body)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    (adapter.admit_closed)(
        &default_policy(),
        &signed_headers("pull_request", &bytes),
        &bytes,
        EVENT_SECRET,
        65_536,
    )
}

fn run(result: PortResult<Option<VerifiedEventCore>>) -> VerifiedEventCore {
    match result.unwrap_or_else(|error| unreachable!("event fixture rejected: {error:?}")) {
        Some(event) => event,
        None => unreachable!("expected executable event"),
    }
}

pub fn verify_hmac_rfc4231(adapter: &EventTestAdapter) {
    let signature = "sha256=b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7";
    assert!((adapter.authenticate)(signature, b"Hi There", &[0x0b; 20]).is_ok());
    assert!((adapter.authenticate)(signature, b"Hi there", &[0x0b; 20]).is_err());
}

pub fn verify_push_retains_native_facts(adapter: &EventTestAdapter) {
    let payload = sample_push(adapter.prefix);
    let event = run(admit(adapter, &default_policy(), "push", &payload));
    assert_eq!(event.revision(), EVENT_SHA);
    assert_eq!(event.repository(), "example/project");
    assert_eq!(event.repository_id(), 42);
    assert_eq!(event.native_repository().owner, "Example");
    assert_eq!(event.native_repository().name, "Project");
    assert_eq!(event.delivery_id(), EVENT_DELIVERY);
    assert_eq!(
        event.selector(),
        &EventSelector::Push {
            reference: "refs/heads/main".to_owned()
        }
    );
    let body = serde_json::to_vec(&payload)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    assert_eq!(
        event.body_identity(),
        &ContentId::from_blake3_hex(blake3::hash(&body).to_hex().to_string())
            .unwrap_or_else(|error| unreachable!("fixture body identity is valid: {error:?}"))
    );
}

pub fn verify_selected_pr_actions_use_head(adapter: &EventTestAdapter) {
    for action in ["opened", "reopened", "synchronize"] {
        let mut payload = sample_pull_request(adapter.prefix);
        *payload
            .get_mut("action")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(action);
        let event = run(admit(adapter, &default_policy(), "pull_request", &payload));
        assert_eq!(event.revision(), EVENT_SHA);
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

pub fn verify_authentication_precedes_json_decode(adapter: &EventTestAdapter) {
    let auth_code = format!("{}_authentication", adapter.prefix);
    let payload_code = format!("{}_event_payload", adapter.prefix);
    let body = b"secret-bearing malformed JSON";
    let mut headers = signed_headers("push", body);
    headers.signature.replace_range(7..8, "f");
    // Guarantee a changed signature regardless of the original first nibble.
    headers.signature.replace_range(8..9, "z");
    let result = (adapter.admit_default)(&default_policy(), &headers, body, EVENT_SECRET, 4_096);
    assert_eq!(rejection_code(result), auth_code);
    let valid_headers = signed_headers("push", body);
    assert_eq!(
        rejection_code((adapter.admit_default)(
            &default_policy(),
            &valid_headers,
            body,
            EVENT_SECRET,
            4_096
        )),
        payload_code
    );
    let body = serde_json::to_vec(&sample_push(adapter.prefix))
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let headers = signed_headers("push", &body);
    let mut tampered = body;
    tampered.push(b' ');
    assert_eq!(
        rejection_code((adapter.admit_default)(
            &default_policy(),
            &headers,
            &tampered,
            EVENT_SECRET,
            4_096
        )),
        auth_code
    );
}

pub fn verify_malformed_signature_forms_fail_closed(adapter: &EventTestAdapter) {
    let auth_code = format!("{}_authentication", adapter.prefix);
    let body = serde_json::to_vec(&sample_push(adapter.prefix))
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
        let mut headers = signed_headers("push", &body);
        headers.signature = signature;
        assert_eq!(
            rejection_code((adapter.admit_default)(
                &default_policy(),
                &headers,
                &body,
                EVENT_SECRET,
                4_096
            )),
            auth_code
        );
    }
    assert!((adapter.authenticate)(&signed_headers("push", &body).signature, &body, b"").is_err());
}

pub fn verify_body_and_header_bounds(adapter: &EventTestAdapter) {
    let body_code = format!("{}_body_bound", adapter.prefix);
    let headers_code = format!("{}_event_headers", adapter.prefix);
    let body = serde_json::to_vec(&sample_push(adapter.prefix))
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let headers = signed_headers("push", &body);
    for bound in [0, body.len().saturating_sub(1)] {
        assert_eq!(
            rejection_code((adapter.admit_default)(
                &default_policy(),
                &headers,
                &body,
                EVENT_SECRET,
                bound
            )),
            body_code
        );
    }
    assert!(matches!(
        (adapter.admit_default)(&default_policy(), &headers, &body, EVENT_SECRET, body.len()),
        Ok(Some(_))
    ));
    for delivery in [
        "",
        "not-a-guid",
        "72d3162ecc7811e381ab4c9367dc0958",
        "72d3162e-cc78-11e3-81ab-4c9367dc095x",
        "72d3162e-cc78-11e3-81ab-4c9367dc0958\n",
    ] {
        let mut bad = headers.clone();
        bad.delivery = delivery.to_owned();
        assert_eq!(
            rejection_code((adapter.admit_default)(
                &default_policy(),
                &bad,
                &body,
                EVENT_SECRET,
                4_096
            )),
            headers_code
        );
    }
    for event in ["", "Push", "push,push", "push\r\n", "push "] {
        let mut bad = headers.clone();
        bad.event = event.to_owned();
        assert_eq!(
            rejection_code((adapter.admit_default)(
                &default_policy(),
                &bad,
                &body,
                EVENT_SECRET,
                4_096
            )),
            headers_code
        );
    }
}

pub fn verify_repository_consistency(adapter: &EventTestAdapter) {
    for replacement in [
        json!({"id": 43, "name": "Project", "full_name": "Example/Project", "owner": {"login": "Example"}}),
        json!({"id": 42, "name": "Other", "full_name": "Example/Other", "owner": {"login": "Example"}}),
        json!({"id": 42, "name": "Project", "full_name": "Other/Project", "owner": {"login": "Other"}}),
        json!({"id": 42, "name": "Project", "full_name": "Example/Other", "owner": {"login": "Example"}}),
        json!({"id": 0, "name": "Project", "full_name": "Example/Project", "owner": {"login": "Example"}}),
    ] {
        let mut payload = sample_push(adapter.prefix);
        *payload
            .get_mut("repository")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = replacement;
        assert!(admit(adapter, &default_policy(), "push", &payload).is_err());
    }
}

pub fn verify_malformed_sha_and_reference(adapter: &EventTestAdapter) {
    for revision in [
        "",
        "main",
        "1234",
        "0000000000000000000000000000000000000000",
        "1234567890ABCDEF1234567890ABCDEF12345678",
        "1234567890abcdef1234567890abcdef1234567g",
        "1234567890abcdef1234567890abcdef12345678901234567890abcdef12345678",
    ] {
        let mut payload = sample_push(adapter.prefix);
        *payload
            .get_mut("after")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(revision);
        assert!(admit(adapter, &default_policy(), "push", &payload).is_err());
        let mut pr_payload = sample_pull_request(adapter.prefix);
        *pr_payload
            .get_mut("pull_request")
            .and_then(|value| value.get_mut("head"))
            .and_then(|value| value.get_mut("sha"))
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(revision);
        assert!(admit(adapter, &default_policy(), "pull_request", &pr_payload).is_err());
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
        let mut payload = sample_push(adapter.prefix);
        *payload
            .get_mut("ref")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(reference);
        assert!(admit(adapter, &default_policy(), "push", &payload).is_err());
    }
    let mut payload = sample_push(adapter.prefix);
    *payload
        .get_mut("ref")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("refs/tags/v1.0");
    assert!(matches!(
        admit(adapter, &default_policy(), "push", &payload),
        Ok(Some(_))
    ));
}

pub fn verify_deleted_pushes_closed_prs_and_unselected_events(adapter: &EventTestAdapter) {
    let mut payload = sample_push(adapter.prefix);
    *payload
        .get_mut("deleted")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(true);
    *payload
        .get_mut("after")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("0".repeat(40));
    assert!(matches!(
        admit(adapter, &default_policy(), "push", &payload),
        Ok(None)
    ));
    *payload
        .get_mut("after")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(EVENT_SHA);
    assert!(admit(adapter, &default_policy(), "push", &payload).is_err());
    for action in ["closed", "labeled", "edited", "ready_for_review"] {
        let mut pr_payload = sample_pull_request(adapter.prefix);
        *pr_payload
            .get_mut("action")
            .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(action);
        assert!(matches!(
            admit(adapter, &default_policy(), "pull_request", &pr_payload),
            Ok(None)
        ));
    }
    let mut pr_payload = sample_pull_request(adapter.prefix);
    *pr_payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("state"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("closed");
    assert!(matches!(
        admit(adapter, &default_policy(), "pull_request", &pr_payload),
        Ok(None)
    ));
    for event in ["ping", "issues", "pull_request_target", "future_event"] {
        assert!(matches!(
            admit(
                adapter,
                &default_policy(),
                event,
                &sample_push(adapter.prefix)
            ),
            Ok(None)
        ));
    }
}

pub fn verify_pr_base_number_and_head_consistency(adapter: &EventTestAdapter) {
    for pointer in [
        "/repository/id",
        "/pull_request/base/repo/id",
        "/pull_request/head/repo/id",
        "/pull_request/number",
    ] {
        let mut payload = sample_pull_request(adapter.prefix);
        *payload
            .pointer_mut(pointer)
            .unwrap_or_else(|| unreachable!("event fixture pointer exists")) = json!(99);
        let mut enabled = default_policy();
        enabled.untrusted_pull_requests = UntrustedPullRequests::Approve;
        assert!(admit(adapter, &enabled, "pull_request", &payload).is_err());
    }
    let mut payload = sample_pull_request(adapter.prefix);
    *payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("head"))
        .and_then(|value| value.get_mut("repo"))
        .and_then(|value| value.get_mut("full_name"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("Other/Project");
    assert!(admit(adapter, &default_policy(), "pull_request", &payload).is_err());
    let mut base_payload = sample_pull_request(adapter.prefix);
    *base_payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("base"))
        .and_then(|value| value.get_mut("sha"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("main");
    assert!(admit(adapter, &default_policy(), "pull_request", &base_payload).is_err());
}

pub fn verify_forks_require_explicit_policy(adapter: &EventTestAdapter) {
    let fork_denied_code = format!("{}_fork_denied", adapter.prefix);
    let mut payload = sample_pull_request(adapter.prefix);
    *payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("head"))
        .and_then(|value| value.get_mut("repo"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!({
        "id": 99,
        "name": "Fork",
        "full_name": "Contributor/Fork",
        "owner": {"login": "Contributor"}
    });
    assert_eq!(
        rejection_code(admit(adapter, &default_policy(), "pull_request", &payload)),
        fork_denied_code
    );
    associate(&mut payload, "OWNER");
    assert_eq!(
        rejection_code(admit(adapter, &default_policy(), "pull_request", &payload)),
        fork_denied_code
    );
    let mut retired = default_policy();
    retired.allow_fork_pull_requests = true;
    assert!(admit(adapter, &retired, "pull_request", &payload).is_err());
    let mut enabled = default_policy();
    enabled.untrusted_pull_requests = UntrustedPullRequests::Approve;
    let event = run(admit(adapter, &enabled, "pull_request", &payload));
    assert_eq!(event.untrusted(), Some(UntrustedReason::Fork));
    assert_eq!(event.repository(), "example/project");
    assert_eq!(event.revision(), EVENT_SHA);
    match event.selector() {
        EventSelector::PullRequest {
            head_repository, ..
        } => {
            assert_eq!(head_repository.id, 99);
            assert_eq!(head_repository.owner, "Contributor");
            assert_eq!(head_repository.name, "Fork");
        }
        EventSelector::Push { .. } => unreachable!("expected pull request selector"),
    }
    let deny_same = run(admit(
        adapter,
        &default_policy(),
        "pull_request",
        &sample_pull_request(adapter.prefix),
    ));
    assert_eq!(deny_same.untrusted(), None);
    let mut collaborator = sample_pull_request(adapter.prefix);
    associate(&mut collaborator, "COLLABORATOR");
    let approve_same = run(admit(adapter, &enabled, "pull_request", &collaborator));
    assert_eq!(approve_same.untrusted(), None);
    assert_eq!(
        approve_same.candidate_identity(),
        deny_same.candidate_identity()
    );
    for association in [None, Some("CONTRIBUTOR"), Some("NONE")] {
        let mut outsider = sample_pull_request(adapter.prefix);
        if let Some(value) = association {
            associate(&mut outsider, value);
        }
        let untrusted_event = run(admit(adapter, &enabled, "pull_request", &outsider));
        assert_eq!(
            untrusted_event.untrusted(),
            Some(UntrustedReason::AuthorWithoutPushAccess)
        );
        assert_eq!(
            untrusted_event.candidate_identity(),
            deny_same.candidate_identity()
        );
    }
    let mut outsider = sample_pull_request(adapter.prefix);
    associate(&mut outsider, "NONE");
    assert_eq!(
        run(admit(adapter, &default_policy(), "pull_request", &outsider)).untrusted(),
        None
    );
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
}

pub fn verify_malformed_json_and_duplicate_fields(adapter: &EventTestAdapter) {
    let payload_code = format!("{}_event_payload", adapter.prefix);
    let original = serde_json::to_string(&sample_push(adapter.prefix))
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let duplicate_repository =
        original.replacen("\"repository\":", "\"repository\":{},\"repository\":", 1);
    let duplicate_sha = original.replacen("\"after\":", "\"after\":\"bad\",\"after\":", 1);
    let duplicate_owner = original.replacen("\"login\":", "\"login\":\"Other\",\"login\":", 1);
    let original_pr = serde_json::to_string(&sample_pull_request(adapter.prefix))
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
        let bytes = body.as_bytes();
        assert_eq!(
            rejection_code((adapter.admit_default)(
                &default_policy(),
                &signed_headers(event, bytes),
                bytes,
                EVENT_SECRET,
                65_536
            )),
            payload_code
        );
    }
}

pub fn verify_delivery_and_incidental_payload_changes(adapter: &EventTestAdapter) {
    let first = run(admit(
        adapter,
        &default_policy(),
        "push",
        &sample_push(adapter.prefix),
    ));
    let mut payload = sample_push(adapter.prefix);
    payload
        .as_object_mut()
        .unwrap_or_else(|| unreachable!("event fixture is an object"))
        .insert("sender".into(), json!({"login": "another-actor"}));
    let bytes = serde_json::to_vec(&payload)
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    let mut headers = signed_headers("push", &bytes);
    headers.delivery = "82d3162e-cc78-11e3-81ab-4c9367dc0958".to_owned();
    let second = run((adapter.admit_default)(
        &default_policy(),
        &headers,
        &bytes,
        EVENT_SECRET,
        65_536,
    ));
    assert_ne!(first.delivery_id(), second.delivery_id());
    assert_ne!(first.body_identity(), second.body_identity());
    assert_eq!(first.candidate_identity(), second.candidate_identity());

    let mut branch_payload = sample_push(adapter.prefix);
    *branch_payload
        .get_mut("ref")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("refs/heads/other");
    let other_branch = run(admit(adapter, &default_policy(), "push", &branch_payload));
    assert_ne!(
        first.candidate_identity(),
        other_branch.candidate_identity()
    );
    let mut rev_payload = sample_push(adapter.prefix);
    *rev_payload
        .get_mut("after")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(EVENT_BASE_SHA);
    let other_revision = run(admit(adapter, &default_policy(), "push", &rev_payload));
    assert_ne!(
        first.candidate_identity(),
        other_revision.candidate_identity()
    );
}

pub fn verify_pr_action_redelivery_deduplicates(adapter: &EventTestAdapter) {
    let first = run(admit(
        adapter,
        &default_policy(),
        "pull_request",
        &sample_pull_request(adapter.prefix),
    ));
    let mut payload = sample_pull_request(adapter.prefix);
    *payload
        .get_mut("action")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!("synchronize");
    let second = run(admit(adapter, &default_policy(), "pull_request", &payload));
    assert_eq!(first.candidate_identity(), second.candidate_identity());
    *payload
        .get_mut("number")
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(8);
    *payload
        .get_mut("pull_request")
        .and_then(|value| value.get_mut("number"))
        .unwrap_or_else(|| unreachable!("event fixture field exists")) = json!(8);
    let other_pr = run(admit(adapter, &default_policy(), "pull_request", &payload));
    assert_ne!(first.candidate_identity(), other_pr.candidate_identity());
    let push_event = run(admit(
        adapter,
        &default_policy(),
        "push",
        &sample_push(adapter.prefix),
    ));
    assert_ne!(first.candidate_identity(), push_event.candidate_identity());
}

pub fn verify_case_normalization(adapter: &EventTestAdapter) {
    let first = run(admit(
        adapter,
        &default_policy(),
        "push",
        &sample_push(adapter.prefix),
    ));
    let mut payload = sample_push(adapter.prefix);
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
    let mut headers = signed_headers("push", &bytes);
    headers.delivery = EVENT_DELIVERY.to_ascii_uppercase();
    let second = run((adapter.admit_default)(
        &default_policy(),
        &headers,
        &bytes,
        EVENT_SECRET,
        65_536,
    ));
    assert_eq!(first.delivery_id(), second.delivery_id());
    assert_eq!(first.candidate_identity(), second.candidate_identity());
    assert_eq!(second.native_repository().owner, "EXAMPLE");
    assert_eq!(second.native_repository().name, "PROJECT");
}

pub fn verify_repository_policy_identity_boundary(adapter: &EventTestAdapter) {
    let policy_code = format!("{}_event_policy", adapter.prefix);
    let mut admitted = default_policy();
    admitted.owner = "o".repeat(39);
    admitted.repository = "r".repeat(88);
    assert!((adapter.admit_policy)(&admitted).is_ok());
    admitted.repository.push('r');
    assert!((adapter.admit_policy)(&admitted).is_err());

    let body = serde_json::to_vec(&sample_push(adapter.prefix))
        .unwrap_or_else(|error| unreachable!("invalid event fixture: {error:?}"));
    assert_eq!(
        rejection_code((adapter.admit_default)(
            &admitted,
            &signed_headers("push", &body),
            &body,
            EVENT_SECRET,
            4_096
        )),
        policy_code
    );
}

pub fn verify_closed_and_merged_prs_opt_in(adapter: &EventTestAdapter) {
    let payload_code = format!("{}_event_payload", adapter.prefix);
    assert!(matches!(
        admit(
            adapter,
            &default_policy(),
            "pull_request",
            &closed_pull_request(adapter.prefix, true)
        ),
        Ok(None)
    ));
    let opened = run(admit(
        adapter,
        &default_policy(),
        "pull_request",
        &sample_pull_request(adapter.prefix),
    ));
    assert_eq!(opened.pull_request_action(), Some(PullRequestType::Opened));
    let merged = run(admit_with_closed(
        adapter,
        &closed_pull_request(adapter.prefix, true),
    ));
    let closed = run(admit_with_closed(
        adapter,
        &closed_pull_request(adapter.prefix, false),
    ));
    assert_eq!(merged.pull_request_action(), Some(PullRequestType::Merged));
    assert_eq!(closed.pull_request_action(), Some(PullRequestType::Closed));
    assert_eq!(merged.revision(), EVENT_SHA);
    assert_ne!(merged.candidate_identity(), opened.candidate_identity());
    assert_ne!(merged.candidate_identity(), closed.candidate_identity());
    assert_ne!(closed.candidate_identity(), opened.candidate_identity());
    let reopened_default = run(admit(
        adapter,
        &default_policy(),
        "pull_request",
        &sample_pull_request(adapter.prefix),
    ));
    let opened_opt_in = run(admit_with_closed(
        adapter,
        &sample_pull_request(adapter.prefix),
    ));
    assert_eq!(
        opened_opt_in.candidate_identity(),
        reopened_default.candidate_identity()
    );
    let mut inconsistent = closed_pull_request(adapter.prefix, true);
    if let Some(pull) = inconsistent
        .get_mut("pull_request")
        .and_then(Value::as_object_mut)
    {
        pull.insert("state".into(), json!("open"));
    }
    assert_eq!(
        rejection_code(admit_with_closed(adapter, &inconsistent)),
        payload_code
    );
}

/// Generate the 16 shared forge webhook event admission `#[test]` functions in
/// an adapter crate's `events::tests` module.
#[macro_export]
macro_rules! define_forge_event_tests {
    (
        prefix: $prefix:literal,
        admit_closed: |$policy:ident, $headers:ident, $body:ident, $secret:ident, $max:ident| $admit_closed:expr $(,)?
    ) => {
        fn suite_adapter() -> $crate::test_suites::events::EventTestAdapter {
            $crate::test_suites::events::EventTestAdapter {
                prefix: $prefix,
                admit_policy: super::admit_event_policy,
                authenticate: super::authenticate,
                admit_default: |policy, headers, body, secret, max_bytes| {
                    super::admit_event(policy, headers, body, secret, max_bytes)
                        .map(|opt| opt.map(|event| event.core().clone()))
                },
                admit_closed: |$policy, $headers, $body, $secret, $max| {
                    ($admit_closed).map(|opt| opt.map(|event| event.core().clone()))
                },
            }
        }

        #[test]
        fn hmac_matches_rfc4231_vector_and_rejects_modified_bytes() {
            $crate::test_suites::events::verify_hmac_rfc4231(&suite_adapter());
        }

        #[test]
        fn push_retains_native_facts_but_dispatches_exact_sha_and_canonical_repository() {
            $crate::test_suites::events::verify_push_retains_native_facts(&suite_adapter());
        }

        #[test]
        fn all_selected_pr_actions_use_head_not_base_or_merge_sha() {
            $crate::test_suites::events::verify_selected_pr_actions_use_head(&suite_adapter());
        }

        #[test]
        fn authentication_precedes_json_decode_and_failure_does_not_reveal_payload() {
            $crate::test_suites::events::verify_authentication_precedes_json_decode(
                &suite_adapter(),
            );
        }

        #[test]
        fn malformed_signature_forms_fail_closed() {
            $crate::test_suites::events::verify_malformed_signature_forms_fail_closed(
                &suite_adapter(),
            );
        }

        #[test]
        fn body_and_header_bounds_and_delivery_guid_are_enforced() {
            $crate::test_suites::events::verify_body_and_header_bounds(&suite_adapter());
        }

        #[test]
        fn repository_name_id_and_internal_name_consistency_are_required() {
            $crate::test_suites::events::verify_repository_consistency(&suite_adapter());
        }

        #[test]
        fn malformed_sha_and_reference_never_become_executable_candidates() {
            $crate::test_suites::events::verify_malformed_sha_and_reference(&suite_adapter());
        }

        #[test]
        fn deleted_pushes_closed_prs_and_unselected_events_are_ignored() {
            $crate::test_suites::events::verify_deleted_pushes_closed_prs_and_unselected_events(
                &suite_adapter(),
            );
        }

        #[test]
        fn pr_base_number_and_head_repository_consistency_are_enforced() {
            $crate::test_suites::events::verify_pr_base_number_and_head_consistency(
                &suite_adapter(),
            );
        }

        #[test]
        fn forks_require_explicit_policy_and_retain_exact_source_facts() {
            $crate::test_suites::events::verify_forks_require_explicit_policy(&suite_adapter());
        }

        #[test]
        fn malformed_json_missing_fields_and_duplicate_critical_fields_are_rejected() {
            $crate::test_suites::events::verify_malformed_json_and_duplicate_fields(
                &suite_adapter(),
            );
        }

        #[test]
        fn delivery_and_incidental_payload_changes_do_not_change_semantic_candidate() {
            $crate::test_suites::events::verify_delivery_and_incidental_payload_changes(
                &suite_adapter(),
            );
        }

        #[test]
        fn pr_action_redelivery_deduplicates_but_distinct_prs_and_event_kinds_do_not() {
            $crate::test_suites::events::verify_pr_action_redelivery_deduplicates(&suite_adapter());
        }

        #[test]
        fn case_normalization_preserves_native_spelling_without_dedup_bypass() {
            $crate::test_suites::events::verify_case_normalization(&suite_adapter());
        }

        #[test]
        fn repository_policy_respects_core_native_identity_boundary() {
            $crate::test_suites::events::verify_repository_policy_identity_boundary(
                &suite_adapter(),
            );
        }

        #[test]
        fn closed_and_merged_pull_requests_are_opt_in_with_distinct_candidates() {
            $crate::test_suites::events::verify_closed_and_merged_prs_opt_in(&suite_adapter());
        }
    };
}
