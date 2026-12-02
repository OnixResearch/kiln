use alloc::string::ToString;

#[test]
// r[verify kiln.implementation.dispatch_plan.scenario.admit] r[verify kiln.implementation.dispatch_base.scenario.required]
fn admits_an_exact_plan_and_reserves_it() {
    let work = super::work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let plan = super::plan(&work, &attempt);
    let identity = super::super::admit_dispatch_plan(&work, &attempt, &plan)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let reservation = ledger
        .reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, 1, &plan)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(reservation.plan, identity);
    ledger
        .start_execution(
            &attempt.identity,
            attempt.fence,
            2,
            &crate::types::ExternalRef::new("lattice", "run", "one")
                .unwrap_or_else(|_| unreachable!()),
        )
        .unwrap_or_else(|_| unreachable!());
}

fn assert_recorded_execution_cannot_settle(work: &crate::ImplementationWork) {
    let mut executed = crate::AttemptLedger::default();
    let attempt = executed
        .claim(work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let dispatch = super::plan(work, &attempt);
    let digest = executed
        .reserve_dispatch_plan(work, &attempt.identity, attempt.fence, 1, &dispatch)
        .unwrap_or_else(|error| unreachable!("{error:?}"))
        .plan;
    executed
        .bind_dispatch_request(
            work,
            &attempt.identity,
            attempt.fence,
            2,
            &super::content('a'),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    executed
        .begin_dispatch_transport(&attempt.identity, attempt.fence, 2, &digest)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    executed
        .reconcile_dispatch(
            &attempt.identity,
            attempt.fence,
            3,
            &crate::types::ExternalRef::new("lattice", "implementation-attempt", "one")
                .unwrap_or_else(|_| unreachable!()),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert!(
        executed
            .settle_dispatch_without_execution(&attempt.identity, attempt.fence, 4, "closed")
            .is_err()
    );
    assert_eq!(
        executed.get(&attempt.identity).map(|attempt| attempt.phase),
        Some(crate::AttemptPhase::Executing)
    );
    assert!(executed.dispatch_requires_recovery(&attempt.identity));
}

#[test]
// r[verify kiln.implementation.lattice_cli.scenario.refusal] r[verify kiln.implementation.lattice_cli.scenario.closed]
fn only_a_started_transport_without_execution_settles_before_effect() {
    let work = super::work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let dispatch = super::plan(&work, &attempt);
    let digest = ledger
        .reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, 1, &dispatch)
        .unwrap_or_else(|error| unreachable!("{error:?}"))
        .plan;
    let settle = |ledger: &mut crate::AttemptLedger, fence: u64, cause: &str| {
        ledger.settle_dispatch_without_execution(&attempt.identity, fence, 3, cause)
    };
    assert_eq!(
        settle(&mut ledger, attempt.fence, "refused").map_err(|error| error.code),
        Err("implementation_settlement_binding".to_string())
    );
    ledger
        .bind_dispatch_request(
            &work,
            &attempt.identity,
            attempt.fence,
            2,
            &super::content('a'),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert!(
        !ledger
            .begin_dispatch_transport(&attempt.identity, attempt.fence, 2, &digest)
            .unwrap_or_else(|error| unreachable!("{error:?}"))
    );
    assert!(settle(&mut ledger, attempt.fence + 1, "refused").is_err());
    assert!(settle(&mut ledger, attempt.fence, "").is_err());
    assert!(ledger.dispatch_requires_recovery(&attempt.identity));
    settle(
        &mut ledger,
        attempt.fence,
        "lattice_refused_before_effect:crossed_attempt",
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let settled = ledger
        .get(&attempt.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(settled.phase, crate::AttemptPhase::Failed);
    assert_eq!(settled.failure, Some(crate::FailureClass::Infrastructure));
    assert_eq!(settled.workflow, None);
    assert_eq!(
        settled.cause.as_deref(),
        Some("lattice_refused_before_effect:crossed_attempt")
    );
    assert!(!ledger.dispatch_requires_recovery(&attempt.identity));
    assert_eq!(ledger.unresolved().count(), 0);
    assert!(settle(&mut ledger, attempt.fence, "refused").is_err());
    assert!(
        ledger
            .begin_dispatch_transport(&attempt.identity, attempt.fence, 4, &digest)
            .is_err()
    );
    let next = ledger
        .claim(&work, 5, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert!(next.fence > attempt.fence);
    assert_recorded_execution_cannot_settle(&work);
}

#[test]
// r[verify kiln.implementation.lattice_cli.scenario.bound_root]
fn transport_launches_record_once_and_recall_only_for_an_existing_intent() {
    let launch = |root: &str| crate::TransportLaunch {
        lattice_program: "/nix/store/a-lattice/bin/lattice".into(),
        executable_blake3: super::content('b'),
        state_directory: root.into(),
    };
    let attempt = super::content('a');
    let mut launches = crate::TransportLaunches::default();
    assert_eq!(
        launches.start(&attempt, false, Some(&launch("/var/lib/lattice/b"))),
        Ok(crate::TransportStart::Fresh)
    );
    assert_eq!(
        launches.start(&attempt, true, Some(&launch("/var/lib/lattice/a"))),
        Ok(crate::TransportStart::Recover(Some(launch(
            "/var/lib/lattice/b"
        ))))
    );
    assert!(
        launches
            .start(&attempt, false, Some(&launch("/var/lib/lattice/a")))
            .is_err()
    );
    assert_eq!(
        launches.recall(&attempt),
        Some(launch("/var/lib/lattice/b"))
    );
    let legacy = super::content('c');
    assert_eq!(
        launches.start(&legacy, true, Some(&launch("/var/lib/lattice/a"))),
        Ok(crate::TransportStart::Recover(None))
    );
    assert_eq!(launches.recall(&legacy), None);
    launches.remove(&attempt);
    assert_eq!(launches.recall(&attempt), None);
    let encoded = serde_json::to_value(&launches).unwrap_or_else(|_| unreachable!());
    let reloaded: crate::TransportLaunches =
        serde_json::from_value(encoded).unwrap_or_else(|_| unreachable!());
    assert_eq!(reloaded, launches);
    assert!(
        serde_json::from_str::<crate::TransportLaunches>(r#"{"launches":{},"extra":1}"#).is_err()
    );
}

#[test]
// r[verify kiln.implementation.lattice_cli.scenario.bound_root]
fn the_attempt_ledger_keeps_its_published_document_shape() {
    let work = super::work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let digest = ledger
        .reserve_dispatch_plan(
            &work,
            &attempt.identity,
            attempt.fence,
            1,
            &super::plan(&work, &attempt),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"))
        .plan;
    ledger
        .bind_dispatch_request(
            &work,
            &attempt.identity,
            attempt.fence,
            2,
            &super::content('a'),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    ledger
        .begin_dispatch_transport(&attempt.identity, attempt.fence, 3, &digest)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let encoded = serde_json::to_value(&ledger).unwrap_or_else(|_| unreachable!());
    let keys: alloc::collections::BTreeSet<&str> = encoded
        .as_object()
        .unwrap_or_else(|| unreachable!())
        .keys()
        .map(alloc::string::String::as_str)
        .collect();
    // The fields of `AttemptLedger` as published at 339116f6.
    assert_eq!(
        keys,
        alloc::collections::BTreeSet::from([
            "fence_counter",
            "attempts",
            "current",
            "consumed",
            "resolved_unknown",
            "dispatch_started",
            "dispatch_plans",
        ])
    );
}

#[test]
// r[verify kiln.implementation.dispatch_plan.scenario.refused] r[verify kiln.implementation.dispatch_base.scenario.required]
fn refuses_broader_or_mismatched_plans() {
    let work = super::work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let good = super::plan(&work, &attempt);
    let cases = [
        ("binding", {
            let mut plan = good.clone();
            plan.work_revision = 2;
            plan
        }),
        ("binding", {
            let mut plan = good.clone();
            plan.base = None;
            plan
        }),
        ("controls", {
            let mut plan = good.clone();
            plan.controls.pause = true;
            plan
        }),
        ("workspace", {
            let mut plan = good.clone();
            plan.workspace.network = true;
            plan
        }),
        ("bounds", {
            let mut plan = good.clone();
            plan.deadline_minutes = 61;
            plan
        }),
        ("paths", {
            let mut plan = good.clone();
            plan.permitted_paths = alloc::vec!["crates/other".to_string()];
            plan
        }),
        ("effects", {
            let mut plan = good.clone();
            plan.permitted_effects = alloc::collections::BTreeSet::from(["push".to_string()]);
            plan
        }),
    ];
    for (field, plan) in cases {
        let error = super::super::admit_dispatch_plan(&work, &attempt, &plan)
            .err()
            .unwrap_or_else(|| unreachable!("{field}"));
        assert_eq!(
            error.code.as_str(),
            alloc::format!("implementation_dispatch_{field}")
        );
    }
}
