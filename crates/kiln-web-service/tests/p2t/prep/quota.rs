pub struct AdmSeed {
    pub policy_id: kiln_core::types::ContentId,
    pub root_a_id: kiln_core::types::ContentId,
    pub child_a_id: kiln_core::types::ContentId,
}

fn alias(name: &str) -> Result<kiln_core::types::Alias, Box<dyn std::error::Error>> {
    kiln_core::types::Alias::new(name.to_owned())
        .map_err(|error| std::io::Error::other(format!("{error:?}")).into())
}

fn provider_id(
    name: &str,
) -> Result<kiln_core::types::ProviderProfileId, Box<dyn std::error::Error>> {
    kiln_core::types::ProviderProfileId::new(name)
        .map_err(|error| std::io::Error::other(format!("{error:?}")).into())
}

struct AdmActors {
    camp_a: kiln_core::types::Alias,
    camp_b: kiln_core::types::Alias,
    tenant_a: kiln_core::types::Alias,
    tenant_b: kiln_core::types::Alias,
    dim_tokens: kiln_core::types::Alias,
    root_a_id: kiln_core::types::ContentId,
    root_b_id: kiln_core::types::ContentId,
    child_a_id: kiln_core::types::ContentId,
}

fn observe_serving(
    implementer: &mut kiln_implementer::Implementer,
) -> Result<(), Box<dyn std::error::Error>> {
    let scope_f = super::content_hash("f")?;
    let _obs = implementer.admission_apply(
        kiln_implementer::admission::AdmissionCommand::ObserveServing {
            observation: kiln_core::fair_admission::ServingObservation {
                version: kiln_core::fair_admission::ADMISSION_VERSION,
                provider: provider_id("lattice")?,
                scope: scope_f.clone(),
                source_generation: 1,
                sequence: 1,
                deployment_generation: 1,
                readiness: kiln_core::fair_admission::ServingReadiness::Ready,
                origin: kiln_core::fair_admission::ServingOrigin::ServingOwner,
                observed_at_ms: 3_000,
                valid_until_ms: 18_000,
                bounds: kiln_core::fair_admission::ServingBounds {
                    scope: scope_f,
                    max_ongoing: 8,
                    max_queued: 32,
                },
                remaining_slots: None,
                queued: Some(1),
            },
        },
        3_000,
    )?;
    Ok(())
}

fn configure_roots_and_serving(
    implementer: &mut kiln_implementer::Implementer,
    actors: &AdmActors,
) -> Result<kiln_core::types::ContentId, Box<dyn std::error::Error>> {
    let policy = kiln_core::fair_admission::AdmissionPolicy {
        version: kiln_core::fair_admission::ADMISSION_VERSION,
        accounting_basis: super::content_hash("b")?,
        max_items: 64,
        max_bytes: 1_048_576,
        max_wait_ms: 60_000,
        max_observation_age_ms: 30_000,
        max_retry_after_ms: 5_000,
        max_children: 16,
        max_active: 8,
        strategy: kiln_core::operations::FairnessStrategy::DominantShare,
        shares: std::collections::BTreeMap::from([
            (actors.camp_a.clone(), 3),
            (actors.camp_b.clone(), 1),
        ]),
        group_limits: Vec::new(),
        serving: Some(kiln_core::fair_admission::ServingAdmissionPolicy {
            max_snapshot_age_ms: 15_000,
            capacity_rule: kiln_core::fair_admission::ServingCapacityRule::OwnerAdmissionDecides,
        }),
    };
    let policy_id = policy
        .identity()
        .map_err(|error| std::io::Error::other(format!("{error:?}")))?;
    let _cfg = implementer.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Configure { policy },
        3_000,
    )?;
    for (identity, camp, tenant, tokens) in [
        (&actors.root_a_id, &actors.camp_a, &actors.tenant_a, 10_000),
        (&actors.root_b_id, &actors.camp_b, &actors.tenant_b, 5_000),
    ] {
        let _root = implementer.admission_apply(
            kiln_implementer::admission::AdmissionCommand::Root {
                account: kiln_core::fair_admission::BudgetAccount {
                    identity: identity.clone(),
                    parent: None,
                    parent_attempt: None,
                    campaign: camp.clone(),
                    tenant: tenant.clone(),
                    deadline_ms: 9_999_999,
                    available: std::collections::BTreeMap::from([(
                        actors.dim_tokens.clone(),
                        tokens,
                    )]),
                    consumed: std::collections::BTreeMap::new(),
                    children: 0,
                },
            },
            3_000,
        )?;
    }
    observe_serving(implementer)?;
    Ok(policy_id)
}

fn observe_and_enqueue(
    implementer: &mut kiln_implementer::Implementer,
    actors: &AdmActors,
    work_adm_id: &kiln_core::types::ContentId,
    provider_lattice: &kiln_core::types::ProviderProfileId,
) -> Result<(), Box<dyn std::error::Error>> {
    let repo_alias = alias("onix-kiln")?;
    let _obs = implementer.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Observe {
            observation: kiln_core::fair_admission::UsageObservation {
                usage: kiln_core::operations::TenantUsage {
                    tenant: actors.camp_a.clone(),
                    share: 3,
                    provider: provider_lattice.clone(),
                    interval_start: 2_000,
                    interval_end: 3_000,
                    observed_at: 3_000,
                    resources: std::collections::BTreeMap::from([(
                        actors.dim_tokens.clone(),
                        kiln_core::operations::UsageValue {
                            amount: 0,
                            capacity: Some(10_000),
                        },
                    )]),
                },
                generation: 1,
                accounting_basis: super::content_hash("b")?,
                covered: std::collections::BTreeMap::new(),
                complete: true,
            },
        },
        3_000,
    )?;
    let _enq = implementer.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Enqueue {
            item: kiln_core::fair_admission::QueueItem {
                work_version: work_adm_id.clone(),
                account: actors.root_a_id.clone(),
                tenant: actors.tenant_a.clone(),
                campaign: actors.camp_a.clone(),
                repository: repo_alias,
                priority: 1,
                bytes: 256,
                enqueued_at_ms: 3_000,
                deadline_ms: 9_999_999,
                eligible_at_ms: 3_000,
                claim: None,
                phase: kiln_core::fair_admission::AdmissionPhase::PreClaim,
                reason: kiln_core::fair_admission::AdmissionReason::Eligible,
                order: 1,
                required_owners: std::collections::BTreeMap::from([(
                    provider_lattice.clone(),
                    kiln_core::fair_admission::ChargeKind::WorkerRequest,
                )]),
                shared_allocations: Vec::new(),
                budget: std::collections::BTreeMap::from([(actors.dim_tokens.clone(), 3_000)]),
            },
        },
        3_000,
    )?;
    Ok(())
}

fn enqueue_claim_and_transfer(
    implementer: &mut kiln_implementer::Implementer,
    actors: &AdmActors,
    work_adm_id: &kiln_core::types::ContentId,
) -> Result<(), Box<dyn std::error::Error>> {
    let provider_lattice = provider_id("lattice")?;
    observe_and_enqueue(implementer, actors, work_adm_id, &provider_lattice)?;
    let claimed_adm = match implementer.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Claim {
            inputs: vec![kiln_core::fair_admission::EligibilityInput {
                work_version: work_adm_id.clone(),
                reason: kiln_core::fair_admission::AdmissionReason::Eligible,
                provider: provider_lattice,
                generation: 1,
                observed_at_ms: 3_000,
                valid_until_ms: 60_000,
            }],
            lease_ms: 60_000,
        },
        3_000,
    )? {
        kiln_implementer::admission::AdmissionResult::Claimed {
            attempt: Some(attempt),
        } => *attempt,
        other => return Err(format!("expected admission claim, got {other:?}").into()),
    };
    let _transferred = implementer.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Transfer {
            parent: actors.root_a_id.clone(),
            child: kiln_core::fair_admission::BudgetAccount {
                identity: actors.child_a_id.clone(),
                parent: Some(actors.root_a_id.clone()),
                parent_attempt: Some(kiln_core::fair_admission::ClaimRef {
                    attempt: claimed_adm.identity,
                    fence: claimed_adm.fence,
                }),
                campaign: actors.camp_a.clone(),
                tenant: actors.tenant_a.clone(),
                deadline_ms: 60_000,
                available: std::collections::BTreeMap::from([(actors.dim_tokens.clone(), 2_000)]),
                consumed: std::collections::BTreeMap::new(),
                children: 0,
            },
        },
        3_000,
    )?;
    Ok(())
}

pub fn seed_admission(
    implementer: &mut kiln_implementer::Implementer,
    work_verified: &kiln_core::implementation::ImplementationWork,
) -> Result<AdmSeed, Box<dyn std::error::Error>> {
    let actors = AdmActors {
        camp_a: alias("camp-alpha")?,
        camp_b: alias("camp-beta")?,
        tenant_a: alias("tenant-alpha")?,
        tenant_b: alias("tenant-beta")?,
        dim_tokens: alias("tokens")?,
        root_a_id: super::content_hash("c")?,
        root_b_id: super::content_hash("d")?,
        child_a_id: super::content_hash("e")?,
    };
    let policy_id = configure_roots_and_serving(implementer, &actors)?;
    let work_adm = kiln_core::implementation::ImplementationWork {
        repository: "onix/adm".to_owned(),
        title: "Admission transfer unit".to_owned(),
        aliases: vec![kiln_core::implementation::SourceRef {
            kind: kiln_core::implementation::WorkSourceKind::CairnTask,
            source: super::external_ref("cairn", "task", "chg-p2/t5")?,
            native_id: "chg-p2/t5".into(),
            version: super::content_hash("0")?,
        }],
        ..work_verified.clone()
    };
    let work_adm_id = work_adm
        .identity()
        .map_err(|error| std::io::Error::other(error.message))?;
    let _admitted = implementer.admit(&work_adm, None)?;
    enqueue_claim_and_transfer(implementer, &actors, &work_adm_id)?;
    Ok(AdmSeed {
        policy_id,
        root_a_id: actors.root_a_id,
        child_a_id: actors.child_a_id,
    })
}
