use std::collections::BTreeSet;

use kiln_ci_core::operations::{
    LeaseState, RecoveryAction, admit_journal_record_identity, classify_recovery,
};
use kiln_types::{CoreResult, Diagnostic, EffectId, ExternalRef, ProviderProfileId};

use crate::EventAppendRequest;

/// Bounds governing durable event-store append batch admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EventAppendBounds {
    pub max_events_per_append: usize,
    pub max_outbox_records: usize,
    pub max_event_bytes: usize,
}

/// Summary of an admitted event-store append batch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventAppendAdmission {
    pub next_revision: u64,
    pub event_count: usize,
    pub outbox_count: usize,
}

/// Durable lease state persisted for an effect across crashes and reopens.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DurableLease {
    pub effect_id: EffectId,
    pub provider_profile: ProviderProfileId,
    pub state: LeaseState,
    pub owner: Option<ExternalRef>,
    pub lease_until: Option<u64>,
    pub attempts: u32,
}

/// Ordered sequence of admitted schema migration transitions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MigrationPlan {
    pub steps: Vec<(u16, u16)>,
}

/// Admit an event-store append batch against revision, size, contiguity, event-identity,
/// and outbox uniqueness invariants.
pub fn admit_event_append_batch(
    bounds: EventAppendBounds,
    prefix: &str,
    current_revision: u64,
    existing_identities: &BTreeSet<ExternalRef>,
    request: &EventAppendRequest,
) -> CoreResult<EventAppendAdmission> {
    request.stream.validate()?;
    if request.expected_revision != current_revision {
        return Err(Diagnostic::new(
            &format!("{prefix}_stale_revision"),
            &format!("{prefix}.expected_revision"),
            "event append expected revision differs from the committed stream revision",
        ));
    }
    if request.records.is_empty() || request.records.len() > bounds.max_events_per_append {
        return Err(Diagnostic::new(
            &format!("{prefix}_append_bound"),
            &format!("{prefix}.records"),
            "event append is empty or exceeds its named bound",
        ));
    }
    if request.outbox.len() > bounds.max_outbox_records {
        return Err(Diagnostic::new(
            &format!("{prefix}_outbox_bound"),
            &format!("{prefix}.outbox"),
            "outbox batch exceeds its named bound",
        ));
    }
    let mut identities = existing_identities.clone();
    for (offset, record) in request.records.iter().enumerate() {
        let offset = u64::try_from(offset).map_err(|_| {
            Diagnostic::new(
                &format!("{prefix}_revision_overflow"),
                &format!("{prefix}.records"),
                "event offset cannot be represented",
            )
        })?;
        let expected = current_revision.checked_add(offset).ok_or_else(|| {
            Diagnostic::new(
                &format!("{prefix}_revision_overflow"),
                &format!("{prefix}.records"),
                "event revision overflowed",
            )
        })?;
        if record.stream != request.stream || record.expected_revision != expected {
            return Err(Diagnostic::new(
                &format!("{prefix}_event_sequence"),
                &format!("{prefix}.records"),
                "event stream or expected revision is not contiguous",
            ));
        }
        admit_journal_record_identity(record, bounds.max_event_bytes, prefix)?;
        if !identities.insert(record.event_identity.clone()) {
            return Err(Diagnostic::new(
                &format!("{prefix}_duplicate_event"),
                &format!("{prefix}.event_identity"),
                "event identity is already committed or duplicated within the append batch",
            ));
        }
    }
    let mut effects = BTreeSet::new();
    let mut idempotency_keys = BTreeSet::new();
    for record in &request.outbox {
        if !effects.insert(record.effect_id.clone())
            || !idempotency_keys.insert(record.idempotency_key.clone())
        {
            return Err(Diagnostic::new(
                &format!("{prefix}_duplicate_outbox"),
                &format!("{prefix}.outbox"),
                "outbox effect or idempotency identity is duplicated",
            ));
        }
        record.idempotency_key.validate()?;
    }
    let event_count = u64::try_from(request.records.len()).map_err(|_| {
        Diagnostic::new(
            &format!("{prefix}_revision_overflow"),
            &format!("{prefix}.records"),
            "event count cannot be represented",
        )
    })?;
    let next_revision = current_revision.checked_add(event_count).ok_or_else(|| {
        Diagnostic::new(
            &format!("{prefix}_revision_overflow"),
            &format!("{prefix}.records"),
            "event revision overflowed",
        )
    })?;
    Ok(EventAppendAdmission {
        next_revision,
        event_count: request.records.len(),
        outbox_count: request.outbox.len(),
    })
}

/// Transition an unclaimed [`DurableLease`] to a positive leased state.
pub fn plan_durable_lease_claim(
    current: &DurableLease,
    owner: ExternalRef,
    now: u64,
    lease_ticks: u64,
    prefix: &str,
) -> CoreResult<DurableLease> {
    owner.validate()?;
    if current.state != LeaseState::Unclaimed || lease_ticks == 0 {
        return Err(Diagnostic::new(
            &format!("{prefix}_lease_claim"),
            &format!("{prefix}.lease"),
            "only an unclaimed effect can receive a positive lease",
        ));
    }
    let lease_until = now.checked_add(lease_ticks).ok_or_else(|| {
        Diagnostic::new(
            &format!("{prefix}_lease_overflow"),
            &format!("{prefix}.lease_until"),
            "lease bound overflowed",
        )
    })?;
    let attempts = current.attempts.checked_add(1).ok_or_else(|| {
        Diagnostic::new(
            &format!("{prefix}_attempt_overflow"),
            &format!("{prefix}.lease.attempts"),
            "lease attempt count overflowed",
        )
    })?;
    Ok(DurableLease {
        effect_id: current.effect_id.clone(),
        provider_profile: current.provider_profile.clone(),
        state: LeaseState::Leased,
        owner: Some(owner),
        lease_until: Some(lease_until),
        attempts,
    })
}

/// Classify the required recovery action for a [`DurableLease`] at logical clock `now`.
#[must_use]
pub fn durable_lease_recovery_action(lease: &DurableLease, now: u64) -> RecoveryAction {
    if lease.state == LeaseState::Leased
        && lease
            .lease_until
            .is_some_and(|lease_until| lease_until <= now)
    {
        return RecoveryAction::Reconcile;
    }
    classify_recovery(lease.state)
}

/// Compute a bounded, cycle-free schema migration path from `current` to `target`.
pub fn plan_schema_migration(
    current: u16,
    target: u16,
    admitted_edges: &[(u16, u16)],
    max_steps: usize,
    prefix: &str,
    subject: &str,
) -> CoreResult<MigrationPlan> {
    if current == target {
        return Ok(MigrationPlan { steps: Vec::new() });
    }
    let mut version = current;
    let mut steps = Vec::new();
    let mut visited = BTreeSet::from([current]);
    while version != target {
        if steps.len() >= max_steps {
            return Err(Diagnostic::new(
                &format!("{prefix}_migration_bound"),
                &format!("{prefix}.migrations"),
                "migration plan exceeds its named step bound",
            ));
        }
        let next = admitted_edges
            .iter()
            .find_map(|(from, to)| (*from == version).then_some(*to))
            .ok_or_else(|| {
                Diagnostic::new(
                    &format!("{prefix}_migration_unknown"),
                    &format!("{prefix}.schema_version"),
                    &format!("{subject} schema version has no admitted migration edge"),
                )
            })?;
        if !visited.insert(next) {
            return Err(Diagnostic::new(
                &format!("{prefix}_migration_cycle"),
                &format!("{prefix}.migrations"),
                &format!("{subject} migration plan contains a cycle"),
            ));
        }
        steps.push((version, next));
        version = next;
    }
    Ok(MigrationPlan { steps })
}
