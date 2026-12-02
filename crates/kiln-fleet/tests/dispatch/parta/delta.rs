fn verify_split_preview_and_submit(
    fleet: &crate::setup::Fleet,
    store: &mut kiln_implementer::Implementer,
    request: &kiln_fleet_core::placement::SplitRequest,
) -> crate::fixture::TestResult<(
    kiln_fleet_core::placement::SplitPlan,
    kiln_fleet::dispatch::placement::SplitSubmit,
)> {
    let plan = kiln_fleet::dispatch::placement::preview(
        &fleet.service,
        store,
        request.clone(),
        crate::fixture::now(),
    )?;
    let reversed = kiln_fleet_core::placement::SplitRequest {
        units: request.units.iter().rev().cloned().collect(),
    };
    assert_eq!(
        kiln_fleet::dispatch::placement::preview(
            &fleet.service,
            store,
            reversed,
            crate::fixture::now(),
        )?,
        plan
    );
    assert!(store.fleet_state()?.claims.claims.is_empty());
    assert!(
        store
            .fleet_split_status(&plan.identity, crate::fixture::now())?
            .is_none()
    );
    for unit in &request.units {
        assert!(store.dispatch_plan(&unit.attempt)?.is_none());
    }

    let submission = kiln_fleet::dispatch::placement::SplitSubmit {
        plan: plan.identity.clone(),
        units: request.units.clone(),
    };
    let mut changed = submission.clone();
    let [left, right] = changed.units.as_mut_slice() else {
        return Err("fixture needs two units".into());
    };
    std::mem::swap(&mut left.destination, &mut right.destination);
    assert!(
        kiln_fleet::dispatch::placement::submit(
            &fleet.service,
            store,
            changed,
            crate::fixture::now(),
        )
        .err()
        .ok_or("changed plan accepted")?
        .starts_with("fleet_placement_changed:")
    );
    assert!(store.fleet_state()?.claims.claims.is_empty());
    let requested = kiln_fleet::dispatch::placement::submit(
        &fleet.service,
        store,
        submission.clone(),
        crate::fixture::now(),
    )?;
    assert_eq!(requested.plan, plan);
    assert!(requested.units.iter().all(|unit| {
        unit.state == kiln_implementer::admission::UnitState::Requested && unit.session.is_none()
    }));
    assert_eq!(store.fleet_state()?.claims.claims.len(), 2);
    assert!(!fleet.state.join("agent").exists());
    assert!(
        !fleet
            .state
            .join(crate::fixture::PEER)
            .join("agent")
            .exists()
    );
    Ok((plan, submission))
}

fn verify_split_reconcile(
    fleet: &mut crate::setup::Fleet,
    store: &mut kiln_implementer::Implementer,
    plan: &kiln_fleet_core::placement::SplitPlan,
    submission: kiln_fleet::dispatch::placement::SplitSubmit,
    remote: &kiln_types::ContentId,
) -> crate::fixture::TestResult {
    std::fs::write(
        fleet.state.join(crate::fixture::PEER).join("start-lost"),
        "",
    )?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    let placing = kiln_fleet::dispatch::placement::status(
        &fleet.service,
        store,
        &plan.identity,
        crate::fixture::now(),
    )?;
    assert!(placing.units.iter().any(|unit| {
        &unit.attempt == remote
            && unit.state == kiln_implementer::admission::UnitState::ReconcileRequired
            && unit.observed_ms.is_none()
    }));
    assert!(placing.units.iter().any(|unit| {
        &unit.attempt != remote && unit.state == kiln_implementer::admission::UnitState::Observed
    }));
    assert!(
        kiln_fleet::dispatch::placement::submit(
            &fleet.service,
            store,
            submission,
            crate::fixture::now(),
        )?
        .units
        .iter()
        .any(|unit| unit.state == kiln_implementer::admission::UnitState::ReconcileRequired)
    );
    Ok(())
}

fn verify_split_observe(
    fleet: &mut crate::setup::Fleet,
    store: &mut kiln_implementer::Implementer,
    plan: &kiln_fleet_core::placement::SplitPlan,
    remote: &kiln_types::ContentId,
) -> crate::fixture::TestResult {
    fleet.dispatcher = fleet.restart(Some(crate::fixture::COORDINATOR))?;
    let peer_state = fleet.state.join(crate::fixture::PEER);
    let branch = std::fs::read(peer_state.join("branch"))?;
    std::fs::write(peer_state.join("branch"), "wrong-branch\n")?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    assert!(
        kiln_fleet::dispatch::placement::status(
            &fleet.service,
            store,
            &plan.identity,
            crate::fixture::now(),
        )?
        .units
        .iter()
        .any(|unit| {
            &unit.attempt == remote
                && unit.state == kiln_implementer::admission::UnitState::ReconcileRequired
        })
    );
    std::fs::write(peer_state.join("branch"), branch)?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    let observed = kiln_fleet::dispatch::placement::status(
        &fleet.service,
        store,
        &plan.identity,
        crate::fixture::now(),
    )?;
    assert!(observed.units.iter().all(|unit| {
        unit.state == kiln_implementer::admission::UnitState::Observed && unit.observed_ms.is_some()
    }));
    for unit in &plan.units {
        let session = store
            .fleet_state()?
            .sessions
            .for_attempt(&unit.attempt)
            .cloned()
            .ok_or("session")?;
        assert_eq!(
            (session.machine, session.fence, session.work),
            (unit.destination.clone(), unit.fence, unit.work.clone())
        );
    }
    let log = std::fs::read_to_string(fleet.state.join(crate::fixture::PEER).join("argv.log"))?;
    assert_eq!(
        log.lines()
            .filter(|line| line.contains("agent start"))
            .count(),
        1
    );
    Ok(())
}

#[test]
// r[verify kiln.sdlc.workload_placement.scenario.operator]
fn split_reserves_then_observes_exact_two_host_lineage_and_reconciles_lost_start()
-> crate::fixture::TestResult {
    let (mut fleet, request) = crate::scen::split_fixture("requirements", false)?;
    let mut store = fleet.service.store.open_coordinator()?;
    let (plan, submission) = verify_split_preview_and_submit(&fleet, &mut store, &request)?;
    let remote = request.units.last().ok_or("remote unit")?.attempt.clone();
    verify_split_reconcile(&mut fleet, &mut store, &plan, submission, &remote)?;
    verify_split_observe(&mut fleet, &mut store, &plan, &remote)?;
    Ok(())
}
