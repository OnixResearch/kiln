#![no_std]
//! Versioned implementation-work admission.
//!
//! This is the Kiln-side boundary between logged intent and a future coded
//! attempt. It admits and ranks work; it never claims, executes, verifies,
//! publishes or completes it. Source adapters provide exact source versions and
//! explicit acceptance obligations; free-form issue text is never interpreted
//! as execution permission.
//!
//! Identities are BLAKE3 over a canonical field encoding, and selection is a
//! pure deterministic function of the admitted ledger, so replay produces the
//! same work versions and ordering.

extern crate alloc;

pub mod attempt;
pub mod attempt_report;
pub mod authority;
pub mod campaign;
pub mod candidate;
pub mod continuation;
pub mod dispatch;
pub mod fanout;
pub mod grant;
pub mod metrics;
pub mod native_git;
pub mod plan_review;
pub mod proof_evidence;
pub mod publication;
pub mod selected_work;
pub mod stack;
pub mod swarm;
pub mod verification;

#[doc(hidden)]
pub mod fleet_claim_types;
#[doc(hidden)]
pub mod fleet_move;
#[doc(hidden)]
pub mod fleet_scope;
#[doc(hidden)]
pub mod host_owner;

#[cfg(test)]
#[path = "host_owner_tests.rs"]
mod host_owner_tests;

pub(crate) use kiln_ci_core::{inventory, operations, paths, source};

#[doc(hidden)]
pub use kiln_types as types;

pub use attempt::*;
pub use attempt_report::*;
pub use candidate::*;
pub use dispatch::*;
pub use fanout::*;
pub use metrics::*;
pub use native_git::*;
pub use plan_review::*;
pub use proof_evidence::*;
pub use publication::*;
pub use stack::*;
pub use verification::*;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::types::{ContentId, CoreResult, Diagnostic, ExternalRef};

pub const IMPLEMENTATION_WORK_SCHEMA: &str = "kiln.implementation-work.v1";
pub const MAX_TITLE_BYTES: usize = 512;
pub const MAX_OUTCOME_BYTES: usize = 8192;
pub const MAX_OBLIGATION_BYTES: usize = 4096;
pub const MAX_ACCEPTANCE: usize = 64;
pub const MAX_DEPENDENCIES: usize = 64;
pub const MAX_PATHS: usize = 64;
pub const MAX_EFFECTS: usize = 16;
pub const MAX_ALIASES: usize = 16;
pub const MAX_ACTOR_BYTES: usize = 128;
pub const MAX_REPOSITORY_BYTES: usize = 256;
pub const MAX_PATH_BYTES: usize = 512;
pub const MAX_MINUTES_PER_ATTEMPT: u32 = 1_440;
pub const MAX_ATTEMPTS_BOUND: u8 = 10;

/// Where one exact work unit was observed.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkSourceKind {
    #[serde(rename = "github_issue", alias = "git_hub_issue")]
    GitHubIssue,
    #[serde(rename = "linear_issue")]
    LinearIssue,
    CairnTask,
    CairnArtifact,
}

impl WorkSourceKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitHubIssue => "github_issue",
            Self::LinearIssue => "linear_issue",
            Self::CairnTask => "cairn_task",
            Self::CairnArtifact => "cairn_artifact",
        }
    }
}

/// One exact source observation. `version` is BLAKE3 over the source bytes the
/// adapter admitted; it is not a forge revision or lifecycle authority.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub kind: WorkSourceKind,
    pub source: ExternalRef,
    pub native_id: String,
    pub version: ContentId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceObligation {
    pub id: String,
    pub statement: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkBudget {
    /// Maximum implementation attempts a consumer may authorize.
    pub attempts: u8,
    /// Maximum wall-clock minutes per attempt.
    pub minutes_per_attempt: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalPolicy {
    /// A candidate must produce one verified pull request.
    VerifiedPullRequest,
    /// An independently verified already-satisfied result is also terminal.
    VerifiedOrAlreadySatisfied,
    /// Work completion requires exact independently observed integration.
    VerifiedIntegrated,
}

impl TerminalPolicy {
    const fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedPullRequest => "verified_pull_request",
            Self::VerifiedOrAlreadySatisfied => "verified_or_already_satisfied",
            Self::VerifiedIntegrated => "verified_integrated",
        }
    }
}

/// Explicit issue-to-task mapping. A linked issue and its task-level units
/// resolve to one canonical key; unrelated work never merges by title.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceMapping {
    pub issue: SourceRef,
    pub tasks: Vec<SourceRef>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplementationWork {
    pub schema: String,
    /// Monotonic source sequence supplied by the adapter. A lower sequence is
    /// stale; an equal sequence with different content is ambiguous.
    pub revision: u64,
    pub actor: String,
    pub repository: String,
    pub project: String,
    /// Exact resolved target/base revision frozen into an attempt, when the
    /// producer has resolved one. Absence is explicit, not an inferred branch.
    // r[impl kiln.implementation.base]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<ExternalRef>,
    pub title: String,
    pub requested_outcome: String,
    pub acceptance: Vec<AcceptanceObligation>,
    /// Canonical identities of prerequisite work units.
    pub dependencies: Vec<ContentId>,
    /// Repository-relative permitted path globs.
    pub permitted_paths: Vec<String>,
    /// Reviewed effect classes this work may request.
    pub permitted_effects: BTreeSet<String>,
    pub verification_profile: ContentId,
    pub budget: WorkBudget,
    pub terminal_policy: TerminalPolicy,
    pub priority: u8,
    pub aliases: Vec<SourceRef>,
}

impl ImplementationWork {
    /// Canonical work identity over every admitted field except the revision.
    // r[impl kiln.implementation.contract]
    pub fn identity(&self) -> CoreResult<ContentId> {
        let mut bytes = Vec::new();
        push_str(&mut bytes, IMPLEMENTATION_WORK_SCHEMA)?;
        push_str(&mut bytes, &self.repository)?;
        push_str(&mut bytes, &self.project)?;
        if let Some(base) = &self.base {
            bytes.push(1);
            push_str(&mut bytes, base.provider_namespace.as_str())?;
            push_str(&mut bytes, base.native_kind.as_str())?;
            push_str(&mut bytes, base.native_id.as_str())?;
        } else {
            bytes.push(0);
        }
        push_str(&mut bytes, &self.title)?;
        push_str(&mut bytes, &self.requested_outcome)?;
        let mut acceptance: Vec<&AcceptanceObligation> = self.acceptance.iter().collect();
        acceptance.sort_by(|left, right| left.id.cmp(&right.id));
        for obligation in acceptance {
            push_str(&mut bytes, &obligation.id)?;
            push_str(&mut bytes, &obligation.statement)?;
        }
        let mut dependencies: Vec<&str> = self.dependencies.iter().map(ContentId::as_str).collect();
        dependencies.sort_unstable();
        for dependency in dependencies {
            push_str(&mut bytes, dependency)?;
        }
        let mut paths: Vec<&str> = self.permitted_paths.iter().map(String::as_str).collect();
        paths.sort_unstable();
        for path in paths {
            push_str(&mut bytes, path)?;
        }
        for effect in &self.permitted_effects {
            push_str(&mut bytes, effect)?;
        }
        push_str(&mut bytes, self.verification_profile.as_str())?;
        bytes.push(self.budget.attempts);
        bytes.extend_from_slice(&self.budget.minutes_per_attempt.to_be_bytes());
        push_str(&mut bytes, self.terminal_policy.as_str())?;
        bytes.push(self.priority);
        let mut aliases: Vec<&SourceRef> = self.aliases.iter().collect();
        aliases.sort();
        for alias in aliases {
            push_str(&mut bytes, alias.kind.as_str())?;
            push_str(&mut bytes, alias.source.provider_namespace.as_str())?;
            push_str(&mut bytes, alias.source.native_kind.as_str())?;
            push_str(&mut bytes, alias.source.native_id.as_str())?;
            push_str(&mut bytes, &alias.native_id)?;
            push_str(&mut bytes, alias.version.as_str())?;
        }
        content_identity(&bytes)
    }

    /// Canonical key over the exact source alias set only. Versions of the same
    /// aliases share one key and are ordered by `revision`.
    pub fn canonical_key(&self) -> CoreResult<ContentId> {
        let mut aliases: Vec<&SourceRef> = self.aliases.iter().collect();
        aliases.sort();
        let mut bytes = Vec::new();
        push_str(&mut bytes, IMPLEMENTATION_WORK_SCHEMA)?;
        for alias in aliases {
            push_str(&mut bytes, alias.kind.as_str())?;
            push_str(&mut bytes, alias.source.provider_namespace.as_str())?;
            push_str(&mut bytes, alias.source.native_kind.as_str())?;
            push_str(&mut bytes, alias.source.native_id.as_str())?;
            push_str(&mut bytes, &alias.native_id)?;
        }
        content_identity(&bytes)
    }
}

/// Configured admission boundary. A work unit must name an enrolled repository
/// and actor; enrollment never infers permission from issue text.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub repositories: BTreeSet<String>,
    pub actors: BTreeSet<String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlockReason {
    MissingDependency {
        identity: ContentId,
    },
    NoAcceptanceObligations,
    DependencyCycle,
    /// An opt-in plan-review policy selects this work, and its exact version
    /// has no accepted latest plan.
    PlanNotAccepted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Eligibility {
    Ready,
    Blocked { reasons: Vec<BlockReason> },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub enum AdmissionDecision {
    Admitted {
        identity: ContentId,
        eligibility: Eligibility,
    },
    Duplicate {
        identity: ContentId,
    },
    Superseded {
        previous: ContentId,
        identity: ContentId,
    },
    /// Delivery is older than the retained version; nothing changed.
    Stale {
        current: ContentId,
    },
}

/// The exact admitted state. `current` holds one version per canonical key;
/// superseded versions remain in history for audit and replay.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkLedger {
    current: BTreeMap<String, ImplementationWork>,
    superseded: Vec<ImplementationWork>,
    /// Opt-in plan review (#93). Absent, eligibility and the stored form are
    /// unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan_review: Option<PlanReviewPolicy>,
    /// Plan review threads by exact work identity.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    plan_threads: BTreeMap<String, PlanThread>,
}

impl WorkLedger {
    pub fn current(&self) -> impl Iterator<Item = &ImplementationWork> {
        self.current.values()
    }

    #[must_use]
    pub fn superseded(&self) -> &[ImplementationWork] {
        &self.superseded
    }

    pub fn get(&self, canonical_key: &ContentId) -> Option<&ImplementationWork> {
        self.current.get(canonical_key.as_str())
    }

    /// Find the active current work entry matching `work_id` (`work.identity()`).
    #[must_use]
    pub fn find_current_by_identity(&self, work_id: &ContentId) -> Option<&ImplementationWork> {
        self.current
            .values()
            .find(|work| work.identity().ok().as_ref() == Some(work_id))
    }

    /// Admit one source observation.
    ///
    /// Duplicate and out-of-order observations never dispatch: they either
    /// return the retained identity, are marked stale, or refuse ambiguity.
    // r[impl kiln.implementation.replay] r[impl kiln.implementation.eligibility]
    pub fn admit(
        &mut self,
        work: &ImplementationWork,
        mapping: Option<&SourceMapping>,
        enrollment: &Enrollment,
    ) -> CoreResult<AdmissionDecision> {
        validate_work(work, mapping, enrollment)?;
        let identity = work.identity()?;
        let key = work.canonical_key()?;
        let key_text = key.as_str().to_string();
        let eligibility = self.eligibility(work, &identity)?;
        let Some(existing) = self.current.get(&key_text) else {
            self.current.insert(key_text, work.clone());
            return Ok(AdmissionDecision::Admitted {
                identity,
                eligibility,
            });
        };
        let existing_identity = existing.identity()?;
        match work.revision.cmp(&existing.revision) {
            core::cmp::Ordering::Less => Ok(AdmissionDecision::Stale {
                current: existing_identity,
            }),
            core::cmp::Ordering::Equal => {
                if existing_identity == identity {
                    Ok(AdmissionDecision::Duplicate { identity })
                } else {
                    Err(Diagnostic::new(
                        "implementation_revision_ambiguous",
                        "work.revision",
                        "one source sequence produced two different work versions",
                    ))
                }
            }
            core::cmp::Ordering::Greater => {
                if existing_identity == identity {
                    return Ok(AdmissionDecision::Duplicate { identity });
                }
                let previous = self.current.insert(key_text, work.clone()).ok_or_else(|| {
                    Diagnostic::new(
                        "implementation_ledger",
                        "work.ledger",
                        "admitted work disappeared from the ledger",
                    )
                })?;
                self.superseded.push(previous);
                Ok(AdmissionDecision::Superseded {
                    previous: existing_identity,
                    identity,
                })
            }
        }
    }

    /// Retire current `cairn_task`-only work items for `repository` whose
    /// canonical keys are absent from `active_keys`.
    ///
    /// Non-Cairn work (including `github_issue`, `cairn_artifact`, or mapped
    /// multi-source items) and work belonging to other repositories are never
    /// modified. Retired items whose exact `(identity, revision)` is referenced
    /// in `referenced_work` are preserved in `superseded` (once) so attempt
    /// lookups still resolve; unreferenced items are dropped cleanly. Returns
    /// the canonical keys of all retired items.
    pub fn retire_missing_cairn_work(
        &mut self,
        repository: &str,
        active_keys: &BTreeSet<String>,
        referenced_work: &BTreeSet<(ContentId, u64)>,
    ) -> Vec<ContentId> {
        let stale_keys: Vec<String> = self
            .current
            .iter()
            .filter(|(key, work)| {
                work.repository.eq_ignore_ascii_case(repository)
                    && !work.aliases.is_empty()
                    && work
                        .aliases
                        .iter()
                        .all(|alias| alias.kind == WorkSourceKind::CairnTask)
                    && !active_keys.contains(key.as_str())
            })
            .map(|(key, _)| key.clone())
            .collect();
        let mut retired = Vec::with_capacity(stale_keys.len());
        for key_text in stale_keys {
            let Some(work) = self.current.remove(&key_text) else {
                continue;
            };
            if let Ok(canonical_key) = work
                .canonical_key()
                .or_else(|_| ContentId::from_blake3_hex(key_text))
            {
                retired.push(canonical_key);
            }
            if let Ok(identity) = work.identity()
                && referenced_work.contains(&(identity.clone(), work.revision))
            {
                let already_retained = self.superseded.iter().any(|existing| {
                    existing.revision == work.revision
                        && existing.identity().is_ok_and(|id| id == identity)
                });
                if !already_retained {
                    self.superseded.push(work);
                }
            }
        }
        retired
    }

    /// Retire one active work entry matching `work_id` (`work.identity()`) from
    /// `current`, preserving its exact `(identity, revision)` in `superseded`
    /// when referenced by a retained attempt. Returns `None` if `work_id` is
    /// not active in `current`.
    pub fn retire_work(
        &mut self,
        work_id: &ContentId,
        referenced_work: &BTreeSet<(ContentId, u64)>,
    ) -> Option<ImplementationWork> {
        let key_text = self.current.iter().find_map(|(key, work)| {
            (work.identity().ok().as_ref() == Some(work_id)).then(|| key.clone())
        })?;
        let work = self.current.remove(&key_text)?;
        if referenced_work.contains(&(work_id.clone(), work.revision)) {
            let already_retained = self.superseded.iter().any(|existing| {
                existing.revision == work.revision
                    && existing.identity().is_ok_and(|id| &id == work_id)
            });
            if !already_retained {
                self.superseded.push(work.clone());
            }
        }
        Some(work)
    }

    /// Compact `superseded` by removing redundant entries while preserving every
    /// exact `(work_identity, work_revision)` pair in `referenced_work` (once)
    /// and at most one copy per unreferenced distinct `identity` whose identity
    /// differs from `current` for the same canonical key.
    ///
    /// Returns the number of entries removed from `superseded`.
    pub fn compact_superseded(&mut self, referenced_work: &BTreeSet<(ContentId, u64)>) -> usize {
        let before = self.superseded.len();
        let current_identities: BTreeMap<String, ContentId> = self
            .current
            .iter()
            .filter_map(|(key, work)| work.identity().ok().map(|id| (key.clone(), id)))
            .collect();
        let mut covered_identities = BTreeSet::new();
        for entry in &self.superseded {
            if let Ok(identity) = entry.identity()
                && referenced_work.contains(&(identity.clone(), entry.revision))
            {
                covered_identities.insert(identity);
            }
        }
        let mut seen_referenced = BTreeSet::new();
        let mut retained = Vec::with_capacity(before);
        for entry in core::mem::take(&mut self.superseded) {
            let Ok(identity) = entry.identity() else {
                retained.push(entry);
                continue;
            };
            let Ok(key) = entry.canonical_key() else {
                retained.push(entry);
                continue;
            };
            if referenced_work.contains(&(identity.clone(), entry.revision)) {
                if seen_referenced.insert((identity, entry.revision)) {
                    retained.push(entry);
                }
                continue;
            }
            if current_identities.get(key.as_str()) == Some(&identity) {
                continue;
            }
            if covered_identities.insert(identity) {
                retained.push(entry);
            }
        }
        self.superseded = retained;
        before.saturating_sub(self.superseded.len())
    }

    /// Ready work ordered by reviewed priority, then canonical identity.
    #[must_use]
    pub fn ranked(&self) -> Vec<RankedWork> {
        let mut ready: Vec<RankedWork> = self
            .current
            .values()
            .filter_map(|work| {
                let identity = work.identity().ok()?;
                let key = work.canonical_key().ok()?;
                matches!(self.eligibility(work, &identity).ok()?, Eligibility::Ready).then_some(
                    RankedWork {
                        identity,
                        canonical_key: key,
                        priority: work.priority,
                        terminal_policy: work.terminal_policy,
                    },
                )
            })
            .collect();
        ready.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.canonical_key.cmp(&right.canonical_key))
        });
        ready
    }

    /// Every retained work unit with its visible blocked reasons.
    pub fn eligibility_of(&self, canonical_key: &ContentId) -> Option<Eligibility> {
        let work = self.get(canonical_key)?;
        let identity = work.identity().ok()?;
        self.eligibility(work, &identity).ok()
    }

    /// Apply one plan-review command. Acceptance records a decision only; a
    /// claim still needs ready work through the existing admission path. A
    /// refused command leaves the thread unchanged.
    // r[impl kiln.implementation.plan_review]
    pub fn apply_plan_review(
        &mut self,
        command: &PlanReviewCommand,
    ) -> CoreResult<PlanReviewResult> {
        let work = match command {
            PlanReviewCommand::Configure { policy } => {
                if let Some(policy) = policy {
                    policy.validate()?;
                }
                self.plan_review = policy.clone();
                return Ok(PlanReviewResult::Configured);
            }
            PlanReviewCommand::Propose { plan } => &plan.work_identity,
            PlanReviewCommand::Annotate { work, .. }
            | PlanReviewCommand::Resolve { work, .. }
            | PlanReviewCommand::Decide { work, .. } => work,
        };
        let reviewers = self.selecting_reviewers(work)?;
        let mut thread = self
            .plan_threads
            .get(work.as_str())
            .cloned()
            .unwrap_or_default();
        let result = match command {
            PlanReviewCommand::Configure { .. } => PlanReviewResult::Configured,
            PlanReviewCommand::Propose { plan } => PlanReviewResult::Proposed {
                plan: thread.propose(work, plan)?,
            },
            PlanReviewCommand::Annotate { annotation, .. } => {
                thread.annotate(&reviewers, annotation)?;
                PlanReviewResult::Reviewed {
                    gate: thread.gate()?,
                }
            }
            PlanReviewCommand::Resolve { resolution, .. } => {
                thread.resolve(&reviewers, resolution)?;
                PlanReviewResult::Reviewed {
                    gate: thread.gate()?,
                }
            }
            PlanReviewCommand::Decide { decision, .. } => PlanReviewResult::Reviewed {
                gate: thread.decide(&reviewers, decision)?,
            },
        };
        self.plan_threads.insert(work.as_str().to_string(), thread);
        Ok(result)
    }

    #[must_use]
    pub fn plan_review_policy(&self) -> Option<&PlanReviewPolicy> {
        self.plan_review.as_ref()
    }

    #[must_use]
    pub fn plan_thread(&self, work: &ContentId) -> Option<&PlanThread> {
        self.plan_threads.get(work.as_str())
    }

    /// Feedback on the latest plan of one work version, for its author.
    pub fn plan_feedback(&self, work: &ContentId) -> CoreResult<PlanFeedback> {
        self.plan_threads
            .get(work.as_str())
            .ok_or_else(|| {
                refusal(
                    "implementation_plan_missing",
                    "plan_review.work",
                    "the work version has no plan-review thread",
                )
            })?
            .feedback()
    }

    /// Reviewers of a configured policy that selects this exact current work.
    fn selecting_reviewers(&self, work: &ContentId) -> CoreResult<BTreeSet<String>> {
        let policy = self.plan_review.as_ref().ok_or_else(|| {
            refusal(
                "implementation_plan_review_disabled",
                "plan_review.policy",
                "plan review is not configured",
            )
        })?;
        let selected = self.current.values().any(|current| {
            policy.selects(current) && current.identity().is_ok_and(|identity| &identity == work)
        });
        if !selected {
            return Err(refusal(
                "implementation_plan_work",
                "plan_review.work",
                "plan review needs a current work version that the policy selects",
            ));
        }
        Ok(policy.reviewers.clone())
    }

    fn eligibility(
        &self,
        work: &ImplementationWork,
        identity: &ContentId,
    ) -> CoreResult<Eligibility> {
        let mut reasons = Vec::new();
        if work.acceptance.is_empty() {
            reasons.push(BlockReason::NoAcceptanceObligations);
        }
        for dependency in &work.dependencies {
            if dependency == &work.identity()? {
                reasons.push(BlockReason::DependencyCycle);
            } else if !self.current.values().any(|candidate| {
                candidate
                    .identity()
                    .is_ok_and(|identity| &identity == dependency)
            }) {
                reasons.push(BlockReason::MissingDependency {
                    identity: dependency.clone(),
                });
            }
        }
        if self.reaches_cycle(work)? {
            reasons.push(BlockReason::DependencyCycle);
        }
        if let Some(policy) = &self.plan_review
            && policy.selects(work)
        {
            let accepted = match self.plan_threads.get(identity.as_str()) {
                Some(thread) => matches!(thread.gate()?, PlanGate::Accepted { .. }),
                None => false,
            };
            if !accepted {
                reasons.push(BlockReason::PlanNotAccepted);
            }
        }
        reasons.sort();
        reasons.dedup();
        Ok(if reasons.is_empty() {
            Eligibility::Ready
        } else {
            Eligibility::Blocked { reasons }
        })
    }

    fn reaches_cycle(&self, work: &ImplementationWork) -> CoreResult<bool> {
        let mut pending: Vec<ContentId> = work.dependencies.clone();
        let mut seen = BTreeSet::new();
        let start = work.identity()?;
        while let Some(identity) = pending.pop() {
            if identity == start {
                return Ok(true);
            }
            if !seen.insert(identity.as_str().to_string()) {
                continue;
            }
            if let Some(dependency) = self.current.values().find(|candidate| {
                candidate
                    .identity()
                    .is_ok_and(|candidate_identity| candidate_identity == identity)
            }) {
                pending.extend(dependency.dependencies.iter().cloned());
            }
        }
        Ok(false)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RankedWork {
    pub identity: ContentId,
    pub canonical_key: ContentId,
    pub priority: u8,
    pub terminal_policy: TerminalPolicy,
}

fn validate_work(
    work: &ImplementationWork,
    mapping: Option<&SourceMapping>,
    enrollment: &Enrollment,
) -> CoreResult<()> {
    if work.schema != IMPLEMENTATION_WORK_SCHEMA {
        return Err(refusal(
            "implementation_schema",
            "work.schema",
            "work schema is unsupported",
        ));
    }
    if !identifier(&work.repository, MAX_REPOSITORY_BYTES)
        || !identifier(&work.project, 100)
        || !identifier(&work.actor, MAX_ACTOR_BYTES)
    {
        return Err(refusal(
            "implementation_identity",
            "work.identity",
            "repository, project or actor is empty or malformed",
        ));
    }
    if !enrollment.repositories.contains(&work.repository)
        || !enrollment.actors.contains(&work.actor)
    {
        return Err(refusal(
            "implementation_unenrolled",
            "work.enrollment",
            "repository or actor is not enrolled for implementation",
        ));
    }
    if !bounded(&work.title, MAX_TITLE_BYTES)
        || !bounded(&work.requested_outcome, MAX_OUTCOME_BYTES)
    {
        return Err(refusal(
            "implementation_text_bound",
            "work.text",
            "work title or requested outcome exceeds its bound",
        ));
    }
    if work.acceptance.len() > MAX_ACCEPTANCE || work.acceptance.is_empty() {
        return Err(refusal(
            "implementation_acceptance_bound",
            "work.acceptance",
            "acceptance obligations are missing or exceed their bound",
        ));
    }
    let mut obligation_ids = BTreeSet::new();
    for obligation in &work.acceptance {
        if !identifier(&obligation.id, 128)
            || !bounded(&obligation.statement, MAX_OBLIGATION_BYTES)
            || !obligation_ids.insert(obligation.id.as_str())
        {
            return Err(refusal(
                "implementation_acceptance",
                "work.acceptance",
                "acceptance obligation is empty, oversized or duplicated",
            ));
        }
    }
    if work.dependencies.len() > MAX_DEPENDENCIES
        || work.permitted_paths.len() > MAX_PATHS
        || work.aliases.is_empty()
        || work.aliases.len() > MAX_ALIASES
        || work.permitted_effects.len() > MAX_EFFECTS
    {
        return Err(refusal(
            "implementation_bound",
            "work.bounds",
            "work list exceeds its reviewed bound",
        ));
    }
    if work.budget.attempts == 0
        || work.budget.attempts > MAX_ATTEMPTS_BOUND
        || work.budget.minutes_per_attempt == 0
        || work.budget.minutes_per_attempt > MAX_MINUTES_PER_ATTEMPT
    {
        return Err(refusal(
            "implementation_budget",
            "work.budget",
            "work budget is zero or exceeds its reviewed bound",
        ));
    }
    for path in &work.permitted_paths {
        if !relative_path(path) {
            return Err(refusal(
                "implementation_path",
                "work.permitted_paths",
                "permitted path is absolute, escaping or malformed",
            ));
        }
    }
    for effect in &work.permitted_effects {
        if !identifier(effect, 64) {
            return Err(refusal(
                "implementation_effect",
                "work.permitted_effects",
                "permitted effect is empty or malformed",
            ));
        }
    }
    if let Some(base) = &work.base {
        base.validate()?;
    }
    let mut aliases = BTreeSet::new();
    for alias in &work.aliases {
        alias.source.validate()?;
        if !identifier(&alias.native_id, 256) || !aliases.insert(alias) {
            return Err(refusal(
                "implementation_alias",
                "work.aliases",
                "source alias is empty or duplicated",
            ));
        }
    }
    if let Some(mapping) = mapping {
        validate_mapping(mapping, work)?;
    }
    Ok(())
}

fn validate_mapping(mapping: &SourceMapping, work: &ImplementationWork) -> CoreResult<()> {
    // r[impl kiln.implementation.mapping]
    mapping.issue.source.validate()?;
    if mapping.tasks.is_empty() || mapping.tasks.len() > MAX_ALIASES {
        return Err(refusal(
            "implementation_mapping_bound",
            "work.mapping",
            "task mapping is empty or exceeds its bound",
        ));
    }
    let mut expected = BTreeSet::new();
    expected.insert(&mapping.issue);
    for task in &mapping.tasks {
        task.source.validate()?;
        if !expected.insert(task) {
            return Err(refusal(
                "implementation_mapping_duplicate",
                "work.mapping",
                "task mapping repeats one source unit",
            ));
        }
    }
    let actual: BTreeSet<&SourceRef> = work.aliases.iter().collect();
    if actual != expected {
        return Err(refusal(
            "implementation_mapping_forged",
            "work.mapping",
            "source mapping does not match the admitted aliases",
        ));
    }
    Ok(())
}

fn push_str(bytes: &mut Vec<u8>, value: &str) -> CoreResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| {
        refusal(
            "implementation_encoding",
            "work.identity",
            "work field exceeds the encoding bound",
        )
    })?;
    bytes.extend_from_slice(&length.to_be_bytes());
    bytes.extend_from_slice(value.as_bytes());
    Ok(())
}

fn content_identity(bytes: &[u8]) -> CoreResult<ContentId> {
    ContentId::from_blake3_hex(blake3::hash(bytes).to_hex().to_string())
}

fn identifier(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn bounded(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.contains('\0')
}

fn relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains("**"))
}

fn refusal(code: &str, field: &str, message: &str) -> Diagnostic {
    Diagnostic::new(code, field, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn content(character: char) -> ContentId {
        ContentId::from_blake3_hex(character.to_string().repeat(64))
            .unwrap_or_else(|_| unreachable!())
    }

    fn source(kind: WorkSourceKind, native_id: &str, version: char) -> SourceRef {
        let (namespace, native_kind, id) = match kind {
            WorkSourceKind::GitHubIssue => ("github", "issue", native_id),
            WorkSourceKind::LinearIssue => ("linear", "issue", native_id),
            WorkSourceKind::CairnTask => ("cairn", "task", native_id),
            WorkSourceKind::CairnArtifact => ("cairn", "artifact", native_id),
        };
        SourceRef {
            kind,
            source: ExternalRef::new(namespace, native_kind, id).unwrap_or_else(|_| unreachable!()),
            native_id: native_id.to_string(),
            version: content(version),
        }
    }

    fn work(aliases: Vec<SourceRef>) -> ImplementationWork {
        ImplementationWork {
            schema: IMPLEMENTATION_WORK_SCHEMA.to_string(),
            revision: 1,
            actor: "operator".to_string(),
            repository: "onix/kiln".to_string(),
            project: "kiln".to_string(),
            base: None,
            title: "Admit implementation work".to_string(),
            requested_outcome: "Implement the bounded work admission".to_string(),
            acceptance: vec![AcceptanceObligation {
                id: "accepted".to_string(),
                statement: "the exact admitted work is implemented".to_string(),
            }],
            dependencies: Vec::new(),
            permitted_paths: vec!["crates/kiln-core".to_string()],
            permitted_effects: BTreeSet::from(["write_source".to_string()]),
            verification_profile: content('9'),
            budget: WorkBudget {
                attempts: 2,
                minutes_per_attempt: 60,
            },
            terminal_policy: TerminalPolicy::VerifiedPullRequest,
            priority: 10,
            aliases,
        }
    }

    fn enrollment() -> Enrollment {
        Enrollment {
            repositories: BTreeSet::from(["onix/kiln".to_string()]),
            actors: BTreeSet::from(["operator".to_string()]),
        }
    }

    // r[verify kiln.implementation.contract]
    #[test]
    fn budget_minutes_above_the_reviewed_bound_fail() {
        let mut ledger = WorkLedger::default();
        let mut candidate = work(vec![source(WorkSourceKind::GitHubIssue, "44", '1')]);
        candidate.budget.minutes_per_attempt = MAX_MINUTES_PER_ATTEMPT + 1;
        let error = ledger
            .admit(&candidate, None, &enrollment())
            .err()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(error.code.as_str(), "implementation_budget");
    }

    // r[verify kiln.implementation.replay] r[verify kiln.implementation.replay.scenario.duplicate]
    #[test]
    fn duplicate_and_out_of_order_observations_change_nothing() {
        let mut ledger = WorkLedger::default();
        let mut first = work(vec![source(WorkSourceKind::GitHubIssue, "44", '1')]);
        assert!(matches!(
            ledger.admit(&first, None, &enrollment()),
            Ok(AdmissionDecision::Admitted { .. })
        ));
        let admitted = ledger
            .current()
            .next()
            .cloned()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(
            ledger.admit(&first, None, &enrollment()),
            Ok(AdmissionDecision::Duplicate {
                identity: first.identity().unwrap_or_else(|_| unreachable!())
            })
        );
        first.revision = 2;
        first.requested_outcome = "different".to_string();
        assert!(matches!(
            ledger.admit(&first, None, &enrollment()),
            Ok(AdmissionDecision::Superseded { .. })
        ));
        first.revision = 1;
        assert!(matches!(
            ledger.admit(&first, None, &enrollment()),
            Ok(AdmissionDecision::Stale { .. })
        ));
        assert_eq!(ledger.current().count(), 1);
        assert_eq!(ledger.superseded().len(), 1);
        assert_eq!(
            ledger.current().next(),
            Some(&{
                let mut newer = admitted;
                newer.revision = 2;
                newer.requested_outcome = "different".to_string();
                newer
            })
        );
    }

    // r[verify kiln.implementation.mapping] r[verify kiln.implementation.mapping.scenario.linked] r[verify kiln.implementation.mapping.scenario.forged]
    #[test]
    fn explicit_mapping_merges_linked_units_and_rejects_forgeries() {
        let issue = source(WorkSourceKind::GitHubIssue, "44", '1');
        let task = source(WorkSourceKind::CairnTask, "change/task-1", '2');
        let mut linked = work(vec![issue.clone(), task.clone()]);
        let mapping = SourceMapping {
            issue: issue.clone(),
            tasks: vec![task.clone()],
        };
        let mut ledger = WorkLedger::default();
        assert!(ledger.admit(&linked, Some(&mapping), &enrollment()).is_ok());
        assert_eq!(ledger.current().count(), 1);

        let unrelated = work(vec![source(WorkSourceKind::CairnTask, "other/task-1", '3')]);
        assert!(ledger.admit(&unrelated, None, &enrollment()).is_ok());
        assert_eq!(ledger.current().count(), 2);

        linked
            .aliases
            .push(source(WorkSourceKind::CairnTask, "forged", '4'));
        assert_eq!(
            ledger
                .admit(&linked, Some(&mapping), &enrollment())
                .map(|_| ()),
            Err(refusal(
                "implementation_mapping_forged",
                "work.mapping",
                "source mapping does not match the admitted aliases",
            ))
        );
    }

    // r[verify kiln.implementation.eligibility] r[verify kiln.implementation.eligibility.scenario.blocked]
    #[test]
    fn missing_dependencies_and_cycles_are_blocked_not_executable() {
        let mut ledger = WorkLedger::default();
        let mut dependent = work(vec![source(WorkSourceKind::GitHubIssue, "45", '1')]);
        dependent.dependencies = vec![content('a')];
        assert!(matches!(
            ledger.admit(&dependent, None, &enrollment()),
            Ok(AdmissionDecision::Admitted {
                eligibility: Eligibility::Blocked { .. },
                ..
            })
        ));
        assert!(ledger.ranked().is_empty());

        let mut cyclic = work(vec![source(WorkSourceKind::GitHubIssue, "46", '1')]);
        cyclic.dependencies = vec![cyclic.identity().unwrap_or_else(|_| unreachable!())];
        assert!(matches!(
            ledger.admit(&cyclic, None, &enrollment()),
            Ok(AdmissionDecision::Admitted {
                eligibility: Eligibility::Blocked { .. },
                ..
            })
        ));
        assert!(ledger.ranked().is_empty());
    }

    // r[verify kiln.implementation.replay] r[verify kiln.implementation.replay.scenario.edit] r[verify kiln.implementation.eligibility.scenario.rank]
    #[test]
    fn edits_supersede_the_old_snapshot_and_selection_is_replayable() {
        let mut ledger = WorkLedger::default();
        let mut edited = work(vec![source(WorkSourceKind::GitHubIssue, "44", '1')]);
        ledger
            .admit(&edited, None, &enrollment())
            .unwrap_or_else(|_| unreachable!());
        let first = edited.identity().unwrap_or_else(|_| unreachable!());
        edited.revision = 2;
        edited.acceptance.push(AcceptanceObligation {
            id: "extra".to_string(),
            statement: "an extra reviewed obligation".to_string(),
        });
        assert_eq!(
            ledger.admit(&edited, None, &enrollment()),
            Ok(AdmissionDecision::Superseded {
                previous: first,
                identity: edited.identity().unwrap_or_else(|_| unreachable!()),
            })
        );
        assert_eq!(ledger.superseded().len(), 1);
        let selection: Vec<_> = ledger
            .ranked()
            .iter()
            .map(|row| row.identity.clone())
            .collect();
        let replay: Vec<_> = ledger
            .ranked()
            .iter()
            .map(|row| row.identity.clone())
            .collect();
        assert_eq!(selection, replay);
        assert_eq!(selection.len(), 1);
    }

    // r[verify kiln.implementation.contract] r[verify kiln.implementation.contract.scenario.refused]
    #[test]
    fn unenrolled_unknown_and_oversized_inputs_are_refused() {
        let mut ledger = WorkLedger::default();
        let mut candidate = work(vec![source(WorkSourceKind::GitHubIssue, "44", '1')]);
        candidate.actor = "stranger".to_string();
        assert!(ledger.admit(&candidate, None, &enrollment()).is_err());
        candidate.actor = "operator".to_string();
        candidate.schema = "kiln.other.v1".to_string();
        assert!(ledger.admit(&candidate, None, &enrollment()).is_err());
        candidate.schema = IMPLEMENTATION_WORK_SCHEMA.to_string();
        candidate.permitted_paths = vec!["../escape".to_string()];
        assert!(ledger.admit(&candidate, None, &enrollment()).is_err());
        candidate.permitted_paths = vec!["crates".to_string()];
        candidate.acceptance.clear();
        assert!(ledger.admit(&candidate, None, &enrollment()).is_err());
        assert_eq!(ledger.current().count(), 0);
    }

    // r[verify kiln.implementation.base.scenario.identity]
    #[test]
    fn resolved_base_participates_in_work_identity() {
        let mut candidate = work(vec![source(WorkSourceKind::GitHubIssue, "44", '1')]);
        let absent = candidate.identity().unwrap_or_else(|_| unreachable!());
        let revision = "a".repeat(40);
        candidate.base =
            Some(ExternalRef::new("git", "revision", &revision).unwrap_or_else(|_| unreachable!()));
        let present = candidate.identity().unwrap_or_else(|_| unreachable!());
        assert_ne!(absent, present);
        candidate.base = None;
        assert_eq!(
            candidate.identity().unwrap_or_else(|_| unreachable!()),
            absent
        );
    }

    // r[verify kiln.implementation.replay.scenario.edit]
    #[test]
    fn source_version_changes_supersede_without_changing_the_canonical_key() {
        let mut ledger = WorkLedger::default();
        let mut candidate = work(vec![source(WorkSourceKind::GitHubIssue, "44", '1')]);
        let key = candidate.canonical_key().unwrap_or_else(|_| unreachable!());
        let first = candidate.identity().unwrap_or_else(|_| unreachable!());
        assert!(ledger.admit(&candidate, None, &enrollment()).is_ok());
        candidate.revision = 2;
        candidate
            .aliases
            .first_mut()
            .unwrap_or_else(|| unreachable!())
            .version = content('2');
        assert_eq!(
            candidate.canonical_key().unwrap_or_else(|_| unreachable!()),
            key
        );
        let second = candidate.identity().unwrap_or_else(|_| unreachable!());
        assert_ne!(first, second);
        assert_eq!(
            ledger.admit(&candidate, None, &enrollment()),
            Ok(AdmissionDecision::Superseded {
                previous: first,
                identity: second,
            })
        );
    }

    #[test]
    fn github_issue_source_kind_serializes_as_github_issue_and_accepts_legacy_alias() {
        let serialized = serde_json::to_string(&WorkSourceKind::GitHubIssue).unwrap_or_default();
        assert_eq!(serialized, "\"github_issue\"");
        assert_eq!(
            serialized,
            alloc::format!("\"{}\"", WorkSourceKind::GitHubIssue.as_str())
        );
        assert_eq!(
            serde_json::from_str::<WorkSourceKind>(&serialized).ok(),
            Some(WorkSourceKind::GitHubIssue)
        );
        let legacy: WorkSourceKind =
            serde_json::from_str("\"git_hub_issue\"").unwrap_or_else(|_| unreachable!());
        assert_eq!(legacy, WorkSourceKind::GitHubIssue);
        assert_eq!(
            serde_json::to_string(&legacy).unwrap_or_default(),
            "\"github_issue\""
        );
    }

    #[test]
    fn cairn_artifact_source_is_distinct_and_legacy_task_ids_remain_stable() {
        let task = source(WorkSourceKind::CairnTask, "change/design", '1');
        let artifact = source(WorkSourceKind::CairnArtifact, "change/design", '1');
        assert_eq!(
            serde_json::to_string(&task.kind).unwrap_or_default(),
            "\"cairn_task\""
        );
        assert_eq!(
            serde_json::to_string(&artifact.kind).unwrap_or_default(),
            "\"cairn_artifact\""
        );
        let task_work = work(vec![task]);
        let artifact_work = work(vec![artifact]);
        assert_ne!(
            task_work.canonical_key().unwrap_or_else(|_| unreachable!()),
            artifact_work
                .canonical_key()
                .unwrap_or_else(|_| unreachable!())
        );
        assert_ne!(
            task_work.identity().unwrap_or_else(|_| unreachable!()),
            artifact_work.identity().unwrap_or_else(|_| unreachable!())
        );
        let mut ledger = WorkLedger::default();
        assert!(ledger.admit(&task_work, None, &enrollment()).is_ok());
        assert!(ledger.admit(&artifact_work, None, &enrollment()).is_ok());
        assert_eq!(ledger.current().count(), 2);
    }

    // r[verify kiln.implementation.contract] r[verify kiln.implementation.contract.scenario.admit] r[verify kiln.implementation.replay.scenario.lifecycle]
    #[test]
    fn archive_readiness_is_not_part_of_work_admission() {
        // The Cairn adapter supplies only ready task identities and versions.
        // Archive readiness is a separate lifecycle field and is deliberately
        // absent from this contract, so an implementation-ready task can be
        // admitted while archive readiness stays false.
        let cairn = work(vec![source(WorkSourceKind::CairnTask, "change/task", '1')]);
        let mut ledger = WorkLedger::default();
        assert!(matches!(
            ledger.admit(&cairn, None, &enrollment()),
            Ok(AdmissionDecision::Admitted {
                eligibility: Eligibility::Ready,
                ..
            })
        ));
    }

    #[test]
    fn higher_revision_with_identical_content_returns_duplicate_without_growing_superseded() {
        let mut ledger = WorkLedger::default();
        let mut candidate = work(vec![source(WorkSourceKind::CairnTask, "demo/task:1", '1')]);
        let identity = candidate.identity().unwrap_or_else(|_| unreachable!());
        assert!(matches!(
            ledger.admit(&candidate, None, &enrollment()),
            Ok(AdmissionDecision::Admitted { .. })
        ));
        for rev in 2..=10 {
            candidate.revision = rev;
            assert_eq!(
                ledger.admit(&candidate, None, &enrollment()),
                Ok(AdmissionDecision::Duplicate {
                    identity: identity.clone(),
                })
            );
        }
        assert_eq!(ledger.current().count(), 1);
        assert_eq!(
            ledger.current().next().map(|w| w.revision),
            Some(1),
            "original admitted revision remains in current on no-op bumps"
        );
        assert!(ledger.superseded().is_empty());

        // Genuinely changed content at higher revision still supersedes.
        candidate.revision = 11;
        candidate.title = "Updated title".to_string();
        let updated_id = candidate.identity().unwrap_or_else(|_| unreachable!());
        assert_eq!(
            ledger.admit(&candidate, None, &enrollment()),
            Ok(AdmissionDecision::Superseded {
                previous: identity,
                identity: updated_id,
            })
        );
        assert_eq!(ledger.superseded().len(), 1);
    }

    #[test]
    fn retire_missing_cairn_work_only_retires_unlisted_cairn_tasks_for_target_repo() {
        let mut ledger = WorkLedger::default();
        let mut env = enrollment();
        env.repositories.insert("onix/other".to_string());

        let active_cairn = work(vec![source(
            WorkSourceKind::CairnTask,
            "active/task:1",
            '1',
        )]);
        let stale_unreferenced = work(vec![source(WorkSourceKind::CairnTask, "old/task:1", '2')]);
        let stale_referenced = work(vec![source(
            WorkSourceKind::CairnTask,
            "archived-ref/task:1",
            '3',
        )]);
        let github = work(vec![source(WorkSourceKind::GitHubIssue, "99", '4')]);
        let artifact = work(vec![source(
            WorkSourceKind::CairnArtifact,
            "change/design",
            '5',
        )]);
        let mixed = work(vec![
            source(WorkSourceKind::GitHubIssue, "100", '6'),
            source(WorkSourceKind::CairnTask, "linked/task:1", '7'),
        ]);
        let mapping = SourceMapping {
            issue: source(WorkSourceKind::GitHubIssue, "100", '6'),
            tasks: vec![source(WorkSourceKind::CairnTask, "linked/task:1", '7')],
        };
        let mut other_repo = work(vec![source(WorkSourceKind::CairnTask, "other/task:1", '8')]);
        other_repo.repository = "onix/other".to_string();

        for (item, map) in [
            (&active_cairn, None),
            (&stale_unreferenced, None),
            (&stale_referenced, None),
            (&github, None),
            (&artifact, None),
            (&mixed, Some(&mapping)),
            (&other_repo, None),
        ] {
            assert!(ledger.admit(item, map, &env).is_ok());
        }
        assert_eq!(ledger.current().count(), 7);

        let active_keys = BTreeSet::from([active_cairn
            .canonical_key()
            .unwrap_or_else(|_| unreachable!())
            .as_str()
            .to_string()]);
        let ref_id = stale_referenced
            .identity()
            .unwrap_or_else(|_| unreachable!());
        let referenced = BTreeSet::from([(ref_id.clone(), stale_referenced.revision)]);

        // Case-insensitive repository match retires only the two stale cairn_task items.
        let retired = ledger.retire_missing_cairn_work("ONIX/KILN", &active_keys, &referenced);
        assert_eq!(retired.len(), 2);
        let retired_set: BTreeSet<_> = retired.into_iter().collect();
        assert!(
            retired_set.contains(
                &stale_unreferenced
                    .canonical_key()
                    .unwrap_or_else(|_| unreachable!())
            )
        );
        assert!(
            retired_set.contains(
                &stale_referenced
                    .canonical_key()
                    .unwrap_or_else(|_| unreachable!())
            )
        );

        // 5 items remain in current: active_cairn, github, artifact, mixed, other_repo.
        assert_eq!(ledger.current().count(), 5);
        assert!(
            ledger
                .get(
                    &stale_unreferenced
                        .canonical_key()
                        .unwrap_or_else(|_| unreachable!())
                )
                .is_none()
        );
        assert!(
            ledger
                .get(
                    &stale_referenced
                        .canonical_key()
                        .unwrap_or_else(|_| unreachable!())
                )
                .is_none()
        );

        // Referenced item is preserved in superseded; unreferenced item is dropped.
        assert_eq!(ledger.superseded().len(), 1);
        assert_eq!(
            ledger.superseded().first().and_then(|w| w.identity().ok()),
            Some(ref_id)
        );
    }

    #[test]
    fn compact_superseded_deduplicates_and_preserves_attempt_referenced_versions() {
        let mut ledger = WorkLedger::default();
        let mut item_a = work(vec![source(WorkSourceKind::CairnTask, "a/task:1", '1')]);
        let id_a1 = item_a.identity().unwrap_or_else(|_| unreachable!());
        assert!(ledger.admit(&item_a, None, &enrollment()).is_ok());

        // Simulate legacy bloat: push duplicate copies of item_a at revisions 1..=5
        // while current is also id_a1 at rev 6.
        for rev in 1..=5 {
            let mut dup = item_a.clone();
            dup.revision = rev;
            ledger.superseded.push(dup);
        }
        item_a.revision = 6;
        ledger.current.insert(
            item_a
                .canonical_key()
                .unwrap_or_else(|_| unreachable!())
                .as_str()
                .to_string(),
            item_a.clone(),
        );

        // Item B moved to id_b2; superseded has 3 redundant copies of id_b1 (rev 1, 2, 3)
        // plus one duplicate copy of rev 2.
        let mut item_b = work(vec![source(WorkSourceKind::CairnTask, "b/task:1", '2')]);
        let id_b1 = item_b.identity().unwrap_or_else(|_| unreachable!());
        for rev in [1, 2, 2, 3] {
            let mut old_b = item_b.clone();
            old_b.revision = rev;
            ledger.superseded.push(old_b);
        }
        item_b.revision = 4;
        item_b.title = "B v2".to_string();
        assert!(ledger.admit(&item_b, None, &enrollment()).is_ok());

        // Attempt referenced (id_a1, 3) and (id_b1, 2).
        let referenced = BTreeSet::from([(id_a1.clone(), 3), (id_b1.clone(), 2)]);
        let removed = ledger.compact_superseded(&referenced);
        assert_eq!(removed, 7);
        assert_eq!(ledger.superseded().len(), 2);
        let retained: BTreeSet<(ContentId, u64)> = ledger
            .superseded()
            .iter()
            .filter_map(|w| w.identity().ok().map(|id| (id, w.revision)))
            .collect();
        assert_eq!(retained, referenced);

        // Second compaction is a zero-removal no-op.
        assert_eq!(ledger.compact_superseded(&referenced), 0);
    }

    #[test]
    fn retire_work_removes_active_entry_and_preserves_referenced_history() {
        let mut ledger = WorkLedger::default();
        let unreferenced = work(vec![source(WorkSourceKind::CairnArtifact, "op:1", '1')]);
        let referenced_item = work(vec![source(WorkSourceKind::GitHubIssue, "gh:2", '2')]);
        let unref_id = unreferenced.identity().unwrap_or_else(|_| unreachable!());
        let ref_id = referenced_item
            .identity()
            .unwrap_or_else(|_| unreachable!());

        assert!(ledger.admit(&unreferenced, None, &enrollment()).is_ok());
        assert!(ledger.admit(&referenced_item, None, &enrollment()).is_ok());
        assert_eq!(
            ledger.find_current_by_identity(&unref_id),
            Some(&unreferenced)
        );

        let referenced = BTreeSet::from([(ref_id.clone(), referenced_item.revision)]);
        assert_eq!(
            ledger.retire_work(&unref_id, &referenced),
            Some(unreferenced)
        );
        assert!(ledger.find_current_by_identity(&unref_id).is_none());
        // Retiring an already-retired item returns None.
        assert!(ledger.retire_work(&unref_id, &referenced).is_none());

        // Referenced item is retired from current and preserved in superseded.
        assert_eq!(
            ledger.retire_work(&ref_id, &referenced),
            Some(referenced_item)
        );
        assert!(ledger.find_current_by_identity(&ref_id).is_none());
        assert_eq!(ledger.superseded().len(), 1);
    }

    // Compile-time invariants for WorkLedger admission bounds.
    const _: () = {
        assert!(!IMPLEMENTATION_WORK_SCHEMA.is_empty());
        assert!(MAX_TITLE_BYTES > 0);
        assert!(MAX_OUTCOME_BYTES >= MAX_TITLE_BYTES);
        assert!(MAX_OBLIGATION_BYTES > 0);
        assert!(MAX_ACCEPTANCE > 0);
        assert!(MAX_DEPENDENCIES > 0);
        assert!(MAX_PATHS > 0);
        assert!(MAX_EFFECTS > 0);
        assert!(MAX_ALIASES > 0);
        assert!(MAX_ACTOR_BYTES > 0);
        assert!(MAX_REPOSITORY_BYTES > 0);
        assert!(MAX_PATH_BYTES > 0);
        assert!(MAX_MINUTES_PER_ATTEMPT > 0);
        assert!(MAX_MINUTES_PER_ATTEMPT <= 1_440);
        assert!(MAX_ATTEMPTS_BOUND >= 1);
        assert!(MAX_ATTEMPTS_BOUND <= 10);
    };

    #[test]
    fn invariant_work_ledger_dedup_idempotence_and_revision_monotonicity() {
        let env = enrollment();
        let mut ledger = WorkLedger::default();

        let kinds = [
            (WorkSourceKind::GitHubIssue, "gh-101", 'a'),
            (WorkSourceKind::CairnTask, "change/task:1", 'b'),
            (WorkSourceKind::CairnArtifact, "change/proposal", 'c'),
        ];

        for (idx, (kind, native_id, digit)) in kinds.into_iter().enumerate() {
            let mut item = work(vec![source(kind, native_id, digit)]);
            item.revision = 5;
            let key = item.canonical_key().unwrap_or_else(|_| unreachable!());
            let initial_id = item.identity().unwrap_or_else(|_| unreachable!());

            let admitted = ledger
                .admit(&item, None, &env)
                .unwrap_or_else(|_| unreachable!());
            assert!(matches!(
                admitted,
                AdmissionDecision::Admitted { ref identity, .. } if identity == &initial_id
            ));
            let expected_active = idx + 1;
            let superseded_before = ledger.superseded().len();

            // 1. Re-admitting identical content at equal or strictly higher revisions is
            //    strictly idempotent: returns Duplicate, adds zero active entries, adds zero superseded.
            for rev in [5_u64, 6, 7, 42, 10_000] {
                let mut replay = item.clone();
                replay.revision = rev;
                assert_eq!(
                    ledger.admit(&replay, None, &env),
                    Ok(AdmissionDecision::Duplicate {
                        identity: initial_id.clone(),
                    })
                );
                assert_eq!(ledger.current().count(), expected_active);
                assert_eq!(ledger.superseded().len(), superseded_before);
                assert_eq!(
                    ledger.get(&key).and_then(|w| w.identity().ok()),
                    Some(initial_id.clone())
                );
            }

            // 2. Lower revision is always Stale (identical or changed content), never mutating state.
            let snapshot = ledger.clone();
            for stale_rev in [0_u64, 1, 4] {
                let mut stale_same = item.clone();
                stale_same.revision = stale_rev;
                assert_eq!(
                    ledger.admit(&stale_same, None, &env),
                    Ok(AdmissionDecision::Stale {
                        current: initial_id.clone(),
                    })
                );
                let mut stale_changed = item.clone();
                stale_changed.revision = stale_rev;
                stale_changed.title = alloc::format!("stale change {stale_rev}");
                assert_eq!(
                    ledger.admit(&stale_changed, None, &env),
                    Ok(AdmissionDecision::Stale {
                        current: initial_id.clone(),
                    })
                );
            }
            assert_eq!(ledger, snapshot);

            // 3. Equal revision with different content is refused as ambiguous and mutates nothing.
            let mut ambiguous = item.clone();
            ambiguous.title = "divergent title at same revision".to_string();
            let err = ledger.admit(&ambiguous, None, &env);
            assert!(err.is_err());
            assert_eq!(ledger, snapshot);

            // 4. Strictly higher revision with different content supersedes cleanly and advances
            //    revision monotonically without creating duplicate active entries.
            let mut prev_rev = ledger.get(&key).map(|w| w.revision).unwrap_or(0);
            let mut prev_id = initial_id.clone();
            for step in 1..=8_u64 {
                let mut next = item.clone();
                next.revision = prev_rev.saturating_add(step);
                next.title = alloc::format!("evolved-{idx}-v{step}");
                let next_id = next.identity().unwrap_or_else(|_| unreachable!());
                assert_ne!(next_id, prev_id);

                let decision = ledger
                    .admit(&next, None, &env)
                    .unwrap_or_else(|_| unreachable!());
                assert_eq!(
                    decision,
                    AdmissionDecision::Superseded {
                        previous: prev_id.clone(),
                        identity: next_id.clone(),
                    }
                );
                assert_eq!(ledger.current().count(), expected_active);
                let retained = ledger.get(&key).unwrap_or_else(|| unreachable!());
                let retained_rev = retained.revision;
                assert!(retained_rev > prev_rev);
                assert_eq!(retained_rev, next.revision);
                assert_eq!(retained.identity().ok(), Some(next_id.clone()));

                // Idempotence holds immediately after supersession as well.
                let mut dup_higher = next.clone();
                dup_higher.revision = next.revision.saturating_add(99);
                assert_eq!(
                    ledger.admit(&dup_higher, None, &env),
                    Ok(AdmissionDecision::Duplicate {
                        identity: next_id.clone(),
                    })
                );
                assert_eq!(ledger.current().count(), expected_active);

                prev_rev = retained_rev;
                prev_id = next_id;
            }
        }
    }

    #[test]
    fn invariant_retire_work_removes_exact_identity_without_affecting_sibling_repos() {
        let repos = ["onix/alpha", "onix/beta", "onix/gamma", "onix/delta"];
        let env = Enrollment {
            repositories: repos.iter().map(|r| (*r).to_string()).collect(),
            actors: BTreeSet::from(["operator".to_string()]),
        };
        let mut ledger = WorkLedger::default();
        let mut items_by_repo: BTreeMap<&str, Vec<(ContentId, ImplementationWork)>> =
            BTreeMap::new();

        for (r_idx, repo) in repos.iter().enumerate() {
            for (t_idx, kind) in [
                WorkSourceKind::CairnTask,
                WorkSourceKind::CairnArtifact,
                WorkSourceKind::GitHubIssue,
            ]
            .into_iter()
            .enumerate()
            {
                let digit = char::from(b'1' + u8::try_from((r_idx * 3 + t_idx) % 9).unwrap_or(0));
                let mut item = work(vec![source(
                    kind,
                    &alloc::format!("{repo}:task:{t_idx}"),
                    digit,
                )]);
                item.repository = (*repo).to_string();
                item.revision = u64::try_from(t_idx + 1).unwrap_or(1);
                // Intentionally share identical title across sibling repos to prove isolation by exact identity.
                item.title = alloc::format!("shared-title-{t_idx}");
                let id = item.identity().unwrap_or_else(|_| unreachable!());
                assert!(ledger.admit(&item, None, &env).is_ok());
                items_by_repo.entry(*repo).or_default().push((id, item));
            }
        }
        assert_eq!(ledger.current().count(), 12);

        // Retire every entry of `onix/beta` (referencing only index 1) and verify
        // `onix/alpha`, `onix/gamma`, `onix/delta` remain 100% untouched.
        let beta_items = items_by_repo
            .get("onix/beta")
            .cloned()
            .unwrap_or_else(|| unreachable!());
        let referenced = beta_items
            .get(1)
            .map(|(id, w)| BTreeSet::from([(id.clone(), w.revision)]))
            .unwrap_or_default();

        for (target_id, expected_work) in &beta_items {
            assert_eq!(
                ledger.retire_work(target_id, &referenced),
                Some(expected_work.clone())
            );
            assert!(ledger.find_current_by_identity(target_id).is_none());
            // Re-retiring is a clean None no-op.
            assert!(ledger.retire_work(target_id, &referenced).is_none());
        }

        // Only the 1 referenced beta item was preserved in superseded.
        assert_eq!(ledger.superseded().len(), 1);
        assert_eq!(ledger.current().count(), 9);

        // Every item across all 3 sibling repos is completely intact.
        for sibling in ["onix/alpha", "onix/gamma", "onix/delta"] {
            for (id, expected) in items_by_repo.get(sibling).into_iter().flatten() {
                assert_eq!(
                    ledger.find_current_by_identity(id),
                    Some(expected),
                    "sibling repo {sibling} item was unexpectedly altered"
                );
            }
        }

        // Retiring missing cairn_task work for `onix/alpha` leaves `onix/gamma` and `onix/delta` untouched.
        let retired_alpha =
            ledger.retire_missing_cairn_work("ONIX/ALPHA", &BTreeSet::new(), &BTreeSet::new());
        assert_eq!(retired_alpha.len(), 1);
        assert_eq!(ledger.current().count(), 8);
        for sibling in ["onix/gamma", "onix/delta"] {
            for (id, expected) in items_by_repo.get(sibling).into_iter().flatten() {
                assert_eq!(ledger.find_current_by_identity(id), Some(expected));
            }
        }
    }

    #[test]
    fn linear_issue_source_kind_roundtrips_and_is_distinct_from_cairn_and_github() {
        let encoded =
            serde_json::to_string(&WorkSourceKind::LinearIssue).unwrap_or_else(|_| unreachable!());
        assert_eq!(encoded, "\"linear_issue\"");
        let decoded: WorkSourceKind =
            serde_json::from_str(&encoded).unwrap_or_else(|_| unreachable!());
        assert_eq!(decoded, WorkSourceKind::LinearIssue);
        assert_eq!(WorkSourceKind::LinearIssue.as_str(), "linear_issue");

        let mut ledger = WorkLedger::default();
        let linear = work(vec![source(WorkSourceKind::LinearIssue, "ENG-123", '1')]);
        let github = work(vec![source(WorkSourceKind::GitHubIssue, "ENG-123", '1')]);
        assert_ne!(
            linear.canonical_key().unwrap_or_else(|_| unreachable!()),
            github.canonical_key().unwrap_or_else(|_| unreachable!())
        );
        assert!(matches!(
            ledger.admit(&linear, None, &enrollment()),
            Ok(AdmissionDecision::Admitted {
                eligibility: Eligibility::Ready,
                ..
            })
        ));
        // Retiring missing Cairn work must never touch Linear issues.
        let retired =
            ledger.retire_missing_cairn_work("onix/kiln", &BTreeSet::new(), &BTreeSet::new());
        assert!(retired.is_empty());
        assert_eq!(ledger.current().count(), 1);
    }
}
