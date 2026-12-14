//! Shared forge webhook event admission, payload validation, untrusted
//! pull-request classification, and deterministic candidate identity hashing.
//!
//! Consolidates the webhook event pipeline shared between `kiln-adapter-gitea`
//! and `kiln-adapter-github` while keeping forge-specific wire rules
//! parameterized via [`EventSchema`].

use kiln_ci_core::forge_projection::{ForgeKind, ProjectionError, SourceHint};
use kiln_ci_core::trigger_filter::PullRequestType;
use kiln_ci_core::untrusted::{
    PullRequestTrustFacts, TrustDecision, UntrustedPullRequests, UntrustedReason, classify,
};
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

use crate::domain_err;
use crate::webhook::{
    self, nonzero_sha, valid_branch_reference, valid_push_reference, valid_repository_name,
    valid_sha,
};

/// Maximum number of labels admitted on a single pull-request webhook payload.
pub const MAX_PULL_REQUEST_LABELS: usize = 64;
/// Maximum UTF-8 byte length admitted for a single pull-request label name.
pub const MAX_LABEL_NAME_BYTES: usize = 128;

/// Static webhook admission schema for one forge adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EventSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub candidate_domain: &'static [u8],
    pub require_sha256_prefix: bool,
    pub max_owner_bytes: usize,
    pub allow_owner_dot_underscore: bool,
    pub require_push_deleted_field: bool,
    pub allow_gitea_pr_sync_and_labels: bool,
}

/// Pull-request label actions admitted when pull-request label admission is enabled.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestLabelAction {
    /// `X-Gitea-Event: pull_request_label` with `"action": "label_updated"`.
    LabelUpdated,
    /// `X-Gitea-Event: pull_request_label` with `"action": "label_cleared"`.
    LabelCleared,
    /// `X-Gitea-Event: pull_request` with `"action": "labeled"`.
    Labeled,
    /// `X-Gitea-Event: pull_request` with `"action": "unlabeled"`.
    Unlabeled,
}

impl PullRequestLabelAction {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LabelUpdated => "label_updated",
            Self::LabelCleared => "label_cleared",
            Self::Labeled => "labeled",
            Self::Unlabeled => "unlabeled",
        }
    }
}

/// Structured view of an admitted pull-request label webhook event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PullRequestLabelEvent<'a> {
    pub pr_number: u64,
    pub head_sha: &'a str,
    pub base_ref: &'a str,
    pub action: PullRequestLabelAction,
    pub labels: &'a [String],
}

/// Repository names are matched case-insensitively. Durable repository and
/// candidate keys use ASCII lowercase; native spelling is retained.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventPolicy {
    pub owner: String,
    pub repository: String,
    pub repository_id: u64,
    /// Retired constant, kept only so existing profiles replay byte-identically.
    /// It must stay `false`; `untrusted_pull_requests` is the reviewed policy.
    #[serde(default)]
    pub allow_fork_pull_requests: bool,
    #[serde(default, skip_serializing_if = "UntrustedPullRequests::is_deny")]
    pub untrusted_pull_requests: UntrustedPullRequests,
}

/// The HTTP boundary must reject repeated headers before constructing this type.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryHeaders {
    pub delivery: String,
    pub event: String,
    pub signature: String,
}

/// Provider-native repository metadata retained from a verified webhook payload.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeRepository {
    pub owner: String,
    pub name: String,
    pub id: u64,
}

/// Admitted push or pull-request selector carried by a verified webhook event.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventSelector {
    Push {
        reference: String,
    },
    PullRequest {
        number: u64,
        head_repository: NativeRepository,
        head_reference: String,
        base_reference: String,
    },
}

/// Sealed core of an admitted webhook event; only [`admit_event_core`] constructs one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedEventCore {
    delivery_id: String,
    body_identity: ContentId,
    candidate_identity: ContentId,
    repository: String,
    repository_id: u64,
    revision: String,
    native_repository: NativeRepository,
    selector: EventSelector,
    untrusted: Option<UntrustedReason>,
    pull_request_action: Option<PullRequestType>,
    pull_request_label_action: Option<PullRequestLabelAction>,
    pull_request_labels: Vec<String>,
}

impl VerifiedEventCore {
    #[must_use]
    pub fn delivery_id(&self) -> &str {
        &self.delivery_id
    }

    #[must_use]
    pub fn body_identity(&self) -> &ContentId {
        &self.body_identity
    }

    #[must_use]
    pub fn candidate_identity(&self) -> &ContentId {
        &self.candidate_identity
    }

    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    #[must_use]
    pub fn repository_id(&self) -> u64 {
        self.repository_id
    }

    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    #[must_use]
    pub fn native_repository(&self) -> &NativeRepository {
        &self.native_repository
    }

    #[must_use]
    pub fn selector(&self) -> &EventSelector {
        &self.selector
    }

    #[must_use]
    pub fn untrusted(&self) -> Option<UntrustedReason> {
        self.untrusted
    }

    #[must_use]
    pub fn pull_request_action(&self) -> Option<PullRequestType> {
        self.pull_request_action
    }

    #[must_use]
    pub fn pull_request_label_action(&self) -> Option<PullRequestLabelAction> {
        self.pull_request_label_action
    }

    #[must_use]
    pub fn pull_request_labels(&self) -> &[String] {
        &self.pull_request_labels
    }

    #[must_use]
    pub fn pull_request_label_event(&self) -> Option<PullRequestLabelEvent<'_>> {
        let action = self.pull_request_label_action?;
        match &self.selector {
            EventSelector::PullRequest {
                number,
                base_reference,
                ..
            } => Some(PullRequestLabelEvent {
                pr_number: *number,
                head_sha: &self.revision,
                base_ref: base_reference,
                action,
                labels: &self.pull_request_labels,
            }),
            EventSelector::Push { .. } => None,
        }
    }

    /// Express this authenticated event as an untrusted [`SourceHint`].
    pub fn source_hint(&self, forge: ForgeKind) -> Result<SourceHint, ProjectionError> {
        let (reference, pull_request) = match &self.selector {
            EventSelector::Push { reference } => (reference.as_str(), None),
            EventSelector::PullRequest {
                number,
                head_reference,
                ..
            } => (head_reference.as_str(), Some(*number)),
        };
        SourceHint::new(
            forge,
            &self.repository,
            &self.revision,
            Some(reference),
            pull_request,
            &self.delivery_id,
        )
    }
}

/// Optional event classes enabled during webhook admission.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AdmissionOptions {
    pub closed_pull_requests: bool,
    pub pull_request_labels: bool,
}

// Wire-only structs deliberately allow unrelated forge fields while serde's
// struct decoder rejects duplicates of every selected field.
#[derive(Deserialize)]
struct WireOwner {
    login: String,
}

#[derive(Deserialize)]
struct WireRepository {
    id: u64,
    name: String,
    full_name: String,
    owner: WireOwner,
}

#[derive(Deserialize)]
struct WirePush {
    repository: WireRepository,
    #[serde(rename = "ref")]
    reference: String,
    after: String,
    #[serde(default)]
    deleted: Option<bool>,
}

#[derive(Deserialize)]
struct WirePullRequestEnvelope {
    #[serde(default)]
    action: Option<String>,
    repository: WireRepository,
}

#[derive(Deserialize)]
struct WireLabel {
    name: String,
}

#[derive(Deserialize)]
struct WirePullRequestEvent {
    repository: WireRepository,
    number: u64,
    pull_request: WirePullRequest,
}

#[derive(Deserialize)]
struct WirePullRequest {
    number: u64,
    state: String,
    head: WirePullRequestSide,
    base: WirePullRequestSide,
    #[serde(default)]
    author_association: Option<String>,
    #[serde(default)]
    merged: Option<bool>,
    #[serde(default)]
    labels: Option<Vec<WireLabel>>,
}

#[derive(Deserialize)]
struct WirePullRequestSide {
    #[serde(rename = "ref")]
    reference: String,
    sha: String,
    #[serde(default)]
    repo_id: u64,
    #[serde(default)]
    repo: Option<WireRepository>,
}

/// Validate a repository event policy against `schema` bounds.
pub fn admit_event_policy(schema: &EventSchema, policy: &EventPolicy) -> PortResult<()> {
    let combined_len = policy
        .owner
        .len()
        .saturating_add(1)
        .saturating_add(policy.repository.len());
    if !valid_owner(schema, &policy.owner)
        || !valid_repository_name(&policy.repository)
        || combined_len > kiln_types::DEFAULT_MAX_ID_BYTES
        || policy.repository_id == 0
        || policy.allow_fork_pull_requests
    {
        return Err(domain_err(
            &format!("{}_event_policy", schema.prefix),
            "repository",
            &format!("{} repository policy is invalid", schema.display_name),
        ));
    }
    Ok(())
}

/// Authenticate a webhook HMAC-SHA256 signature for `schema`.
pub fn authenticate(
    schema: &EventSchema,
    signature: &str,
    body: &[u8],
    secret: &[u8],
) -> PortResult<()> {
    if webhook::verify_hmac_sha256_hex(signature, body, secret, schema.require_sha256_prefix) {
        Ok(())
    } else {
        Err(domain_err(
            &format!("{}_authentication", schema.prefix),
            "signature",
            &format!("{} event authentication failed", schema.display_name),
        ))
    }
}

/// Authenticate, decode, validate, classify, and hash one forge webhook event.
pub fn admit_event_core(
    schema: &EventSchema,
    policy: &EventPolicy,
    headers: &DeliveryHeaders,
    body: &[u8],
    secret: &[u8],
    maximum_body_bytes: usize,
    options: AdmissionOptions,
) -> PortResult<Option<VerifiedEventCore>> {
    admit_event_policy(schema, policy)?;
    if maximum_body_bytes == 0 || body.is_empty() || body.len() > maximum_body_bytes {
        return Err(domain_err(
            &format!("{}_body_bound", schema.prefix),
            "body",
            &format!(
                "{} event body is outside its admitted bound",
                schema.display_name
            ),
        ));
    }
    if !webhook::valid_delivery_uuid(&headers.delivery)
        || !webhook::valid_event_name(&headers.event)
    {
        return Err(domain_err(
            &format!("{}_event_headers", schema.prefix),
            "headers",
            &format!(
                "{} delivery or event header is invalid",
                schema.display_name
            ),
        ));
    }
    authenticate(schema, &headers.signature, body, secret)?;
    // Authentication precedes all payload decoding and identity construction.

    let parsed = match headers.event.as_str() {
        "push" => admit_push(schema, policy, body)?,
        "pull_request" => admit_pull_request(schema, policy, "pull_request", body, options)?,
        "pull_request_sync" | "pull_request_label" if schema.allow_gitea_pr_sync_and_labels => {
            admit_pull_request(schema, policy, &headers.event, body, options)?
        }
        _ => {
            let _: serde::de::IgnoredAny = decode(schema, body)?;
            None
        }
    };
    let Some(admitted) = parsed else {
        return Ok(None);
    };

    let repository_key = format!(
        "{}/{}",
        policy.owner.to_ascii_lowercase(),
        policy.repository.to_ascii_lowercase()
    );
    let candidate_identity =
        compute_candidate_identity(schema, &repository_key, policy.repository_id, &admitted)?;
    Ok(Some(VerifiedEventCore {
        delivery_id: headers.delivery.to_ascii_lowercase(),
        body_identity: content_identity(schema, blake3::hash(body))?,
        candidate_identity,
        repository: repository_key,
        repository_id: admitted.repository.id,
        revision: admitted.revision,
        native_repository: native_repository(admitted.repository),
        selector: admitted.selector,
        untrusted: admitted.untrusted,
        pull_request_action: admitted.pull_request_action,
        pull_request_label_action: admitted.pull_request_label_action,
        pull_request_labels: admitted.pull_request_labels,
    }))
}

struct ParsedEvent {
    repository: WireRepository,
    revision: String,
    selector: EventSelector,
    untrusted: Option<UntrustedReason>,
    pull_request_action: Option<PullRequestType>,
    pull_request_label_action: Option<PullRequestLabelAction>,
    pull_request_labels: Vec<String>,
}

fn admit_push(
    schema: &EventSchema,
    policy: &EventPolicy,
    body: &[u8],
) -> PortResult<Option<ParsedEvent>> {
    let push: WirePush = decode(schema, body)?;
    let deleted = match push.deleted {
        Some(value) => value,
        None if !schema.require_push_deleted_field => false,
        None => return Err(invalid_payload(schema)),
    };
    admit_repository(schema, policy, &push.repository)?;
    if !valid_push_reference(&push.reference) || !valid_sha(&push.after) {
        return Err(invalid_payload(schema));
    }
    let zero = push.after.bytes().all(|byte| byte == b'0');
    if deleted {
        if !zero {
            return Err(invalid_payload(schema));
        }
        return Ok(None);
    }
    if zero {
        return Err(invalid_payload(schema));
    }
    Ok(Some(ParsedEvent {
        repository: push.repository,
        revision: push.after,
        selector: EventSelector::Push {
            reference: push.reference,
        },
        untrusted: None,
        pull_request_action: None,
        pull_request_label_action: None,
        pull_request_labels: Vec::new(),
    }))
}

enum PrAdmissionKind {
    Lifecycle(PullRequestType),
    Label(PullRequestLabelAction),
}

fn classify_pr_action(
    schema: &EventSchema,
    event_name: &str,
    action: &str,
    options: AdmissionOptions,
) -> Option<PrAdmissionKind> {
    if schema.allow_gitea_pr_sync_and_labels {
        match (event_name, action) {
            ("pull_request_sync", "" | "synchronized" | "synchronize") => {
                Some(PrAdmissionKind::Lifecycle(PullRequestType::Synchronize))
            }
            ("pull_request" | "pull_request_sync", "opened") => {
                Some(PrAdmissionKind::Lifecycle(PullRequestType::Opened))
            }
            ("pull_request" | "pull_request_sync", "reopened") => {
                Some(PrAdmissionKind::Lifecycle(PullRequestType::Reopened))
            }
            ("pull_request", "synchronized" | "synchronize") => {
                Some(PrAdmissionKind::Lifecycle(PullRequestType::Synchronize))
            }
            ("pull_request" | "pull_request_sync", "closed") if options.closed_pull_requests => {
                Some(PrAdmissionKind::Lifecycle(PullRequestType::Closed))
            }
            ("pull_request_label", "label_updated") if options.pull_request_labels => {
                Some(PrAdmissionKind::Label(PullRequestLabelAction::LabelUpdated))
            }
            ("pull_request_label", "label_cleared") if options.pull_request_labels => {
                Some(PrAdmissionKind::Label(PullRequestLabelAction::LabelCleared))
            }
            ("pull_request", "labeled") if options.pull_request_labels => {
                Some(PrAdmissionKind::Label(PullRequestLabelAction::Labeled))
            }
            ("pull_request", "unlabeled") if options.pull_request_labels => {
                Some(PrAdmissionKind::Label(PullRequestLabelAction::Unlabeled))
            }
            _ => None,
        }
    } else {
        match action {
            "opened" => Some(PrAdmissionKind::Lifecycle(PullRequestType::Opened)),
            "reopened" => Some(PrAdmissionKind::Lifecycle(PullRequestType::Reopened)),
            "synchronize" => Some(PrAdmissionKind::Lifecycle(PullRequestType::Synchronize)),
            "closed" if options.closed_pull_requests => {
                Some(PrAdmissionKind::Lifecycle(PullRequestType::Closed))
            }
            _ => None,
        }
    }
}

fn admit_pull_request(
    schema: &EventSchema,
    policy: &EventPolicy,
    event_name: &str,
    body: &[u8],
    options: AdmissionOptions,
) -> PortResult<Option<ParsedEvent>> {
    let envelope: WirePullRequestEnvelope = decode(schema, body)?;
    let action_str = match envelope.action {
        Some(value) => value,
        None if schema.allow_gitea_pr_sync_and_labels => String::new(),
        None => return Err(invalid_payload(schema)),
    };
    admit_repository(schema, policy, &envelope.repository)?;
    let Some(kind) = classify_pr_action(schema, event_name, &action_str, options) else {
        return Ok(None);
    };
    let closing = matches!(kind, PrAdmissionKind::Lifecycle(PullRequestType::Closed));
    let event: WirePullRequestEvent = decode(schema, body)?;
    let pr = event.pull_request;
    if event.number == 0 || event.number != pr.number {
        return Err(invalid_payload(schema));
    }
    let base_repo = pr
        .base
        .repo
        .as_ref()
        .ok_or_else(|| invalid_payload(schema))?;
    admit_repository(schema, policy, base_repo)?;
    if pr.state == "closed" && !closing {
        return Ok(None);
    }
    let mut pull_request_action = None;
    let mut pull_request_label_action = None;
    match kind {
        PrAdmissionKind::Lifecycle(action) => {
            pull_request_action = Some(if closing && pr.merged == Some(true) {
                PullRequestType::Merged
            } else {
                action
            });
        }
        PrAdmissionKind::Label(label_action) => {
            pull_request_label_action = Some(label_action);
        }
    }
    if pr.state != if closing { "closed" } else { "open" }
        || !valid_branch_reference(&pr.head.reference)
        || !valid_branch_reference(&pr.base.reference)
        || !nonzero_sha(&pr.head.sha)
        || !nonzero_sha(&pr.base.sha)
    {
        return Err(invalid_payload(schema));
    }
    let pull_request_labels = if schema.allow_gitea_pr_sync_and_labels {
        admit_pull_request_labels(schema, pr.labels)?
    } else {
        Vec::new()
    };
    let head_repo = pr.head.repo.ok_or_else(|| invalid_payload(schema))?;
    validate_repository(schema, &head_repo)?;
    let same_id = if schema.allow_gitea_pr_sync_and_labels {
        head_repo.id == policy.repository_id
            && (pr.head.repo_id == 0 || pr.head.repo_id == head_repo.id)
    } else {
        head_repo.id == policy.repository_id
    };
    let same_name = repository_matches(policy, &head_repo);
    if same_id != same_name {
        return Err(invalid_payload(schema));
    }
    let untrusted = match classify(
        policy.untrusted_pull_requests,
        PullRequestTrustFacts {
            same_repository: same_id,
            author_association: pr.author_association.as_deref(),
        },
    ) {
        TrustDecision::Trusted => None,
        TrustDecision::Refused => {
            return Err(domain_err(
                &format!("{}_fork_denied", schema.prefix),
                "pull_request.head.repo",
                &format!(
                    "{} fork pull request execution is not permitted",
                    schema.display_name
                ),
            ));
        }
        TrustDecision::Untrusted(reason) => Some(reason),
    };
    Ok(Some(ParsedEvent {
        repository: event.repository,
        revision: pr.head.sha,
        selector: EventSelector::PullRequest {
            number: event.number,
            head_repository: native_repository(head_repo),
            head_reference: pr.head.reference,
            base_reference: pr.base.reference,
        },
        untrusted,
        pull_request_action,
        pull_request_label_action,
        pull_request_labels,
    }))
}

fn valid_owner(schema: &EventSchema, value: &str) -> bool {
    !value.is_empty()
        && value.len() <= schema.max_owner_bytes
        && !matches!(value, "." | "..")
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || if schema.allow_owner_dot_underscore {
                    b"_.-".contains(&byte)
                } else {
                    byte == b'-'
                }
        })
}

fn validate_repository(schema: &EventSchema, repository: &WireRepository) -> PortResult<()> {
    if repository.id == 0
        || !valid_owner(schema, &repository.owner.login)
        || !valid_repository_name(&repository.name)
    {
        return Err(invalid_payload(schema));
    }
    let Some((owner, name)) = repository.full_name.split_once('/') else {
        return Err(invalid_payload(schema));
    };
    if !owner.eq_ignore_ascii_case(&repository.owner.login)
        || !name.eq_ignore_ascii_case(&repository.name)
    {
        return Err(invalid_payload(schema));
    }
    Ok(())
}

fn repository_matches(policy: &EventPolicy, repository: &WireRepository) -> bool {
    policy.owner.eq_ignore_ascii_case(&repository.owner.login)
        && policy.repository.eq_ignore_ascii_case(&repository.name)
}

fn admit_repository(
    schema: &EventSchema,
    policy: &EventPolicy,
    repository: &WireRepository,
) -> PortResult<()> {
    validate_repository(schema, repository)?;
    if repository.id != policy.repository_id || !repository_matches(policy, repository) {
        return Err(domain_err(
            &format!("{}_repository_mismatch", schema.prefix),
            "repository",
            &format!(
                "{} event repository does not match the admitted policy",
                schema.display_name
            ),
        ));
    }
    Ok(())
}

fn native_repository(repository: WireRepository) -> NativeRepository {
    NativeRepository {
        owner: repository.owner.login,
        name: repository.name,
        id: repository.id,
    }
}

fn decode<'de, T: Deserialize<'de>>(schema: &EventSchema, body: &'de [u8]) -> PortResult<T> {
    serde_json::from_slice(body).map_err(|_| invalid_payload(schema))
}

fn invalid_payload(schema: &EventSchema) -> PortFailure {
    domain_err(
        &format!("{}_event_payload", schema.prefix),
        "body",
        &format!(
            "{} event payload is malformed or inconsistent",
            schema.display_name
        ),
    )
}

fn content_identity(schema: &EventSchema, hash: blake3::Hash) -> PortResult<ContentId> {
    ContentId::from_blake3_hex(hash.to_hex().to_string()).map_err(|_| {
        domain_err(
            &format!("{}_event_identity", schema.prefix),
            "identity",
            &format!(
                "{} event identity could not be constructed",
                schema.display_name
            ),
        )
    })
}

fn admit_pull_request_labels(
    schema: &EventSchema,
    raw: Option<Vec<WireLabel>>,
) -> PortResult<Vec<String>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    if raw.len() > MAX_PULL_REQUEST_LABELS {
        return Err(domain_err(
            &format!("{}_event_labels_bound", schema.prefix),
            "pull_request.labels",
            &format!(
                "{} pull request label count exceeds its admitted bound",
                schema.display_name
            ),
        ));
    }
    let mut labels = Vec::with_capacity(raw.len());
    for entry in raw {
        if !valid_label_name(&entry.name) {
            return Err(domain_err(
                &format!("{}_event_label_invalid", schema.prefix),
                "pull_request.labels",
                &format!(
                    "{} pull request label name is malformed or exceeds its bound",
                    schema.display_name
                ),
            ));
        }
        labels.push(entry.name);
    }
    Ok(labels)
}

/// Validate a bounded, trimmed, control-character-free pull-request label name.
#[must_use]
pub fn valid_label_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_LABEL_NAME_BYTES
        && value.trim() == value
        && !value.bytes().any(|byte| byte.is_ascii_control())
}

fn compute_candidate_identity(
    schema: &EventSchema,
    repository: &str,
    repository_id: u64,
    admitted: &ParsedEvent,
) -> PortResult<ContentId> {
    let mut hash = blake3::Hasher::new();
    let mut field = |bytes: &[u8]| {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        hash.update(&len.to_le_bytes());
        hash.update(bytes);
    };
    field(schema.candidate_domain);
    field(repository.as_bytes());
    field(&repository_id.to_le_bytes());
    field(admitted.revision.as_bytes());
    match &admitted.selector {
        EventSelector::Push { reference } => {
            field(b"push");
            field(reference.as_bytes());
        }
        EventSelector::PullRequest {
            number,
            head_repository,
            head_reference,
            base_reference,
        } => {
            field(b"pull_request");
            field(&number.to_le_bytes());
            field(&head_repository.id.to_le_bytes());
            field(head_repository.owner.to_ascii_lowercase().as_bytes());
            field(head_repository.name.to_ascii_lowercase().as_bytes());
            field(head_reference.as_bytes());
            field(base_reference.as_bytes());
            // Closing actions never replay the open/synchronize candidate of
            // the same head; earlier identities stay unchanged.
            if let Some(action @ (PullRequestType::Closed | PullRequestType::Merged)) =
                admitted.pull_request_action
            {
                field(action_name(action));
            }
            // Label mutations carry their own distinct candidate identity so
            // they never collide with lifecycle CI runs on the same head SHA.
            if let Some(label_action) = admitted.pull_request_label_action {
                field(b"pull_request_label");
                field(label_action.as_str().as_bytes());
                let mut sorted_labels: Vec<&str> = admitted
                    .pull_request_labels
                    .iter()
                    .map(String::as_str)
                    .collect();
                sorted_labels.sort_unstable();
                let count = u64::try_from(sorted_labels.len()).unwrap_or(u64::MAX);
                field(&count.to_le_bytes());
                for label in sorted_labels {
                    field(label.as_bytes());
                }
            }
        }
    }
    content_identity(schema, hash.finalize())
}

fn action_name(action: PullRequestType) -> &'static [u8] {
    match action {
        PullRequestType::Opened => b"opened",
        PullRequestType::Reopened => b"reopened",
        PullRequestType::Synchronize => b"synchronize",
        PullRequestType::Closed => b"closed",
        PullRequestType::Merged => b"merged",
    }
}

/// Define a forge adapter's `events` module surface (`VerifiedEvent`,
/// `admit_event_policy`, `admit_event`, `admit_event_with`, and `authenticate`)
/// backed by [`crate::events_runtime`].
#[macro_export]
macro_rules! define_forge_events_module {
    (
        schema: $schema:expr,
        $(#[$verified_meta:meta])*
        verified_ty: $verified_ty:ident,
        admission_extra_fields: {
            $(
                $(#[$field_meta:meta])*
                pub $extra_field:ident : $extra_ty:ty,
            )*
        },
        pull_request_labels_expr: |$adm_var:ident| $pr_labels_expr:expr,
        auth_vis: $auth_vis:vis $(,)?
    ) => {
        $(#[$verified_meta])*
        #[derive(Clone, Debug, Eq, PartialEq)]
        pub struct $verified_ty($crate::events_runtime::VerifiedEventCore);

        $crate::impl_forge_verified_event_common!($verified_ty);

        pub fn admit_event_policy(
            policy: &$crate::events_runtime::EventPolicy,
        ) -> kiln_provider_api::PortResult<()> {
            $crate::events_runtime::admit_event_policy(&$schema, policy)
        }

        /// Which optional event classes a registration asked for. The default admits
        /// exactly what [`admit_event`] always admitted.
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        pub struct EventAdmission {
            /// Admit `closed` pull requests as `closed` or `merged` actions.
            pub closed_pull_requests: bool,
            $(
                $(#[$field_meta])*
                pub $extra_field: $extra_ty,
            )*
        }

        pub fn admit_event(
            policy: &$crate::events_runtime::EventPolicy,
            headers: &$crate::events_runtime::DeliveryHeaders,
            body: &[u8],
            secret: &[u8],
            maximum_body_bytes: usize,
        ) -> kiln_provider_api::PortResult<Option<$verified_ty>> {
            admit_event_with(
                policy,
                headers,
                body,
                secret,
                maximum_body_bytes,
                EventAdmission::default(),
            )
        }

        pub fn admit_event_with(
            policy: &$crate::events_runtime::EventPolicy,
            headers: &$crate::events_runtime::DeliveryHeaders,
            body: &[u8],
            secret: &[u8],
            maximum_body_bytes: usize,
            admission: EventAdmission,
        ) -> kiln_provider_api::PortResult<Option<$verified_ty>> {
            let pull_request_labels: bool = {
                let $adm_var = &admission;
                $pr_labels_expr
            };
            $crate::events_runtime::admit_event_core(
                &$schema,
                policy,
                headers,
                body,
                secret,
                maximum_body_bytes,
                $crate::events_runtime::AdmissionOptions {
                    closed_pull_requests: admission.closed_pull_requests,
                    pull_request_labels,
                },
            )
            .map(|opt| opt.map($verified_ty))
        }

        $auth_vis fn authenticate(
            signature: &str,
            body: &[u8],
            secret: &[u8],
        ) -> kiln_provider_api::PortResult<()> {
            $crate::events_runtime::authenticate(&$schema, signature, body, secret)
        }
    };
}

/// Implement the common [`VerifiedEventCore`]-delegating accessors on a forge's
/// sealed `VerifiedEvent(VerifiedEventCore)` newtype.
#[macro_export]
macro_rules! impl_forge_verified_event_common {
    ($ty:ty) => {
        impl $ty {
            /// The authenticated delivery identity used by replay admission.
            #[must_use]
            pub fn delivery_id(&self) -> &str {
                self.0.delivery_id()
            }
            /// BLAKE3 of the original body bytes.
            #[must_use]
            pub fn body_identity(&self) -> &kiln_types::ContentId {
                self.0.body_identity()
            }
            /// Candidate identity of the selected source.
            #[must_use]
            pub fn candidate_identity(&self) -> &kiln_types::ContentId {
                self.0.candidate_identity()
            }
            /// Canonical target repository (`owner/name`).
            #[must_use]
            pub fn repository(&self) -> &str {
                self.0.repository()
            }
            /// Numeric repository id the policy admitted.
            #[must_use]
            pub fn repository_id(&self) -> u64 {
                self.0.repository_id()
            }
            /// The selected exact revision.
            #[must_use]
            pub fn revision(&self) -> &str {
                self.0.revision()
            }
            /// The provider-native repository facts the event carried.
            #[must_use]
            pub fn native_repository(&self) -> &$crate::events_runtime::NativeRepository {
                self.0.native_repository()
            }
            /// The selected push or pull-request selector.
            #[must_use]
            pub fn selector(&self) -> &$crate::events_runtime::EventSelector {
                self.0.selector()
            }
            /// Why an admitted pull request is untrusted; absent when trusted.
            #[must_use]
            pub fn untrusted(&self) -> Option<kiln_ci_core::untrusted::UntrustedReason> {
                self.0.untrusted()
            }
            /// The pull request action; absent for pushes.
            #[must_use]
            pub fn pull_request_action(
                &self,
            ) -> Option<kiln_ci_core::trigger_filter::PullRequestType> {
                self.0.pull_request_action()
            }

            pub(crate) fn core(&self) -> &$crate::events_runtime::VerifiedEventCore {
                &self.0
            }
        }
    };
}
