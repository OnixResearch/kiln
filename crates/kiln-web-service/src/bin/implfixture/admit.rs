pub(super) fn local_provider() -> Result<kiln_core::types::ProviderProfileId, String> {
    kiln_core::types::ProviderProfileId::new("scripted-local-omp")
        .map_err(|e| format!("{}: {}", e.code, e.message))
}

pub(super) fn local_amounts() -> Result<kiln_core::fair_admission::Amounts, String> {
    Ok(std::collections::BTreeMap::from([(
        kiln_core::types::Alias::new("worker_requests").map_err(super::diagnostic)?,
        1,
    )]))
}

pub(super) fn local_policy(
    work: &kiln_core::implementation::ImplementationWork,
) -> Result<kiln_core::fair_admission::AdmissionPolicy, String> {
    let identity = work
        .identity()
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let campaign = kiln_core::types::Alias::new("scripted_local").map_err(super::diagnostic)?;
    Ok(kiln_core::fair_admission::AdmissionPolicy {
        version: 1,
        accounting_basis: identity,
        max_items: 1,
        max_bytes: 1_048_576,
        max_wait_ms: 180_000,
        max_observation_age_ms: 180_000,
        max_retry_after_ms: 30_000,
        max_children: 1,
        max_active: 1,
        strategy: kiln_core::operations::FairnessStrategy::DominantShare,
        shares: std::collections::BTreeMap::from([(campaign, 1)]),
        group_limits: Vec::new(),
        serving: None,
    })
}

fn ensure_empty_admission(owner: &mut kiln_implementer::Implementer) -> Result<(), String> {
    let before = owner.admission_snapshot()?;
    if before.policy.is_some()
        || !before.items.is_empty()
        || !before.accounts.is_empty()
        || !before.reservations.is_empty()
        || !before.observations.is_empty()
        || !before.eligibility.is_empty()
    {
        return Err("refusing to overwrite or extend unrelated admission ledger state".into());
    }
    Ok(())
}

pub(super) fn setup_local_admission(
    owner: &mut kiln_implementer::Implementer,
    work: &kiln_core::implementation::ImplementationWork,
    now: u64,
) -> Result<(), String> {
    let identity = work
        .identity()
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let provider = local_provider()?;
    let campaign = kiln_core::types::Alias::new("scripted_local").map_err(super::diagnostic)?;
    let tenant = kiln_core::types::Alias::new("scripted_local").map_err(super::diagnostic)?;
    let dimension = kiln_core::types::Alias::new("worker_requests").map_err(super::diagnostic)?;
    let deadline = now.saturating_add(360_000);
    let policy = local_policy(work)?;
    ensure_empty_admission(owner)?;
    owner.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Configure {
            policy: policy.clone(),
        },
        now,
    )?;
    owner.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Root {
            account: kiln_core::fair_admission::BudgetAccount {
                identity: identity.clone(),
                parent: None,
                parent_attempt: None,
                campaign: campaign.clone(),
                tenant: tenant.clone(),
                deadline_ms: deadline,
                available: local_amounts()?,
                consumed: kiln_core::fair_admission::Amounts::new(),
                children: 0,
            },
        },
        now,
    )?;
    let usage = kiln_core::operations::TenantUsage {
        tenant: tenant.clone(),
        share: 1,
        provider: provider.clone(),
        interval_start: now.saturating_sub(180_000),
        interval_end: now,
        observed_at: now,
        resources: std::collections::BTreeMap::from([(
            dimension,
            kiln_core::operations::UsageValue {
                amount: 0,
                capacity: Some(1),
            },
        )]),
    };
    owner.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Observe {
            observation: kiln_core::fair_admission::UsageObservation {
                usage,
                generation: 1,
                accounting_basis: policy.accounting_basis,
                covered: std::collections::BTreeMap::new(),
                complete: true,
            },
        },
        now,
    )?;
    enqueue_and_select_fixture(owner, work, (&identity, &provider, &campaign, &tenant), now)
}

fn enqueue_and_select_fixture(
    owner: &mut kiln_implementer::Implementer,
    work: &kiln_core::implementation::ImplementationWork,
    ids: (
        &kiln_core::types::ContentId,
        &kiln_core::types::ProviderProfileId,
        &kiln_core::types::Alias,
        &kiln_core::types::Alias,
    ),
    now: u64,
) -> Result<(), String> {
    let (identity, provider, campaign, tenant) = ids;
    let deadline = now.saturating_add(360_000);
    owner.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Enqueue {
            item: kiln_core::fair_admission::QueueItem {
                work_version: identity.clone(),
                account: identity.clone(),
                tenant: tenant.clone(),
                campaign: campaign.clone(),
                repository: kiln_core::types::Alias::new("qualification-disposable")
                    .map_err(super::diagnostic)?,
                priority: work.priority,
                bytes: 1,
                enqueued_at_ms: now,
                deadline_ms: deadline,
                eligible_at_ms: now,
                claim: None,
                phase: kiln_core::fair_admission::AdmissionPhase::PreClaim,
                reason: kiln_core::fair_admission::AdmissionReason::Waiting,
                order: 0,
                required_owners: std::collections::BTreeMap::from([(
                    provider.clone(),
                    kiln_core::fair_admission::ChargeKind::WorkerRequest,
                )]),
                shared_allocations: Vec::new(),
                budget: local_amounts()?,
            },
        },
        now,
    )?;
    owner.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Select {
            inputs: vec![kiln_core::fair_admission::EligibilityInput {
                work_version: identity.clone(),
                reason: kiln_core::fair_admission::AdmissionReason::Eligible,
                provider: provider.clone(),
                generation: 1,
                observed_at_ms: now,
                valid_until_ms: deadline,
            }],
        },
        now,
    )?;
    Ok(())
}
