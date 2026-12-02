use alloc::string::ToString;

pub const DISPATCH_PLAN_SCHEMA: &str = "kiln.implementation-dispatch-plan.v2";
pub const MAX_DISPATCH_PATHS: usize = 64;
pub const MAX_DISPATCH_EFFECTS: usize = 16;
pub const MAX_DISPATCH_TOKENS: u64 = 10_000_000;
pub const MAX_DISPATCH_INVOCATIONS: u32 = 1_000;
/// The only provider profile that may run a plan in an interactive worktree.
pub const INTERACTIVE_PROVIDER_PROFILE: &str = "herdr-interactive";
/// Operator policy effect that permits a work item to run in an interactive agent.
pub const INTERACTIVE_AGENT_EFFECT: &str = "interactive_agent";

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceIsolation {
    /// A provider-owned disposable snapshot; no ambient host directory.
    IsolatedSnapshot,
    /// A fresh worktree at the exact base on an operator machine, driven by an
    /// interactive agent session with that machine's network and credentials.
    InteractiveWorktree,
}

impl WorkspaceIsolation {
    /// Canonical label hashed into the plan identity.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::IsolatedSnapshot => "isolated_snapshot",
            Self::InteractiveWorktree => "interactive_worktree",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchWorkspace {
    pub identity: crate::types::ContentId,
    pub isolation: WorkspaceIsolation,
    /// The worker route never receives a network device or network policy.
    pub network: bool,
    /// Publisher, forge and host credentials remain outside the worker.
    pub credentials: bool,
    /// The projected workspace this plan prepares, when it uses one. Absent,
    /// the plan keeps the full-tree route and its earlier identity.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub projection: Option<kiln_ci_core::workspace_pin::WorkspacePin>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchControls {
    pub cancel: bool,
    pub pause: bool,
    pub resume: bool,
}

/// Exact provider facts selected for the explicit implementation worker route.
/// These references retain provider grants; they do not grant resources.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchExecutionBindings {
    pub requirements: crate::inventory::WorkNeedsAttachment,
    pub attempt: crate::inventory::AttemptBinding,
    /// Native prepared request profile, distinct from the stable agent definition.
    /// Absence selects the explicit historical transport-v1 compatibility cohort.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub native_request_profile: Option<crate::types::ContentId>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplementationDispatchPlan {
    pub schema: alloc::string::String,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub attempt_identity: crate::types::ContentId,
    pub fence: u64,
    pub repository: alloc::string::String,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub base: Option<crate::types::ExternalRef>,
    pub workspace: DispatchWorkspace,
    pub provider_profile: crate::types::ProviderProfileId,
    pub permitted_paths: alloc::vec::Vec<alloc::string::String>,
    pub permitted_effects: alloc::collections::BTreeSet<alloc::string::String>,
    pub controls: DispatchControls,
    pub deadline_minutes: u32,
    pub token_budget: u64,
    pub invocation_budget: u32,
    pub expected_output: crate::types::ContentId,
    /// Absence is the explicit legacy configured-route compatibility profile;
    /// it conveys no model-service or physical-allocation qualification.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub execution: Option<DispatchExecutionBindings>,
}

/// Durable proof that one exact request byte string was bound to an admitted plan.
/// The request embeds the plan id, so this seal is separate and persisted before transport.
pub const DISPATCH_REQUEST_BINDING_SCHEMA: &str = "kiln.implementation-dispatch-request-binding.v1";

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchRequestBinding {
    pub schema: alloc::string::String,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub plan: crate::types::ContentId,
    pub request_digest: crate::types::ContentId,
    pub seal: crate::types::ContentId,
}

impl DispatchRequestBinding {
    pub fn new(
        attempt: &crate::types::ContentId,
        fence: u64,
        plan: &crate::types::ContentId,
        request_digest: &crate::types::ContentId,
    ) -> crate::types::CoreResult<Self> {
        let mut bytes = alloc::vec::Vec::new();
        super::super::push_str(&mut bytes, DISPATCH_REQUEST_BINDING_SCHEMA)?;
        super::super::push_str(&mut bytes, attempt.as_str())?;
        bytes.extend_from_slice(&fence.to_be_bytes());
        super::super::push_str(&mut bytes, plan.as_str())?;
        super::super::push_str(&mut bytes, request_digest.as_str())?;
        let seal =
            crate::types::ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())?;
        Ok(Self {
            schema: DISPATCH_REQUEST_BINDING_SCHEMA.to_string(),
            attempt: attempt.clone(),
            fence,
            plan: plan.clone(),
            request_digest: request_digest.clone(),
            seal,
        })
    }

    pub fn validate_for(
        &self,
        attempt: &crate::types::ContentId,
        fence: u64,
        plan: &crate::types::ContentId,
        request_digest: &crate::types::ContentId,
    ) -> crate::types::CoreResult<()> {
        if self != &Self::new(attempt, fence, plan, request_digest)? {
            return Err(crate::types::Diagnostic::new(
                "implementation_request_binding",
                "dispatch.request",
                "request bytes or plan differ from the retained dispatch seal",
            ));
        }
        Ok(())
    }
}
