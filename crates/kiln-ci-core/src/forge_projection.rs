//! Pure `no_std + alloc` forge CI projections, status outbox, build matrix, and badges.
//!
//! GitHub and Gitea are declared projections over canonical Kiln state. This
//! module decides, without clocks, I/O or provider types:
//!
//! * how an untrusted webhook [`SourceHint`] is resolved against admitted
//!   candidates ([`bind_hint`]); a hint is never proof of branch trust;
//! * the durable [`StatusOutbox`]: one entry per [`StatusOutboxKey`],
//!   coalescing superseded updates, a monotonic [`StatusVersion`] and lane
//!   generation guard so stale revisions never overwrite newer status, and
//!   bounded retry/backoff on HTTP 429 and 5xx responses;
//! * the one required aggregate context ([`AGGREGATE_CONTEXT`]) reduced from
//!   per-attribute rows ([`reduce_aggregate`]);
//! * bounded keyset pagination of large build matrices ([`paginate_matrix`]);
//! * visibility-aware SVG badges ([`decide_badge_access`],
//!   [`render_badge_svg`]) that never leak private repository state.
//!
//! Shells own HTTP, persistence and wall-clock time and pass `now_ms` in.
// r[impl kiln.ci.forge.outbox]
// r[impl kiln.ci.forge.badges]

use alloc::borrow::ToOwned;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::parity_cutover::{DEFAULT_SHADOW_CONTEXT, ShadowIsolationPolicy};

/// The one stable required aggregate context published for branch protection.
pub const AGGREGATE_CONTEXT: &str = "kiln/ci";
/// Prefix of every per-attribute context.
pub const ATTRIBUTE_CONTEXT_PREFIX: &str = "kiln/ci/";
/// Largest admitted commit status / check-run context, in bytes (GitHub limit).
pub const MAX_CONTEXT_BYTES: usize = 100;
/// Largest admitted forge status description, in characters (GitHub limit).
pub const MAX_DESCRIPTION_CHARS: usize = 140;
/// Largest admitted stable external idempotency key, in bytes.
pub const MAX_EXTERNAL_ID_BYTES: usize = 128;
/// Largest admitted `owner/name` repository key, in bytes.
pub const MAX_REPOSITORY_BYTES: usize = 201;
/// Largest admitted owner or repository segment, in bytes.
pub const MAX_REPOSITORY_SEGMENT_BYTES: usize = 100;
/// Hex length of a SHA-1 Git object identity.
pub const SHA1_HEX_LEN: usize = 40;
/// Hex length of a SHA-256 Git object identity.
pub const SHA256_HEX_LEN: usize = 64;
/// Largest admitted webhook delivery identity carried by a hint, in bytes.
pub const MAX_DELIVERY_ID_BYTES: usize = 128;
/// Largest admitted reference claimed by a hint, in bytes.
pub const MAX_REFERENCE_BYTES: usize = 255;
/// Largest admitted attribute name (also bounds matrix cursors), in bytes.
pub const MAX_ATTRIBUTE_BYTES: usize = 512;
/// Hex characters of the BLAKE3 suffix used to shorten long attribute contexts.
const ATTRIBUTE_DIGEST_HEX: usize = 12;

/// Default number of matrix rows per page.
pub const DEFAULT_MATRIX_PAGE_SIZE: usize = 100;
/// Largest admitted matrix page; 50k-row matrices stay paginated in Kiln.
pub const MAX_MATRIX_PAGE_SIZE: usize = 500;

/// Default bound on live outbox entries.
pub const DEFAULT_MAX_OUTBOX_ENTRIES: usize = 4_096;
/// Hard ceiling on configurable outbox entries.
pub const MAX_OUTBOX_ENTRIES: usize = 65_536;
/// Default first retry delay after a 429/5xx response.
pub const DEFAULT_RETRY_BASE_DELAY_MS: u64 = 1_000;
/// Default retry delay ceiling.
pub const DEFAULT_RETRY_MAX_DELAY_MS: u64 = 300_000;
/// Default attempts before an entry is abandoned for operator reconciliation.
pub const DEFAULT_RETRY_MAX_ATTEMPTS: u32 = 8;
/// Hard ceiling on configurable attempts.
pub const MAX_RETRY_ATTEMPTS: u32 = 64;
/// Hard ceiling on any configured or provider-requested delay (one day).
pub const MAX_RETRY_DELAY_MS: u64 = 86_400_000;

/// Largest badge label, in characters.
pub const MAX_BADGE_LABEL_CHARS: usize = 64;
const BADGE_HEIGHT_PX: usize = 20;
const BADGE_CHAR_WIDTH_PX: usize = 7;
const BADGE_SEGMENT_PADDING_PX: usize = 12;
const BADGE_MIN_SEGMENT_WIDTH_PX: usize = 24;
/// `Cache-Control` for a rendered public badge.
pub const BADGE_PUBLIC_CACHE_CONTROL: &str = "no-cache, max-age=0";
/// `Cache-Control` for a rendered private badge and for every denial.
pub const BADGE_PRIVATE_CACHE_CONTROL: &str = "private, no-store";
/// `Cache-Control` for every badge denial.
pub const BADGE_DENIED_CACHE_CONTROL: &str = "no-store";

/// Fail-closed refusal of a projection input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectionError {
    InvalidRevision,
    InvalidRepository,
    InvalidContext,
    InvalidDescription,
    InvalidExternalId,
    InvalidDeliveryId,
    InvalidReference,
    InvalidAttribute,
    InvalidPageSize,
    InvalidCursor,
    InvalidLimits,
    InvalidSnapshot,
    InvalidShadowPolicy,
}

impl ProjectionError {
    /// Stable machine-readable code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidRevision => "forge_projection_revision",
            Self::InvalidRepository => "forge_projection_repository",
            Self::InvalidContext => "forge_projection_context",
            Self::InvalidDescription => "forge_projection_description",
            Self::InvalidExternalId => "forge_projection_external_id",
            Self::InvalidDeliveryId => "forge_projection_delivery",
            Self::InvalidReference => "forge_projection_reference",
            Self::InvalidAttribute => "forge_projection_attribute",
            Self::InvalidPageSize => "forge_projection_page_size",
            Self::InvalidCursor => "forge_projection_cursor",
            Self::InvalidLimits => "forge_projection_limits",
            Self::InvalidSnapshot => "forge_projection_snapshot",
            Self::InvalidShadowPolicy => "forge_projection_shadow_policy",
        }
    }
}

// ---------------------------------------------------------------------------
// Forge and identity newtypes
// ---------------------------------------------------------------------------

/// Collaboration forge that receives a declared status projection.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKind {
    GitHub,
    Gitea,
}

impl ForgeKind {
    /// Stable lowercase provider name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::Gitea => "gitea",
        }
    }

    /// Whether the forge supports per-attribute check runs.
    #[must_use]
    pub const fn supports_check_runs(self) -> bool {
        match self {
            Self::GitHub => true,
            Self::Gitea => false,
        }
    }

    /// Delivery channel for a context. The aggregate context is always a
    /// commit status so branch protection names one stable context; attribute
    /// rows use check runs only where the forge supports them.
    #[must_use]
    pub const fn channel_for(self, kind: ContextKind) -> DeliveryChannel {
        match (kind, self.supports_check_runs()) {
            (ContextKind::Aggregate, _) | (ContextKind::Attribute, false) => {
                DeliveryChannel::CommitStatus
            }
            (ContextKind::Attribute, true) => DeliveryChannel::CheckRun,
        }
    }
}

/// Whether a context is the aggregate or one attribute row.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextKind {
    Aggregate,
    Attribute,
}

/// Forge API used to publish one outbox entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryChannel {
    CheckRun,
    CommitStatus,
}

/// Exact lowercase hexadecimal Git revision (SHA-1 or SHA-256), never zero.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RevisionSha(String);

impl RevisionSha {
    /// Admit an exact revision.
    ///
    /// # Errors
    /// Rejects anything but 40 or 64 lowercase hex digits, and the zero object.
    pub fn parse(value: &str) -> Result<Self, ProjectionError> {
        let exact_length = value.len() == SHA1_HEX_LEN || value.len() == SHA256_HEX_LEN;
        let lower_hex = value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        let zero = value.bytes().all(|byte| byte == b'0');
        if !exact_length || !lower_hex || zero {
            return Err(ProjectionError::InvalidRevision);
        }
        Ok(Self(value.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RevisionSha {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).map_err(ProjectionError::code)
    }
}

impl From<RevisionSha> for String {
    fn from(value: RevisionSha) -> Self {
        value.0
    }
}

/// Case-normalized `owner/name` forge repository key.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepositoryKey(String);

impl RepositoryKey {
    /// Admit and ASCII-lowercase an `owner/name` key. Forges match repository
    /// names case-insensitively, so durable keys are lowercase.
    ///
    /// # Errors
    /// Rejects missing or extra separators, empty, dot-only or oversized
    /// segments and characters outside `[A-Za-z0-9._-]`.
    pub fn parse(value: &str) -> Result<Self, ProjectionError> {
        let Some((owner, name)) = value.split_once('/') else {
            return Err(ProjectionError::InvalidRepository);
        };
        if value.len() > MAX_REPOSITORY_BYTES || !valid_segment(owner) || !valid_segment(name) {
            return Err(ProjectionError::InvalidRepository);
        }
        Ok(Self(value.to_ascii_lowercase()))
    }

    /// Build from separate owner and repository segments.
    ///
    /// # Errors
    /// See [`RepositoryKey::parse`].
    pub fn from_parts(owner: &str, name: &str) -> Result<Self, ProjectionError> {
        Self::parse(&format!("{owner}/{name}"))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RepositoryKey {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).map_err(ProjectionError::code)
    }
}

impl From<RepositoryKey> for String {
    fn from(value: RepositoryKey) -> Self {
        value.0
    }
}

fn valid_segment(segment: &str) -> bool {
    kiln_types::is_valid_segment(segment, MAX_REPOSITORY_SEGMENT_BYTES)
}

/// Admitted forge status context (commit status context or check-run name).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct StatusContext(String);

impl StatusContext {
    /// Admit a context.
    ///
    /// # Errors
    /// Rejects empty, oversized, padded, non-ASCII or control-bearing values.
    pub fn parse(value: &str) -> Result<Self, ProjectionError> {
        if value.is_empty()
            || value.len() > MAX_CONTEXT_BYTES
            || value.trim() != value
            || value
                .bytes()
                .any(|byte| !byte.is_ascii() || byte.is_ascii_control())
        {
            return Err(ProjectionError::InvalidContext);
        }
        Ok(Self(value.to_owned()))
    }

    /// The one required aggregate context.
    #[must_use]
    pub fn aggregate() -> Self {
        Self(AGGREGATE_CONTEXT.to_owned())
    }

    /// The isolated shadow aggregate context, admitted only under a policy
    /// that passes [`ShadowIsolationPolicy::validate`] and names exactly
    /// [`DEFAULT_SHADOW_CONTEXT`] (never the production or legacy context).
    ///
    /// # Errors
    /// [`ProjectionError::InvalidShadowPolicy`] for any unisolated policy,
    /// [`ProjectionError::InvalidContext`] for an empty or malformed context.
    pub fn shadow_aggregate(policy: &ShadowIsolationPolicy) -> Result<Self, ProjectionError> {
        let context = Self::parse(&policy.shadow_context)?;
        if policy.validate().is_err()
            || context.0 != DEFAULT_SHADOW_CONTEXT
            || context.0 == AGGREGATE_CONTEXT
            || policy.production_context != AGGREGATE_CONTEXT
        {
            return Err(ProjectionError::InvalidShadowPolicy);
        }
        Ok(context)
    }

    /// Deterministic per-attribute context `kiln/ci/<attribute>`. Attributes
    /// that would exceed [`MAX_CONTEXT_BYTES`] are shortened and suffixed with
    /// a BLAKE3 digest of the full attribute so distinct rows never collide.
    ///
    /// # Errors
    /// Rejects attribute names that are empty, oversized or not printable ASCII.
    pub fn for_attribute(attribute: &str) -> Result<Self, ProjectionError> {
        admit_attribute(attribute)?;
        let full = format!("{ATTRIBUTE_CONTEXT_PREFIX}{attribute}");
        if full.len() <= MAX_CONTEXT_BYTES {
            return Self::parse(&full);
        }
        let digest = blake3::hash(attribute.as_bytes()).to_hex();
        let suffix = digest.as_str().get(..ATTRIBUTE_DIGEST_HEX).unwrap_or("");
        // prefix + head + "~" + digest fits exactly in the context bound.
        let head_budget = MAX_CONTEXT_BYTES
            .saturating_sub(ATTRIBUTE_CONTEXT_PREFIX.len())
            .saturating_sub(1)
            .saturating_sub(ATTRIBUTE_DIGEST_HEX);
        let head = attribute.get(..head_budget).unwrap_or(attribute);
        Self::parse(&format!("{ATTRIBUTE_CONTEXT_PREFIX}{head}~{suffix}"))
    }

    /// Whether this is an aggregate or an attribute context. Both the
    /// production aggregate and the isolated shadow aggregate are single
    /// commit statuses, never check runs.
    #[must_use]
    pub fn kind(&self) -> ContextKind {
        if self.0 == AGGREGATE_CONTEXT || self.0 == DEFAULT_SHADOW_CONTEXT {
            ContextKind::Aggregate
        } else {
            ContextKind::Attribute
        }
    }

    /// Whether this is the isolated `kiln/ci-shadow` aggregate context.
    #[must_use]
    pub fn is_shadow(&self) -> bool {
        self.0 == DEFAULT_SHADOW_CONTEXT
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for StatusContext {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).map_err(ProjectionError::code)
    }
}

impl From<StatusContext> for String {
    fn from(value: StatusContext) -> Self {
        value.0
    }
}

fn admit_attribute(attribute: &str) -> Result<(), ProjectionError> {
    if attribute.is_empty()
        || attribute.len() > MAX_ATTRIBUTE_BYTES
        || attribute.bytes().any(|byte| !byte.is_ascii_graphic())
    {
        return Err(ProjectionError::InvalidAttribute);
    }
    Ok(())
}

fn admit_external_id(value: &str) -> Result<(), ProjectionError> {
    if value.is_empty()
        || value.len() > MAX_EXTERNAL_ID_BYTES
        || !value.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(ProjectionError::InvalidExternalId);
    }
    Ok(())
}

/// Bound a description to [`MAX_DESCRIPTION_CHARS`] printable characters.
#[must_use]
pub fn bounded_description(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_DESCRIPTION_CHARS)
        .collect()
}

// ---------------------------------------------------------------------------
// Untrusted webhook hints and SHA-to-candidate binding
// ---------------------------------------------------------------------------

/// Which projection lane a candidate occupies. A newer generation in the same
/// lane (for example a force-pushed pull request head) supersedes older ones.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(tag = "lane", content = "number", rename_all = "snake_case")]
pub enum Lane {
    PullRequest(u64),
    MergeTrain,
    DefaultBranch,
}

/// What kind of admitted revision a projected status describes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectedRevisionKind {
    /// The exact head of a pull request.
    PullRequestHead { number: u64 },
    /// A Kiln-synthesized Merge Train candidate; never a pull-request head.
    MergeTrainSynthesized { train_generation: u64 },
    /// The admitted default-branch head.
    DefaultBranch,
}

impl ProjectedRevisionKind {
    #[must_use]
    pub const fn lane(self) -> Lane {
        match self {
            Self::PullRequestHead { number } => Lane::PullRequest(number),
            Self::MergeTrainSynthesized { .. } => Lane::MergeTrain,
            Self::DefaultBranch => Lane::DefaultBranch,
        }
    }
}

/// An authenticated but untrusted webhook hint.
///
/// Authentication only proves the forge sent these bytes. The claimed
/// reference and pull request are hints that select among candidates Kiln
/// already admitted; they are never proof of branch trust and never create a
/// candidate on their own.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceHint {
    forge: ForgeKind,
    repository: RepositoryKey,
    revision: RevisionSha,
    claimed_reference: Option<String>,
    claimed_pull_request: Option<u64>,
    delivery_id: String,
}

impl SourceHint {
    /// Build a hint from an authenticated delivery.
    ///
    /// # Errors
    /// Rejects malformed repositories, revisions, references or delivery ids.
    pub fn new(
        forge: ForgeKind,
        repository: &str,
        revision: &str,
        claimed_reference: Option<&str>,
        claimed_pull_request: Option<u64>,
        delivery_id: &str,
    ) -> Result<Self, ProjectionError> {
        if delivery_id.is_empty()
            || delivery_id.len() > MAX_DELIVERY_ID_BYTES
            || !delivery_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(ProjectionError::InvalidDeliveryId);
        }
        if let Some(reference) = claimed_reference
            && (reference.is_empty()
                || reference.len() > MAX_REFERENCE_BYTES
                || !reference.bytes().all(|byte| byte.is_ascii_graphic()))
        {
            return Err(ProjectionError::InvalidReference);
        }
        if claimed_pull_request == Some(0) {
            return Err(ProjectionError::InvalidReference);
        }
        Ok(Self {
            forge,
            repository: RepositoryKey::parse(repository)?,
            revision: RevisionSha::parse(revision)?,
            claimed_reference: claimed_reference.map(ToOwned::to_owned),
            claimed_pull_request,
            delivery_id: delivery_id.to_owned(),
        })
    }

    #[must_use]
    pub const fn forge(&self) -> ForgeKind {
        self.forge
    }
    #[must_use]
    pub const fn repository(&self) -> &RepositoryKey {
        &self.repository
    }
    #[must_use]
    pub const fn revision(&self) -> &RevisionSha {
        &self.revision
    }
    #[must_use]
    pub fn claimed_reference(&self) -> Option<&str> {
        self.claimed_reference.as_deref()
    }
    #[must_use]
    pub const fn claimed_pull_request(&self) -> Option<u64> {
        self.claimed_pull_request
    }
    #[must_use]
    pub fn delivery_id(&self) -> &str {
        &self.delivery_id
    }
}

/// A candidate Kiln admitted from canonical source, independent of webhooks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AdmittedCandidate {
    pub forge: ForgeKind,
    pub repository: RepositoryKey,
    pub revision: RevisionSha,
    pub candidate_id: String,
    pub kind: ProjectedRevisionKind,
    /// Monotonic generation within the candidate's lane.
    pub generation: u64,
}

/// A hint resolved to exactly one admitted candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CandidateBinding {
    pub forge: ForgeKind,
    pub repository: RepositoryKey,
    pub revision: RevisionSha,
    pub candidate_id: String,
    /// Always the admitted kind, never the hint's claimed reference.
    pub kind: ProjectedRevisionKind,
    pub lane: Lane,
    pub generation: u64,
}

/// Why a hint did not bind; no status is projected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingRefusal {
    /// No admitted candidate has this forge, repository and exact revision.
    Unadmitted,
    /// The hint's pull-request claim contradicts every admitted candidate for
    /// the revision (for example a synthesized Merge Train candidate).
    KindConflict,
    /// Several admitted candidates share the revision and the hint carries no
    /// pull-request claim to choose between them.
    Ambiguous,
}

/// Resolve an untrusted hint against admitted candidates.
///
/// # Errors
/// Returns a [`BindingRefusal`] whenever the hint does not select exactly one
/// admitted candidate.
pub fn bind_hint(
    hint: &SourceHint,
    admitted: &[AdmittedCandidate],
) -> Result<CandidateBinding, BindingRefusal> {
    let mut matching = admitted.iter().filter(|candidate| {
        candidate.forge == hint.forge
            && candidate.repository == hint.repository
            && candidate.revision == hint.revision
    });
    let selected = match hint.claimed_pull_request {
        Some(number) => {
            let mut any = false;
            let mut found = None;
            for candidate in matching {
                any = true;
                if candidate.kind == (ProjectedRevisionKind::PullRequestHead { number }) {
                    found = Some(candidate);
                }
            }
            match (any, found) {
                (false, _) => return Err(BindingRefusal::Unadmitted),
                (true, None) => return Err(BindingRefusal::KindConflict),
                (true, Some(candidate)) => candidate,
            }
        }
        None => match (matching.next(), matching.next()) {
            (None, _) => return Err(BindingRefusal::Unadmitted),
            (Some(_), Some(_)) => return Err(BindingRefusal::Ambiguous),
            (Some(candidate), None) => candidate,
        },
    };
    Ok(CandidateBinding {
        forge: selected.forge,
        repository: selected.repository.clone(),
        revision: selected.revision.clone(),
        candidate_id: selected.candidate_id.clone(),
        kind: selected.kind,
        lane: selected.kind.lane(),
        generation: selected.generation,
    })
}

// ---------------------------------------------------------------------------
// Commit state, attribute rows and the aggregate reducer
// ---------------------------------------------------------------------------

/// Forge-neutral commit status state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitState {
    Pending,
    Success,
    Failure,
    Error,
}

impl CommitState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Error => "error",
        }
    }

    #[must_use]
    pub const fn is_terminal(self) -> bool {
        match self {
            Self::Pending => false,
            Self::Success | Self::Failure | Self::Error => true,
        }
    }
}

/// Canonical status of one build-matrix attribute.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributeStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    DependencyFailed,
    Skipped,
    Cancelled,
    Unknown,
}

impl AttributeStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::DependencyFailed => "dependency_failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }

    /// Parse the canonical lowercase name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "dependency_failed" => Self::DependencyFailed,
            "skipped" => Self::Skipped,
            "cancelled" => Self::Cancelled,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn is_terminal(self) -> bool {
        match self {
            Self::Queued | Self::Running => false,
            Self::Succeeded
            | Self::Failed
            | Self::DependencyFailed
            | Self::Skipped
            | Self::Cancelled
            | Self::Unknown => true,
        }
    }

    /// Per-attribute commit state.
    #[must_use]
    pub const fn commit_state(self) -> CommitState {
        match self {
            Self::Queued | Self::Running => CommitState::Pending,
            Self::Succeeded | Self::Skipped => CommitState::Success,
            Self::Failed | Self::DependencyFailed => CommitState::Failure,
            Self::Cancelled | Self::Unknown => CommitState::Error,
        }
    }
}

/// One build-matrix row.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AttributeRow {
    pub attribute: String,
    pub status: AttributeStatus,
}

/// Counts over a set of attribute rows.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AttributeSummary {
    pub total: usize,
    pub queued: usize,
    pub running: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub dependency_failed: usize,
    pub skipped: usize,
    pub cancelled: usize,
    pub unknown: usize,
}

impl AttributeSummary {
    /// The empty summary.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            total: 0,
            queued: 0,
            running: 0,
            succeeded: 0,
            failed: 0,
            dependency_failed: 0,
            skipped: 0,
            cancelled: 0,
            unknown: 0,
        }
    }

    fn add(&mut self, status: AttributeStatus) {
        self.total = self.total.saturating_add(1);
        let slot = match status {
            AttributeStatus::Queued => &mut self.queued,
            AttributeStatus::Running => &mut self.running,
            AttributeStatus::Succeeded => &mut self.succeeded,
            AttributeStatus::Failed => &mut self.failed,
            AttributeStatus::DependencyFailed => &mut self.dependency_failed,
            AttributeStatus::Skipped => &mut self.skipped,
            AttributeStatus::Cancelled => &mut self.cancelled,
            AttributeStatus::Unknown => &mut self.unknown,
        };
        *slot = slot.saturating_add(1);
    }

    #[must_use]
    pub const fn pending(&self) -> usize {
        self.queued.saturating_add(self.running)
    }

    #[must_use]
    pub const fn failures(&self) -> usize {
        self.failed.saturating_add(self.dependency_failed)
    }

    #[must_use]
    pub const fn errors(&self) -> usize {
        self.cancelled.saturating_add(self.unknown)
    }
}

/// Count rows by status.
#[must_use]
pub fn summarize(rows: &[AttributeRow]) -> AttributeSummary {
    let mut summary = AttributeSummary::empty();
    for row in rows {
        summary.add(row.status);
    }
    summary
}

/// The reduced `kiln/ci` decision over attribute rows.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AggregateDecision {
    pub state: CommitState,
    pub summary: AttributeSummary,
    pub description: String,
}

/// Reduce attribute rows to the one required aggregate context.
///
/// Precedence is Failure > Pending > Error > Success: a known failure is
/// reported immediately, unfinished work stays pending, cancelled/unknown rows
/// never turn green, and success requires a complete evaluation with at least
/// one row. An incomplete evaluation is never green.
#[must_use]
pub fn reduce_aggregate(rows: &[AttributeRow], evaluation_complete: bool) -> AggregateDecision {
    let summary = summarize(rows);
    let state = if summary.failures() > 0 {
        CommitState::Failure
    } else if summary.pending() > 0 || !evaluation_complete {
        CommitState::Pending
    } else if summary.errors() > 0 || summary.total == 0 {
        CommitState::Error
    } else {
        CommitState::Success
    };
    let description = bounded_description(&format!(
        "{} of {} succeeded, {} failed, {} pending, {} errored, {} skipped",
        summary.succeeded,
        summary.total,
        summary.failures(),
        summary.pending(),
        summary.errors(),
        summary.skipped,
    ));
    AggregateDecision {
        state,
        summary,
        description,
    }
}

// ---------------------------------------------------------------------------
// Durable status outbox
// ---------------------------------------------------------------------------

/// One forge status slot. At most one live entry exists per key.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct StatusOutboxKey {
    pub forge: ForgeKind,
    pub repository: RepositoryKey,
    pub revision_sha: RevisionSha,
    pub context: StatusContext,
}

impl StatusOutboxKey {
    /// Deterministic stable external idempotency key for this slot.
    #[must_use]
    pub fn identity(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        for field in [
            "kiln.forge-projection.outbox-key.v1",
            self.forge.as_str(),
            self.repository.as_str(),
            self.revision_sha.as_str(),
            self.context.as_str(),
        ] {
            let length = u64::try_from(field.len()).unwrap_or(u64::MAX);
            hasher.update(&length.to_be_bytes());
            hasher.update(field.as_bytes());
        }
        String::from(hasher.finalize().to_hex().as_str())
    }
}

/// Monotonic status version: candidate generation within its lane, then the
/// canonical status sequence within that candidate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct StatusVersion {
    pub generation: u64,
    pub sequence: u64,
}

/// A desired forge status for one key.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StatusUpdate {
    pub key: StatusOutboxKey,
    pub lane: Lane,
    pub version: StatusVersion,
    pub state: CommitState,
    pub description: String,
    /// Stable external idempotency key (for example the Kiln run identity).
    pub external_id: String,
}

impl StatusUpdate {
    /// Build a validated update for a bound candidate.
    ///
    /// # Errors
    /// Rejects invalid external ids or control-bearing/oversized descriptions.
    pub fn for_binding(
        binding: &CandidateBinding,
        context: StatusContext,
        sequence: u64,
        state: CommitState,
        description: &str,
        external_id: &str,
    ) -> Result<Self, ProjectionError> {
        admit_external_id(external_id)?;
        if description.chars().count() > MAX_DESCRIPTION_CHARS
            || description.chars().any(char::is_control)
        {
            return Err(ProjectionError::InvalidDescription);
        }
        Ok(Self {
            key: StatusOutboxKey {
                forge: binding.forge,
                repository: binding.repository.clone(),
                revision_sha: binding.revision.clone(),
                context,
            },
            lane: binding.lane,
            version: StatusVersion {
                generation: binding.generation,
                sequence,
            },
            state,
            description: description.to_owned(),
            external_id: external_id.to_owned(),
        })
    }

    /// Delivery channel selected by forge capability.
    #[must_use]
    pub fn channel(&self) -> DeliveryChannel {
        self.key.forge.channel_for(self.key.context.kind())
    }
}

/// Build the `kiln/ci` aggregate update for a bound candidate.
///
/// # Errors
/// See [`StatusUpdate::for_binding`].
pub fn aggregate_update(
    binding: &CandidateBinding,
    rows: &[AttributeRow],
    evaluation_complete: bool,
    sequence: u64,
    external_id: &str,
) -> Result<StatusUpdate, ProjectionError> {
    aggregate_update_in_mode(
        binding,
        rows,
        evaluation_complete,
        sequence,
        external_id,
        AggregateMode::Production,
    )
}

/// Which aggregate context a status plan targets.
///
/// `Production` is the authoritative `kiln/ci` context. `Shadow` is the
/// isolated `kiln/ci-shadow` context, selectable only under a policy that
/// passes [`ShadowIsolationPolicy::validate`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AggregateMode<'a> {
    Production,
    Shadow(&'a ShadowIsolationPolicy),
}

impl AggregateMode<'_> {
    /// Resolve the aggregate context, failing closed for an unisolated shadow.
    ///
    /// # Errors
    /// See [`StatusContext::shadow_aggregate`].
    pub fn context(self) -> Result<StatusContext, ProjectionError> {
        match self {
            Self::Production => Ok(StatusContext::aggregate()),
            Self::Shadow(policy) => StatusContext::shadow_aggregate(policy),
        }
    }
}

/// Build the aggregate update for a bound candidate in an explicit mode.
///
/// # Errors
/// Rejects an invalid or unisolated shadow policy, plus the errors of
/// [`StatusUpdate::for_binding`].
pub fn aggregate_update_in_mode(
    binding: &CandidateBinding,
    rows: &[AttributeRow],
    evaluation_complete: bool,
    sequence: u64,
    external_id: &str,
    mode: AggregateMode<'_>,
) -> Result<StatusUpdate, ProjectionError> {
    let context = mode.context()?;
    let decision = reduce_aggregate(rows, evaluation_complete);
    StatusUpdate::for_binding(
        binding,
        context,
        sequence,
        decision.state,
        &decision.description,
        external_id,
    )
}

/// Bounded exponential retry policy for 429 and 5xx responses.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub max_attempts: u32,
}

impl RetryPolicy {
    /// Reviewed defaults.
    #[must_use]
    pub const fn reviewed() -> Self {
        Self {
            base_delay_ms: DEFAULT_RETRY_BASE_DELAY_MS,
            max_delay_ms: DEFAULT_RETRY_MAX_DELAY_MS,
            max_attempts: DEFAULT_RETRY_MAX_ATTEMPTS,
        }
    }

    fn validate(self) -> Result<Self, ProjectionError> {
        if self.base_delay_ms == 0
            || self.max_delay_ms < self.base_delay_ms
            || self.max_delay_ms > MAX_RETRY_DELAY_MS
            || self.max_attempts == 0
            || self.max_attempts > MAX_RETRY_ATTEMPTS
        {
            return Err(ProjectionError::InvalidLimits);
        }
        Ok(self)
    }

    /// Delay before the next attempt after `attempts` failures, honouring a
    /// provider `Retry-After` hint but never exceeding the policy ceiling.
    #[must_use]
    pub fn delay_ms(self, attempts: u32, retry_after_ms: Option<u64>) -> u64 {
        let exponent = attempts.saturating_sub(1).min(u64::BITS - 1);
        let factor = 1_u64.checked_shl(exponent).unwrap_or(u64::MAX);
        let backoff = self.base_delay_ms.saturating_mul(factor);
        backoff
            .max(retry_after_ms.unwrap_or(0))
            .min(self.max_delay_ms)
    }
}

/// Outbox capacity and retry bounds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OutboxLimits {
    pub max_entries: usize,
    pub retry: RetryPolicy,
}

impl OutboxLimits {
    /// Reviewed defaults.
    #[must_use]
    pub const fn reviewed() -> Self {
        Self {
            max_entries: DEFAULT_MAX_OUTBOX_ENTRIES,
            retry: RetryPolicy::reviewed(),
        }
    }

    /// Validate configured bounds.
    ///
    /// # Errors
    /// Rejects zero or excessive capacity and invalid retry policies.
    pub fn validate(self) -> Result<Self, ProjectionError> {
        if self.max_entries == 0 || self.max_entries > MAX_OUTBOX_ENTRIES {
            return Err(ProjectionError::InvalidLimits);
        }
        self.retry.validate()?;
        Ok(self)
    }
}

/// Lifecycle of one outbox entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxPhase {
    Ready,
    Delivered,
    /// Retry budget exhausted or permanently rejected; read-only
    /// reconciliation or a newer version is required.
    Abandoned,
}

/// Durable outbox entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OutboxEntry {
    pub update: StatusUpdate,
    pub phase: OutboxPhase,
    pub attempts: u32,
    pub next_attempt_at_ms: u64,
}

/// Current head of one projection lane.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LaneRecord {
    pub forge: ForgeKind,
    pub repository: RepositoryKey,
    pub lane: Lane,
    pub revision_sha: RevisionSha,
    pub generation: u64,
}

/// Forge-wide rate-limit window.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RateLimitRecord {
    pub forge: ForgeKind,
    pub until_ms: u64,
}

/// JSON-safe durable snapshot of a [`StatusOutbox`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboxSnapshot {
    pub schema: String,
    pub entries: Vec<OutboxEntry>,
    pub lanes: Vec<LaneRecord>,
    pub rate_limits: Vec<RateLimitRecord>,
}

/// Snapshot schema identity.
pub const OUTBOX_SNAPSHOT_SCHEMA: &str = "kiln.forge-status-outbox.v1";

/// Result of offering an update to the outbox.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum EnqueueOutcome {
    /// A new or re-opened entry is ready for delivery.
    Accepted,
    /// A not-yet-delivered older version was replaced; only the newest is sent.
    Coalesced { replaced: StatusVersion },
    /// The exact version is already recorded (webhook or poll replay).
    Duplicate,
    /// An older version than the recorded one; it never overwrites.
    Stale,
    /// The lane has moved to a newer generation (force push or train rebuild).
    Superseded,
    /// The bounded outbox has no evictable delivered entry.
    Full,
}

/// Result of advancing a lane head.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum LaneAdvance {
    /// The lane moved; `dropped` undelivered entries of older generations were removed.
    Advanced { dropped: usize },
    /// The lane already names this revision and generation.
    Current,
    /// An older or conflicting generation; nothing changed.
    Stale,
}

/// Provider response classification for one delivery attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryResult {
    Delivered,
    /// HTTP 429 or a forge secondary rate limit; applies forge-wide.
    RateLimited {
        retry_after_ms: Option<u64>,
    },
    /// HTTP 408 or 5xx; retry this entry with backoff.
    ServerError {
        status: u16,
    },
    /// Transport failure, timeout or ambiguous write outcome without a usable
    /// HTTP status; retry this entry with backoff (status writes are
    /// last-writer-wins per context, so a repeated write is safe).
    Transient,
    /// Any other 4xx; permanent for this version.
    Rejected {
        status: u16,
    },
    /// Refused before or after transport by local admission (binding,
    /// credential or plan mismatch); permanent for this version.
    Refused,
}

/// Classify an HTTP response status for an outbox delivery.
#[must_use]
pub fn classify_http_status(status: u16, retry_after_ms: Option<u64>) -> DeliveryResult {
    match status {
        200..=299 => DeliveryResult::Delivered,
        429 => DeliveryResult::RateLimited { retry_after_ms },
        403 if retry_after_ms.is_some() => DeliveryResult::RateLimited { retry_after_ms },
        408 | 500..=599 => DeliveryResult::ServerError { status },
        other => DeliveryResult::Rejected { status: other },
    }
}

/// Outcome of recording a delivery attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum DeliveryRecord {
    Delivered,
    Retrying {
        next_attempt_at_ms: u64,
    },
    Abandoned,
    /// The attempt carried an older version than the entry now holds; the
    /// newer version stays ready and the old result is ignored.
    Superseded,
    /// No entry exists for the key (evicted or lane-dropped).
    Unknown,
}

/// One entry selected for delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeliveryRequest {
    pub key: StatusOutboxKey,
    pub version: StatusVersion,
    pub state: CommitState,
    pub description: String,
    pub external_id: String,
    pub channel: DeliveryChannel,
}

type LaneIndex = (ForgeKind, RepositoryKey, Lane);

#[derive(Clone, Debug, Eq, PartialEq)]
struct LaneHead {
    revision_sha: RevisionSha,
    generation: u64,
}

/// Durable, bounded, coalescing forge status outbox.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatusOutbox {
    limits: OutboxLimits,
    entries: BTreeMap<StatusOutboxKey, OutboxEntry>,
    lanes: BTreeMap<LaneIndex, LaneHead>,
    rate_limited_until: BTreeMap<ForgeKind, u64>,
}

impl StatusOutbox {
    /// An empty outbox.
    ///
    /// # Errors
    /// Rejects invalid limits.
    pub fn new(limits: OutboxLimits) -> Result<Self, ProjectionError> {
        Ok(Self {
            limits: limits.validate()?,
            entries: BTreeMap::new(),
            lanes: BTreeMap::new(),
            rate_limited_until: BTreeMap::new(),
        })
    }

    #[must_use]
    pub const fn limits(&self) -> OutboxLimits {
        self.limits
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn entry(&self, key: &StatusOutboxKey) -> Option<&OutboxEntry> {
        self.entries.get(key)
    }

    /// Entries in deterministic key order.
    pub fn entries(&self) -> impl Iterator<Item = &OutboxEntry> {
        self.entries.values()
    }

    /// Current head of a lane.
    #[must_use]
    pub fn lane_head(
        &self,
        forge: ForgeKind,
        repository: &RepositoryKey,
        lane: Lane,
    ) -> Option<(&RevisionSha, u64)> {
        self.lanes
            .get(&(forge, repository.clone(), lane))
            .map(|head| (&head.revision_sha, head.generation))
    }

    /// End of the forge-wide rate-limit window, if one is active at `now_ms`.
    #[must_use]
    pub fn rate_limited_until(&self, forge: ForgeKind, now_ms: u64) -> Option<u64> {
        self.rate_limited_until
            .get(&forge)
            .copied()
            .filter(|until| *until > now_ms)
    }

    /// Move a lane to a newer revision generation (for example after a
    /// force push). Undelivered entries of older generations in the lane are
    /// dropped so stale revisions are never published afterwards.
    pub fn advance_lane(
        &mut self,
        forge: ForgeKind,
        repository: &RepositoryKey,
        lane: Lane,
        revision_sha: &RevisionSha,
        generation: u64,
    ) -> LaneAdvance {
        let index = (forge, repository.clone(), lane);
        if let Some(head) = self.lanes.get(&index) {
            if generation < head.generation
                || (generation == head.generation && &head.revision_sha != revision_sha)
            {
                return LaneAdvance::Stale;
            }
            if generation == head.generation {
                return LaneAdvance::Current;
            }
        }
        self.lanes.insert(
            index,
            LaneHead {
                revision_sha: revision_sha.clone(),
                generation,
            },
        );
        let before = self.entries.len();
        self.entries.retain(|key, entry| {
            !(key.forge == forge
                && &key.repository == repository
                && entry.update.lane == lane
                && entry.update.version.generation < generation
                && entry.phase == OutboxPhase::Ready)
        });
        LaneAdvance::Advanced {
            dropped: before.saturating_sub(self.entries.len()),
        }
    }

    /// Offer an update. Never lets an older revision or version overwrite a
    /// newer one, and replaces an undelivered older version in place.
    pub fn enqueue(&mut self, update: StatusUpdate) -> EnqueueOutcome {
        match self.advance_lane(
            update.key.forge,
            &update.key.repository,
            update.lane,
            &update.key.revision_sha,
            update.version.generation,
        ) {
            LaneAdvance::Stale => return EnqueueOutcome::Superseded,
            LaneAdvance::Current | LaneAdvance::Advanced { .. } => {}
        }
        if let Some(entry) = self.entries.get_mut(&update.key) {
            if update.version == entry.update.version {
                return if update == entry.update {
                    EnqueueOutcome::Duplicate
                } else {
                    EnqueueOutcome::Stale
                };
            }
            if update.version < entry.update.version {
                return EnqueueOutcome::Stale;
            }
            let replaced = entry.update.version;
            let previous = entry.phase;
            entry.update = update;
            return match previous {
                // Keep attempts and backoff so coalescing never shortcuts a
                // provider rate limit.
                OutboxPhase::Ready => EnqueueOutcome::Coalesced { replaced },
                OutboxPhase::Delivered | OutboxPhase::Abandoned => {
                    entry.phase = OutboxPhase::Ready;
                    entry.attempts = 0;
                    EnqueueOutcome::Accepted
                }
            };
        }
        if self.entries.len() >= self.limits.max_entries && !self.evict_one_delivered() {
            return EnqueueOutcome::Full;
        }
        self.entries.insert(
            update.key.clone(),
            OutboxEntry {
                update,
                phase: OutboxPhase::Ready,
                attempts: 0,
                next_attempt_at_ms: 0,
            },
        );
        EnqueueOutcome::Accepted
    }

    fn evict_one_delivered(&mut self) -> bool {
        let victim = self
            .entries
            .iter()
            .find(|(_, entry)| entry.phase == OutboxPhase::Delivered)
            .map(|(key, _)| key.clone());
        match victim {
            Some(key) => self.entries.remove(&key).is_some(),
            None => false,
        }
    }

    /// Ready entries due at `now_ms`, skipping forges inside a rate-limit
    /// window, in deterministic key order, at most `max_batch`.
    #[must_use]
    pub fn due(&self, now_ms: u64, max_batch: usize) -> Vec<DeliveryRequest> {
        self.entries
            .values()
            .filter(|entry| {
                entry.phase == OutboxPhase::Ready
                    && entry.next_attempt_at_ms <= now_ms
                    && self
                        .rate_limited_until(entry.update.key.forge, now_ms)
                        .is_none()
            })
            .take(max_batch)
            .map(|entry| DeliveryRequest {
                key: entry.update.key.clone(),
                version: entry.update.version,
                state: entry.update.state,
                description: entry.update.description.clone(),
                external_id: entry.update.external_id.clone(),
                channel: entry.update.channel(),
            })
            .collect()
    }

    /// Record one delivery attempt for `version` of `key`.
    pub fn record_delivery(
        &mut self,
        key: &StatusOutboxKey,
        version: StatusVersion,
        result: DeliveryResult,
        now_ms: u64,
    ) -> DeliveryRecord {
        let retry = self.limits.retry;
        if let DeliveryResult::RateLimited { retry_after_ms } = result {
            let attempts = self
                .entries
                .get(key)
                .map_or(1, |entry| entry.attempts.saturating_add(1));
            let until = now_ms.saturating_add(retry.delay_ms(attempts, retry_after_ms));
            let window = self.rate_limited_until.entry(key.forge).or_insert(0);
            *window = (*window).max(until);
        }
        let Some(entry) = self.entries.get_mut(key) else {
            return DeliveryRecord::Unknown;
        };
        if entry.update.version != version || entry.phase != OutboxPhase::Ready {
            return DeliveryRecord::Superseded;
        }
        let retry_after = match result {
            DeliveryResult::Delivered => {
                entry.phase = OutboxPhase::Delivered;
                entry.attempts = 0;
                entry.next_attempt_at_ms = 0;
                return DeliveryRecord::Delivered;
            }
            DeliveryResult::Rejected { .. } | DeliveryResult::Refused => {
                entry.phase = OutboxPhase::Abandoned;
                return DeliveryRecord::Abandoned;
            }
            DeliveryResult::RateLimited { retry_after_ms } => retry_after_ms,
            DeliveryResult::ServerError { .. } | DeliveryResult::Transient => None,
        };
        entry.attempts = entry.attempts.saturating_add(1);
        if entry.attempts >= retry.max_attempts {
            entry.phase = OutboxPhase::Abandoned;
            return DeliveryRecord::Abandoned;
        }
        let next = now_ms.saturating_add(retry.delay_ms(entry.attempts, retry_after));
        entry.next_attempt_at_ms = next;
        DeliveryRecord::Retrying {
            next_attempt_at_ms: next,
        }
    }

    /// JSON-safe durable snapshot.
    #[must_use]
    pub fn snapshot(&self) -> OutboxSnapshot {
        OutboxSnapshot {
            schema: OUTBOX_SNAPSHOT_SCHEMA.to_owned(),
            entries: self.entries.values().cloned().collect(),
            lanes: self
                .lanes
                .iter()
                .map(|((forge, repository, lane), head)| LaneRecord {
                    forge: *forge,
                    repository: repository.clone(),
                    lane: *lane,
                    revision_sha: head.revision_sha.clone(),
                    generation: head.generation,
                })
                .collect(),
            rate_limits: self
                .rate_limited_until
                .iter()
                .map(|(forge, until_ms)| RateLimitRecord {
                    forge: *forge,
                    until_ms: *until_ms,
                })
                .collect(),
        }
    }

    /// Restore a durable snapshot under `limits`.
    ///
    /// # Errors
    /// Rejects foreign schemas, duplicate keys or lanes, entries newer than
    /// their lane head, and snapshots exceeding the configured bound.
    pub fn restore(
        snapshot: OutboxSnapshot,
        limits: OutboxLimits,
    ) -> Result<Self, ProjectionError> {
        let mut outbox = Self::new(limits)?;
        if snapshot.schema != OUTBOX_SNAPSHOT_SCHEMA || snapshot.entries.len() > limits.max_entries
        {
            return Err(ProjectionError::InvalidSnapshot);
        }
        for record in snapshot.lanes {
            let index = (record.forge, record.repository, record.lane);
            let head = LaneHead {
                revision_sha: record.revision_sha,
                generation: record.generation,
            };
            if outbox.lanes.insert(index, head).is_some() {
                return Err(ProjectionError::InvalidSnapshot);
            }
        }
        for entry in snapshot.entries {
            let index = (
                entry.update.key.forge,
                entry.update.key.repository.clone(),
                entry.update.lane,
            );
            let within_lane = outbox
                .lanes
                .get(&index)
                .is_some_and(|head| entry.update.version.generation <= head.generation);
            if !within_lane
                || outbox
                    .entries
                    .insert(entry.update.key.clone(), entry)
                    .is_some()
            {
                return Err(ProjectionError::InvalidSnapshot);
            }
        }
        for record in snapshot.rate_limits {
            if outbox
                .rate_limited_until
                .insert(record.forge, record.until_ms)
                .is_some()
            {
                return Err(ProjectionError::InvalidSnapshot);
            }
        }
        Ok(outbox)
    }
}

// ---------------------------------------------------------------------------
// Paginated build matrix
// ---------------------------------------------------------------------------

/// Bounded keyset page request over attribute names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MatrixPageRequest {
    limit: usize,
    after: Option<String>,
    status: Option<AttributeStatus>,
}

impl MatrixPageRequest {
    /// Admit a page request. `limit` defaults to [`DEFAULT_MATRIX_PAGE_SIZE`].
    ///
    /// # Errors
    /// Rejects a zero limit, a limit above [`MAX_MATRIX_PAGE_SIZE`], and
    /// malformed cursors.
    pub fn new(
        limit: Option<usize>,
        after: Option<&str>,
        status: Option<AttributeStatus>,
    ) -> Result<Self, ProjectionError> {
        let limit = limit.unwrap_or(DEFAULT_MATRIX_PAGE_SIZE);
        if limit == 0 || limit > MAX_MATRIX_PAGE_SIZE {
            return Err(ProjectionError::InvalidPageSize);
        }
        if let Some(cursor) = after {
            admit_attribute(cursor).map_err(|_| ProjectionError::InvalidCursor)?;
        }
        Ok(Self {
            limit,
            after: after.map(ToOwned::to_owned),
            status,
        })
    }

    #[must_use]
    pub const fn limit(&self) -> usize {
        self.limit
    }
    #[must_use]
    pub fn after(&self) -> Option<&str> {
        self.after.as_deref()
    }
    #[must_use]
    pub const fn status(&self) -> Option<AttributeStatus> {
        self.status
    }
}

/// One page of a build matrix with whole-matrix summary and aggregate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MatrixPageResponse {
    pub rows: Vec<AttributeRow>,
    pub next_cursor: Option<String>,
    pub limit: usize,
    pub total_rows: usize,
    pub matched_rows: usize,
    pub summary: AttributeSummary,
    pub aggregate: CommitState,
}

/// Paginate rows by attribute name (ascending, keyset after the cursor).
/// Summary and aggregate always describe the whole matrix, not the page.
#[must_use]
pub fn paginate_matrix(
    rows: &[AttributeRow],
    request: &MatrixPageRequest,
    evaluation_complete: bool,
) -> MatrixPageResponse {
    let decision = reduce_aggregate(rows, evaluation_complete);
    let mut ordered: Vec<&AttributeRow> = rows
        .iter()
        .filter(|row| request.status.is_none_or(|status| row.status == status))
        .collect();
    ordered.sort_by(|left, right| left.attribute.cmp(&right.attribute));
    let matched_rows = ordered.len();
    let mut remaining = ordered
        .into_iter()
        .filter(|row| {
            request
                .after
                .as_deref()
                .is_none_or(|cursor| row.attribute.as_str() > cursor)
        })
        .peekable();
    let mut page = Vec::with_capacity(request.limit.min(matched_rows));
    while page.len() < request.limit {
        match remaining.next() {
            Some(row) => page.push(row.clone()),
            None => break,
        }
    }
    let next_cursor = if remaining.peek().is_some() {
        page.last().map(|row| row.attribute.clone())
    } else {
        None
    };
    MatrixPageResponse {
        rows: page,
        next_cursor,
        limit: request.limit,
        total_rows: rows.len(),
        matched_rows,
        summary: decision.summary,
        aggregate: decision.state,
    }
}

// ---------------------------------------------------------------------------
// Visibility-aware badges
// ---------------------------------------------------------------------------

/// Declared repository visibility for public projections.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoVisibility {
    Public,
    Private,
}

impl RepoVisibility {
    #[must_use]
    pub const fn is_private(self) -> bool {
        match self {
            Self::Public => false,
            Self::Private => true,
        }
    }

    /// Most restrictive of two declarations (private wins).
    #[must_use]
    pub const fn restrict(self, other: Self) -> Self {
        match (self, other) {
            (Self::Public, Self::Public) => Self::Public,
            (Self::Private, _) | (_, Self::Private) => Self::Private,
        }
    }
}

/// What the badge requester proved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ViewerAccess {
    /// No credentials presented.
    Anonymous,
    /// Credentials presented but not accepted.
    InvalidCredentials,
    /// An authenticated principal authorized to read the repository.
    Authorized,
}

/// Badge authorization decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum BadgeAuthDecision {
    /// Render the canonical gate status.
    Render { visibility: RepoVisibility },
    /// Presented credentials were rejected (401).
    Unauthenticated,
    /// Unknown repository, or private repository without authorization (404).
    /// Indistinguishable so private repository existence is not leaked.
    NotFound,
}

impl BadgeAuthDecision {
    #[must_use]
    pub const fn http_status(self) -> u16 {
        match self {
            Self::Render { .. } => 200,
            Self::Unauthenticated => 401,
            Self::NotFound => 404,
        }
    }

    #[must_use]
    pub const fn cache_control(self) -> &'static str {
        match self {
            Self::Render {
                visibility: RepoVisibility::Public,
            } => BADGE_PUBLIC_CACHE_CONTROL,
            Self::Render {
                visibility: RepoVisibility::Private,
            } => BADGE_PRIVATE_CACHE_CONTROL,
            Self::Unauthenticated | Self::NotFound => BADGE_DENIED_CACHE_CONTROL,
        }
    }
}

/// Decide whether a badge may reveal gate status. `visibility` is `None` for
/// repositories that are not enrolled.
pub const fn decide_badge_access(
    visibility: Option<RepoVisibility>,
    viewer: ViewerAccess,
) -> BadgeAuthDecision {
    match (viewer, visibility) {
        (ViewerAccess::InvalidCredentials, _) => BadgeAuthDecision::Unauthenticated,
        (ViewerAccess::Anonymous | ViewerAccess::Authorized, None) => BadgeAuthDecision::NotFound,
        (ViewerAccess::Anonymous | ViewerAccess::Authorized, Some(RepoVisibility::Public)) => {
            BadgeAuthDecision::Render {
                visibility: RepoVisibility::Public,
            }
        }
        (ViewerAccess::Authorized, Some(RepoVisibility::Private)) => BadgeAuthDecision::Render {
            visibility: RepoVisibility::Private,
        },
        (ViewerAccess::Anonymous, Some(RepoVisibility::Private)) => BadgeAuthDecision::NotFound,
    }
}

/// Status shown on a rendered badge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeStatus {
    Passing,
    Failing,
    Pending,
    Running,
    Unknown,
}

impl BadgeStatus {
    const fn descriptor(self) -> (&'static str, &'static str) {
        match self {
            Self::Passing => ("passing", "#4c1"),
            Self::Failing => ("failing", "#e05d44"),
            Self::Pending => ("pending", "#dfb317"),
            Self::Running => ("running", "#007ec6"),
            Self::Unknown => ("unknown", "#9f9f9f"),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.descriptor().0
    }

    /// Flat Shields-style fill colour.
    #[must_use]
    pub const fn color(self) -> &'static str {
        self.descriptor().1
    }

    /// Badge status for an aggregate decision.
    #[must_use]
    pub const fn from_aggregate(state: CommitState, summary: &AttributeSummary) -> Self {
        match state {
            CommitState::Success => Self::Passing,
            CommitState::Failure | CommitState::Error => Self::Failing,
            CommitState::Pending => {
                if summary.running > 0 || summary.total > summary.pending() {
                    Self::Running
                } else {
                    Self::Pending
                }
            }
        }
    }
}

fn escape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Render a deterministic, compact, flat Shields-style SVG badge. The label is
/// stripped of control characters, bounded and XML-escaped.
#[must_use]
pub fn render_badge_svg(label: &str, status: BadgeStatus) -> String {
    let clean_label: String = label
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_BADGE_LABEL_CHARS)
        .collect();
    let status_text = status.as_str();
    let color = status.color();
    let label_width = clean_label
        .chars()
        .count()
        .saturating_mul(BADGE_CHAR_WIDTH_PX)
        .saturating_add(BADGE_SEGMENT_PADDING_PX)
        .max(BADGE_MIN_SEGMENT_WIDTH_PX);
    let status_width = status_text
        .chars()
        .count()
        .saturating_mul(BADGE_CHAR_WIDTH_PX)
        .saturating_add(BADGE_SEGMENT_PADDING_PX)
        .max(BADGE_MIN_SEGMENT_WIDTH_PX);
    let total_width = label_width.saturating_add(status_width);
    let label_x = label_width / 2;
    let status_x = label_width.saturating_add(status_width / 2);
    let escaped_label = escape_xml(&clean_label);
    let aria_label = format!("{escaped_label}: {status_text}");
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{total_width}\" height=\"{BADGE_HEIGHT_PX}\" role=\"img\" aria-label=\"{aria_label}\">\
<title>{aria_label}</title>\
<clipPath id=\"r\"><rect width=\"{total_width}\" height=\"{BADGE_HEIGHT_PX}\" rx=\"3\" fill=\"#fff\"/></clipPath>\
<g clip-path=\"url(#r)\">\
<rect width=\"{label_width}\" height=\"{BADGE_HEIGHT_PX}\" fill=\"#555\"/>\
<rect x=\"{label_width}\" width=\"{status_width}\" height=\"{BADGE_HEIGHT_PX}\" fill=\"{color}\"/>\
</g>\
<g fill=\"#fff\" text-anchor=\"middle\" font-family=\"Verdana,Geneva,DejaVu Sans,sans-serif\" font-size=\"11\">\
<text x=\"{label_x}\" y=\"14\">{escaped_label}</text>\
<text x=\"{status_x}\" y=\"14\">{status_text}</text>\
</g>\
</svg>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccc";

    fn repo() -> RepositoryKey {
        RepositoryKey::parse("OnixResearch/Kiln").unwrap_or_else(|_| unreachable!())
    }

    fn sha(value: &str) -> RevisionSha {
        RevisionSha::parse(value).unwrap_or_else(|_| unreachable!())
    }

    fn candidate(
        forge: ForgeKind,
        revision: &str,
        kind: ProjectedRevisionKind,
        generation: u64,
    ) -> AdmittedCandidate {
        AdmittedCandidate {
            forge,
            repository: repo(),
            revision: sha(revision),
            candidate_id: format!("candidate-{revision}"),
            kind,
            generation,
        }
    }

    fn hint(forge: ForgeKind, revision: &str, reference: &str, pr: Option<u64>) -> SourceHint {
        SourceHint::new(
            forge,
            "onixresearch/kiln",
            revision,
            Some(reference),
            pr,
            "d-1",
        )
        .unwrap_or_else(|_| unreachable!())
    }

    fn bind(hint: &SourceHint, admitted: &[AdmittedCandidate]) -> CandidateBinding {
        bind_hint(hint, admitted).unwrap_or_else(|_| unreachable!())
    }

    fn update(
        binding: &CandidateBinding,
        context: &str,
        sequence: u64,
        state: CommitState,
    ) -> StatusUpdate {
        StatusUpdate::for_binding(
            binding,
            StatusContext::parse(context).unwrap_or_else(|_| unreachable!()),
            sequence,
            state,
            "Kiln",
            "run-1",
        )
        .unwrap_or_else(|_| unreachable!())
    }

    fn outbox() -> StatusOutbox {
        StatusOutbox::new(OutboxLimits {
            max_entries: 4,
            retry: RetryPolicy {
                base_delay_ms: 100,
                max_delay_ms: 1_000,
                max_attempts: 3,
            },
        })
        .unwrap_or_else(|_| unreachable!())
    }

    fn rows(statuses: &[(&str, AttributeStatus)]) -> Vec<AttributeRow> {
        statuses
            .iter()
            .map(|(attribute, status)| AttributeRow {
                attribute: (*attribute).to_owned(),
                status: *status,
            })
            .collect()
    }

    #[test]
    fn identities_admit_exact_values_and_reject_malformed_ones() {
        assert!(RevisionSha::parse(SHA_A).is_ok());
        assert!(RevisionSha::parse(&"a".repeat(64)).is_ok());
        let zero = "0".repeat(40);
        for bad in [
            "",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            zero.as_str(),
            "abc",
        ] {
            assert_eq!(
                RevisionSha::parse(bad),
                Err(ProjectionError::InvalidRevision)
            );
        }
        assert_eq!(repo().as_str(), "onixresearch/kiln");
        for bad in ["kiln", "a/b/c", "/kiln", "a/..", "a b/c", ""] {
            assert_eq!(
                RepositoryKey::parse(bad),
                Err(ProjectionError::InvalidRepository)
            );
        }
        assert!(StatusContext::parse(" kiln").is_err());
        assert!(StatusContext::parse(&"x".repeat(MAX_CONTEXT_BYTES + 1)).is_err());
        assert_eq!(StatusContext::aggregate().kind(), ContextKind::Aggregate);
        let long = "checks.x86_64-linux.".repeat(10);
        let shortened = StatusContext::for_attribute(&long).unwrap_or_else(|_| unreachable!());
        assert_eq!(shortened.as_str().len(), MAX_CONTEXT_BYTES);
        assert_eq!(shortened.kind(), ContextKind::Attribute);
        let other =
            StatusContext::for_attribute(&format!("{long}x")).unwrap_or_else(|_| unreachable!());
        assert_ne!(shortened, other);
        assert!(StatusContext::for_attribute("has space").is_err());
    }

    #[test]
    fn forge_channels_use_check_runs_only_where_supported() {
        assert_eq!(
            ForgeKind::GitHub.channel_for(ContextKind::Attribute),
            DeliveryChannel::CheckRun
        );
        assert_eq!(
            ForgeKind::GitHub.channel_for(ContextKind::Aggregate),
            DeliveryChannel::CommitStatus
        );
        assert_eq!(
            ForgeKind::Gitea.channel_for(ContextKind::Attribute),
            DeliveryChannel::CommitStatus
        );
        assert!(!ForgeKind::Gitea.supports_check_runs());
    }

    #[test]
    fn hints_bind_only_admitted_candidates_and_never_grant_branch_trust() {
        let admitted = [
            candidate(
                ForgeKind::GitHub,
                SHA_A,
                ProjectedRevisionKind::PullRequestHead { number: 7 },
                1,
            ),
            candidate(
                ForgeKind::GitHub,
                SHA_B,
                ProjectedRevisionKind::MergeTrainSynthesized {
                    train_generation: 3,
                },
                3,
            ),
        ];
        // A push hint claiming the default branch still binds the admitted kind.
        let binding = bind(
            &hint(ForgeKind::GitHub, SHA_A, "refs/heads/main", None),
            &admitted,
        );
        assert_eq!(
            binding.kind,
            ProjectedRevisionKind::PullRequestHead { number: 7 }
        );
        assert_eq!(binding.lane, Lane::PullRequest(7));
        // Unadmitted SHA, foreign forge, and contradictory PR claims never bind.
        assert_eq!(
            bind_hint(
                &hint(ForgeKind::GitHub, SHA_C, "refs/heads/main", None),
                &admitted
            ),
            Err(BindingRefusal::Unadmitted)
        );
        assert_eq!(
            bind_hint(
                &hint(ForgeKind::Gitea, SHA_A, "refs/heads/x", Some(7)),
                &admitted
            ),
            Err(BindingRefusal::Unadmitted)
        );
        assert_eq!(
            bind_hint(
                &hint(ForgeKind::GitHub, SHA_B, "refs/pull/9/head", Some(9)),
                &admitted
            ),
            Err(BindingRefusal::KindConflict)
        );
        assert_eq!(
            bind_hint(
                &hint(ForgeKind::GitHub, SHA_A, "refs/pull/8/head", Some(8)),
                &admitted
            ),
            Err(BindingRefusal::KindConflict)
        );
        // Synthesized candidates keep their kind and lane.
        let train = bind(
            &hint(ForgeKind::GitHub, SHA_B, "refs/heads/train", None),
            &admitted,
        );
        assert_eq!(train.lane, Lane::MergeTrain);
        // Same SHA admitted twice needs a PR claim to disambiguate.
        let doubled = [
            admitted.first().cloned().unwrap_or_else(|| unreachable!()),
            candidate(
                ForgeKind::GitHub,
                SHA_A,
                ProjectedRevisionKind::DefaultBranch,
                4,
            ),
        ];
        assert_eq!(
            bind_hint(
                &hint(ForgeKind::GitHub, SHA_A, "refs/heads/main", None),
                &doubled
            ),
            Err(BindingRefusal::Ambiguous)
        );
        assert_eq!(
            bind(
                &hint(ForgeKind::GitHub, SHA_A, "refs/pull/7/head", Some(7)),
                &doubled
            )
            .kind,
            ProjectedRevisionKind::PullRequestHead { number: 7 }
        );
        assert!(SourceHint::new(ForgeKind::GitHub, "a/b", SHA_A, None, Some(0), "d").is_err());
        assert!(SourceHint::new(ForgeKind::GitHub, "a/b", SHA_A, Some(""), None, "d").is_err());
        assert!(SourceHint::new(ForgeKind::GitHub, "a/b", SHA_A, None, None, "").is_err());
    }

    #[test]
    fn aggregate_reducer_never_turns_incomplete_or_errored_matrices_green() {
        use AttributeStatus::*;
        assert_eq!(
            reduce_aggregate(&rows(&[("a", Succeeded), ("b", Skipped)]), true).state,
            CommitState::Success
        );
        assert_eq!(
            reduce_aggregate(&rows(&[("a", Succeeded)]), false).state,
            CommitState::Pending
        );
        assert_eq!(reduce_aggregate(&[], true).state, CommitState::Error);
        assert_eq!(
            reduce_aggregate(&rows(&[("a", Running), ("b", Failed)]), false).state,
            CommitState::Failure
        );
        assert_eq!(
            reduce_aggregate(&rows(&[("a", DependencyFailed)]), true).state,
            CommitState::Failure
        );
        assert_eq!(
            reduce_aggregate(&rows(&[("a", Queued), ("b", Cancelled)]), true).state,
            CommitState::Pending
        );
        let errored = reduce_aggregate(&rows(&[("a", Succeeded), ("b", Unknown)]), true);
        assert_eq!(errored.state, CommitState::Error);
        assert_eq!(errored.summary.total, 2);
        assert!(errored.description.chars().count() <= MAX_DESCRIPTION_CHARS);
    }

    #[test]
    fn outbox_coalesces_replays_and_never_lets_stale_versions_overwrite() {
        let admitted = [candidate(
            ForgeKind::GitHub,
            SHA_A,
            ProjectedRevisionKind::PullRequestHead { number: 7 },
            1,
        )];
        let binding = bind(
            &hint(ForgeKind::GitHub, SHA_A, "refs/pull/7/head", Some(7)),
            &admitted,
        );
        let mut outbox = outbox();
        let pending = update(&binding, AGGREGATE_CONTEXT, 1, CommitState::Pending);
        assert_eq!(outbox.enqueue(pending.clone()), EnqueueOutcome::Accepted);
        // Webhook replay of the same version is a duplicate.
        assert_eq!(outbox.enqueue(pending.clone()), EnqueueOutcome::Duplicate);
        let success = update(&binding, AGGREGATE_CONTEXT, 2, CommitState::Success);
        assert_eq!(
            outbox.enqueue(success.clone()),
            EnqueueOutcome::Coalesced {
                replaced: pending.version
            }
        );
        // An older version never overwrites the newer one.
        assert_eq!(outbox.enqueue(pending.clone()), EnqueueOutcome::Stale);
        let due = outbox.due(0, 8);
        assert_eq!(due.len(), 1);
        assert_eq!(
            due.first().map(|request| request.state),
            Some(CommitState::Success)
        );
        assert_eq!(
            due.first().map(|request| request.channel),
            Some(DeliveryChannel::CommitStatus)
        );
        assert_eq!(
            outbox.record_delivery(&success.key, success.version, DeliveryResult::Delivered, 1),
            DeliveryRecord::Delivered
        );
        assert!(outbox.due(2, 8).is_empty());
        // Replays after delivery stay duplicates; stale results are ignored.
        assert_eq!(outbox.enqueue(success.clone()), EnqueueOutcome::Duplicate);
        assert_eq!(
            outbox.record_delivery(&pending.key, pending.version, DeliveryResult::Delivered, 3),
            DeliveryRecord::Superseded
        );
        // Same version with different content is refused as stale.
        let mut conflicting = success.clone();
        conflicting.state = CommitState::Failure;
        assert_eq!(outbox.enqueue(conflicting), EnqueueOutcome::Stale);
    }

    #[test]
    fn force_push_supersedes_old_revision_and_active_candidate_converges() {
        let old = [candidate(
            ForgeKind::Gitea,
            SHA_A,
            ProjectedRevisionKind::PullRequestHead { number: 3 },
            1,
        )];
        let new = [candidate(
            ForgeKind::Gitea,
            SHA_B,
            ProjectedRevisionKind::PullRequestHead { number: 3 },
            2,
        )];
        let old_binding = bind(
            &hint(ForgeKind::Gitea, SHA_A, "refs/pull/3/head", Some(3)),
            &old,
        );
        let new_binding = bind(
            &hint(ForgeKind::Gitea, SHA_B, "refs/pull/3/head", Some(3)),
            &new,
        );
        let mut outbox = outbox();
        let old_pending = update(&old_binding, AGGREGATE_CONTEXT, 1, CommitState::Pending);
        assert_eq!(
            outbox.enqueue(old_pending.clone()),
            EnqueueOutcome::Accepted
        );
        // Force push: the new head drops the undelivered old entry.
        assert_eq!(
            outbox.advance_lane(
                ForgeKind::Gitea,
                &repo(),
                Lane::PullRequest(3),
                &sha(SHA_B),
                2
            ),
            LaneAdvance::Advanced { dropped: 1 }
        );
        assert!(outbox.entry(&old_pending.key).is_none());
        // A late result for the old revision is superseded and never published.
        let old_done = update(&old_binding, AGGREGATE_CONTEXT, 5, CommitState::Success);
        assert_eq!(outbox.enqueue(old_done), EnqueueOutcome::Superseded);
        assert_eq!(
            outbox.advance_lane(
                ForgeKind::Gitea,
                &repo(),
                Lane::PullRequest(3),
                &sha(SHA_A),
                2
            ),
            LaneAdvance::Stale
        );
        let new_done = update(&new_binding, AGGREGATE_CONTEXT, 1, CommitState::Success);
        assert_eq!(outbox.enqueue(new_done.clone()), EnqueueOutcome::Accepted);
        let due = outbox.due(0, 8);
        assert_eq!(due.len(), 1);
        assert_eq!(
            due.first().map(|request| &request.key.revision_sha),
            Some(&sha(SHA_B))
        );
        assert_eq!(
            outbox.lane_head(ForgeKind::Gitea, &repo(), Lane::PullRequest(3)),
            Some((&sha(SHA_B), 2))
        );
    }

    #[test]
    fn rate_limits_back_off_forge_wide_coalesce_and_bound_retries() {
        let admitted = [candidate(
            ForgeKind::GitHub,
            SHA_A,
            ProjectedRevisionKind::DefaultBranch,
            1,
        )];
        let binding = bind(
            &hint(ForgeKind::GitHub, SHA_A, "refs/heads/main", None),
            &admitted,
        );
        let mut outbox = outbox();
        let first = update(&binding, AGGREGATE_CONTEXT, 1, CommitState::Pending);
        let attr = update(&binding, "kiln/ci/checks.test", 1, CommitState::Pending);
        assert_eq!(outbox.enqueue(first.clone()), EnqueueOutcome::Accepted);
        assert_eq!(outbox.enqueue(attr.clone()), EnqueueOutcome::Accepted);
        assert_eq!(
            outbox.record_delivery(
                &first.key,
                first.version,
                classify_http_status(429, Some(500)),
                1_000
            ),
            DeliveryRecord::Retrying {
                next_attempt_at_ms: 1_500
            }
        );
        // The 429 pauses the whole forge, including the other entry.
        assert!(outbox.due(1_200, 8).is_empty());
        assert_eq!(
            outbox.rate_limited_until(ForgeKind::GitHub, 1_200),
            Some(1_500)
        );
        // Newer versions coalesce during the window without resetting backoff.
        let second = update(&binding, AGGREGATE_CONTEXT, 2, CommitState::Pending);
        let third = update(&binding, AGGREGATE_CONTEXT, 3, CommitState::Success);
        assert!(matches!(
            outbox.enqueue(second),
            EnqueueOutcome::Coalesced { .. }
        ));
        assert!(matches!(
            outbox.enqueue(third.clone()),
            EnqueueOutcome::Coalesced { .. }
        ));
        assert_eq!(
            outbox.entry(&third.key).map(|entry| entry.attempts),
            Some(1)
        );
        let due = outbox.due(1_500, 8);
        assert_eq!(due.len(), 2);
        let aggregate = due
            .iter()
            .find(|request| request.key.context.kind() == ContextKind::Aggregate);
        assert_eq!(
            aggregate.map(|request| request.version),
            Some(third.version)
        );
        assert_eq!(
            due.iter()
                .find(|request| request.key.context.kind() == ContextKind::Attribute)
                .map(|request| request.channel),
            Some(DeliveryChannel::CheckRun)
        );
        // 5xx retries are bounded; the budget exhausts into Abandoned.
        assert!(matches!(
            outbox.record_delivery(
                &attr.key,
                attr.version,
                classify_http_status(502, None),
                1_500
            ),
            DeliveryRecord::Retrying { .. }
        ));
        assert!(matches!(
            outbox.record_delivery(
                &attr.key,
                attr.version,
                classify_http_status(503, None),
                1_700
            ),
            DeliveryRecord::Retrying { .. }
        ));
        assert_eq!(
            outbox.record_delivery(
                &attr.key,
                attr.version,
                classify_http_status(500, None),
                2_200
            ),
            DeliveryRecord::Abandoned
        );
        // Permanent 4xx abandons immediately; a newer version reopens it.
        assert_eq!(
            outbox.record_delivery(
                &third.key,
                third.version,
                classify_http_status(422, None),
                1_600
            ),
            DeliveryRecord::Abandoned
        );
        let fourth = update(&binding, AGGREGATE_CONTEXT, 4, CommitState::Success);
        assert_eq!(outbox.enqueue(fourth), EnqueueOutcome::Accepted);
        assert_eq!(
            classify_http_status(403, Some(10)),
            DeliveryResult::RateLimited {
                retry_after_ms: Some(10)
            }
        );
        assert_eq!(
            classify_http_status(403, None),
            DeliveryResult::Rejected { status: 403 }
        );
        assert_eq!(classify_http_status(201, None), DeliveryResult::Delivered);
        assert_eq!(
            classify_http_status(408, None),
            DeliveryResult::ServerError { status: 408 }
        );
    }

    #[test]
    fn retry_delays_are_exponential_bounded_and_limits_validated() {
        let policy = RetryPolicy {
            base_delay_ms: 100,
            max_delay_ms: 1_000,
            max_attempts: 3,
        };
        assert_eq!(policy.delay_ms(1, None), 100);
        assert_eq!(policy.delay_ms(2, None), 200);
        assert_eq!(policy.delay_ms(4, None), 800);
        assert_eq!(policy.delay_ms(60, None), 1_000);
        assert_eq!(policy.delay_ms(1, Some(u64::MAX)), 1_000);
        for invalid in [
            OutboxLimits {
                max_entries: 0,
                retry: policy,
            },
            OutboxLimits {
                max_entries: MAX_OUTBOX_ENTRIES + 1,
                retry: policy,
            },
            OutboxLimits {
                max_entries: 1,
                retry: RetryPolicy {
                    base_delay_ms: 0,
                    ..policy
                },
            },
            OutboxLimits {
                max_entries: 1,
                retry: RetryPolicy {
                    max_delay_ms: 50,
                    ..policy
                },
            },
            OutboxLimits {
                max_entries: 1,
                retry: RetryPolicy {
                    max_attempts: 0,
                    ..policy
                },
            },
        ] {
            assert_eq!(
                StatusOutbox::new(invalid).err(),
                Some(ProjectionError::InvalidLimits)
            );
        }
        assert!(StatusOutbox::new(OutboxLimits::reviewed()).is_ok());
    }

    #[test]
    fn outbox_is_bounded_evicts_only_delivered_and_round_trips_snapshots() {
        let admitted = [candidate(
            ForgeKind::GitHub,
            SHA_A,
            ProjectedRevisionKind::DefaultBranch,
            1,
        )];
        let binding = bind(
            &hint(ForgeKind::GitHub, SHA_A, "refs/heads/main", None),
            &admitted,
        );
        let mut outbox = outbox();
        let updates: Vec<StatusUpdate> = (0..4)
            .map(|index| {
                update(
                    &binding,
                    &format!("kiln/ci/a{index}"),
                    1,
                    CommitState::Pending,
                )
            })
            .collect();
        for item in &updates {
            assert_eq!(outbox.enqueue(item.clone()), EnqueueOutcome::Accepted);
        }
        let extra = update(&binding, "kiln/ci/extra", 1, CommitState::Pending);
        assert_eq!(outbox.enqueue(extra.clone()), EnqueueOutcome::Full);
        let first = updates.first().unwrap_or_else(|| unreachable!());
        assert_eq!(
            outbox.record_delivery(&first.key, first.version, DeliveryResult::Delivered, 0),
            DeliveryRecord::Delivered
        );
        assert_eq!(outbox.enqueue(extra.clone()), EnqueueOutcome::Accepted);
        assert_eq!(outbox.len(), 4);
        assert!(outbox.entry(&first.key).is_none());

        let snapshot = outbox.snapshot();
        let restored = StatusOutbox::restore(snapshot.clone(), outbox.limits())
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(restored, outbox);
        let mut foreign = snapshot.clone();
        foreign.schema = "other".to_owned();
        assert_eq!(
            StatusOutbox::restore(foreign, outbox.limits()).err(),
            Some(ProjectionError::InvalidSnapshot)
        );
        let mut orphan = snapshot.clone();
        orphan.lanes.clear();
        assert!(StatusOutbox::restore(orphan, outbox.limits()).is_err());
        let mut doubled = snapshot;
        if let Some(entry) = doubled.entries.first().cloned() {
            doubled.entries.push(entry);
        }
        assert!(StatusOutbox::restore(doubled, outbox.limits()).is_err());
        assert_ne!(first.key.identity(), extra.key.identity());
        assert_eq!(first.key.identity().len(), 64);
    }

    #[test]
    fn matrix_pages_are_bounded_ordered_and_summarize_the_whole_matrix() {
        use AttributeStatus::*;
        let matrix = rows(&[
            ("d", Failed),
            ("a", Succeeded),
            ("c", Running),
            ("b", Succeeded),
            ("e", Succeeded),
        ]);
        let request =
            MatrixPageRequest::new(Some(2), None, None).unwrap_or_else(|_| unreachable!());
        let first = paginate_matrix(&matrix, &request, false);
        assert_eq!(
            first
                .rows
                .iter()
                .map(|row| row.attribute.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert_eq!(first.next_cursor.as_deref(), Some("b"));
        assert_eq!(first.total_rows, 5);
        assert_eq!(first.summary.failed, 1);
        assert_eq!(first.aggregate, CommitState::Failure);
        let second_request = MatrixPageRequest::new(Some(2), first.next_cursor.as_deref(), None)
            .unwrap_or_else(|_| unreachable!());
        let second = paginate_matrix(&matrix, &second_request, false);
        assert_eq!(second.next_cursor.as_deref(), Some("d"));
        let last_request =
            MatrixPageRequest::new(Some(2), Some("d"), None).unwrap_or_else(|_| unreachable!());
        let last = paginate_matrix(&matrix, &last_request, false);
        assert_eq!(last.rows.len(), 1);
        assert_eq!(last.next_cursor, None);
        let failed =
            MatrixPageRequest::new(None, None, Some(Failed)).unwrap_or_else(|_| unreachable!());
        let filtered = paginate_matrix(&matrix, &failed, true);
        assert_eq!(filtered.matched_rows, 1);
        assert_eq!(filtered.limit, DEFAULT_MATRIX_PAGE_SIZE);
        for bad in [Some(0), Some(MAX_MATRIX_PAGE_SIZE + 1)] {
            assert_eq!(
                MatrixPageRequest::new(bad, None, None),
                Err(ProjectionError::InvalidPageSize)
            );
        }
        assert_eq!(
            MatrixPageRequest::new(None, Some("bad cursor"), None),
            Err(ProjectionError::InvalidCursor)
        );
        let large: Vec<AttributeRow> = (0..2_000)
            .map(|index| AttributeRow {
                attribute: format!("attr-{index:05}"),
                status: Succeeded,
            })
            .collect();
        let max = MatrixPageRequest::new(Some(MAX_MATRIX_PAGE_SIZE), None, None)
            .unwrap_or_else(|_| unreachable!());
        let page = paginate_matrix(&large, &max, true);
        assert_eq!(page.rows.len(), MAX_MATRIX_PAGE_SIZE);
        assert_eq!(page.aggregate, CommitState::Success);
        assert_eq!(
            AttributeStatus::parse("dependency_failed"),
            Some(DependencyFailed)
        );
        assert_eq!(AttributeStatus::parse("bogus"), None);
    }

    #[test]
    fn badges_deny_private_and_unknown_repositories_without_leaking_state() {
        use RepoVisibility::*;
        let anonymous_private = decide_badge_access(Some(Private), ViewerAccess::Anonymous);
        assert_eq!(anonymous_private, BadgeAuthDecision::NotFound);
        assert_eq!(anonymous_private.http_status(), 404);
        assert_eq!(
            anonymous_private.cache_control(),
            BADGE_DENIED_CACHE_CONTROL
        );
        // Unknown and private repositories are indistinguishable.
        assert_eq!(
            decide_badge_access(None, ViewerAccess::Anonymous),
            anonymous_private
        );
        let invalid = decide_badge_access(Some(Public), ViewerAccess::InvalidCredentials);
        assert_eq!(invalid.http_status(), 401);
        assert_eq!(invalid.cache_control(), BADGE_DENIED_CACHE_CONTROL);
        let public = decide_badge_access(Some(Public), ViewerAccess::Anonymous);
        assert_eq!(public.cache_control(), BADGE_PUBLIC_CACHE_CONTROL);
        let private = decide_badge_access(Some(Private), ViewerAccess::Authorized);
        assert_eq!(private.http_status(), 200);
        assert_eq!(private.cache_control(), BADGE_PRIVATE_CACHE_CONTROL);
        assert_eq!(Public.restrict(Private), Private);
        assert_eq!(Public.restrict(Public), Public);
    }

    #[test]
    fn badge_rendering_is_deterministic_escaped_and_bounded() {
        let escaped = render_badge_svg("<script>&'\"", BadgeStatus::Failing);
        assert!(escaped.contains("&lt;script&gt;&amp;&apos;&quot;: failing"));
        assert!(!escaped.contains("<script>"));
        let long = "x".repeat(MAX_BADGE_LABEL_CHARS + 10);
        assert!(
            render_badge_svg(&long, BadgeStatus::Passing).contains(&format!(
                "<title>{}: passing</title>",
                "x".repeat(MAX_BADGE_LABEL_CHARS)
            ))
        );
        for status in [
            BadgeStatus::Passing,
            BadgeStatus::Failing,
            BadgeStatus::Pending,
            BadgeStatus::Running,
            BadgeStatus::Unknown,
        ] {
            assert_eq!(
                render_badge_svg("a/b", status),
                render_badge_svg("a/b", status)
            );
            assert!(render_badge_svg("a/b", status).contains(status.color()));
        }
        let running = summarize(&rows(&[("a", AttributeStatus::Running)]));
        assert_eq!(
            BadgeStatus::from_aggregate(CommitState::Pending, &running),
            BadgeStatus::Running
        );
        let queued = summarize(&rows(&[("a", AttributeStatus::Queued)]));
        assert_eq!(
            BadgeStatus::from_aggregate(CommitState::Pending, &queued),
            BadgeStatus::Pending
        );
        assert_eq!(
            BadgeStatus::from_aggregate(CommitState::Error, &queued),
            BadgeStatus::Failing
        );
    }
}

#[cfg(test)]
mod shadow_mode_tests {
    use alloc::string::ToString;
    use alloc::vec;

    use super::*;
    use crate::parity_cutover::{ShadowCacheAccess, ShadowEffectsPolicy};

    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn binding() -> CandidateBinding {
        let hint = SourceHint::new(
            ForgeKind::GitHub,
            "onixresearch/kiln",
            SHA,
            Some("refs/heads/main"),
            None,
            "d-1",
        )
        .unwrap_or_else(|_| unreachable!());
        let admitted = AdmittedCandidate {
            forge: ForgeKind::GitHub,
            repository: RepositoryKey::parse("onixresearch/kiln")
                .unwrap_or_else(|_| unreachable!()),
            revision: RevisionSha::parse(SHA).unwrap_or_else(|_| unreachable!()),
            candidate_id: "candidate-a".to_owned(),
            kind: ProjectedRevisionKind::DefaultBranch,
            generation: 1,
        };
        bind_hint(&hint, &[admitted]).unwrap_or_else(|_| unreachable!())
    }

    fn passing() -> Vec<AttributeRow> {
        vec![AttributeRow {
            attribute: "checks.x86_64-linux.test".to_owned(),
            status: AttributeStatus::Succeeded,
        }]
    }

    #[test]
    fn production_mode_is_the_backward_compatible_default() {
        let default = aggregate_update(&binding(), &passing(), true, 1, "run-1")
            .unwrap_or_else(|_| unreachable!());
        let explicit = aggregate_update_in_mode(
            &binding(),
            &passing(),
            true,
            1,
            "run-1",
            AggregateMode::Production,
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(default, explicit);
        assert_eq!(default.key.context.as_str(), "kiln/ci");
    }

    #[test]
    fn shadow_mode_selects_the_isolated_commit_status_context() {
        let policy = ShadowIsolationPolicy::reviewed_default();
        let update = aggregate_update_in_mode(
            &binding(),
            &passing(),
            true,
            1,
            "run-1",
            AggregateMode::Shadow(&policy),
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(update.key.context.as_str(), "kiln/ci-shadow");
        assert!(update.key.context.is_shadow());
        assert_eq!(update.state, CommitState::Success);
        // One stable commit status, never a per-attribute check run.
        assert_eq!(update.channel(), DeliveryChannel::CommitStatus);
        let production = aggregate_update(&binding(), &passing(), true, 1, "run-1")
            .unwrap_or_else(|_| unreachable!());
        assert_ne!(update.key.identity(), production.key.identity());
    }

    #[test]
    fn shadow_mode_rejects_unisolated_or_malformed_contexts() {
        let mut cases: Vec<(&str, ShadowIsolationPolicy)> = Vec::new();
        let mut collides_production = ShadowIsolationPolicy::reviewed_default();
        collides_production.shadow_context = "kiln/ci".to_owned();
        cases.push(("production collision", collides_production));
        let mut collides_legacy = ShadowIsolationPolicy::reviewed_default();
        collides_legacy.shadow_context = collides_legacy.legacy_context.clone();
        cases.push(("legacy collision", collides_legacy));
        let mut empty = ShadowIsolationPolicy::reviewed_default();
        empty.shadow_context = String::new();
        cases.push(("empty", empty));
        let mut padded = ShadowIsolationPolicy::reviewed_default();
        padded.shadow_context = " kiln/ci-shadow".to_owned();
        cases.push(("padded", padded));
        let mut renamed = ShadowIsolationPolicy::reviewed_default();
        renamed.shadow_context = "kiln/other-shadow".to_owned();
        cases.push(("non-reviewed name", renamed));
        let mut writable_cache = ShadowIsolationPolicy::reviewed_default();
        writable_cache.cache_access = ShadowCacheAccess::ReadWrite;
        cases.push(("cache write", writable_cache));
        let mut effects = ShadowIsolationPolicy::reviewed_default();
        effects.production_effects = ShadowEffectsPolicy::Enabled;
        cases.push(("production effects", effects));
        let mut overlapping_gc = ShadowIsolationPolicy::reviewed_default();
        overlapping_gc.shadow_gc_root_prefix = "/nix/var/nix/gcroots/kiln".to_string();
        cases.push(("gc overlap", overlapping_gc));
        let mut other_production = ShadowIsolationPolicy::reviewed_default();
        other_production.production_context = "kiln/prod".to_owned();
        cases.push(("non-aggregate production context", other_production));
        for (name, policy) in cases {
            let result = aggregate_update_in_mode(
                &binding(),
                &passing(),
                true,
                1,
                "run-1",
                AggregateMode::Shadow(&policy),
            );
            assert!(result.is_err(), "{name} must fail closed");
        }
        assert_eq!(
            StatusContext::shadow_aggregate(&ShadowIsolationPolicy::reviewed_default())
                .map(|context| context.as_str().to_owned()),
            Ok("kiln/ci-shadow".to_owned())
        );
    }

    #[test]
    fn shadow_context_never_aliases_the_production_aggregate() {
        let shadow = StatusContext::parse("kiln/ci-shadow").unwrap_or_else(|_| unreachable!());
        assert_ne!(shadow, StatusContext::aggregate());
        assert!(!StatusContext::aggregate().is_shadow());
    }
}
