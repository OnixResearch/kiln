pub(super) const FINALIZER_DESIRED_DOMAIN: &[u8] = b"kiln.fleet.finalizer.desired.v1";
pub(super) const FINALIZER_POLICY_DOMAIN: &[u8] = b"kiln.fleet.finalizer.policy.v1";
pub(super) const FINALIZER_SCOPE_DOMAIN: &[u8] = b"kiln.fleet.finalizer.scope.v1";
pub(super) const FINALIZER_ATTEMPT_DOMAIN: &[u8] = b"kiln.fleet.finalizer.attempt.v1";
pub(super) const FINALIZER_CONTENT_DOMAIN: &[u8] = b"kiln.fleet.finalizer.content.v1";
pub(super) const FINALIZER_RECEIPT_DOMAIN: &[u8] = b"kiln.fleet.finalizer.receipt.v1";

/// Pure input snapshot for [`super::plan_finalizer_cleanup_transition`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizerCleanupInput {
    pub attempt_id: alloc::string::String,
    pub key: crate::finalizers::FinalizerKey,
    pub failed_attempts: u32,
    pub last_attempt_ms: u64,
    pub now_ms: u64,
    pub observed_revision: u64,
    pub current_revision: u64,
    pub cleanup_attempt_key: alloc::string::String,
    pub reservation_state: super::one::RolloutReservationState,
    pub commit_observation: Option<transactional_reconciliation_core::CommitObservation>,
    pub read_back_observation: Option<transactional_reconciliation_core::ReadBackObservation>,
    pub terminal_observation: Option<super::one::RolloutEffectAck>,
}

/// Deterministic transactional transition for one finalizer cleanup obligation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalizerCleanupDecision {
    EscalateStuck {
        attempt_id: alloc::string::String,
        key: crate::finalizers::FinalizerKey,
        attempts: u32,
        reason: alloc::string::String,
    },
    WaitBackoff {
        attempt_id: alloc::string::String,
        key: crate::finalizers::FinalizerKey,
        delay_ms: u64,
        retry_at_ms: u64,
    },
    ReserveBeforeCleanup {
        plan: transactional_reconciliation_core::ImmutablePlan,
        publication_intent: transactional_reconciliation_core::PublicationIntent,
        reservation: transactional_reconciliation_core::AttemptReservation,
        binding: transactional_reconciliation_core::PersistenceBinding,
        attempt_number: u32,
    },
    ExecuteCleanup {
        plan: transactional_reconciliation_core::ImmutablePlan,
        reservation: transactional_reconciliation_core::AttemptReservation,
        binding: transactional_reconciliation_core::PersistenceBinding,
        dispatch: transactional_reconciliation_core::DispatchIntent,
        attempt_number: u32,
    },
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
}

pub(super) struct PreparedCleanup {
    pub(super) plan: transactional_reconciliation_core::ImmutablePlan,
    pub(super) current_facts: transactional_reconciliation_core::CurrentFacts,
    pub(super) publication_intent: transactional_reconciliation_core::PublicationIntent,
    pub(super) operation_id: transactional_reconciliation_core::Identity,
    pub(super) reservation: transactional_reconciliation_core::AttemptReservation,
    pub(super) binding: transactional_reconciliation_core::PersistenceBinding,
}

struct CleanupIdentities {
    desired: transactional_reconciliation_core::Identity,
    policy: transactional_reconciliation_core::Identity,
    subject: transactional_reconciliation_core::Identity,
    op_input: transactional_reconciliation_core::Identity,
    effect_scope: transactional_reconciliation_core::Identity,
    attempt: transactional_reconciliation_core::Identity,
    predecessor: transactional_reconciliation_core::Identity,
    successor: transactional_reconciliation_core::Identity,
}

fn derive_cleanup_identities(
    input: &FinalizerCleanupInput,
    policy: &super::super::FinalizerBackoffPolicy,
) -> Result<CleanupIdentities, super::one::RolloutReconcileError> {
    let key_bytes = input.key.as_str().as_bytes();
    let failed_bytes = input.failed_attempts.to_le_bytes();
    let max_attempts_bytes = policy.max_attempts.to_le_bytes();
    let max_backoff_bytes = policy.max_backoff_ms.to_le_bytes();

    Ok(CleanupIdentities {
        desired: super::one::derive_rollout_identity(
            FINALIZER_DESIRED_DOMAIN,
            &[input.attempt_id.as_bytes(), key_bytes],
        )?,
        policy: super::one::derive_rollout_identity(
            FINALIZER_POLICY_DOMAIN,
            &[&max_attempts_bytes, &max_backoff_bytes],
        )?,
        subject: super::one::derive_rollout_identity(
            FINALIZER_SCOPE_DOMAIN,
            &[b"attempt", input.attempt_id.as_bytes()],
        )?,
        op_input: super::one::derive_rollout_identity(
            FINALIZER_SCOPE_DOMAIN,
            &[key_bytes, &failed_bytes],
        )?,
        effect_scope: super::one::derive_rollout_identity(
            FINALIZER_SCOPE_DOMAIN,
            &[b"finalizer", input.attempt_id.as_bytes(), key_bytes],
        )?,
        attempt: super::one::derive_rollout_identity(
            FINALIZER_ATTEMPT_DOMAIN,
            &[
                input.attempt_id.as_bytes(),
                key_bytes,
                input.cleanup_attempt_key.as_bytes(),
            ],
        )?,
        predecessor: super::one::derive_rollout_identity(
            FINALIZER_CONTENT_DOMAIN,
            &[
                b"pending",
                input.attempt_id.as_bytes(),
                key_bytes,
                &failed_bytes,
            ],
        )?,
        successor: super::one::derive_rollout_identity(
            FINALIZER_CONTENT_DOMAIN,
            &[
                b"reserved",
                input.attempt_id.as_bytes(),
                key_bytes,
                input.cleanup_attempt_key.as_bytes(),
            ],
        )?,
    })
}

pub(super) fn prepare_cleanup(
    input: &FinalizerCleanupInput,
    policy: &super::super::FinalizerBackoffPolicy,
) -> Result<PreparedCleanup, super::one::RolloutReconcileError> {
    let ids = derive_cleanup_identities(input, policy)?;
    let one = transactional_reconciliation_core::Bound::new(1)?;
    let limits = transactional_reconciliation_core::Limits::new(one, one);
    let draft = transactional_reconciliation_core::OperationDraft::new(
        ids.subject,
        ids.op_input,
        transactional_reconciliation_core::Generation::observed(
            u64::from(input.failed_attempts).saturating_add(1),
        ),
        ids.effect_scope,
    );
    let planning_input = transactional_reconciliation_core::PlanningInput::new(
        transactional_reconciliation_core::Revision::observed(input.observed_revision),
        ids.desired,
        ids.policy,
        alloc::vec::Vec::new(),
        alloc::vec![draft],
    );
    let plan = transactional_reconciliation_core::build_plan(
        &super::one::KilnBlake3Deriver,
        limits,
        planning_input,
    )?;
    let current_facts = transactional_reconciliation_core::CurrentFacts::new(
        transactional_reconciliation_core::Revision::observed(input.current_revision),
        ids.desired,
        ids.policy,
        alloc::vec::Vec::new(),
    );
    let publication_intent =
        transactional_reconciliation_core::plan_publication(&plan, &current_facts, ids.successor)?;
    let operation_id = plan
        .operations()
        .first()
        .ok_or(super::one::RolloutReconcileError::Core(
            transactional_reconciliation_core::CoreError::EmptyPlan,
        ))?
        .idempotency_identity();
    let reservation =
        transactional_reconciliation_core::reserve_attempt(&plan, operation_id, ids.attempt)?;
    let binding = transactional_reconciliation_core::PersistenceBinding::new(
        publication_intent,
        reservation,
        ids.predecessor,
    )?;
    Ok(PreparedCleanup {
        plan,
        current_facts,
        publication_intent,
        operation_id,
        reservation,
        binding,
    })
}
