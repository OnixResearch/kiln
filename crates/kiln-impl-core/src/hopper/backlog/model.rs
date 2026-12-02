//! Core value types and bounds for admitted implementation work.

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
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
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
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub kind: WorkSourceKind,
    pub source: crate::types::ExternalRef,
    pub native_id: alloc::string::String,
    pub version: crate::types::ContentId,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceObligation {
    pub id: alloc::string::String,
    pub statement: alloc::string::String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkBudget {
    /// Maximum implementation attempts a consumer may authorize.
    pub attempts: u8,
    /// Maximum wall-clock minutes per attempt.
    pub minutes_per_attempt: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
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
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedPullRequest => "verified_pull_request",
            Self::VerifiedOrAlreadySatisfied => "verified_or_already_satisfied",
            Self::VerifiedIntegrated => "verified_integrated",
        }
    }
}

/// Explicit issue-to-task mapping. A linked issue and its task-level units
/// resolve to one canonical key; unrelated work never merges by title.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceMapping {
    pub issue: SourceRef,
    pub tasks: alloc::vec::Vec<SourceRef>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplementationWork {
    pub schema: alloc::string::String,
    /// Monotonic source sequence supplied by the adapter. A lower sequence is
    /// stale; an equal sequence with different content is ambiguous.
    pub revision: u64,
    pub actor: alloc::string::String,
    pub repository: alloc::string::String,
    pub project: alloc::string::String,
    /// Exact resolved target/base revision frozen into an attempt, when the
    /// producer has resolved one. Absence is explicit, not an inferred branch.
    // r[impl kiln.implementation.base]
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub base: Option<crate::types::ExternalRef>,
    pub title: alloc::string::String,
    pub requested_outcome: alloc::string::String,
    pub acceptance: alloc::vec::Vec<AcceptanceObligation>,
    /// Canonical identities of prerequisite work units.
    pub dependencies: alloc::vec::Vec<crate::types::ContentId>,
    /// Repository-relative permitted path globs.
    pub permitted_paths: alloc::vec::Vec<alloc::string::String>,
    /// Reviewed effect classes this work may request.
    pub permitted_effects: alloc::collections::BTreeSet<alloc::string::String>,
    pub verification_profile: crate::types::ContentId,
    pub budget: WorkBudget,
    pub terminal_policy: TerminalPolicy,
    pub priority: u8,
    pub aliases: alloc::vec::Vec<SourceRef>,
}

/// Configured admission boundary. A work unit must name an enrolled repository
/// and actor; enrollment never infers permission from issue text.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub repositories: alloc::collections::BTreeSet<alloc::string::String>,
    pub actors: alloc::collections::BTreeSet<alloc::string::String>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlockReason {
    MissingDependency {
        identity: crate::types::ContentId,
    },
    NoAcceptanceObligations,
    DependencyCycle,
    /// An opt-in plan-review policy selects this work, and its exact version
    /// has no accepted latest plan.
    PlanNotAccepted,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Eligibility {
    Ready,
    Blocked {
        reasons: alloc::vec::Vec<BlockReason>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub enum AdmissionDecision {
    Admitted {
        identity: crate::types::ContentId,
        eligibility: Eligibility,
    },
    Duplicate {
        identity: crate::types::ContentId,
    },
    Superseded {
        previous: crate::types::ContentId,
        identity: crate::types::ContentId,
    },
    /// Delivery is older than the retained version; nothing changed.
    Stale {
        current: crate::types::ContentId,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RankedWork {
    pub identity: crate::types::ContentId,
    pub canonical_key: crate::types::ContentId,
    pub priority: u8,
    pub terminal_policy: TerminalPolicy,
}
