fn check_split_overlap_and_deps() -> crate::fixture::TestResult {
    for (path, is_dependent, expected) in [
        ("src/value", false, "fleet_placement_overlap:"),
        ("requirements", true, "fleet_placement_dependencies:"),
    ] {
        let (fleet, request) = crate::scen::split_fixture(path, is_dependent)?;
        let mut store = fleet.service.store.open_coordinator()?;
        assert!(
            kiln_fleet::dispatch::placement::preview(
                &fleet.service,
                &mut store,
                request.clone(),
                crate::fixture::now(),
            )
            .err()
            .ok_or("unsafe split accepted")?
            .starts_with(expected)
        );
        for unit in request.units {
            assert!(store.dispatch_plan(&unit.attempt)?.is_none());
        }
        assert!(store.fleet_state()?.claims.claims.is_empty());
    }
    Ok(())
}

#[test]
fn split_refuses_overlap_unverified_dependencies_stale_fence_and_unavailable_host_without_reservation()
-> crate::fixture::TestResult {
    check_split_overlap_and_deps()?;
    let (fleet, request) = crate::scen::split_fixture("requirements", false)?;
    let mut store = fleet.service.store.open_coordinator()?;
    let mut stale = request.clone();
    stale.units.last_mut().ok_or("remote unit")?.fence += 1;
    assert!(
        kiln_fleet::dispatch::placement::preview(
            &fleet.service,
            &mut store,
            stale,
            crate::fixture::now(),
        )
        .err()
        .ok_or("stale fence accepted")?
        .starts_with("fleet_placement_stale:")
    );
    let mut unavailable = request.clone();
    unavailable
        .units
        .last_mut()
        .ok_or("remote unit")?
        .destination = "unknown-host".into();
    assert!(
        kiln_fleet::dispatch::placement::preview(
            &fleet.service,
            &mut store,
            unavailable,
            crate::fixture::now(),
        )
        .err()
        .ok_or("unenrolled destination accepted")?
        .starts_with("fleet_placement_unavailable:")
    );
    std::fs::write(
        fleet.state.join(crate::fixture::PEER).join("agent"),
        "kiln-000000000000\n",
    )?;
    assert!(
        kiln_fleet::dispatch::placement::preview(
            &fleet.service,
            &mut store,
            request.clone(),
            crate::fixture::now(),
        )
        .err()
        .ok_or("full destination accepted")?
        .starts_with("fleet_placement_unavailable:")
    );
    for unit in request.units {
        assert!(store.dispatch_plan(&unit.attempt)?.is_none());
    }
    Ok(())
}
