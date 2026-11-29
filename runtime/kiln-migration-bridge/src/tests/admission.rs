//! Refusals before any consumption or protected-socket use.
use super::*;

// r[verify kiln.hosted.bridge.direct.scenario.refused]
#[test]
fn deadline_beyond_direct_profile_is_refused_before_effects() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(OVERSIZED_DEADLINE_MS)?;
    let reservation = fixture.reservation(&plan, Side::Source)?;
    let refused = MigrationService::prepare(plan, Side::Source, reservation);
    assert!(matches!(refused, Err(BridgeError::Denied(_))));
    assert!(!fixture.socket(Side::Source).exists());
    Ok(())
}

// r[verify kiln.hosted.bridge.direct.scenario.refused]
#[test]
fn shared_socket_directory_and_existing_socket_are_refused() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let directory = fixture.root.join(Side::Source.as_str());
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(SHARED_MODE))?;
    let refused = MigrationService::prepare(
        plan.clone(),
        Side::Source,
        fixture.reservation(&plan, Side::Source)?,
    );
    assert!(matches!(refused, Err(BridgeError::Denied(_))));
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(PRIVATE_MODE))?;
    let existing = std::os::unix::net::UnixListener::bind(fixture.socket(Side::Source))?;
    let refused = MigrationService::prepare(
        plan.clone(),
        Side::Source,
        fixture.reservation(&plan, Side::Source)?,
    );
    assert!(matches!(refused, Err(BridgeError::Denied(_))));
    assert!(
        fixture.socket(Side::Source).exists(),
        "an existing listener was unlinked"
    );
    drop(existing);
    Ok(())
}

// r[verify kiln.hosted.bridge.direct.scenario.refused]
#[test]
fn revoked_or_replayed_operation_is_refused() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let mut ledger = fixture.reservation(&plan, Side::Target)?;
    ledger.consume(&plan)?;
    assert!(matches!(ledger.consume(&plan), Err(BridgeError::Denied(_))));
    std::fs::write(
        fixture.state(Side::Target).join(REVOCATION_FILE),
        b"revoked",
    )?;
    let refused = MigrationService::prepare(
        plan.clone(),
        Side::Target,
        fixture.reservation(&plan, Side::Target)?,
    );
    assert!(matches!(refused, Err(BridgeError::Denied(_))));
    Ok(())
}

#[test]
fn ledger_refuses_a_vmm_running_another_executable() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let other = fixture.root.join("other-vmm");
    std::fs::write(&other, b"not the admitted VMM")?;
    let mut ledger = OperatorReservation::open(
        &plan,
        Side::Target,
        &fixture.state(Side::Target),
        this_process(),
        &other,
    )?;
    assert!(matches!(
        ledger.check_current(),
        Err(BridgeError::Denied(_))
    ));
    Ok(())
}

// r[verify kiln.hosted.bridge.direct.scenario.refused]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_host_key_is_refused_before_listening() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let mut target = fixture.service(&plan, Side::Target)?;
    let (_cancel, watch) = never()?;
    let refused = target
        .serve_target(&OTHER_SECRET, LOOPBACK.parse()?, |_| Ok(()), watch)
        .await;
    assert!(matches!(refused, Err(BridgeError::Denied(_))));
    assert_eq!(marker_count(&fixture.state(Side::Target), "consumed-")?, 0);
    Ok(())
}

#[test]
fn both_hosts_derive_the_same_contract_and_opposite_roles() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let identity = fixture.service(&plan, Side::Target)?.identity().to_owned();
    let first = DirectMigrationProfile::new(&plan, &identity)?;
    let second = DirectMigrationProfile::new(&plan, &identity)?;
    assert_eq!(first.request(), second.request());
    assert_eq!(first.bounds(), second.bounds());
    assert_eq!(first.bounds().max_total_bytes, STREAM_BYTES);
    assert_eq!(first.bounds().total_timeout_ms, DEADLINE_MS);
    assert_eq!(
        first.peer(Side::Source).remote_role,
        molten::fabric_transport::EndpointParticipantRole::Listener
    );
    assert_eq!(
        first.peer(Side::Target).remote_role,
        molten::fabric_transport::EndpointParticipantRole::Client
    );
    assert_ne!(
        first.peer(Side::Source).endpoint_id,
        first.peer(Side::Target).endpoint_id
    );
    let other = DirectMigrationProfile::new(&plan, &"f".repeat(64))?;
    assert_ne!(first.request(), other.request());
    Ok(())
}

#[tokio::test]
async fn unprotected_target_socket_is_not_connected() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let path = fixture.socket(Side::Target);
    let _listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666))?;
    let mut local = LocalSocket::prepare(&plan, Side::Target)?;
    assert!(local.open(this_process()).await.is_err());
    Ok(())
}
