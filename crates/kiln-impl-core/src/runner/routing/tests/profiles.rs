use alloc::string::ToString;

fn assert_refused_interactive_variants(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    interactive: &super::super::ImplementationDispatchPlan,
) {
    type PlanChange = fn(&mut super::super::ImplementationDispatchPlan);
    let refused: [(&str, PlanChange); 6] = [
        ("another profile", |plan| {
            plan.provider_profile = crate::types::ProviderProfileId::new("lattice-implementation")
                .unwrap_or_else(|_| unreachable!());
        }),
        ("undeclared network", |plan| plan.workspace.network = false),
        ("undeclared credentials", |plan| {
            plan.workspace.credentials = false;
        }),
        ("snapshot with credentials", |plan| {
            plan.workspace.isolation = super::super::WorkspaceIsolation::IsolatedSnapshot;
        }),
        ("snapshot with the interactive profile", |plan| {
            plan.workspace.isolation = super::super::WorkspaceIsolation::IsolatedSnapshot;
            plan.workspace.network = false;
            plan.workspace.credentials = false;
        }),
        ("lattice profile with credentials", |plan| {
            plan.workspace.isolation = super::super::WorkspaceIsolation::IsolatedSnapshot;
            plan.provider_profile = crate::types::ProviderProfileId::new("lattice-implementation")
                .unwrap_or_else(|_| unreachable!());
        }),
    ];
    for (name, change) in refused {
        let mut plan = interactive.clone();
        change(&mut plan);
        assert_eq!(
            super::super::admit_dispatch_plan(work, attempt, &plan).map_err(|error| error.code),
            Err("implementation_dispatch_workspace".to_string()),
            "{name}"
        );
    }
}

#[test]
// r[verify kiln.fleet.transport.scenario.admission]
fn interactive_plans_need_the_exact_profile_effect_and_declared_authority() {
    let work = super::interactive_work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let interactive = super::interactive_plan(&work, &attempt);
    let identity = super::super::admit_dispatch_plan(&work, &attempt, &interactive)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let reservation = ledger
        .reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, 1, &interactive)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(reservation.plan, identity);
    // The isolation is part of the identity: the same plan in a snapshot
    // differs, and a Lattice plan on the same work is still admitted.
    let lattice = super::plan(&work, &attempt);
    let lattice_identity = super::super::admit_dispatch_plan(&work, &attempt, &lattice)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_ne!(lattice_identity, identity);
    assert_refused_interactive_variants(&work, &attempt, &interactive);

    // Work whose operator policy does not permit interactive agents.
    let plain = super::work();
    let mut plain_ledger = crate::AttemptLedger::default();
    let plain_attempt = plain_ledger
        .claim(&plain, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::super::admit_dispatch_plan(
            &plain,
            &plain_attempt,
            &super::interactive_plan(&plain, &plain_attempt)
        )
        .map_err(|error| error.code),
        Err("implementation_dispatch_workspace".to_string())
    );
    assert!(
        plain_ledger
            .reserve_dispatch_plan(
                &plain,
                &plain_attempt.identity,
                plain_attempt.fence,
                1,
                &super::interactive_plan(&plain, &plain_attempt)
            )
            .is_err()
    );
    // Lattice rules are unchanged on that work.
    assert_eq!(
        super::super::admit_dispatch_plan(
            &plain,
            &plain_attempt,
            &super::plan(&plain, &plain_attempt)
        )
        .map(|identity| identity.as_str().to_string())
        .map_err(|error| error.code),
        Ok("304916eeffed3042a8c0089ef23e2a82637c01dba1a2fa90d79378c7d83ce164".to_string())
    );
}

#[test]
// r[verify kiln.source.projection.materialization.scenario.pinned]
fn a_plan_without_a_workspace_pin_keeps_its_identity() {
    let work = super::work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let identity =
        super::super::admit_dispatch_plan(&work, &attempt, &super::plan(&work, &attempt))
            .unwrap_or_else(|error| unreachable!("{error:?}"));
    // Computed before workspace pins existed; a plan without one keeps it.
    assert_eq!(
        identity.as_str(),
        "304916eeffed3042a8c0089ef23e2a82637c01dba1a2fa90d79378c7d83ce164"
    );
}

fn regenerate_overlay(plan: &mut super::super::ImplementationDispatchPlan) {
    if let Some(pin) = plan.workspace.projection.as_mut() {
        pin.overlay =
            kiln_ci_core::workspace_pin::overlay_identity(&pin.input, &pin.attempt, pin.fence)
                .unwrap_or_else(|_| unreachable!());
        plan.workspace.identity = pin.overlay.clone();
    }
}

fn assert_refused_pin_mutations(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    pinned: &super::super::ImplementationDispatchPlan,
) {
    type PlanChange = fn(&mut super::super::ImplementationDispatchPlan);
    let refused: [(&str, PlanChange); 6] = [
        ("another attempt", |plan| {
            if let Some(pin) = plan.workspace.projection.as_mut() {
                pin.attempt = super::content('a');
            }
            regenerate_overlay(plan);
        }),
        ("another fence", |plan| {
            if let Some(pin) = plan.workspace.projection.as_mut() {
                pin.fence += 1;
            }
            regenerate_overlay(plan);
        }),
        ("another base", |plan| {
            if let Some(pin) = plan.workspace.projection.as_mut() {
                pin.source = crate::types::ExternalRef::new("git", "commit", "other")
                    .unwrap_or_else(|_| unreachable!());
            }
        }),
        ("workspace is not the overlay", |plan| {
            plan.workspace.identity = super::content('e');
        }),
        ("inconsistent overlay", |plan| {
            if let Some(pin) = plan.workspace.projection.as_mut() {
                pin.overlay = super::content('e');
            }
            plan.workspace.identity = super::content('e');
        }),
        ("schema", |plan| {
            if let Some(pin) = plan.workspace.projection.as_mut() {
                pin.schema = "kiln.materialization.workspace-pin.v0".to_string();
            }
        }),
    ];
    for (name, change) in refused {
        let mut plan = pinned.clone();
        change(&mut plan);
        assert_eq!(
            super::super::admit_dispatch_plan(work, attempt, &plan).map_err(|error| error.code),
            Err("implementation_dispatch_projection".to_string()),
            "{name}"
        );
    }
}

#[test]
// r[verify kiln.source.projection.materialization.scenario.pinned]
fn a_workspace_pin_binds_the_attempt_fence_base_and_overlay() {
    let work = super::work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let unpinned = super::plan(&work, &attempt);
    let unpinned_identity = super::super::admit_dispatch_plan(&work, &attempt, &unpinned)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let mut pinned = unpinned.clone();
    pinned.workspace.projection = Some(kiln_ci_core::workspace_pin::WorkspacePin {
        schema: kiln_ci_core::workspace_pin::WORKSPACE_PIN_SCHEMA.to_string(),
        repository: super::content('1'),
        source: work.base.clone().unwrap_or_else(|| unreachable!()),
        definition: super::content('2'),
        manifest: super::content('3'),
        profile: super::content('4'),
        input: super::content('5'),
        overlay: super::content('5'),
        attempt: attempt.identity.clone(),
        fence: attempt.fence,
    });
    regenerate_overlay(&mut pinned);
    let identity = super::super::admit_dispatch_plan(&work, &attempt, &pinned)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_ne!(identity, unpinned_identity);
    let reservation = ledger
        .reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, 1, &pinned)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(reservation.plan, identity);
    let mut other_manifest = pinned.clone();
    if let Some(pin) = other_manifest.workspace.projection.as_mut() {
        pin.manifest = super::content('6');
    }
    assert_ne!(
        super::super::admit_dispatch_plan(&work, &attempt, &other_manifest)
            .unwrap_or_else(|error| unreachable!("{error:?}")),
        identity
    );
    assert_refused_pin_mutations(&work, &attempt, &pinned);
}
