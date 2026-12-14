//! Wire contracts for non-PR native Git publication and integration.

pub const NATIVE_GIT_SCHEMA: &str = "kiln.implementation-native-git.v1";
pub const NATIVE_GIT_RECEIPT_SCHEMA: &str = "kiln.implementation-native-git-receipt.v1";

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeGitPlan {
    pub schema: alloc::string::String,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub handoff: crate::types::ContentId,
    pub verification: crate::types::ContentId,
    pub review: crate::types::ContentId,
    pub checks: crate::types::ContentId,
    pub policy: crate::types::ContentId,
    pub repository: alloc::string::String,
    pub remote_identity: crate::types::ContentId,
    pub provider_profile: alloc::string::String,
    /// Native delivery only creates an unoccupied candidate branch.
    pub branch_expected_old: Option<crate::types::ExternalRef>,
    pub branch_ref: alloc::string::String,
    pub target_ref: alloc::string::String,
    pub expected_old_target: crate::types::ExternalRef,
    pub candidate: crate::types::ExternalRef,
    pub tree: crate::types::ExternalRef,
    pub branch_operation: crate::types::ContentId,
    pub integration_operation: crate::types::ContentId,
}

impl NativeGitPlan {
    /// Return `true` when both plans target the exact same native Git route and inputs.
    #[must_use]
    pub fn same_route(&self, other: &Self) -> bool {
        self.schema == other.schema
            && self.work_identity == other.work_identity
            && self.work_revision == other.work_revision
            && self.attempt == other.attempt
            && self.fence == other.fence
            && self.handoff == other.handoff
            && self.verification == other.verification
            && self.policy == other.policy
            && self.repository == other.repository
            && self.remote_identity == other.remote_identity
            && self.provider_profile == other.provider_profile
            && self.branch_expected_old == other.branch_expected_old
            && self.branch_ref == other.branch_ref
            && self.target_ref == other.target_ref
            && self.expected_old_target == other.expected_old_target
            && self.candidate == other.candidate
            && self.tree == other.tree
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeGitPhase {
    Prepared,
    BranchPublished,
    IntegrationPending,
    Integrated,
    Unknown,
    Blocked,
}

/// Provider observation remains separate from Kiln's acceptance decision.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativeGitObservation {
    Branch {
        remote: crate::types::ContentId,
        branch_ref: alloc::string::String,
        commit: crate::types::ExternalRef,
    },
    Target {
        remote: crate::types::ContentId,
        target_ref: alloc::string::String,
        previous: crate::types::ExternalRef,
        resulting: crate::types::ExternalRef,
    },
    Unknown {
        operation: crate::types::ContentId,
        reason: alloc::string::String,
    },
    Rejected {
        operation: crate::types::ContentId,
        code: alloc::string::String,
        reason: alloc::string::String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeGitReceipt {
    pub schema: alloc::string::String,
    pub plan: crate::types::ContentId,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub handoff: crate::types::ContentId,
    pub verification: crate::types::ContentId,
    pub review: crate::types::ContentId,
    pub checks: crate::types::ContentId,
    pub policy: crate::types::ContentId,
    pub repository: alloc::string::String,
    pub remote_identity: crate::types::ContentId,
    pub provider_profile: alloc::string::String,
    pub branch_expected_old: Option<crate::types::ExternalRef>,
    pub branch_ref: alloc::string::String,
    pub target_ref: alloc::string::String,
    pub expected_old_target: crate::types::ExternalRef,
    pub candidate: crate::types::ExternalRef,
    pub tree: crate::types::ExternalRef,
    pub branch_operation: crate::types::ContentId,
    pub integration_operation: crate::types::ContentId,
    pub resulting_commit: crate::types::ExternalRef,
}

/// Shell observations rechecked immediately before receipt admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeGitCurrentness {
    pub authority: bool,
    pub policy: bool,
    pub review: bool,
}

/// Bundled inputs for native Git receipt admission.
#[derive(Clone, Copy, Debug)]
pub struct NativeGitReceiptInput<'a> {
    pub work: &'a crate::ImplementationWork,
    pub attempt: &'a crate::ImplementationAttempt,
    pub plan: &'a crate::NativeGitPlan,
    pub plan_id: &'a crate::types::ContentId,
    pub receipt: &'a crate::NativeGitReceipt,
    pub current: crate::NativeGitCurrentness,
}
