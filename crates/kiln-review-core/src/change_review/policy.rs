//! Policy, ownership, facts and checklist data model.
use super::*;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub id: String,
    pub eligible_reviewers: BTreeSet<String>,
    pub submitters: BTreeSet<String>,
    pub minimum_approvals: u32,
    pub require_ci: bool,
    #[serde(default)]
    pub ownership: OwnershipPolicy,
    /// Required checks that may be absent when every exactly known changed
    /// file lies in the declared paths (a pipeline filtered by `paths`).
    /// Without a rule a filtered required check leaves CI unmet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub optional_ci: Vec<OptionalCi>,
    /// Whether declared agent approvals can satisfy approval and ownership
    /// items. Defaults to advisory; absence serializes unchanged.
    #[serde(default, skip_serializing_if = "AgentVotes::is_advisory")]
    pub agent_votes: AgentVotes,
    /// Typed checks required on this review project's selected exact CI run.
    /// Other affected projects retain ordinary CI gates but cannot lend checks.
    /// Omitted preserves old bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_checks: Vec<CheckRequirement>,
}

/// All matching rules apply cumulatively; each needs one expanded owner approval
/// unless its exact change class explicitly selects evidence-only approval.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipPolicy {
    pub teams: BTreeMap<String, BTreeSet<String>>,
    pub rules: Vec<OwnershipRule>,
    /// Policy-wide change classes in precedence order; unmatched changes are
    /// the reserved `logic` class.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<ChangeClass>,
    /// Explicit interface dependents by source project. Missing entries fall
    /// back to every other affected project; an empty set declares none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependents: BTreeMap<String, BTreeSet<String>>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeClass {
    pub id: String,
    /// Every changed path must match at least one pattern for the class to apply.
    pub paths: Vec<String>,
}
/// Named bounds for policy-declared change classes.
pub const MAX_CHANGE_CLASSES: usize = 8;
pub const MAX_CHANGE_CLASS_PATTERNS: usize = 16;
pub const MAX_INTERFACE_DEPENDENTS: usize = 64;
/// How a matching ownership rule treats the change's class.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipApprovalMode {
    OwnerApproval,
    EvidenceOnly,
}
/// Bounded named evidence a matching ownership rule requires in addition to
/// its owner approval. Evidence is collected by the shell, never asserted by
/// a request body.
// r[impl kiln.review.evidence.policy]
// r[impl kiln.review.evidence.policy.scenario.unknown]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipEvidenceKind {
    ProjectCi,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipEvidence {
    pub kind: OwnershipEvidenceKind,
    /// Project whose current-scope CI must satisfy this evidence.
    pub project: String,
}
/// Named bound for evidence attached to one ownership rule.
pub const MAX_OWNERSHIP_EVIDENCE: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnershipRule {
    pub id: String,
    /// Root-relative case-sensitive patterns: component `*`, `?`, standalone `**`.
    pub paths: Vec<String>,
    pub owners: BTreeSet<String>,
    pub teams: BTreeSet<String>,
    /// Exact target refs; empty means every target.
    pub target_refs: BTreeSet<String>,
    /// Monorepo project this rule owns; enables interface dependency checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Interface globs, each also present in `paths`. An interface change
    /// requires dependent-project CI and owner acknowledgement.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interface: Vec<String>,
    /// Additional exact-revision evidence this matching rule requires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_evidence: Vec<OwnershipEvidence>,
    /// Per-class approval mode; absence means owner approval.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub approval: BTreeMap<String, OwnershipApprovalMode>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangedFile {
    pub path: String,
    /// Renames retain the old path; deletions retain their path in `path`.
    pub old_path: Option<String>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangedFiles {
    pub files: Vec<ChangedFile>,
    pub complete: bool,
}
/// Trusted provider observation, never accepted from request-body assertions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationFact {
    pub source_commit: String,
    pub target_commit: String,
    pub candidate_commit: String,
    pub target_is_ancestor: bool,
    pub source_is_ancestor: bool,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SourceFact {
    pub project: String,
    pub repository: String,
    pub target_ref: String,
    pub commit: String,
    pub base: String,
    pub current_target: String,
    pub immutable: bool,
    pub target_contains_commit: bool,
    /// Provider proof bound to `commit` and `current_target`, not a UI assertion.
    pub target_is_ancestor: bool,
    /// Exact dependency commits observed reachable from the candidate target.
    pub target_ancestors: BTreeSet<String>,
    #[serde(default)]
    pub changed_files: Option<ChangedFiles>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub now_ms: i64,
    pub event_id: String,
    pub policy: Option<Policy>,
    pub source: Option<SourceFact>,
    pub ci: Vec<CiFact>,
    pub anchors: Vec<Anchor>,
    #[serde(default)]
    pub integration: Option<IntegrationFact>,
    /// Monorepo required CI: every affected project of the review repository
    /// with its current scope identity. `None` requires the change's own
    /// project; an empty list means every project was skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_required: Option<Vec<CiRequirement>>,
    /// Every normalized hunk of the current (or uploaded) revision's exact base
    /// comparison. `None` means the shell did not observe them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunks: Option<Vec<HunkFact>>,
    /// Declared agent principals; trusted shell facts, never request assertions.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub agents: BTreeSet<String>,
    /// Declared harness/model metadata for agent principals.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_identities: BTreeMap<String, AgentIdentity>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChecklistItem {
    pub key: String,
    pub satisfied: bool,
    pub detail: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AdvisoryItem {
    pub key: String,
    pub detail: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Checklist {
    pub ready: bool,
    pub items: Vec<ChecklistItem>,
    pub ci_run: Option<String>,
    /// Non-binding agent objections retained for display; never part of `items`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advisory: Vec<AdvisoryItem>,
}
