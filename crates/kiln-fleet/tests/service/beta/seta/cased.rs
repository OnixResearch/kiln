const HERDR_INDEPENDENCE_SCRIPT: &str = r#"#!/bin/sh
state="$HOME"
shift 2
group="$1"; op="$2"; shift 2
case "$group-$op" in
  agent-list)
    if [ -f "$state/live" ]; then
      printf '{"id":"cli","result":{"type":"agent_list","agents":[{"agent":"omp","agent_status":"working","name":"kiln-omp-1","pane_id":"w1:p1","workspace_id":"w1"}]}}\n'
    else
      printf '{"id":"cli","result":{"type":"agent_list","agents":[]}}\n'
    fi ;;
  agent-get)
    if [ -f "$state/live" ]; then
      printf '{"id":"cli","result":{"type":"agent_info","agent":{"agent":"omp","agent_status":"working","name":"kiln-omp-1","pane_id":"w1:p1","workspace_id":"w1"}}}\n'
    else
      echo '{"id":"cli","error":{"code":"agent_not_found","message":"gone"}}' >&2; exit 1
    fi ;;
  workspace-close) printf '{"id":"cli","result":{"type":"ok"}}\n' ;;
  *) printf '{"id":"cli","result":{"type":"ok"}}\n' ;;
esac
"#;

fn find_program(name: &str) -> crate::support::harness::TestResult<std::path::PathBuf> {
    let path = option_env!("PATH").ok_or("PATH is unset")?;
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| format!("{name} not found on PATH").into())
}

fn setup_independent_service(
    root: &std::path::Path,
) -> crate::support::harness::TestResult<(
    std::sync::Arc<kiln_fleet::api::Service>,
    kiln_fleet::dispatch::Dispatcher,
    std::path::PathBuf,
)> {
    crate::support::harness::write_enrollment(root)?;
    let state_dir = root.join("herdr-state");
    std::fs::create_dir_all(&state_dir)?;
    let herdr_script =
        crate::support::harness::executable("herdr-independence", HERDR_INDEPENDENCE_SCRIPT)?;
    let worktrees = root.join("worktrees");
    let exports = root.join("exports");
    let profiles = root.join("profiles");
    let repo_checkout = root.join("checkout");
    for dir in [&worktrees, &exports, &profiles, &repo_checkout] {
        std::fs::create_dir_all(dir)?;
    }
    let inventory = serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": herdr_script,
        "session": "kiln-indep",
        "environment": { "home": state_dir, "path": "/bin:/usr/bin" },
        "timeout_ms": 5_000,
        "start_timeout_ms": 1_000,
        "machines": [{
            "label": crate::support::harness::COORDINATOR,
            "worktree_root": worktrees,
            "repositories": { crate::support::harness::REPOSITORY: repo_checkout },
            "agents": [{ "kind": "omp", "slots": 1 }]
        }]
    });
    std::fs::write(root.join("inventory.json"), serde_json::to_vec(&inventory)?)?;
    std::fs::write(state_dir.join("live"), b"1")?;

    let mut document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "capture".into(),
            serde_json::json!({
                "git": find_program("git")?,
                "tar": find_program("tar")?,
                "export_root": exports,
                "verification_profiles": profiles,
                "repositories": {},
            }),
        );
        obj.insert(
            "dispatch".into(),
            serde_json::json!({ "enabled": true, "kinds": ["omp"] }),
        );
    }
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = std::sync::Arc::new(kiln_fleet::api::Service::new(cfg)?);
    let dispatcher = kiln_fleet::dispatch::Dispatcher::new(std::sync::Arc::clone(&service))?;
    Ok((service, dispatcher, state_dir))
}

fn build_independence_work()
-> crate::support::harness::TestResult<kiln_impl_core::ImplementationWork> {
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
        title: "Independence test".to_owned(),
        requested_outcome: "implement".to_owned(),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "accepted".to_owned(),
            statement: "verified".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["src".to_owned()],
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
            source: kiln_types::ExternalRef::new("github", "issue", "OnixResearch/kiln#104")
                .map_err(|error| format!("{error:?}"))?,
            native_id: "OnixResearch/kiln#104".to_owned(),
            version: kiln_types::ContentId::from_blake3_hex("2".repeat(64))
                .map_err(|error| format!("{error:?}"))?,
        }],
    })
}

fn seed_dispatched_attempt(
    service: &kiln_fleet::api::Service,
    t0: u64,
) -> crate::support::harness::TestResult<kiln_types::ContentId> {
    let coord = crate::support::harness::COORDINATOR;
    let mut store = service.store.open_coordinator()?;
    store.admit(&build_independence_work()?, None)?;
    let attempt = store.claim_next(t0, 120_000)?.ok_or("work not claimed")?;
    let session = store.fleet_bind_session(
        kiln_fleet_core::Placement {
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            work: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            machine: coord.to_owned(),
            kind: "omp".to_owned(),
        },
        t0,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Started {
            agent_name: "kiln-omp-1".to_owned(),
            workspace: kiln_fleet_core::SessionWorkspace::new(
                "w1",
                "w1:p1",
                "/tmp/wt",
                "kiln/attempt",
                &"a".repeat(40),
            )
            .map_err(|error| format!("{error:?}"))?,
        },
        t0,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Prompted,
        t0,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Status {
            status: kiln_fleet_core::AgentStatus::Working,
        },
        t0,
    )?;
    store.fleet_claim(
        kiln_fleet_core::ClaimCommand::Acquire {
            scope: kiln_fleet_core::parse_scope_text("OnixResearch/kiln src")
                .map_err(|error| format!("{error:?}"))?,
            holder: kiln_fleet_core::FleetAgent {
                tool: "kiln".to_owned(),
                host: coord.to_owned(),
                session: session.identity.as_str().to_owned(),
            },
            purpose: "dispatched attempt".to_owned(),
            lease_ms: 120_000,
            attempt: Some(attempt.identity.clone()),
        },
        t0,
        coord,
        &[],
    )?;
    Ok(attempt.identity)
}

#[test]
fn hold_and_dispatched_attempt_claims_remain_independent() -> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let (service, mut dispatcher, state_dir) = setup_independent_service(directory.path())?;
    let t0: u64 = 10_000_000_000;
    let attempt_id = seed_dispatched_attempt(&service, t0)?;
    let ctx = super::casee::IndepCtx {
        service: &service,
        directory: directory.path(),
        state_dir: &state_dir,
        attempt_id: &attempt_id,
        t0,
    };
    super::casee::verify_hold_independence(&ctx, &mut dispatcher)
}
