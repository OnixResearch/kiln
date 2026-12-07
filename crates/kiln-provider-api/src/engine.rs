#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProviderRequest {
    pub effect_id: kiln_types::EffectId,
    pub idempotency_key: kiln_types::ExternalRef,
    pub payload_identity: kiln_types::ExternalRef,
}

pub trait ProviderPort {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile;
    fn dispatch(
        &mut self,
        request: &ProviderRequest,
    ) -> kiln_types::CoreResult<kiln_ci_core::provider::ProviderObservation>;
    fn reconcile(
        &mut self,
        effect_id: &kiln_types::EffectId,
    ) -> kiln_types::CoreResult<kiln_ci_core::provider::ProviderObservation>;
}

pub trait SourcePort: ProviderPort {}
pub trait CollaborationPort: ProviderPort {}
pub trait TriggerPort: ProviderPort {}
pub trait StatusPort: ProviderPort {}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum WorkflowExchangeOperation {
    Dispatch,
    RecoverDispatch,
    Observe,
    Cancel,
    Pause,
    Resume,
    ReadLog,
    Reconcile,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WorkflowExchangeRequest {
    pub operation: WorkflowExchangeOperation,
    pub body_identity: kiln_types::ContentId,
    pub body: Vec<u8>,
    pub max_response_bytes: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WorkflowExchangeResponse {
    pub body: Vec<u8>,
    pub log_bytes: Vec<u8>,
    pub disconnected_after_acceptance: bool,
}

pub trait WorkflowExchangePort {
    fn exchange(
        &mut self,
        request: WorkflowExchangeRequest,
    ) -> crate::PortResult<WorkflowExchangeResponse>;
}

/// Persisted run context projected to workers for source and approval admission.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDispatchBinding {
    pub run_id: String,
    pub project_id: String,
    pub source: kiln_ci_core::source::SourceResolution,
    pub untrusted: Option<kiln_ci_core::untrusted::UntrustedGate>,
}

pub trait WorkflowPort {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile;
    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> crate::PortResult<kiln_ci_core::workflow::WorkflowObservation>;
    fn recover_dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> crate::PortResult<kiln_ci_core::workflow::WorkflowObservation>;
    fn observe(
        &mut self,
        effect_id: &kiln_types::EffectId,
    ) -> crate::PortResult<kiln_ci_core::workflow::WorkflowObservation>;
    fn control(
        &mut self,
        request: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> crate::PortResult<kiln_ci_core::workflow::WorkflowObservation>;
    fn read_log(
        &mut self,
        request: &kiln_ci_core::workflow::WorkflowLogReadRequest,
    ) -> crate::PortResult<kiln_ci_core::workflow::WorkflowLogChunk>;
    fn reconcile(
        &mut self,
        effect_id: &kiln_types::EffectId,
    ) -> crate::PortResult<kiln_ci_core::workflow::WorkflowObservation>;
}

pub trait DiscoveryPort {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile;
    fn discover(
        &mut self,
        plan: &kiln_ci_core::discovery::DiscoveryEffectPlan,
    ) -> crate::PortResult<kiln_ci_core::discovery::DiscoveryObservation>;
    fn discover_with_cancellation(
        &mut self,
        plan: &kiln_ci_core::discovery::DiscoveryEffectPlan,
        cancellation: &core::sync::atomic::AtomicBool,
    ) -> crate::PortResult<kiln_ci_core::discovery::DiscoveryObservation>;
    fn observe(
        &mut self,
        effect_id: &kiln_types::EffectId,
    ) -> crate::PortResult<kiln_ci_core::discovery::DiscoveryObservation>;
    fn reconcile(
        &mut self,
        plan: &kiln_ci_core::discovery::DiscoveryEffectPlan,
    ) -> crate::PortResult<kiln_ci_core::discovery::DiscoveryObservation>;
    fn handoff_gc_roots(
        &mut self,
        plan: &kiln_ci_core::discovery::DiscoveryEffectPlan,
        durable_tasks: &std::collections::BTreeSet<kiln_types::TaskId>,
    ) -> crate::PortResult<Vec<kiln_ci_core::discovery::TaskProposal>>;
    fn cleanup_gc_roots(
        &mut self,
        plan: &kiln_ci_core::discovery::DiscoveryEffectPlan,
    ) -> crate::PortResult<kiln_ci_core::discovery::DiscoveryObservation>;
}

pub trait BuildPort {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile;
    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::build::BuildEffectPlan,
    ) -> crate::PortResult<kiln_ci_core::build::BuildEvaluationObservation>;
    fn dispatch_with_cancellation(
        &mut self,
        plan: &kiln_ci_core::build::BuildEffectPlan,
        cancellation: &core::sync::atomic::AtomicBool,
    ) -> crate::PortResult<kiln_ci_core::build::BuildEvaluationObservation>;
    fn observe(
        &mut self,
        effect_id: &kiln_types::EffectId,
    ) -> crate::PortResult<kiln_ci_core::build::BuildEvaluationObservation>;
    fn read_log(
        &mut self,
        request: &kiln_ci_core::build::BuildLogReadRequest,
    ) -> crate::PortResult<kiln_ci_core::build::BuildLogChunk>;
    fn reconcile(
        &mut self,
        plan: &kiln_ci_core::build::BuildEffectPlan,
    ) -> crate::PortResult<kiln_ci_core::build::BuildEvaluationObservation>;
}

// r[impl kiln.providers.port_ownership]
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SourceRepositoryBackend {
    Git,
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SourceRepositoryObservation {
    pub repository: kiln_types::ExternalRef,
    pub backend: SourceRepositoryBackend,
    pub operation: Option<kiln_types::ExternalRef>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SourceResolutionObservation {
    pub symbolic: kiln_types::ExternalRef,
    pub native_change: Option<kiln_types::ExternalRef>,
    pub exact_revisions: Vec<kiln_types::ExternalRef>,
    pub alias: Option<kiln_types::Alias>,
    pub conflicted_alias: bool,
    pub divergent_change: bool,
}

pub trait SourceRepositoryPort {
    fn observe(&self) -> crate::PortResult<SourceRepositoryObservation>;
    fn resolve(
        &self,
        symbolic: &kiln_types::ExternalRef,
    ) -> crate::PortResult<SourceResolutionObservation>;
    fn acquire_canonical_manifest(
        &self,
        commit: &kiln_types::ExternalRef,
    ) -> crate::PortResult<Vec<u8>>;
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PijulReadRequest {
    pub channel: kiln_types::ExternalRef,
    pub limits: kiln_ci_core::source::PijulSnapshotLimits,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PijulReadObservation {
    pub repository: kiln_types::ExternalRef,
    pub channel: kiln_types::ExternalRef,
    pub observed_state_before: kiln_types::ExternalRef,
    pub observed_state_after: kiln_types::ExternalRef,
    pub change_sequence: Vec<kiln_types::ExternalRef>,
    pub format_cohort: kiln_types::ExternalRef,
    pub entries: Vec<kiln_ci_core::source::PijulSnapshotEntry>,
}

// r[impl kiln.source.pijul_adapter]
pub trait PijulRepositoryPort {
    fn discover_channels(
        &self,
        max_channels: usize,
    ) -> crate::PortResult<Vec<kiln_types::ExternalRef>>;
    fn resolve_and_acquire(
        &self,
        request: &PijulReadRequest,
    ) -> crate::PortResult<PijulReadObservation>;
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CollaborationMutationOutcome {
    Applied(Box<kiln_review_core::cob::CobObservation>),
    Denied,
    Cancelled,
    TimedOut,
    ProviderError,
    Unknown,
}

pub trait CollaborationMutationPort {
    fn observe(
        &mut self,
        plan: &kiln_review_core::cob::CobEffectPlan,
    ) -> crate::PortResult<kiln_review_core::cob::CobObservation>;
    fn acquire_signer(&mut self, actor: &kiln_types::ExternalRef) -> crate::PortResult<()>;
    fn preview(&mut self, plan: &kiln_review_core::cob::CobEffectPlan) -> crate::PortResult<()>;
    fn dispatch(
        &mut self,
        plan: &kiln_review_core::cob::CobEffectPlan,
    ) -> crate::PortResult<CollaborationMutationOutcome>;
    fn reconcile(
        &mut self,
        plan: &kiln_review_core::cob::CobEffectPlan,
    ) -> crate::PortResult<CollaborationMutationOutcome>;
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum RemoteTransportObservation {
    Observation(Box<kiln_ci_core::remote::RemoteObservation>),
    DisconnectedAfterAcceptance {
        action: kiln_types::ExternalRef,
        operation: Option<kiln_types::ExternalRef>,
    },
}

pub trait RemoteExecutionPort {
    fn upload(&mut self, action: &kiln_ci_core::remote::RemoteAction) -> crate::PortResult<()>;
    fn execute(
        &mut self,
        action: &kiln_ci_core::remote::RemoteAction,
    ) -> crate::PortResult<RemoteTransportObservation>;
    fn cancel(
        &mut self,
        operation: &kiln_types::ExternalRef,
    ) -> crate::PortResult<RemoteTransportObservation>;
}

pub trait RemoteLifecyclePort: RemoteExecutionPort {
    fn poll(
        &mut self,
        operation: &kiln_types::ExternalRef,
    ) -> crate::PortResult<RemoteTransportObservation>;
    fn wait(
        &mut self,
        operation: &kiln_types::ExternalRef,
    ) -> crate::PortResult<RemoteTransportObservation>;
    fn download(
        &mut self,
        output: &kiln_types::ExternalRef,
        max_bytes: usize,
    ) -> crate::PortResult<Vec<u8>>;
    fn read_log(
        &mut self,
        log: &kiln_types::ExternalRef,
        max_bytes: usize,
    ) -> crate::PortResult<Vec<u8>>;
}
