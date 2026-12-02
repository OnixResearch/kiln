use alloc::string::ToString;

pub const ATTEMPT_SCHEMA: &str = "kiln.implementation-attempt.v2";
pub const DISPATCH_SCHEMA: &str = "kiln.implementation-dispatch.v1";
pub const MAX_LEASE_MS: u64 = 24 * 60 * 60 * 1_000;
pub const DEFAULT_LEASE_MS: u64 = 60 * 60 * 1_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptPhase {
    Claimed,
    Executing,
    CandidateProduced,
    Verifying,
    Verified,
    Blocked,
    Failed,
    Cancelled,
    Superseded,
}

impl AttemptPhase {
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(
            self,
            Self::Claimed | Self::Executing | Self::CandidateProduced | Self::Verifying
        )
    }

    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Verified | Self::Blocked | Self::Failed | Self::Cancelled | Self::Superseded
        )
    }
}

/// Implementation failure is distinct from provider/infrastructure failure and
/// from an ambiguous outcome that must be reconciled before retry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    Implementation,
    Infrastructure,
    Unknown,
}

/// What happens to an active attempt when its work source version changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupersessionRule {
    /// Freeze and cancel the active attempt; its fence is revoked immediately.
    AbortActive,
    /// The active attempt keeps its frozen contract and may finish, but no new
    /// attempt uses the superseded work version.
    FinishActive,
}

#[derive(Clone, Copy, Debug)]
pub struct PreparePublicationInput<'a> {
    pub work: &'a crate::ImplementationWork,
    pub identity: &'a crate::types::ContentId,
    pub fence: u64,
    pub handoff: &'a crate::CandidateHandoff,
    pub verification: &'a crate::CandidateVerification,
    pub plan: &'a crate::PublicationPlan,
}

#[derive(Clone, Copy, Debug)]
pub struct RecordVerificationInput<'a> {
    pub work: &'a crate::ImplementationWork,
    pub identity: &'a crate::types::ContentId,
    pub fence: u64,
    pub now_ms: u64,
    pub handoff: &'a crate::CandidateHandoff,
    pub verification: &'a crate::CandidateVerification,
}

/// Durable intent to dispatch one admitted attempt exactly once.
///
/// The reservation is created before provider transport. Repeating the same
/// reservation is idempotent; a different plan or profile for the same live
/// attempt is refused. The effect and idempotency identities are deterministic
/// over the attempt, fence, plan and provider profile.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchReservation {
    pub schema: alloc::string::String,
    pub provider_profile: crate::types::ProviderProfileId,
    /// Caller-admitted provider plan identity.
    pub plan: crate::types::ContentId,
    pub effect_id: crate::types::EffectId,
    pub idempotency_key: crate::types::ExternalRef,
    pub reserved_at_ms: u64,
}

impl DispatchReservation {
    pub(super) fn new(
        attempt: &ImplementationAttempt,
        plan: &crate::types::ContentId,
        provider_profile: &crate::types::ProviderProfileId,
        now_ms: u64,
        previous: Option<&crate::types::EffectId>,
    ) -> crate::types::CoreResult<Self> {
        let mut bytes = alloc::vec::Vec::new();
        super::ops::push(&mut bytes, DISPATCH_SCHEMA)?;
        super::ops::push(&mut bytes, attempt.identity.as_str())?;
        bytes.extend_from_slice(&attempt.fence.to_be_bytes());
        super::ops::push(&mut bytes, plan.as_str())?;
        super::ops::push(&mut bytes, provider_profile.as_str())?;
        // A round trip to a previously selected host must not recreate its CAS token.
        if let Some(previous) = previous {
            super::ops::push(&mut bytes, previous.as_str())?;
        }
        let digest =
            crate::types::ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())?;
        Ok(Self {
            schema: DISPATCH_SCHEMA.to_string(),
            provider_profile: provider_profile.clone(),
            plan: plan.clone(),
            effect_id: crate::types::EffectId::new(alloc::format!("dispatch-{}", digest.as_str()))?,
            idempotency_key: crate::types::ExternalRef::new(
                "kiln",
                "implementation-dispatch",
                digest.as_str(),
            )?,
            reserved_at_ms: now_ms,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplementationAttempt {
    pub schema: alloc::string::String,
    /// Deterministic attempt identity over the canonical work key, ordinal and
    /// fence. Never reused.
    pub identity: crate::types::ContentId,
    pub canonical_key: crate::types::ContentId,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    /// Exact base frozen when the claim was admitted.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub base: Option<crate::types::ExternalRef>,
    pub ordinal: u8,
    /// Monotonic per work unit; the only accepted authority for results.
    pub fence: u64,
    pub lease_until_ms: u64,
    /// Host-clock claim time, preserved across restart.
    #[serde(default = "crate::defaults::zero_u64")]
    pub claimed_at_ms: u64,
    /// Host-clock terminal time, absent while the attempt is active.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub ended_at_ms: Option<u64>,
    pub phase: AttemptPhase,
    /// Dispatch reservation recorded before provider transport.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub dispatch: Option<DispatchReservation>,
    /// Exact request bytes sealed to the dispatch plan before any transport.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub dispatch_request_binding: Option<crate::DispatchRequestBinding>,
    pub workflow: Option<crate::types::ExternalRef>,
    pub candidate: Option<crate::types::ExternalRef>,
    /// Complete candidate handoff admitted from host-derived facts.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub handoff: Option<crate::CandidateHandoff>,
    /// Admitted independent verification evidence for the candidate.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub verification: Option<crate::CandidateVerification>,
    /// Prepared publication and remote branch/PR identities, once verified.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub publication: Option<crate::PublicationRecord>,
    /// Opt-in metrics receipt; absent unless explicitly recorded.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub metrics: Option<crate::AttemptMetrics>,
    /// Immutable worker facts, not authority to advance this attempt.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub worker_observation: Option<crate::WorkerObservation>,
    /// Independent verifier observation; only `verification` admits a pass.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub verification_outcome: Option<crate::VerificationOutcome>,
    pub failure: Option<FailureClass>,
    pub cause: Option<alloc::string::String>,
    /// Newer work revision that superseded this attempt, if any.
    pub superseded_by: Option<u64>,
    /// Admitted authority lineage binding (`kiln.attempt-authority-binding.v1`).
    /// Holds proof references only, never token bytes. Absent until bound.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub authority: Option<crate::grant::AttemptAuthorityBinding>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptLedger {
    pub(super) fence_counter: u64,
    pub(super) attempts: alloc::collections::BTreeMap<alloc::string::String, ImplementationAttempt>,
    /// Canonical work key to the active attempt identity.
    pub(super) current: alloc::collections::BTreeMap<alloc::string::String, alloc::string::String>,
    /// Canonical work key to consumed attempt budget across lineage.
    pub(super) consumed: alloc::collections::BTreeMap<alloc::string::String, u8>,
    /// Explicit provider termination observations for ambiguous outcomes. An
    /// absent observation is a retry barrier, not evidence of worker death.
    #[serde(default = "crate::defaults::map")]
    pub(super) resolved_unknown:
        alloc::collections::BTreeMap<alloc::string::String, crate::types::ExternalRef>,
    /// Transport intent persisted before dispatch; repeat invocations recover.
    #[serde(default = "crate::defaults::set")]
    pub(super) dispatch_started: alloc::collections::BTreeSet<alloc::string::String>,
    #[serde(default = "crate::defaults::map")]
    pub(super) dispatch_plans:
        alloc::collections::BTreeMap<alloc::string::String, crate::ImplementationDispatchPlan>,
    /// Attempts that may record a workflow only after a recorded transport
    /// start. Bound atomically with the claim, so no out-of-band launch can
    /// precede it. Empty unless an owner such as a host-local owner binds it.
    #[serde(
        default = "crate::defaults::set",
        skip_serializing_if = "alloc::collections::BTreeSet::is_empty"
    )]
    pub(super) transport_bound: alloc::collections::BTreeSet<alloc::string::String>,
}
