//! Change, revision, thread, authorship and projection data model.
use super::*;

pub use kiln_ci_core::ci_facts::{CiCheck, CiFact};
/// Required CI for one affected project of the review repository, computed by
/// the shell from the monorepo affected decision for the revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CiRequirement {
    pub project: String,
    /// Current scope identity; `None` for an unscoped project.
    #[serde(default)]
    pub scope_identity: Option<String>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    Open,
    Abandoned,
    Submitted,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewerRole {
    Reviewer,
    Cc,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoteValue {
    Approve,
    NeedsRevision,
    Veto,
    Abstain,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Base,
    Revision,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
/// `base_commit` is the exact displayed comparison's old commit, even on the
/// revision side. Base-side paths are old paths (including renames/deletions).
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub revision: String,
    pub base_commit: String,
    pub file: String,
    pub side: Side,
    pub start_line: u32,
    pub end_line: u32,
}
/// Named byte bound for a declared agent harness or model.
pub const MAX_AUTHORSHIP_TEXT_BYTES: usize = 128;
/// Named bound on advisory approvals of one revision; matches the shell's
/// read-principal bound, so every reader can advise once.
pub const MAX_ADVISORY_PER_REVISION: usize = 128;

/// Self-declared authorship of one patch set. Kiln never infers or verifies it;
/// `Undeclared` is the default and older journals replay as `Undeclared`.
/// Parsing is strict: harness/model text is admitted only for `agent`.
// r[impl kiln.review.authorship]
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    try_from = "AuthorshipDocument"
)]
pub enum Authorship {
    #[default]
    Undeclared,
    Human,
    Agent {
        harness: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    Mixed,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorshipDocument {
    kind: AuthorshipClass,
    #[serde(default)]
    harness: Option<String>,
    #[serde(default)]
    model: Option<String>,
}
impl TryFrom<AuthorshipDocument> for Authorship {
    type Error = &'static str;
    fn try_from(document: AuthorshipDocument) -> Result<Self, Self::Error> {
        match (document.kind, document.harness, document.model) {
            (AuthorshipClass::Agent, Some(harness), model) => Ok(Self::Agent { harness, model }),
            (AuthorshipClass::Agent, None, _) => Err("agent authorship requires a harness"),
            (_, Some(_), _) | (_, _, Some(_)) => {
                Err("only agent authorship declares a harness or model")
            }
            (AuthorshipClass::Undeclared, None, None) => Ok(Self::Undeclared),
            (AuthorshipClass::Human, None, None) => Ok(Self::Human),
            (AuthorshipClass::Mixed, None, None) => Ok(Self::Mixed),
        }
    }
}
impl Authorship {
    #[must_use]
    pub fn is_undeclared(&self) -> bool {
        matches!(self, Self::Undeclared)
    }
    #[must_use]
    pub const fn class(&self) -> AuthorshipClass {
        match self {
            Self::Undeclared => AuthorshipClass::Undeclared,
            Self::Human => AuthorshipClass::Human,
            Self::Agent { .. } => AuthorshipClass::Agent,
            Self::Mixed => AuthorshipClass::Mixed,
        }
    }
}
/// Aggregation class of declared authorship, in fixed reporting order.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorshipClass {
    Human,
    Agent,
    Mixed,
    Undeclared,
}
impl AuthorshipClass {
    pub const ALL: [Self; 4] = [Self::Human, Self::Agent, Self::Mixed, Self::Undeclared];
}
fn authorship_text_valid(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= MAX_AUTHORSHIP_TEXT_BYTES
        && !value.chars().any(char::is_control)
}
/// Reject empty, untrimmed, control-character or over-bound harness/model text.
// r[impl kiln.review.authorship.scenario.invalid]
pub fn validate_authorship(authorship: &Authorship) -> ReviewResult<()> {
    if let Authorship::Agent { harness, model } = authorship
        && (!authorship_text_valid(harness)
            || model
                .as_deref()
                .is_some_and(|model| !authorship_text_valid(model)))
    {
        return fail(
            "invalid_authorship",
            "declared agent harness and model must be bounded non-empty trimmed text",
        );
    }
    Ok(())
}
/// Class of a change from its declared patch sets only: none declared is
/// `Undeclared`, one shared class is that class, differing classes are `Mixed`.
#[must_use]
pub fn authorship_class(change: &Change) -> AuthorshipClass {
    authorship_class_of(&change.revisions)
}
/// [`authorship_class`] over an explicit patch-set prefix, such as the patch
/// sets admitted before an observation window end.
#[must_use]
pub fn authorship_class_of(revisions: &[Revision]) -> AuthorshipClass {
    let mut declared = revisions
        .iter()
        .map(|revision| revision.authorship.class())
        .filter(|class| *class != AuthorshipClass::Undeclared);
    let Some(first) = declared.next() else {
        return AuthorshipClass::Undeclared;
    };
    if declared.all(|class| class == first) {
        first
    } else {
        AuthorshipClass::Mixed
    }
}
/// Declared agent harness/model attached to an attested submission. This is
/// operator-supplied identity metadata, not proof of execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentIdentity {
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttestedSubmission {
    pub principal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentIdentity>,
}

/// Read journals written before attestation gained structured agent metadata.
/// A bare principal string remains a valid principal-only submission.
fn deserialize_submitted_by<'de, D>(deserializer: D) -> Result<Option<AttestedSubmission>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Repr {
        Principal(String),
        Structured(AttestedSubmission),
    }
    Ok(
        Option::<Repr>::deserialize(deserializer)?.map(|repr| match repr {
            Repr::Principal(principal) => AttestedSubmission {
                principal,
                agent: None,
            },
            Repr::Structured(submission) => submission,
        }),
    )
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Revision {
    pub id: String,
    pub number: u32,
    pub commit: String,
    pub base: String,
    pub files: Vec<String>,
    pub author: String,
    pub created_ms: i64,
    /// Omitted when undeclared so pre-authorship journals keep identical bytes.
    #[serde(default, skip_serializing_if = "Authorship::is_undeclared")]
    pub authorship: Authorship,
    /// Attested agent principal and optional declared harness/model at submission.
    /// Omitted for human and unattested submissions, preserving old bytes.
    // r[impl kiln.review.agent.attestation]
    #[serde(
        default,
        deserialize_with = "deserialize_submitted_by",
        skip_serializing_if = "Option::is_none"
    )]
    pub submitted_by: Option<AttestedSubmission>,
    /// Untrusted historical pointers, never execution or merge evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_traces: Option<RevisionSessionTraces>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Vote {
    pub actor: String,
    pub revision: String,
    pub value: VoteValue,
    pub created_ms: i64,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub body: String,
    pub created_ms: i64,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub anchor: Anchor,
    pub blocking: bool,
    pub resolved: bool,
    /// Revision on which the thread was most recently resolved, for outcome
    /// observation. Omitted on old journals and while open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_revision: Option<String>,
    pub comments: Vec<Comment>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub id: String,
    pub change: String,
    pub author: String,
    pub anchor: Anchor,
    pub thread: Option<String>,
    pub body: String,
    pub blocking: bool,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReviewedFile {
    pub actor: String,
    pub revision: String,
    pub file: String,
}
/// Private, principal-owned viewed preference for one normalized hunk of an
/// exact revision. The shell computes `hunk_digest` (BLAKE3 over path, removed
/// and added lines, no line numbers); it never counts as approval.
// r[impl kiln.review.hunks]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewedHunk {
    pub actor: String,
    pub revision: String,
    pub file: String,
    pub hunk_digest: String,
}
/// Trusted shell fact: one normalized hunk of a revision's exact base comparison.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HunkFact {
    pub file: String,
    pub digest: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub change: String,
    pub revision: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub revision: String,
    pub commit: String,
    pub target_ref: String,
    pub target: String,
    pub dependencies: Vec<Dependency>,
    pub policy_id: String,
    pub target_is_ancestor: bool,
    pub ci_run: Option<String>,
    pub prepared_by: String,
    /// Provider-admitted ancestry proof for an exact queued integration candidate.
    #[serde(default)]
    pub integration: Option<IntegrationFact>,
}
/// Durable pure receipt of exact authorized state; provider-effect receipts stay
/// in the shell. The candidate is moved here on successful read-back admission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubmitOutcome {
    pub candidate: Candidate,
    pub result_commit: String,
    pub submitted_by: String,
    /// Declared agent identity of the submitting principal, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentIdentity>,
    pub submitted_ms: i64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceKind {
    Rebase,
    Revert,
    CherryPick,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MaintenanceOutcome {
    pub operation_id: String,
    pub kind: MaintenanceKind,
    pub source_revision: String,
    pub result_change: String,
    pub result_revision: String,
    pub result_commit: String,
    pub actor: String,
    pub created_ms: i64,
}
/// Non-binding "looks good to me" bound to one exact revision. Kept apart from
/// `Change.votes` so no vote admission or checklist filter can ever count it.
// r[impl kiln.review.advisory]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdvisoryApproval {
    pub actor: String,
    pub revision: String,
    pub created_ms: i64,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub id: String,
    pub project: String,
    pub repository: String,
    pub target_ref: String,
    pub owner: String,
    pub title: String,
    pub description: String,
    pub state: ChangeStatus,
    pub wip: bool,
    pub revisions: Vec<Revision>,
    pub reviewers: BTreeMap<String, ReviewerRole>,
    pub votes: Vec<Vote>,
    pub threads: Vec<Thread>,
    pub reviewed: Vec<ReviewedFile>,
    /// Omitted when empty so documents written before hunk markers keep identical bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewed_hunks: Vec<ReviewedHunk>,
    /// Each principal's latest revision with a positive viewed mark (private).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub last_viewed: BTreeMap<String, String>,
    pub attention: BTreeSet<String>,
    pub dependencies: Vec<Dependency>,
    pub candidate: Option<Candidate>,
    pub submission: Option<SubmitOutcome>,
    pub maintenance: Vec<MaintenanceOutcome>,
    /// Advisory approvals, current and historical; omitted when empty so
    /// documents written before advisory approvals keep identical bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advisory: Vec<AdvisoryApproval>,
}
impl Change {
    pub fn current(&self) -> ReviewResult<&Revision> {
        self.revisions.last().ok_or_else(|| ReviewError {
            code: "invalid_history".into(),
            message: "change has no immutable revision".into(),
        })
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    All,
    AwaitingReview,
    OwnedNeedsRevision,
    Unresolved,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchQuery {
    pub kind: SearchKind,
    pub text: String,
    pub status: Option<ChangeStatus>,
    /// `Some(true)`: at least one current-revision advisory approval;
    /// `Some(false)`: none. Omitted when unset so saved views keep their bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisory: Option<bool>,
    /// `Some(true)`: current revision carries attested agent submission identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<bool>,
    /// Exact declared harness on the current revision's attested agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_harness: Option<String>,
    /// Exact declared model on the current revision's attested agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_model: Option<String>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedQuery {
    pub id: String,
    pub name: String,
    pub query: SearchQuery,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub change: String,
    pub revision: String,
    pub actor: String,
    pub kind: String,
    pub created_ms: i64,
    pub read: bool,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReviewState {
    pub changes: BTreeMap<String, Change>,
    pub(super) drafts: BTreeMap<String, Vec<Draft>>,
    pub(super) saved_queries: BTreeMap<String, Vec<SavedQuery>>,
    pub(super) inbox: BTreeMap<String, Vec<Notification>>,
    pub(super) used_ids: BTreeSet<String>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Projection<'a> {
    pub drafts: &'a [Draft],
    pub saved_queries: &'a [SavedQuery],
    pub inbox: &'a [Notification],
}
/// How declared agent principals' approvals count for policy gates.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentVotes {
    /// Counted and displayed, but never satisfies approval or ownership items.
    #[default]
    Advisory,
    /// Explicit policy opt-in: agent approvals count like human approvals.
    Binding,
}
impl AgentVotes {
    pub(super) fn is_advisory(&self) -> bool {
        *self == Self::Advisory
    }
}
/// No default policy: missing policy blocks submission. All identities are explicit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckRequirement {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}
