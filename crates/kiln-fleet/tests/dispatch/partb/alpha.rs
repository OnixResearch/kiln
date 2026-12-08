use std::os::unix::fs::PermissionsExt as _;

fn verify_exported_tree_and_receipt(
    fleet: &crate::setup::Fleet,
    attempt: &str,
    fence: u64,
    commit: &str,
) -> crate::fixture::TestResult {
    let fetched = crate::fixture::git(
        &fleet.authority,
        &["rev-parse", &format!("refs/kiln/fleet-handoffs/{attempt}")],
    )?;
    assert_eq!(fetched, commit);
    let export = fleet
        .root
        .join("exports")
        .join(format!("{attempt}-{fence}"));
    assert_eq!(
        std::fs::read_to_string(export.join("tree/src/value"))?,
        "accepted\n"
    );
    assert_eq!(
        std::fs::read_to_string(export.join("tree/requirements"))?,
        "frozen\n"
    );
    assert_eq!(
        std::fs::read_to_string(export.join("tree/docs/tracked.txt"))?,
        "kept\n"
    );
    assert_eq!(
        std::fs::read_to_string(export.join("tree/version.txt"))?,
        "commit=$Format:%H$\n"
    );
    assert!(!export.join("tree/.git").exists());
    let mode = |path: &str| -> crate::fixture::TestResult<u32> {
        Ok(std::fs::metadata(export.join(path))?.permissions().mode() & 0o7777)
    };
    assert_eq!(mode("tree/src/value")?, 0o644);
    assert_eq!(mode("tree/check")?, 0o755);
    let receipt: kiln_implementer::verification::HerdrCandidateReceipt =
        serde_json::from_slice(&std::fs::read(export.join("receipt.json"))?)?;
    let mut store = fleet.service.store.open_coordinator()?;
    let plan = store
        .dispatch_plan(&crate::fixture::identity(attempt)?)?
        .ok_or("plan")?;
    assert_eq!(receipt.candidate_commit, commit);
    assert_eq!(receipt.attempt_id, attempt);
    assert_eq!(receipt.fence, fence);
    assert_eq!(receipt.workspace_id, plan.workspace.identity.as_str());
    assert_eq!(
        receipt.disposition,
        kiln_implementer::verification::HerdrCandidateDisposition::Produced
    );
    let session = fleet.session()?;
    assert_eq!(receipt.session, session.identity);
    let kiln_fleet_core::SessionState::Failed { cause } = &session.state else {
        return Err(format!("capture should fail materialization here: {session:?}").into());
    };
    assert!(cause.contains("materialization"), "{cause}");
    Ok(())
}

#[test]
// r[verify kiln.fleet.dispatch] r[verify kiln.fleet.transport] r[verify kiln.fleet.capture]
fn interactive_work_is_dispatched_handed_off_and_exported() -> crate::fixture::TestResult {
    let mut fleet = crate::setup::fleet(false)?;
    let (attempt, fence, commit) = fleet.drive_to_handoff()?;

    let capture = fleet.dispatcher.tick(crate::fixture::now())?;
    assert!(matches!(
        capture.performed.as_slice(),
        [kiln_fleet_core::FleetEffect::Capture { .. }]
    ));
    verify_exported_tree_and_receipt(&fleet, &attempt, fence, &commit)?;

    let stop = fleet.dispatcher.tick(crate::fixture::now())?;
    assert!(
        stop.performed
            .iter()
            .any(|effect| matches!(effect, kiln_fleet_core::FleetEffect::Cancel { .. }))
    );
    assert!(
        stop.performed
            .iter()
            .any(|effect| matches!(effect, kiln_fleet_core::FleetEffect::Stop { .. }))
    );
    let mut store = fleet.service.store.open_coordinator()?;
    let attempt_id = crate::fixture::identity(&attempt)?;
    assert_eq!(
        store.attempt(&attempt_id)?.ok_or("attempt")?.phase,
        kiln_impl_core::AttemptPhase::Cancelled
    );
    let claims = store.fleet_state()?.claims;
    assert!(
        claims
            .claims
            .values()
            .all(|claim| claim.state != kiln_fleet_core::ClaimState::Open)
    );
    let argv = std::fs::read_to_string(fleet.state.join("argv.log"))?;
    assert!(argv.contains("agent send-keys kiln-"));
    assert!(argv.contains("workspace close w2"));
    let quiet = fleet.dispatcher.tick(crate::fixture::now())?;
    assert!(
        quiet
            .performed
            .iter()
            .all(|effect| matches!(effect, kiln_fleet_core::FleetEffect::ClaimNext)),
        "{:?}",
        quiet.performed
    );
    Ok(())
}

#[test]
#[ignore = "requires KILN_VERIFICATION_TEST_ROOT/GIT/SHELL private Linux Nix cohort"]
// r[verify kiln.fleet.capture] r[verify kiln.fleet.capture.scenario.receipt]
fn handed_off_commits_become_candidate_handoffs() -> crate::fixture::TestResult {
    let mut fleet = crate::setup::fleet(true)?;
    let (attempt, fence, commit) = fleet.drive_to_handoff()?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    assert_eq!(
        fleet.session()?.state,
        kiln_fleet_core::SessionState::Captured
    );
    let mut store = fleet.service.store.open_coordinator()?;
    let attempt_id = crate::fixture::identity(&attempt)?;
    let record = store.attempt(&attempt_id)?.ok_or("attempt")?;
    assert_eq!(
        record.phase,
        kiln_impl_core::AttemptPhase::CandidateProduced
    );
    let handoff = store.candidate_handoff(&attempt_id)?.ok_or("handoff")?;
    let tree = crate::fixture::git(
        &fleet.authority,
        &["rev-parse", &format!("{commit}^{{tree}}")],
    )?;
    assert_eq!(handoff.tree.native_id.as_str(), tree);
    assert_eq!(handoff.changed_paths, vec!["src/value".to_owned()]);
    let written = fleet
        .root
        .join("exports")
        .join(format!("{attempt}-{fence}/handoff.json"));
    assert!(written.is_file());
    Ok(())
}

#[test]
fn work_without_interactive_agent_is_left_for_lattice() -> crate::fixture::TestResult {
    let mut fleet = crate::setup::fleet(false)?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    let mut store = fleet.service.store.open_coordinator()?;
    let attempts = store.attempts()?;
    let claimed: Vec<_> = attempts.attempts().collect();
    assert_eq!(claimed.len(), 1);
    let work_identity = fleet.work.identity().map_err(|error| error.message)?;
    assert_eq!(
        claimed.first().map(|attempt| &attempt.work_identity),
        Some(&work_identity)
    );
    let request = kiln_fleet::http::Request {
        method: "GET".into(),
        path: "/v1/work".into(),
        query: None,
        body: Vec::new(),
        headers: Vec::new(),
        authorization: None,
        if_none_match: None,
    };
    let listed = fleet
        .service
        .route(crate::fixture::COORDINATOR, &request, crate::fixture::now());
    assert_eq!(listed.status, 200);
    let ranked = listed
        .body
        .pointer("/ranked")
        .and_then(serde_json::Value::as_array)
        .ok_or("ranked")?;
    assert!(
        ranked
            .iter()
            .any(|row| row.get("interactive") == Some(&serde_json::Value::Bool(false)))
    );
    let mut newer = fleet.work.clone();
    newer.revision += 1;
    newer.aliases.first_mut().ok_or("alias")?.version = crate::fixture::content('d')?;
    store.admit_with_supersession(
        &newer,
        None,
        kiln_impl_core::SupersessionRule::FinishActive,
        crate::fixture::now(),
    )?;
    let attempts = fleet.service.route(
        crate::fixture::COORDINATOR,
        &kiln_fleet::http::Request {
            method: "GET".into(),
            path: "/v1/attempts".into(),
            query: None,
            body: Vec::new(),
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        },
        crate::fixture::now(),
    );
    assert_eq!(attempts.status, 200);
    assert_eq!(
        attempts.body.pointer("/attempts/0/held_by_fleet"),
        Some(&serde_json::Value::Bool(true))
    );
    assert_eq!(
        attempts.body.pointer("/attempts/0/sources"),
        Some(&serde_json::to_value(&fleet.work.aliases)?)
    );
    Ok(())
}
