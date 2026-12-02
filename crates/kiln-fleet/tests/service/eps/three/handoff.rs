fn run_git(dir: &std::path::Path, args: &[&str]) -> crate::support::harness::TestResult<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn init_commit_repo(
    root: &std::path::Path,
) -> crate::support::harness::TestResult<(std::path::PathBuf, String, String)> {
    let repo = root.join("handoff-repo");
    std::fs::create_dir_all(repo.join("crates/kiln-fleet/src"))?;
    std::fs::create_dir_all(repo.join("crates/kiln-core/src"))?;
    run_git(&repo, &["init", "-q"])?;
    run_git(&repo, &["config", "user.email", "kiln@example.com"])?;
    run_git(&repo, &["config", "user.name", "Kiln Test"])?;
    std::fs::write(repo.join("crates/kiln-fleet/src/lib.rs"), "// base\n")?;
    std::fs::write(repo.join("crates/kiln-core/src/lib.rs"), "// base\n")?;
    run_git(&repo, &["add", "."])?;
    run_git(&repo, &["commit", "-q", "-m", "base"])?;
    let base = run_git(&repo, &["rev-parse", "HEAD"])?;
    std::fs::write(repo.join("crates/kiln-core/src/lib.rs"), "// changed\n")?;
    run_git(&repo, &["add", "."])?;
    run_git(&repo, &["commit", "-q", "-m", "touch core"])?;
    let head = run_git(&repo, &["rev-parse", "HEAD"])?;
    Ok((repo, base, head))
}

fn setup_attempt_with_claim(
    fixture: &crate::support::harness::Fixture,
    base_commit: &str,
    now: u64,
) -> crate::support::harness::TestResult<(kiln_types::ContentId, u64)> {
    let mut store = fixture.service.store.open_coordinator()?;
    let profile = crate::support::harness::content('2')?;
    let work = crate::support::harness::work(base_commit, &profile, &["crates/kiln-fleet"])?;
    store.admit(&work, None)?;
    let attempt = store
        .claim_next(now, kiln_impl_core::DEFAULT_LEASE_MS)?
        .ok_or("attempt not claimed")?;
    let work_id = work.identity().map_err(|e| e.message)?;
    let session = store.fleet_bind_session(
        kiln_fleet_core::Placement {
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            work: work_id,
            work_revision: work.revision,
            machine: crate::support::harness::PEER.to_owned(),
            kind: "omp".to_owned(),
        },
        now,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Started {
            agent_name: "kiln-omp-1".to_owned(),
            workspace: kiln_fleet_core::SessionWorkspace::new(
                "kiln-1",
                "pane-1",
                "/srv/worktrees/a",
                "kiln/a",
                base_commit,
            )
            .map_err(|e| e.message)?,
        },
        now + 10,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Prompted,
        now + 12,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Status {
            status: kiln_fleet_core::AgentStatus::Working,
        },
        now + 15,
    )?;
    let scope =
        kiln_fleet_core::parse_scope_text("onix/kiln crates/kiln-fleet").map_err(|e| e.message)?;
    let lease_ms = kiln_fleet_core::default_lease_for(&scope);
    let (outcome, _) = store.fleet_claim(
        kiln_fleet_core::ClaimCommand::Acquire {
            scope,
            holder: kiln_fleet_core::FleetAgent {
                tool: "kiln".to_owned(),
                host: crate::support::harness::COORDINATOR.to_owned(),
                session: "attempt-s1".to_owned(),
            },
            purpose: "attempt lock".to_owned(),
            lease_ms,
            attempt: Some(attempt.identity.clone()),
        },
        now + 20,
        crate::support::harness::COORDINATOR,
        &[],
    )?;
    assert!(matches!(outcome, kiln_fleet_core::ClaimOutcome::Granted(_)));
    Ok((attempt.identity, attempt.fence))
}

#[test]
fn attempt_delivery_records_after_fence_and_auto_releases_claim()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let (repo_dir, base, head) = init_commit_repo(fixture.directory.path())?;
    let now = 10_000_000_u64;

    let enroll = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request(
            "POST",
            "/v1/projects/enroll",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "checkout": repo_dir.display().to_string(),
                "mode": "observed",
            })),
        ),
        now,
    );
    assert_eq!(enroll.status, 201, "{}", enroll.body);

    let (attempt_id, attempt_fence) = setup_attempt_with_claim(&fixture, &base, now + 100)?;

    // Another session holds crates/kiln-core which the handoff commit modified.
    let blocker = fixture.service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": "onix/kiln crates/kiln-core",
                "tool": "codex",
                "session": "sess-other",
                "purpose": "holding core"
            })),
        ),
        now + 200,
    );
    assert_eq!(blocker.status, 201, "{}", blocker.body);
    let blocker_fence = blocker
        .body
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing blocker fence")?;

    let handoff = fixture.service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/attempts/{}/handoff", attempt_id.as_str()),
            Some(serde_json::json!({
                "fence": attempt_fence,
                "commit": head
            })),
        ),
        now + 300,
    );
    assert_eq!(handoff.status, 202, "{}", handoff.body);
    assert_eq!(
        handoff.body.get("after_fence"),
        Some(&serde_json::json!(blocker_fence)),
        "{}",
        handoff.body
    );
    assert_eq!(
        handoff.body.get("released_claims"),
        Some(&serde_json::json!(1)),
        "{}",
        handoff.body
    );

    let claims_after = fixture.service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/claims", None),
        now + 400,
    );
    let live = claims_after
        .body
        .pointer("/claims")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing claims")?;
    assert_eq!(live.len(), 1, "only blocker should remain: {live:?}");
    assert_eq!(
        live.first()
            .and_then(|c| c.get("fence"))
            .and_then(serde_json::Value::as_u64),
        Some(blocker_fence)
    );
    Ok(())
}
