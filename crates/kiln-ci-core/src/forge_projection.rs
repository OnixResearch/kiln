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
use alloc::format;
use alloc::string::String;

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

mod matrix_badges;
mod outbox;

pub use matrix_badges::{
    BadgeAuthDecision, BadgeStatus, MatrixPageRequest, MatrixPageResponse, RepoVisibility,
    ViewerAccess, decide_badge_access, paginate_matrix, render_badge_svg,
};
pub use outbox::{
    AggregateMode, DeliveryRecord, DeliveryRequest, DeliveryResult, EnqueueOutcome, LaneAdvance,
    LaneRecord, OUTBOX_SNAPSHOT_SCHEMA, OutboxEntry, OutboxLimits, OutboxPhase, OutboxSnapshot,
    RateLimitRecord, RetryPolicy, StatusOutbox, StatusOutboxKey, StatusUpdate, StatusVersion,
    aggregate_update, aggregate_update_in_mode, classify_http_status,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod shadow_mode_tests;
