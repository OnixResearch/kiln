#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerEventKind {
    Push,
    Patch,
    Tag,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TriggerRequest {
    pub repository: kiln_types::ExternalRef,
    pub actor: kiln_types::ExternalRef,
    pub before: Option<kiln_types::ExternalRef>,
    pub after: kiln_types::ExternalRef,
    pub branch: Option<kiln_types::Alias>,
    pub patch: Option<kiln_types::ExternalRef>,
    pub event: TriggerEventKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerTerminal {
    Success,
    Failure,
    Denied,
    Cancelled,
    TimedOut,
    ProviderError,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TriggerRun {
    pub run_id: kiln_types::RunId,
    pub terminal: TriggerTerminal,
    pub log_url: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerWaitMode {
    Wait,
    Poll,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TriggerLifecyclePolicy {
    pub mode: TriggerWaitMode,
    pub max_polls: usize,
}

pub trait TriggerIntakePort {
    fn accept(&mut self, trigger: TriggerRequest) -> PortResult<TriggerRun>;
    fn observe(
        &mut self,
        accepted: &TriggerRun,
        policy: TriggerLifecyclePolicy,
    ) -> PortResult<TriggerRun>;
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EventAppendRequest {
    pub stream: kiln_types::ExternalRef,
    pub expected_revision: u64,
    pub records: Vec<kiln_ci_core::operations::JournalRecord>,
    pub outbox: Vec<kiln_ci_core::operations::OutboxRecord>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EventStoreSnapshot {
    pub records: Vec<kiln_ci_core::operations::JournalRecord>,
    pub outbox: Vec<kiln_ci_core::operations::OutboxRecord>,
}

pub trait EventStorePort {
    fn append(&mut self, request: &EventAppendRequest) -> Result<u64, PortFailure>;

    fn load(
        &self,
        stream: &kiln_types::ExternalRef,
        max_records: usize,
    ) -> Result<EventStoreSnapshot, PortFailure>;
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NotificationRequest {
    pub effect_id: kiln_types::EffectId,
    pub run_id: kiln_types::RunId,
    pub outcome: kiln_ci_core::domain::Outcome,
    pub notification_policy: kiln_types::ExternalRef,
    pub endpoint_profile: kiln_types::ExternalRef,
    pub body_identity: kiln_types::ContentId,
    pub idempotency_key: kiln_types::ExternalRef,
    pub body: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum NotificationOutcome {
    Accepted,
    Rejected,
    RateLimited,
    TimedOut,
    ProviderError,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NotificationObservation {
    pub effect_id: kiln_types::EffectId,
    pub endpoint_profile: kiln_types::ExternalRef,
    pub body_identity: kiln_types::ContentId,
    pub outcome: NotificationOutcome,
    pub external_reference: Option<kiln_types::ExternalRef>,
    pub retryable: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InfrastructureFailure {
    pub code: String,
    pub message: String,
}

// r[impl kiln.providers.error_ownership]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PortFailure {
    Domain(kiln_types::Diagnostic),
    Infrastructure(InfrastructureFailure),
    Retryable(InfrastructureFailure),
    TimedOut(InfrastructureFailure),
    Cancelled(InfrastructureFailure),
    Unknown(InfrastructureFailure),
}

pub type PortResult<T> = Result<T, PortFailure>;

impl PortFailure {
    #[must_use]
    pub fn domain(code: impl AsRef<str>, field: impl AsRef<str>, message: impl AsRef<str>) -> Self {
        Self::Domain(kiln_types::Diagnostic::new(
            code.as_ref(),
            field.as_ref(),
            message.as_ref(),
        ))
    }

    #[must_use]
    pub fn infrastructure(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Infrastructure(InfrastructureFailure {
            code: code.into(),
            message: message.into(),
        })
    }

    #[must_use]
    pub const fn disposition(&self) -> kiln_ci_core::provider::ProviderFailureDisposition {
        let class = match self {
            Self::Domain(_) => kiln_ci_core::provider::ProviderFailureClass::Domain,
            Self::Infrastructure(_) => kiln_ci_core::provider::ProviderFailureClass::Infrastructure,
            Self::Retryable(_) => {
                kiln_ci_core::provider::ProviderFailureClass::RetryableInfrastructure
            }
            Self::TimedOut(_) => kiln_ci_core::provider::ProviderFailureClass::TimedOut,
            Self::Cancelled(_) => kiln_ci_core::provider::ProviderFailureClass::Cancelled,
            Self::Unknown(_) => kiln_ci_core::provider::ProviderFailureClass::Unknown,
        };
        kiln_ci_core::provider::classify_provider_failure(class)
    }
}

impl From<kiln_types::Diagnostic> for PortFailure {
    fn from(error: kiln_types::Diagnostic) -> Self {
        Self::Domain(error)
    }
}

pub trait NotificationPort {
    fn deliver(
        &mut self,
        request: &NotificationRequest,
    ) -> Result<NotificationObservation, PortFailure>;

    fn reconcile(
        &mut self,
        effect_id: &kiln_types::EffectId,
    ) -> Result<NotificationObservation, PortFailure>;
}

pub trait EvidencePort: crate::engine::ProviderPort {}

pub trait GatePort {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile;
    fn evaluate(
        &mut self,
        plan: &kiln_ci_core::gating::GateEffectPlan,
    ) -> PortResult<kiln_ci_core::gating::GateEvaluationObservation>;
    fn reconcile(
        &mut self,
        plan: &kiln_ci_core::gating::GateEffectPlan,
    ) -> PortResult<kiln_ci_core::gating::GateEvaluationObservation>;
}

// r[impl kiln.patchgate.request]
// r[impl kiln.patchgate.nonclaims]
/// Isolated review evidence under the collaboration role, without mutation authority.
pub trait ReviewPort {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile;
    fn review(
        &mut self,
        plan: &kiln_review_core::review::ReviewEffectPlan,
    ) -> PortResult<kiln_review_core::review::ReviewEvaluationObservation>;
    fn review_with_cancellation(
        &mut self,
        plan: &kiln_review_core::review::ReviewEffectPlan,
        cancellation: &core::sync::atomic::AtomicBool,
    ) -> PortResult<kiln_review_core::review::ReviewEvaluationObservation>;
    fn reconcile(
        &self,
        plan: &kiln_review_core::review::ReviewEffectPlan,
        prior: &kiln_review_core::review::ReviewEvaluationObservation,
        report: &[u8],
    ) -> PortResult<kiln_review_core::review::ReviewEvaluationObservation>;
}

pub fn role_matches_port(
    profile: &kiln_ci_core::provider::CapabilityProfile,
    expected: kiln_ci_core::provider::ProviderRole,
) -> kiln_types::CoreResult<()> {
    if profile.role != expected {
        return Err(kiln_types::Diagnostic::new(
            "provider_role_mismatch",
            "provider.role",
            "provider profile does not match the selected narrow port",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn roles_remain_distinct() {
        assert_ne!(
            kiln_ci_core::provider::ProviderRole::Source,
            kiln_ci_core::provider::ProviderRole::Collaboration
        );
        assert_ne!(
            kiln_ci_core::provider::ProviderRole::Discovery,
            kiln_ci_core::provider::ProviderRole::Workflow
        );
        assert_ne!(
            kiln_ci_core::provider::ProviderRole::Discovery,
            kiln_ci_core::provider::ProviderRole::Build
        );
        assert_ne!(
            kiln_ci_core::provider::ProviderRole::Workflow,
            kiln_ci_core::provider::ProviderRole::Build
        );
    }

    // r[verify kiln.providers.error_ownership]
    #[test]
    fn infrastructure_outcomes_remain_distinct() {
        let failure = super::InfrastructureFailure {
            code: "fixture".to_string(),
            message: "fixture infrastructure result".to_string(),
        };
        assert_ne!(
            super::PortFailure::TimedOut(failure.clone()),
            super::PortFailure::Cancelled(failure.clone())
        );
        assert_ne!(
            super::PortFailure::Infrastructure(failure.clone()),
            super::PortFailure::Unknown(failure.clone())
        );
        assert_eq!(
            super::PortFailure::Infrastructure(failure.clone()).disposition(),
            kiln_ci_core::provider::ProviderFailureDisposition::ProviderFailure
        );
        assert_eq!(
            super::PortFailure::Retryable(failure.clone()).disposition(),
            kiln_ci_core::provider::ProviderFailureDisposition::RetryInfrastructure
        );
        assert_eq!(
            super::PortFailure::Unknown(failure).disposition(),
            kiln_ci_core::provider::ProviderFailureDisposition::ReconcileUnknown
        );
    }
}
