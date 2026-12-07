//! Gitea webhook event admission.
//!
//! `VerifiedEvent` is a construction proof: only this module's admission
//! functions build one, every field is private, and the type is neither
//! serializable nor deserializable.
//!
use kiln_types::ContentId;
use kiln_forge_shell::webhook::{
    self, nonzero_sha, valid_branch_reference, valid_push_reference, valid_repository_name,
    valid_sha,
};
use kiln_provider_api::PortResult;
use serde::{Deserialize, Serialize};

use crate::domain;

/// Maximum number of labels admitted on a single pull-request webhook payload.
pub const MAX_PULL_REQUEST_LABELS: usize = 64;
/// Maximum UTF-8 byte length admitted for a single pull-request label name.
pub const MAX_LABEL_NAME_BYTES: usize = 128;

/// Pull-request label actions admitted when [`EventAdmission::pull_request_labels`]
/// is enabled.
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

/// Repository names are matched case-insensitively, as on Gitea. Durable
/// repository/candidate keys use ASCII lowercase; native spelling is retained.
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
    // r[impl kiln.untrusted.policy]
    #[serde(
        default,
        skip_serializing_if = "kiln_ci_core::untrusted::UntrustedPullRequests::is_deny"
    )]
    pub untrusted_pull_requests: kiln_ci_core::untrusted::UntrustedPullRequests,
}

/// The HTTP boundary must reject repeated headers before constructing this type.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryHeaders {
    pub delivery: String,
    pub event: String,
    pub signature: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeRepository {
    pub owner: String,
    pub name: String,
    pub id: u64,
}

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

// r[impl kiln.gitea.authentication]
/// An admitted webhook event: signature, selection and identity checks passed.
///
/// Only [`admit_event`] and [`admit_event_with`] construct one. Every field is
/// private, and the type implements neither `Serialize` nor `Deserialize`, so
/// another crate cannot fabricate authentication with a struct literal or JSON.
///
/// ```
/// # use kiln_adapter_gitea::events::VerifiedEvent;
/// let read: fn(&VerifiedEvent) -> &str = VerifiedEvent::delivery_id;
/// # let _ = read;
/// ```
///
// r[verify kiln.gitea.authentication]
/// A struct literal fails because the fields are private:
///
/// ```compile_fail
/// # use kiln_adapter_gitea::events::{EventSelector, NativeRepository, VerifiedEvent};
/// let _ = VerifiedEvent {
///     delivery_id: String::new(),
///     body_identity: unreachable!(),
///     candidate_identity: unreachable!(),
///     repository: String::new(),
///     repository_id: 0,
///     revision: String::new(),
///     native_repository: NativeRepository { owner: String::new(), name: String::new(), id: 0 },
///     selector: EventSelector::Push { reference: String::new() },
///     untrusted: None,
///     pull_request_action: None,
/// };
/// ```
///
/// Deserialization fails because the type is not `Deserialize`:
///
/// ```compile_fail
/// # use kiln_adapter_gitea::events::VerifiedEvent;
/// let _ = serde_json::from_str::<VerifiedEvent>("{}");
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedEvent {
    delivery_id: String,
    body_identity: ContentId,
    candidate_identity: ContentId,
    /// Canonical target repository, not an unauthenticated header or branch URL.
    repository: String,
    repository_id: u64,
    revision: String,
    native_repository: NativeRepository,
    selector: EventSelector,
    /// Why an admitted pull request is untrusted; absent when trusted.
    untrusted: Option<kiln_ci_core::untrusted::UntrustedReason>,
    /// The pull request action; absent for pushes. Closed and merged pull
    /// requests appear only through [`admit_event_with`] when requested.
    pull_request_action: Option<kiln_ci_core::trigger_filter::PullRequestType>,
    /// The pull request label action; present only for label events admitted via
    /// [`EventAdmission::pull_request_labels`].
    pull_request_label_action: Option<PullRequestLabelAction>,
    /// Current validated pull request labels (empty for pushes or unlabeled PRs).
    pull_request_labels: Vec<String>,
}

impl VerifiedEvent {
    /// The authenticated delivery identity used by replay admission.
    pub fn delivery_id(&self) -> &str {
        &self.delivery_id
    }
    /// BLAKE3 of the original body bytes.
    pub fn body_identity(&self) -> &ContentId {
        &self.body_identity
    }
    /// Candidate identity of the selected source.
    pub fn candidate_identity(&self) -> &ContentId {
        &self.candidate_identity
    }
    /// Canonical target repository (`owner/name`).
    pub fn repository(&self) -> &str {
        &self.repository
    }
    /// Numeric repository id the policy admitted.
    pub fn repository_id(&self) -> u64 {
        self.repository_id
    }
    /// The selected exact revision.
    pub fn revision(&self) -> &str {
        &self.revision
    }
    /// The provider-native repository facts the event carried.
    pub fn native_repository(&self) -> &NativeRepository {
        &self.native_repository
    }
    /// The selected push or pull-request selector.
    pub fn selector(&self) -> &EventSelector {
        &self.selector
    }
    /// Why an admitted pull request is untrusted; absent when trusted.
    pub fn untrusted(&self) -> Option<kiln_ci_core::untrusted::UntrustedReason> {
        self.untrusted
    }
    /// The pull request action; absent for pushes and label-only events.
    pub fn pull_request_action(&self) -> Option<kiln_ci_core::trigger_filter::PullRequestType> {
        self.pull_request_action
    }
    /// The pull request label action; present only when admitted via
    /// [`EventAdmission::pull_request_labels`].
    pub fn pull_request_label_action(&self) -> Option<PullRequestLabelAction> {
        self.pull_request_label_action
    }
    /// Current validated pull request labels carried by the webhook payload.
    pub fn pull_request_labels(&self) -> &[String] {
        &self.pull_request_labels
    }
    /// Structured label-event view when this verified event is a PR label event.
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
}

// These wire-only structs deliberately allow Gitea's unrelated fields. Serde's
// struct decoder rejects duplicates of every selected field, unlike Value maps.
#[derive(Deserialize)]
struct Owner {
    login: String,
}

#[derive(Deserialize)]
struct Repository {
    id: u64,
    name: String,
    full_name: String,
    owner: Owner,
}

#[derive(Deserialize)]
struct Push {
    repository: Repository,
    #[serde(rename = "ref")]
    reference: String,
    after: String,
    #[serde(default)]
    deleted: bool,
}

#[derive(Deserialize)]
struct PullRequestEnvelope {
    #[serde(default)]
    action: String,
    repository: Repository,
}

#[derive(Deserialize)]
struct PullRequestEvent {
    repository: Repository,
    number: u64,
    pull_request: PullRequest,
}

#[derive(Deserialize)]
struct WireLabel {
    name: String,
}

#[derive(Deserialize)]
struct PullRequest {
    number: u64,
    state: String,
    head: PullRequestSide,
    base: PullRequestSide,
    /// Signed push-access evidence; absent means no evidence (fail closed).
    #[serde(default)]
    author_association: Option<String>,
    /// Whether a closed pull request was merged.
    #[serde(default)]
    merged: bool,
    /// Current labels on the pull request (may be omitted or null when cleared).
    #[serde(default)]
    labels: Option<Vec<WireLabel>>,
}

#[derive(Deserialize)]
struct PullRequestSide {
    #[serde(rename = "ref")]
    reference: String,
    sha: String,
    #[serde(default)]
    repo_id: u64,
    repo: Option<Repository>,
}

// r[impl kiln.gitea.events]
pub fn admit_event_policy(policy: &EventPolicy) -> PortResult<()> {
    if !valid_owner(&policy.owner)
        || !valid_repository_name(&policy.repository)
        || policy.owner.len() + 1 + policy.repository.len() > kiln_types::DEFAULT_MAX_ID_BYTES
        || policy.repository_id == 0
        || policy.allow_fork_pull_requests
    {
        return Err(domain(
            "gitea_event_policy",
            "repository",
            "Gitea repository policy is invalid",
        ));
    }
    Ok(())
}

/// Which optional event classes a registration asked for. The default admits
/// exactly what [`admit_event`] always admitted.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EventAdmission {
    /// Admit `closed` pull requests as `closed` or `merged` actions.
    pub closed_pull_requests: bool,
    /// Admit Gitea PR label events (`pull_request_label` with `label_updated` /
    /// `label_cleared`, and `pull_request` with `labeled` / `unlabeled`).
    pub pull_request_labels: bool,
}

// r[impl kiln.gitea.authentication]
// r[impl kiln.gitea.events]
pub fn admit_event(
    policy: &EventPolicy,
    headers: &DeliveryHeaders,
    body: &[u8],
    secret: &[u8],
    maximum_body_bytes: usize,
) -> PortResult<Option<VerifiedEvent>> {
    admit_event_with(
        policy,
        headers,
        body,
        secret,
        maximum_body_bytes,
        EventAdmission::default(),
    )
}

// r[impl kiln.gitea.authentication]
// r[impl kiln.gitea.events]
// r[impl kiln.triggers.evaluate]
pub fn admit_event_with(
    policy: &EventPolicy,
    headers: &DeliveryHeaders,
    body: &[u8],
    secret: &[u8],
    maximum_body_bytes: usize,
    admission: EventAdmission,
) -> PortResult<Option<VerifiedEvent>> {
    admit_event_policy(policy)?;
    if maximum_body_bytes == 0 || body.is_empty() || body.len() > maximum_body_bytes {
        return Err(domain(
            "gitea_body_bound",
            "body",
            "Gitea event body is outside its admitted bound",
        ));
    }
    if !valid_delivery(&headers.delivery) || !valid_event_name(&headers.event) {
        return Err(domain(
            "gitea_event_headers",
            "headers",
            "Gitea delivery or event header is invalid",
        ));
    }
    authenticate(&headers.signature, body, secret)?;
    // Authentication precedes all payload decoding and identity construction.

    let mut untrusted = None;
    let mut pull_request_action = None;
    let mut pull_request_label_action = None;
    let mut pull_request_labels = Vec::new();
    let (repository, revision, selector) = match headers.event.as_str() {
        "push" => {
            let push: Push = decode(body)?;
            admit_repository(policy, &push.repository)?;
            if !valid_push_reference(&push.reference) || !valid_sha(&push.after) {
                return Err(invalid_payload());
            }
            let zero = push.after.bytes().all(|byte| byte == b'0');
            if push.deleted {
                if !zero {
                    return Err(invalid_payload());
                }
                return Ok(None);
            }
            if zero {
                return Err(invalid_payload());
            }
            (
                push.repository,
                push.after,
                EventSelector::Push {
                    reference: push.reference,
                },
            )
        }
        "pull_request" | "pull_request_sync" | "pull_request_label" => {
            let envelope: PullRequestEnvelope = decode(body)?;
            admit_repository(policy, &envelope.repository)?;
            use kiln_ci_core::trigger_filter::PullRequestType;
            enum PrAdmissionKind {
                Lifecycle(PullRequestType),
                Label(PullRequestLabelAction),
            }
            let kind = match (headers.event.as_str(), envelope.action.as_str()) {
                ("pull_request_sync", "" | "synchronized" | "synchronize") => {
                    PrAdmissionKind::Lifecycle(PullRequestType::Synchronize)
                }
                ("pull_request" | "pull_request_sync", "opened") => {
                    PrAdmissionKind::Lifecycle(PullRequestType::Opened)
                }
                ("pull_request" | "pull_request_sync", "reopened") => {
                    PrAdmissionKind::Lifecycle(PullRequestType::Reopened)
                }
                ("pull_request", "synchronized" | "synchronize") => {
                    PrAdmissionKind::Lifecycle(PullRequestType::Synchronize)
                }
                ("pull_request" | "pull_request_sync", "closed")
                    if admission.closed_pull_requests =>
                {
                    PrAdmissionKind::Lifecycle(PullRequestType::Closed)
                }
                ("pull_request_label", "label_updated") if admission.pull_request_labels => {
                    PrAdmissionKind::Label(PullRequestLabelAction::LabelUpdated)
                }
                ("pull_request_label", "label_cleared") if admission.pull_request_labels => {
                    PrAdmissionKind::Label(PullRequestLabelAction::LabelCleared)
                }
                ("pull_request", "labeled") if admission.pull_request_labels => {
                    PrAdmissionKind::Label(PullRequestLabelAction::Labeled)
                }
                ("pull_request", "unlabeled") if admission.pull_request_labels => {
                    PrAdmissionKind::Label(PullRequestLabelAction::Unlabeled)
                }
                _ => return Ok(None),
            };
            let closing = matches!(kind, PrAdmissionKind::Lifecycle(PullRequestType::Closed));
            let event: PullRequestEvent = decode(body)?;
            let pr = event.pull_request;
            if event.number == 0 || event.number != pr.number {
                return Err(invalid_payload());
            }
            let base_repo = pr.base.repo.as_ref().ok_or_else(invalid_payload)?;
            admit_repository(policy, base_repo)?;
            if pr.state == "closed" && !closing {
                return Ok(None);
            }
            match kind {
                PrAdmissionKind::Lifecycle(action) => {
                    pull_request_action = Some(if closing && pr.merged {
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
                return Err(invalid_payload());
            }
            pull_request_labels = admit_pull_request_labels(pr.labels)?;
            let head_repo = pr.head.repo.as_ref().ok_or_else(invalid_payload)?;
            validate_repository(head_repo)?;
            let same_id = head_repo.id == policy.repository_id
                && (pr.head.repo_id == 0 || pr.head.repo_id == head_repo.id);
            let same_name = repository_matches(policy, head_repo);
            if same_id != same_name {
                return Err(invalid_payload());
            }
            // r[impl kiln.untrusted.classification]
            match kiln_ci_core::untrusted::classify(
                policy.untrusted_pull_requests,
                kiln_ci_core::untrusted::PullRequestTrustFacts {
                    same_repository: same_id,
                    author_association: pr.author_association.as_deref(),
                },
            ) {
                kiln_ci_core::untrusted::TrustDecision::Trusted => {}
                kiln_ci_core::untrusted::TrustDecision::Refused => {
                    return Err(domain(
                        "gitea_fork_denied",
                        "pull_request.head.repo",
                        "Gitea fork pull request execution is not permitted",
                    ));
                }
                kiln_ci_core::untrusted::TrustDecision::Untrusted(reason) => untrusted = Some(reason),
            }
            (
                event.repository,
                pr.head.sha,
                EventSelector::PullRequest {
                    number: event.number,
                    head_repository: native_repository(head_repo),
                    head_reference: pr.head.reference,
                    base_reference: pr.base.reference,
                },
            )
        }
        _ => {
            // Even ignored events must contain one complete JSON value. Unknown
            // event schemas are not interpreted or granted execution authority.
            let _: serde::de::IgnoredAny = decode(body)?;
            return Ok(None);
        }
    };
    let repository_key = format!(
        "{}/{}",
        policy.owner.to_ascii_lowercase(),
        policy.repository.to_ascii_lowercase()
    );
    let candidate_identity = candidate_identity(
        &repository_key,
        policy.repository_id,
        &revision,
        &selector,
        pull_request_action,
        pull_request_label_action,
        &pull_request_labels,
    )?;
    Ok(Some(VerifiedEvent {
        delivery_id: headers.delivery.to_ascii_lowercase(),
        body_identity: content_identity(blake3::hash(body))?,
        candidate_identity,
        repository: repository_key,
        repository_id: repository.id,
        revision,
        native_repository: native_repository(&repository),
        selector,
        untrusted,
        pull_request_action,
        pull_request_label_action,
        pull_request_labels,
    }))
}

fn authenticate(signature: &str, body: &[u8], secret: &[u8]) -> PortResult<()> {
    if webhook::verify_hmac_sha256_hex(signature, body, secret, false) {
        Ok(())
    } else {
        Err(domain(
            "gitea_authentication",
            "signature",
            "Gitea event authentication failed",
        ))
    }
}

fn valid_delivery(value: &str) -> bool {
    webhook::valid_delivery_uuid(value)
}

fn valid_event_name(value: &str) -> bool {
    webhook::valid_event_name(value)
}

fn valid_owner(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && !matches!(value, "." | "..")
        && value
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .as_bytes()
            .last()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn validate_repository(repository: &Repository) -> PortResult<()> {
    if repository.id == 0
        || !valid_owner(&repository.owner.login)
        || !valid_repository_name(&repository.name)
    {
        return Err(invalid_payload());
    }
    let Some((owner, name)) = repository.full_name.split_once('/') else {
        return Err(invalid_payload());
    };
    if !owner.eq_ignore_ascii_case(&repository.owner.login)
        || !name.eq_ignore_ascii_case(&repository.name)
    {
        return Err(invalid_payload());
    }
    Ok(())
}

fn repository_matches(policy: &EventPolicy, repository: &Repository) -> bool {
    policy.owner.eq_ignore_ascii_case(&repository.owner.login)
        && policy.repository.eq_ignore_ascii_case(&repository.name)
}

fn admit_repository(policy: &EventPolicy, repository: &Repository) -> PortResult<()> {
    validate_repository(repository)?;
    if repository.id != policy.repository_id || !repository_matches(policy, repository) {
        return Err(domain(
            "gitea_repository_mismatch",
            "repository",
            "Gitea event repository does not match the admitted policy",
        ));
    }
    Ok(())
}

fn native_repository(repository: &Repository) -> NativeRepository {
    NativeRepository {
        owner: repository.owner.login.clone(),
        name: repository.name.clone(),
        id: repository.id,
    }
}

fn decode<'de, T: Deserialize<'de>>(body: &'de [u8]) -> PortResult<T> {
    serde_json::from_slice(body).map_err(|_| invalid_payload())
}

fn invalid_payload() -> kiln_provider_api::PortFailure {
    domain(
        "gitea_event_payload",
        "body",
        "Gitea event payload is malformed or inconsistent",
    )
}

fn content_identity(hash: blake3::Hash) -> PortResult<ContentId> {
    ContentId::from_blake3_hex(hash.to_hex().to_string()).map_err(|_| {
        domain(
            "gitea_event_identity",
            "identity",
            "Gitea event identity could not be constructed",
        )
    })
}

fn admit_pull_request_labels(raw: Option<Vec<WireLabel>>) -> PortResult<Vec<String>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    if raw.len() > MAX_PULL_REQUEST_LABELS {
        return Err(domain(
            "gitea_event_labels_bound",
            "pull_request.labels",
            "Gitea pull request label count exceeds its admitted bound",
        ));
    }
    let mut labels = Vec::with_capacity(raw.len());
    for entry in raw {
        if !valid_label_name(&entry.name) {
            return Err(domain(
                "gitea_event_label_invalid",
                "pull_request.labels",
                "Gitea pull request label name is malformed or exceeds its bound",
            ));
        }
        labels.push(entry.name);
    }
    Ok(labels)
}

pub(crate) fn valid_label_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_LABEL_NAME_BYTES
        && value.trim() == value
        && !value.bytes().any(|byte| byte.is_ascii_control())
}

// r[impl kiln.gitea.replay]
fn candidate_identity(
    repository: &str,
    repository_id: u64,
    revision: &str,
    selector: &EventSelector,
    action: Option<kiln_ci_core::trigger_filter::PullRequestType>,
    label_action: Option<PullRequestLabelAction>,
    labels: &[String],
) -> PortResult<ContentId> {
    let mut hash = blake3::Hasher::new();
    let mut field = |bytes: &[u8]| {
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    field(b"kiln.gitea.candidate.v1");
    field(repository.as_bytes());
    field(&repository_id.to_le_bytes());
    field(revision.as_bytes());
    match selector {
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
            if let Some(
                action @ (kiln_ci_core::trigger_filter::PullRequestType::Closed
                | kiln_ci_core::trigger_filter::PullRequestType::Merged),
            ) = action
            {
                field(action_name(action));
            }
            // Label mutations carry their own distinct candidate identity so
            // they never collide with lifecycle CI runs on the same head SHA.
            if let Some(label_action) = label_action {
                field(b"pull_request_label");
                field(label_action.as_str().as_bytes());
                let mut sorted_labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                sorted_labels.sort_unstable();
                field(&(sorted_labels.len() as u64).to_le_bytes());
                for label in sorted_labels {
                    field(label.as_bytes());
                }
            }
        }
    }
    content_identity(hash.finalize())
}

fn action_name(action: kiln_ci_core::trigger_filter::PullRequestType) -> &'static [u8] {
    use kiln_ci_core::trigger_filter::PullRequestType;
    match action {
        PullRequestType::Opened => b"opened",
        PullRequestType::Reopened => b"reopened",
        PullRequestType::Synchronize => b"synchronize",
        PullRequestType::Closed => b"closed",
        PullRequestType::Merged => b"merged",
    }
}

#[cfg(test)]
mod tests;
