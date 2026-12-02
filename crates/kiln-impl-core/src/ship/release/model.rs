//! Wire contracts for verified-PR publication, integration and source status.

pub const PUBLICATION_SCHEMA: &str = "kiln.implementation-publication.v1";
pub const MAX_BRANCH_BYTES: usize = 128;
pub const MAX_TITLE_BYTES: usize = 256;
pub const MAX_BODY_BYTES: usize = 16_384;
pub const INTEGRATION_SCHEMA: &str = "kiln.implementation-integration.v1";
pub const SOURCE_STATUS_SCHEMA: &str = "kiln.implementation-source-status.v1";

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationPlan {
    pub schema: alloc::string::String,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub handoff: crate::types::ContentId,
    pub verification: crate::types::ContentId,
    pub repository: alloc::string::String,
    pub base: crate::types::ExternalRef,
    /// Target branch name for the pull request.
    pub base_branch: alloc::string::String,
    pub candidate: crate::types::ExternalRef,
    pub tree: crate::types::ExternalRef,
    pub branch: alloc::string::String,
    pub title: alloc::string::String,
    pub body: alloc::string::String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationPhase {
    Prepared,
    BranchPublished,
    PullRequestPublished,
    Integrated,
    SourceReconciled,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationRecord {
    pub schema: alloc::string::String,
    pub plan: PublicationPlan,
    pub phase: PublicationPhase,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote_head: Option<crate::types::ExternalRef>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub pull_request: Option<crate::types::ExternalRef>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub integration: Option<IntegrationReceipt>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_status: Option<SourceStatusReceipt>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceAction {
    Close,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceStatusPlan {
    pub schema: alloc::string::String,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub integration: crate::types::ContentId,
    pub source: crate::SourceRef,
    pub action: SourceAction,
    /// Explicitly admitted provider revision for the later closed observation.
    /// A newer unrelated edit/reopen cannot silently satisfy this operation.
    pub expected_observed_revision: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceStatusReceipt {
    pub schema: alloc::string::String,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub integration: crate::types::ContentId,
    pub source: crate::SourceRef,
    pub state: alloc::string::String,
    /// Provider-observed source update sequence, not the admitted webhook hash.
    pub observed_revision: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationReceipt {
    pub schema: alloc::string::String,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub handoff: crate::types::ContentId,
    pub verification: crate::types::ContentId,
    pub candidate: crate::types::ExternalRef,
    pub pull_request: crate::types::ExternalRef,
    pub merge_commit: crate::types::ExternalRef,
    pub base_ref: alloc::string::String,
    pub base_head: crate::types::ExternalRef,
    pub mapping: IntegrationMapping,
}

/// Provider-observed mapping for the supported exact two-parent merge. The
/// provider separately checks ordered parents and final target ancestry.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationMapping {
    pub expected_base: crate::types::ExternalRef,
    pub candidate_tree: crate::types::ExternalRef,
    pub landed_tree: crate::types::ExternalRef,
}
