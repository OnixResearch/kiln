pub(super) const ROLLOUT_IDENTITY_DOMAIN: &[u8] = b"kiln.fleet.rollout.identity.v1";
pub(super) const ROLLOUT_DESIRED_DOMAIN: &[u8] = b"kiln.fleet.rollout.desired.v1";
pub(super) const ROLLOUT_POLICY_DOMAIN: &[u8] = b"kiln.fleet.rollout.policy.v1";
pub(super) const ROLLOUT_SCOPE_DOMAIN: &[u8] = b"kiln.fleet.rollout.scope.v1";
pub(super) const ROLLOUT_ATTEMPT_DOMAIN: &[u8] = b"kiln.fleet.rollout.attempt.v1";
pub(super) const ROLLOUT_CONTENT_DOMAIN: &[u8] = b"kiln.fleet.rollout.content.v1";
pub(super) const ROLLOUT_RECEIPT_DOMAIN: &[u8] = b"kiln.fleet.rollout.receipt.v1";
pub(in crate::ops::converge) const MAX_ROLLOUT_TEXT_BYTES: usize = 512;

pub(super) struct KilnBlake3Deriver;

impl transactional_reconciliation_core::Blake3IdentityDeriver for KilnBlake3Deriver {
    fn derive_identity(
        &self,
        framed_bytes: &[u8],
    ) -> Result<
        transactional_reconciliation_core::Identity,
        transactional_reconciliation_core::CoreError,
    > {
        let digest = blake3::hash(framed_bytes);
        transactional_reconciliation_core::Identity::new(*digest.as_bytes())
    }
}

pub(super) fn derive_rollout_identity(
    domain: &[u8],
    parts: &[&[u8]],
) -> Result<transactional_reconciliation_core::Identity, RolloutReconcileError> {
    let mut hasher = blake3::Hasher::new();
    let domain_len = u64::try_from(domain.len())
        .map_err(|_| {
            RolloutReconcileError::Core(
                transactional_reconciliation_core::CoreError::FramingOverflow,
            )
        })?
        .to_le_bytes();
    hasher.update(&domain_len);
    hasher.update(domain);
    for part in parts {
        let part_len = u64::try_from(part.len())
            .map_err(|_| {
                RolloutReconcileError::Core(
                    transactional_reconciliation_core::CoreError::FramingOverflow,
                )
            })?
            .to_le_bytes();
        hasher.update(&part_len);
        hasher.update(part);
    }
    let digest = hasher.finalize();
    transactional_reconciliation_core::Identity::new(*digest.as_bytes())
        .map_err(RolloutReconcileError::Core)
}

/// Deterministic error returned by transactional rollout CAS and recovery helpers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RolloutReconcileError {
    /// Input failed bounded-text validation before entering the reconciliation core.
    InvalidInput(&'static str),
    /// Rejection from `transactional_reconciliation_core`.
    Core(transactional_reconciliation_core::CoreError),
}

impl core::fmt::Display for RolloutReconcileError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidInput(field) => write!(f, "invalid rollout reconciliation input: {field}"),
            Self::Core(err) => write!(f, "transactional reconciliation error: {err:?}"),
        }
    }
}

impl core::error::Error for RolloutReconcileError {}

impl From<transactional_reconciliation_core::CoreError> for RolloutReconcileError {
    fn from(err: transactional_reconciliation_core::CoreError) -> Self {
        Self::Core(err)
    }
}

/// Durable reservation state observed before dispatching a rolling deploy step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RolloutReservationState {
    Missing,
    ConfirmedCurrent,
    ForeignAttempt {
        foreign_attempt_key: alloc::string::String,
    },
}

/// Pure input snapshot for [`super::plan_reserve_before_deploy`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolloutReserveInput {
    pub machine: alloc::string::String,
    pub target_rev: alloc::string::String,
    pub target_flake_ref: alloc::string::String,
    pub spec_generation: u64,
    pub observed_revision: u64,
    pub current_revision: u64,
    pub prior_rev: alloc::string::String,
    pub attempt_key: alloc::string::String,
    pub reservation_state: RolloutReservationState,
}

/// Reserve-before-effect dispatch gate produced by [`super::plan_reserve_before_deploy`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RolloutDispatchGate {
    ReserveBeforeEffect,
    Admitted(transactional_reconciliation_core::DispatchIntent),
}

/// Pure reserve-before-deploy plan backed by `transactional_reconciliation_core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolloutReservePlan {
    pub plan: transactional_reconciliation_core::ImmutablePlan,
    pub desired_state_identity: transactional_reconciliation_core::Identity,
    pub policy_identity: transactional_reconciliation_core::Identity,
    pub publication_intent: transactional_reconciliation_core::PublicationIntent,
    pub reservation: transactional_reconciliation_core::AttemptReservation,
    pub binding: transactional_reconciliation_core::PersistenceBinding,
    pub dispatch_gate: RolloutDispatchGate,
}

/// Observed external deploy outcome supplied to [`super::classify_rollout_cas_and_recovery`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RolloutEffectAck {
    Succeeded { receipt: alloc::string::String },
    Failed { receipt: alloc::string::String },
    Unknown,
}

/// Pure input snapshot for [`super::classify_rollout_cas_and_recovery`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolloutRecoveryInput {
    pub machine: alloc::string::String,
    pub plan: transactional_reconciliation_core::ImmutablePlan,
    pub current_revision: u64,
    pub desired_state_identity: transactional_reconciliation_core::Identity,
    pub policy_identity: transactional_reconciliation_core::Identity,
    pub reservation: transactional_reconciliation_core::AttemptReservation,
    pub binding: transactional_reconciliation_core::PersistenceBinding,
    pub commit_observation: transactional_reconciliation_core::CommitObservation,
    pub read_back_observation: Option<transactional_reconciliation_core::ReadBackObservation>,
    pub terminal_observation: Option<RolloutEffectAck>,
    pub retry_attempt_key: Option<alloc::string::String>,
    pub duplicate_risk_ack: transactional_reconciliation_core::DuplicateRiskAcknowledgement,
    pub unknown_outcome_ack: transactional_reconciliation_core::UnknownOutcomeAcknowledgement,
}

/// Deterministic CAS and uncertain-outcome recovery decision for a rolling deploy step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RolloutRecoveryAction {
    ReconcileOnly {
        persistence: transactional_reconciliation_core::PersistenceDecision,
        reopen_intent: Option<transactional_reconciliation_core::ReopenIntent>,
    },
    RepublishRequired {
        persistence: transactional_reconciliation_core::PersistenceDecision,
    },
    Settled {
        published: transactional_reconciliation_core::PublishedReservation,
        terminal: transactional_reconciliation_core::EffectTerminal,
    },
    RetryReserved {
        published: transactional_reconciliation_core::PublishedReservation,
        next_reservation: transactional_reconciliation_core::AttemptReservation,
    },
    AbandonedUnknown {
        published: transactional_reconciliation_core::PublishedReservation,
        decision: transactional_reconciliation_core::AbandonDecision,
    },
}

/// Purely classify a shell publication CAS observation against its planned intent.
#[must_use]
pub fn classify_rollout_publication(
    intent: &transactional_reconciliation_core::PublicationIntent,
    observation: transactional_reconciliation_core::PublicationObservation,
) -> transactional_reconciliation_core::PublicationClassification {
    transactional_reconciliation_core::classify_publication(intent, observation)
}

/// Compare current control facts against every precondition of an immutable rollout plan.
pub fn check_rollout_freshness(
    plan: &transactional_reconciliation_core::ImmutablePlan,
    current_revision: u64,
    desired_state_identity: transactional_reconciliation_core::Identity,
    policy_identity: transactional_reconciliation_core::Identity,
) -> Result<(), transactional_reconciliation_core::FreshnessError> {
    let current_facts = transactional_reconciliation_core::CurrentFacts::new(
        transactional_reconciliation_core::Revision::observed(current_revision),
        desired_state_identity,
        policy_identity,
        alloc::vec::Vec::new(),
    );
    transactional_reconciliation_core::check_freshness(plan, &current_facts)
}
