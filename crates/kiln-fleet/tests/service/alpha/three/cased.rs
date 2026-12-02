fn build_stale_work() -> crate::support::harness::TestResult<kiln_impl_core::ImplementationWork> {
    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: crate::support::harness::ACTOR.to_owned(),
        repository: crate::support::harness::REPOSITORY.to_owned(),
        project: "kiln".to_owned(),
        base: Some(
            kiln_types::ExternalRef::new("git", "commit", &"1".repeat(40))
                .map_err(|error| format!("{error:?}"))?,
        ),
        title: "Stale observation test".to_owned(),
        requested_outcome: "implement".to_owned(),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "accepted".to_owned(),
            statement: "verified".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_owned()],
        permitted_effects: std::collections::BTreeSet::from([
            "write_source".to_owned(),
            kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: kiln_types::ContentId::from_blake3_hex("9".repeat(64))
            .map_err(|error| format!("{error:?}"))?,
        budget: kiln_impl_core::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::GitHubIssue,
            source: kiln_types::ExternalRef::new("github", "issue", "OnixResearch/kiln#105")
                .map_err(|error| format!("{error:?}"))?,
            native_id: "OnixResearch/kiln#105".to_owned(),
            version: kiln_types::ContentId::from_blake3_hex("2".repeat(64))
                .map_err(|error| format!("{error:?}"))?,
        }],
    })
}

fn seed_stale_session(
    fixture: &crate::support::harness::Fixture,
    now: u64,
) -> crate::support::harness::TestResult {
    let mut store = fixture.service.store.open_coordinator()?;
    let work = build_stale_work()?;
    store.admit(&work, None)?;
    let attempt = store
        .claim_next(now, kiln_impl_core::DEFAULT_LEASE_MS)?
        .ok_or("work not claimed")?;
    let session = store.fleet_bind_session(
        kiln_fleet_core::Placement {
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            work: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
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
                "/srv/worktrees/attempt",
                "kiln/attempt",
                &"a".repeat(40),
            )
            .map_err(|error| format!("{error:?}"))?,
        },
        now,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Prompted,
        now,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Status {
            status: kiln_fleet_core::AgentStatus::Working,
        },
        now,
    )?;
    Ok(())
}

#[test]
// r[verify kiln.fleet.api] r[verify kiln.fleet.dispatch]
fn attempts_and_metrics_expose_session_observation_age() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let coord = crate::support::harness::COORDINATOR;
    let now: u64 = 10_000_000_000;
    seed_stale_session(&fixture, now)?;

    let stale_age = kiln_fleet_core::DEFAULT_STALE_OBSERVATION_AFTER_MS + 60_000;
    let stale_now = now + stale_age;
    let attempts_response = fixture.service.route(
        coord,
        &crate::support::harness::request("GET", "/v1/attempts", None),
        stale_now,
    );
    assert_eq!(attempts_response.status, 200);
    assert_eq!(
        attempts_response
            .body
            .pointer("/attempts/0/observation_age_ms"),
        Some(&serde_json::json!(stale_age))
    );
    assert_eq!(
        attempts_response
            .body
            .pointer("/attempts/0/observation_stale"),
        Some(&serde_json::json!(true))
    );

    let metrics_response = fixture.service.route(
        coord,
        &crate::support::harness::request("GET", "/v1/metrics", None),
        stale_now,
    );
    assert_eq!(metrics_response.status, 200);
    let metrics_text = metrics_response.text.as_deref().unwrap_or_default();
    assert!(
        metrics_text.contains(&format!(
            "kiln_fleet_session_max_observation_age_ms {stale_age}"
        )),
        "{metrics_text}"
    );
    assert!(
        metrics_text.contains("kiln_fleet_sessions_stale 1"),
        "{metrics_text}"
    );

    let ui_response = fixture.service.route(
        coord,
        &crate::support::harness::request("GET", "/ui", None),
        stale_now,
    );
    assert_eq!(ui_response.status, 200);
    let ui_html = ui_response.html.as_deref().unwrap_or_default();
    assert!(ui_html.contains("Factory Control Plane"));
    assert!(ui_html.contains("/?page=fleet"));
    assert!(!ui_html.contains("<script"));
    Ok(())
}
