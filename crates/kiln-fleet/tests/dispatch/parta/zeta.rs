pub(super) fn verify_move_reconcile(
    fleet: &mut crate::setup::Fleet,
    store: &mut kiln_implementer::Implementer,
    request: &kiln_fleet_core::placement::MoveRequest,
    status_path: &str,
    submission: &serde_json::Value,
) -> crate::fixture::TestResult {
    let peer_state = fleet.state.join(crate::fixture::PEER);
    std::fs::write(peer_state.join("agent"), "kiln-000000000000\n")?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    assert!(
        store
            .fleet_state()?
            .sessions
            .for_attempt(&request.attempt)
            .is_none()
    );
    std::fs::remove_file(peer_state.join("agent"))?;
    std::fs::write(peer_state.join("start-lost"), "")?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    let reconcile = crate::scen::move_route(
        fleet,
        crate::fixture::COORDINATOR,
        "GET",
        status_path,
        &serde_json::Value::Null,
    );
    assert_eq!(
        reconcile.body.pointer("/placement/state"),
        Some(&serde_json::json!("reconcile_required"))
    );
    assert!(
        reconcile
            .body
            .pointer("/placement/observed_ms")
            .is_some_and(serde_json::Value::is_null)
    );
    assert_eq!(
        crate::scen::move_route(
            fleet,
            crate::fixture::COORDINATOR,
            "POST",
            "/v1/placement/move",
            submission,
        )
        .body,
        reconcile.body
    );
    Ok(())
}

pub(super) fn verify_move_observe(
    fleet: &mut crate::setup::Fleet,
    status_path: &str,
) -> crate::fixture::TestResult {
    let peer_state = fleet.state.join(crate::fixture::PEER);
    fleet.dispatcher = fleet.restart(Some(crate::fixture::COORDINATOR))?;
    let branch = std::fs::read(peer_state.join("branch"))?;
    std::fs::write(peer_state.join("branch"), "other-branch\n")?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    assert_eq!(
        crate::scen::move_route(
            fleet,
            crate::fixture::COORDINATOR,
            "GET",
            status_path,
            &serde_json::Value::Null,
        )
        .body
        .pointer("/placement/state"),
        Some(&serde_json::json!("reconcile_required"))
    );
    std::fs::write(peer_state.join("branch"), branch)?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    let observed = crate::scen::move_route(
        fleet,
        crate::fixture::COORDINATOR,
        "GET",
        status_path,
        &serde_json::Value::Null,
    );
    assert_eq!(
        observed.body.pointer("/placement/state"),
        Some(&serde_json::json!("observed")),
        "{}",
        observed.body
    );
    assert!(
        observed
            .body
            .pointer("/placement/observed_ms")
            .is_some_and(serde_json::Value::is_u64)
    );
    assert_eq!(fleet.session()?.machine, crate::fixture::PEER);
    let calls = std::fs::read_to_string(peer_state.join("argv.log"))?;
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("agent start"))
            .count(),
        1
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("worktree create"))
            .count(),
        1
    );
    assert!(!fleet.state.join("agent").exists());
    assert!(!fleet.state.join("worktree").exists());
    Ok(())
}
