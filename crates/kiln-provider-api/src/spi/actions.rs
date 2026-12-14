#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReviewOperation {
    Register {
        commit: String,
    },
    Submit {
        commit: String,
        expected_target: String,
    },
    Rebase {
        commit: String,
        onto: String,
    },
    Revert {
        commit: String,
        onto: String,
    },
    CherryPick {
        commit: String,
        onto: String,
    },
    /// Creates one immutable child commit; never advances the target.
    ApplySuggestions {
        commit: String,
        suggestions: Vec<crate::spi::patch::SuggestionEdit>,
    },
    /// Builds a separately CI-qualified candidate. Original source review
    /// authority must remain bound to `commit`, not transferred to this result.
    BuildIntegration {
        commit: String,
        expected_target: String,
        strategy: crate::spi::patch::IntegrationStrategy,
    },
    /// Builds a speculative candidate of `commit` on `predecessor`, an assumed
    /// earlier candidate that must strictly descend from `expected_target`.
    /// The exact target is still compared before and after construction; the
    /// result fast-forwards the target only after every predecessor has landed.
    // r[impl kiln.review.queue.speculative.provider]
    BuildSpeculativeIntegration {
        commit: String,
        expected_target: String,
        predecessor: String,
        strategy: crate::spi::patch::IntegrationStrategy,
    },
}

impl ReviewOperation {
    #[must_use]
    pub fn capability(&self) -> crate::spi::patch::ReviewCapability {
        match self {
            Self::Register { .. } => crate::spi::patch::ReviewCapability::Register,
            Self::Submit { .. } => crate::spi::patch::ReviewCapability::Submit,
            Self::Rebase { .. } => crate::spi::patch::ReviewCapability::Rebase,
            Self::Revert { .. } => crate::spi::patch::ReviewCapability::Revert,
            Self::CherryPick { .. } => crate::spi::patch::ReviewCapability::CherryPick,
            Self::ApplySuggestions { .. } => crate::spi::patch::ReviewCapability::ApplySuggestions,
            Self::BuildIntegration { .. } => crate::spi::patch::ReviewCapability::BuildIntegration,
            Self::BuildSpeculativeIntegration { .. } => {
                crate::spi::patch::ReviewCapability::SpeculativeIntegration
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewOperationRequest {
    pub version: u32,
    /// Shell-owned BLAKE3 identity (64 lowercase hexadecimal digits).
    pub operation_id: String,
    pub repository_id: String,
    pub target_ref: String,
    pub operation: ReviewOperation,
    pub signature: crate::spi::patch::ReviewSignature,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReviewEffect {
    Applied {
        commit: String,
        target_commit: String,
    },
    NotApplied {
        target_commit: String,
    },
    Uncertain {
        message: String,
    },
}

/// Most commits a provider lists for one revision range.
pub const MAX_REVISION_COMMITS: usize = 256;

/// Interdiff of two revisions with base movement removed: the old change
/// (`old_base..old_commit`) is rebased onto `new_base` and compared with
/// `new_commit`. New-side coordinates are exact `new_commit` blob lines.
// r[impl kiln.review.interdiff]
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterdiffRequest {
    pub old_base: String,
    pub old_commit: String,
    pub new_base: String,
    pub new_commit: String,
    pub limits: crate::spi::patch::DiffLimits,
    #[serde(default = "crate::defaults::exact_whitespace")]
    pub whitespace: crate::spi::patch::WhitespaceMode,
}

/// Why an exact interdiff cannot be produced; the shell falls back explicitly.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterdiffUnavailable {
    Unsupported,
    ConflictedRebase,
    MissingCommit,
    NoChangeIds,
    ChangeMissing,
    ChangeAmbiguous,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Interdiff {
    Exact {
        comparison: crate::spi::patch::CommitComparison,
    },
    Unavailable {
        reason: InterdiffUnavailable,
        message: String,
    },
}

/// One commit of a revision range; `change_id` is a provider observation
/// (e.g. a Jujutsu `change-id` commit header), never a Kiln identity.
// r[impl kiln.review.commit_range]
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionCommit {
    pub commit: String,
    pub parents: Vec<String>,
    pub summary: String,
    pub change_id: Option<String>,
}

/// First-parent commits of `base..head`, oldest first.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionCommits {
    pub base: String,
    pub head: String,
    pub commits: Vec<RevisionCommit>,
    /// `base` is not a first-parent ancestor of `head`, or the bound was hit.
    pub incomplete: bool,
}

/// Optional read-only inspection extensions for a [`ChangeReviewPort`] provider.
pub trait ChangeReviewReadExtensions {
    /// Providers without an exact interdiff report it as unavailable.
    fn interdiff(&self, _request: &InterdiffRequest) -> crate::spi::patch::ReviewResult<Interdiff> {
        Ok(Interdiff::Unavailable {
            reason: InterdiffUnavailable::Unsupported,
            message: "provider does not compute interdiffs".into(),
        })
    }

    fn revision_commits(
        &self,
        _base: &str,
        _head: &str,
        _limit: usize,
    ) -> crate::spi::patch::ReviewResult<RevisionCommits> {
        Err(crate::spi::patch::ReviewError {
            kind: crate::spi::patch::ReviewErrorKind::Unsupported,
            message: "provider does not list revision commits".into(),
        })
    }

    /// Optional read-only local pointer observation, never session-body evidence.
    fn session_traces(
        &self,
        _commit: &str,
    ) -> crate::spi::patch::ReviewResult<kiln_review_core::change_review::RevisionSessionTraces>
    {
        Err(crate::spi::patch::ReviewError {
            kind: crate::spi::patch::ReviewErrorKind::Unsupported,
            message: "provider does not read session trace pointers".into(),
        })
    }

    /// Exact blob bytes, or `None` when the blob exceeds `max_bytes`.
    fn blob(&self, _id: &str, _max_bytes: u32) -> crate::spi::patch::ReviewResult<Option<Vec<u8>>> {
        Err(crate::spi::patch::ReviewError {
            kind: crate::spi::patch::ReviewErrorKind::Unsupported,
            message: "provider does not read blobs".into(),
        })
    }
}

/// Authorization/policy belongs to the shell. Every mutation requires its
/// durable exact request; providers must reject identity reuse and fail closed.
pub trait ChangeReviewPort: ChangeReviewReadExtensions {
    fn info(&self) -> crate::spi::patch::ReviewProviderInfo;
    fn inspect(
        &self,
        commit: &str,
        target_ref: &str,
    ) -> crate::spi::patch::ReviewResult<crate::spi::patch::CommitInspection>;
    fn compare(
        &self,
        request: &crate::spi::patch::CompareRequest,
    ) -> crate::spi::patch::ReviewResult<crate::spi::patch::CommitComparison>;
    fn execute(
        &self,
        request: &ReviewOperationRequest,
    ) -> crate::spi::patch::ReviewResult<ReviewEffect>;
    fn reconcile(
        &self,
        request: &ReviewOperationRequest,
    ) -> crate::spi::patch::ReviewResult<ReviewEffect>;
}
