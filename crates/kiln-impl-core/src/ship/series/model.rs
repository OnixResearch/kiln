//! Wire contracts and admission input types for stacked publication.

pub const STACK_SCHEMA: &str = "kiln.implementation-stack.v1";
pub const LAYER_VERIFICATION_SCHEMA: &str = "kiln.implementation-stack-layer-verification.v1";
pub const STACK_PUBLICATION_SCHEMA: &str = "kiln.implementation-stack-publication.v1";
pub const STACK_INTEGRATION_SCHEMA: &str = "kiln.implementation-stack-integration.v1";
/// A GitHub stack holds at least two pull requests.
pub const MIN_STACK_LAYERS: usize = 2;
/// Kiln's bound on layers; GitHub admits up to 100.
pub const MAX_STACK_LAYERS: usize = 16;
/// Largest refusal or unknown code a gate state may carry.
pub const MAX_STATE_CODE_BYTES: usize = 128;
pub(super) const BRANCH_DOMAIN: &[u8] = b"kiln.implementation-stack-branch.v1\0";
/// Gate code of an integrated layer above one that has not landed.
pub const OUT_OF_ORDER: &str = "implementation_stack_out_of_order";

/// Where a verified attempt is published. The single pull request is the default.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationRoute {
    /// The existing single verified pull request (#47).
    #[default]
    PullRequest,
    /// One GitHub stack of exact layer pull requests.
    GithubStack,
    /// Refused until an Origin collaboration adapter is admitted.
    OriginStack,
}

/// Canonical CI for one exact lower layer of the attempt's verified candidate.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerVerification {
    pub schema: alloc::string::String,
    pub handoff: crate::types::ContentId,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub position: u32,
    pub candidate: crate::types::ExternalRef,
    pub tree: crate::types::ExternalRef,
    /// The commit this layer builds on: the base, or the candidate below.
    pub parent: crate::types::ExternalRef,
    pub verification_profile: crate::types::ContentId,
    pub run: kiln_ci_core::ci_facts::CiFact,
}

/// One layer: an exact candidate on its parent, with its own branch and pull request.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackLayerPlan {
    /// 1-based position; 1 is the bottom, next to the trunk.
    pub position: u32,
    pub candidate: crate::types::ExternalRef,
    pub tree: crate::types::ExternalRef,
    pub parent: crate::types::ExternalRef,
    /// The attempt's verification for the top layer, a layer verification otherwise.
    pub verification: crate::types::ContentId,
    pub branch: alloc::string::String,
    /// The trunk for the bottom layer, the branch below otherwise.
    pub base_branch: alloc::string::String,
    pub title: alloc::string::String,
    pub body: alloc::string::String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackPlan {
    pub schema: alloc::string::String,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub handoff: crate::types::ContentId,
    pub verification: crate::types::ContentId,
    pub repository: alloc::string::String,
    /// The exact trunk commit the verified attempt builds on.
    pub base: crate::types::ExternalRef,
    pub trunk_branch: alloc::string::String,
    /// Bottom to top.
    pub layers: alloc::vec::Vec<StackLayerPlan>,
}

/// Bundled inputs for stack plan admission.
#[derive(Clone, Copy, Debug)]
pub struct StackPlanInput<'a> {
    pub work: &'a crate::ImplementationWork,
    pub attempt: &'a crate::ImplementationAttempt,
    pub handoff: &'a crate::CandidateHandoff,
    pub verification: &'a crate::CandidateVerification,
    pub layer_verifications: &'a [crate::LayerVerification],
    pub plan: &'a crate::StackPlan,
}

/// The provider identities a shell retained after publishing an admitted plan.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackPublication {
    pub schema: alloc::string::String,
    /// The admitted plan identity.
    pub stack: crate::types::ContentId,
    pub provider_stack: crate::types::ExternalRef,
    /// Bottom to top, one per layer.
    pub pull_requests: alloc::vec::Vec<crate::types::ExternalRef>,
}

/// One layer's observed landing state, derived by the shell from the exact
/// recovered merge or the #48 landing observation of that layer.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayerState {
    Ready,
    Integrated,
    Refused { code: alloc::string::String },
    Unknown { code: alloc::string::String },
}

/// Whether one layer may land, and if not, which layer decides.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "gate", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayerGate {
    /// This layer and every layer below are ready or integrated.
    MayLand,
    Integrated,
    Blocked {
        layer: u32,
        code: alloc::string::String,
    },
    Unknown {
        layer: u32,
        code: alloc::string::String,
    },
}

/// One layer's recovered merge.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackLayerIntegration {
    pub position: u32,
    pub pull_request: crate::types::ExternalRef,
    pub candidate: crate::types::ExternalRef,
    pub merge_commit: crate::types::ExternalRef,
    /// `expected_base` is the merge's first parent.
    pub mapping: crate::IntegrationMapping,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackIntegration {
    pub schema: alloc::string::String,
    pub stack: crate::types::ContentId,
    /// A contiguous prefix from the bottom.
    pub layers: alloc::vec::Vec<StackLayerIntegration>,
}

/// An admitted integration prefix; `complete` only when every layer landed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedStackIntegration {
    pub identity: crate::types::ContentId,
    pub integrated_layers: usize,
    pub complete: bool,
}
