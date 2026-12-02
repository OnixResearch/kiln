fn check_hold_exit_zero(
    service: &kiln_fleet::api::Service,
    server: &str,
) -> crate::fixture::TestResult {
    let zero = crate::fixture::kiln_fleet(&[
        "hold",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet",
        "--tool",
        "codex",
        "--session",
        "hold-zero",
        "--purpose",
        "verify zero exit",
        "--server",
        server,
        "--",
        "/bin/sh",
        "-c",
        "printf 'child-stdout\\n'",
    ])?;
    assert_eq!(
        zero.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&zero.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&zero.stdout), "child-stdout\n");

    let mut store = service.store.open_coordinator()?;
    let state = store.fleet_state()?;
    assert_eq!(state.claims.claims.len(), 1);
    let zero_claim = state
        .claims
        .claims
        .values()
        .next()
        .ok_or("missing zero claim")?
        .clone();
    assert_eq!(zero_claim.attempt, None);
    assert_eq!(zero_claim.expires_ms - zero_claim.granted_ms, 15 * 60_000);
    assert!(matches!(
        &zero_claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "exit 0"
    ));
    assert_eq!(
        zero_claim.release_mirror,
        kiln_fleet_core::MirrorStatus::Pending
    );
    let pending = store.fleet_pending_mirror(crate::fixture::COORDINATOR)?;
    let release_effects: Vec<_> = pending
        .iter()
        .filter(|effect| {
            matches!(
                effect,
                kiln_fleet_core::ClaimEffect::PostRelease { identity, .. }
                    if identity == &zero_claim.identity
            )
        })
        .collect();
    assert!(
        release_effects.is_empty(),
        "release waits for the claim receipt"
    );
    Ok(())
}

fn check_hold_nonzero_and_spawn_fail(
    service: &kiln_fleet::api::Service,
    server: &str,
) -> crate::fixture::TestResult {
    let nonzero = crate::fixture::kiln_fleet(&[
        "hold",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet",
        "--tool",
        "codex",
        "--session",
        "hold-nonzero",
        "--purpose",
        "verify nonzero exit",
        "--server",
        server,
        "--",
        "/bin/sh",
        "-c",
        "exit 7",
    ])?;
    assert_eq!(nonzero.status.code(), Some(7));
    let state = service.store.open_coordinator()?.fleet_state()?;
    let nonzero_claim = state
        .claims
        .claims
        .values()
        .find(|claim| claim.holder.session == "hold-nonzero")
        .ok_or("missing nonzero claim")?;
    assert!(matches!(
        &nonzero_claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "exit 7"
    ));

    let spawn_fail = crate::fixture::kiln_fleet(&[
        "hold",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet",
        "--tool",
        "codex",
        "--session",
        "hold-spawn-fail",
        "--purpose",
        "verify spawn fail release",
        "--server",
        server,
        "--",
        "/nonexistent-kiln-fleet-hold-binary-xyz",
    ])?;
    assert_eq!(spawn_fail.status.code(), Some(1));
    let state = service.store.open_coordinator()?.fleet_state()?;
    let spawn_fail_claim = state
        .claims
        .claims
        .values()
        .find(|claim| claim.holder.session == "hold-spawn-fail")
        .ok_or("missing spawn-fail claim")?;
    assert!(matches!(
        &spawn_fail_claim.state,
        kiln_fleet_core::ClaimState::Released { note, .. } if note == "spawn failed"
    ));
    Ok(())
}

fn check_hold_conflict(dir: &std::path::Path, server: &str) -> crate::fixture::TestResult {
    let pre_claim = crate::fixture::kiln_fleet(&[
        "claim",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet",
        "--tool",
        "omp",
        "--session",
        "holder-one",
        "--purpose",
        "occupy scope",
        "--server",
        server,
    ])?;
    assert_eq!(pre_claim.status.code(), Some(0));

    let sentinel = dir.join("should-not-exist");
    let sentinel_str = sentinel.to_string_lossy().into_owned();
    let conflict = crate::fixture::kiln_fleet(&[
        "hold",
        "--scope",
        "OnixResearch/kiln crates/kiln-fleet/src",
        "--tool",
        "codex",
        "--session",
        "holder-two",
        "--purpose",
        "blocked hold",
        "--server",
        server,
        "--",
        "/bin/sh",
        "-c",
        "touch \"$1\"",
        "_",
        &sentinel_str,
    ])?;
    assert_eq!(conflict.status.code(), Some(1));
    assert!(conflict.stdout.is_empty());
    assert!(
        !sentinel.exists(),
        "command must not start on claim conflict"
    );
    let conflict_json = crate::fixture::json(&conflict.stderr)?;
    assert_eq!(
        conflict_json.get("status"),
        Some(&serde_json::Value::from(409))
    );
    assert_eq!(
        conflict_json.pointer("/response/code"),
        Some(&serde_json::Value::from("fleet_claim_conflict"))
    );
    Ok(())
}

fn check_hold_unreachable(dir: &std::path::Path) -> crate::fixture::TestResult {
    let unreachable_sentinel = dir.join("unreachable-should-not-exist");
    let unreachable_str = unreachable_sentinel.to_string_lossy().into_owned();
    let unreachable = crate::fixture::kiln_fleet(&[
        "hold",
        "--scope",
        "OnixResearch/kiln docs",
        "--tool",
        "codex",
        "--session",
        "unreachable-acquire",
        "--purpose",
        "unreachable",
        "--server",
        "http://127.0.0.1:1",
        "--",
        "/bin/sh",
        "-c",
        "touch \"$1\"",
        "_",
        &unreachable_str,
    ])?;
    assert_eq!(unreachable.status.code(), Some(1));
    assert!(!unreachable_sentinel.exists());
    assert!(
        crate::fixture::json(&unreachable.stderr)?
            .get("error")
            .is_some()
    );
    Ok(())
}

#[test]
fn hold_exit_zero_nonzero_and_conflict_against_loopback_service() -> crate::fixture::TestResult {
    let directory = tempfile::tempdir()?;
    let (service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;
    check_hold_exit_zero(&service, &server)?;
    check_hold_nonzero_and_spawn_fail(&service, &server)?;
    check_hold_conflict(directory.path(), &server)?;
    check_hold_unreachable(directory.path())?;
    Ok(())
}
