pub(super) struct ExecInput<'a> {
    pub(super) directory: &'a std::path::Path,
    pub(super) programs: &'a super::types::Programs,
    pub(super) database: &'a std::path::Path,
    pub(super) enrollment: &'a std::path::Path,
    pub(super) attempt: &'a kiln_core::implementation::ImplementationAttempt,
    pub(super) work: &'a kiln_core::implementation::ImplementationWork,
    pub(super) routed: &'a kiln_core::projection::materialization::ProjectedWorkspaceRoute,
    pub(super) prompt: &'a str,
    pub(super) endpoint_port: u16,
}

/// Seed, prepare, bind through the fixture and prepare again, as an operator
/// does for the scripted local route.
pub(super) fn prepare_execution(
    input: &ExecInput<'_>,
) -> super::types::Result<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf)> {
    let seed = build_seed(input)?;
    let seed_file = input.directory.join("seed.json");
    super::repo::write_json(&seed_file, &seed)?;
    let prepared = input.directory.join("request-probe.json");
    let (exit, _, stderr) = super::repo::command(
        &input.programs.lattice,
        &[
            "implementation-attempt".as_ref(),
            "prepare".as_ref(),
            "--request".as_ref(),
            seed_file.as_os_str(),
            "--output".as_ref(),
            prepared.as_os_str(),
        ],
    )?;
    if exit != 0 {
        return Err(format!("lattice prepare failed: {stderr}").into());
    }
    let plan_template = build_plan_template(input.attempt, input.work, input.routed)?;
    let template = input.directory.join("plan-template.json");
    super::repo::write_json(&template, &plan_template)?;
    let bound = run_fixture_exec(input, &prepared, &template)?;
    finalize_bound(input, &bound)
}

fn build_envelope(input: &ExecInput<'_>, zero: &str) -> super::types::Result<serde_json::Value> {
    let source = input.work.aliases.first().ok_or("work source")?;
    Ok(serde_json::json!({
        "schema": "lattice.implementation-attempt-envelope.v1",
        "work_id": input.work.identity().map_err(|e| e.message)?.as_str(),
        "work_version": input.work.revision,
        "source_kind": "cairn_task",
        "source_id": source.native_id,
        "repository": input.work.repository,
        "base": input.work.base.as_ref().ok_or("base")?.native_id.as_str(),
        "readiness_snapshot": source.version.as_str(),
        "task_spec_digest": kiln_core::implementation::acceptance_digest(input.work).map_err(|e| e.message)?.as_str(),
        "verification_profile": input.work.verification_profile.as_str(),
        "attempt_id": input.attempt.identity.as_str(),
        "fence": input.attempt.fence,
        "workspace_id": input.routed.pin.overlay.as_str(),
        "worker_profile": zero,
        "budget": {
            "max_turns": super::types::MAX_TURNS,
            "max_seconds": super::types::MAX_SECONDS,
            "max_cost_micros": 0
        },
        "policy_digest": zero,
    }))
}

fn build_seed(input: &ExecInput<'_>) -> super::types::Result<serde_json::Value> {
    let expires = input.attempt.lease_until_ms.min(
        input
            .attempt
            .claimed_at_ms
            .saturating_add(super::types::FIXTURE_WINDOW_MS),
    );
    let zero = "0".repeat(64);
    let envelope = build_envelope(input, &zero)?;
    Ok(serde_json::json!({
        "schema": "lattice.implementation-attempt-run.v3",
        "envelope": envelope,
        "admitted_envelope": "",
        "expires_at_ms": expires,
        "workspace_root": input.routed.overlay_root,
        "read_paths": input.routed.read_paths,
        "write_paths": input.routed.write_paths,
        "program": input.programs.probe,
        "sandbox_program": input.programs.bwrap,
        "omp": {
            "revision": super::types::OMP_REVISION,
            "executable_blake3": super::repo::blake3_file(&input.programs.probe)?,
            "base_identity": zero,
            "model": "lattice/scripted-v1",
            "prompt": input.prompt,
            "model_broker": {
                "schema": "lattice.candidate-model-broker.v1",
                "endpoint": format!("http://127.0.0.1:{}/v1/chat/completions", input.endpoint_port),
                "model": "scripted-v1",
                "credential": null,
                "relay": {
                    "path": input.programs.socat,
                    "blake3": super::repo::blake3_file(&input.programs.socat)?
                },
                "shell": {
                    "path": input.programs.shell,
                    "blake3": super::repo::blake3_file(&input.programs.shell)?
                },
                "sandbox_blake3": super::repo::blake3_file(&input.programs.bwrap)?,
                "expires_at_ms": expires,
                "max_requests": 2,
            },
        },
        "output_limit_bytes": super::types::OUTPUT_LIMIT_BYTES,
        "allow_unchanged": false,
        "worker_compute": {"kind": "host_local"},
        "execution_binding": {
            "schema": "lattice.execution-binding.v1",
            "compute": {"kind": "host_local"},
            "model_routes": {
                "kind": "routes",
                "routes": [{"name": "primary", "route_identity": format!("blake3:{zero}")}]
            },
        },
    }))
}

fn build_plan_template(
    attempt: &kiln_core::implementation::ImplementationAttempt,
    work: &kiln_core::implementation::ImplementationWork,
    routed: &kiln_core::projection::materialization::ProjectedWorkspaceRoute,
) -> super::types::Result<kiln_core::implementation::ImplementationDispatchPlan> {
    Ok(kiln_core::implementation::ImplementationDispatchPlan {
        schema: kiln_core::implementation::DISPATCH_PLAN_SCHEMA.into(),
        work_identity: attempt.work_identity.clone(),
        work_revision: attempt.work_revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: work.base.clone(),
        workspace: kiln_core::implementation::DispatchWorkspace {
            identity: routed.pin.overlay.clone(),
            isolation: kiln_core::implementation::WorkspaceIsolation::IsolatedSnapshot,
            network: false,
            credentials: false,
            projection: Some(routed.pin.clone()),
        },
        provider_profile: kiln_core::types::ProviderProfileId::new("scripted-local-omp")
            .map_err(|e| e.message)?,
        permitted_paths: work.permitted_paths.clone(),
        permitted_effects: work.permitted_effects.clone(),
        controls: kiln_core::implementation::DispatchControls {
            cancel: true,
            pause: false,
            resume: false,
        },
        deadline_minutes: super::types::DEADLINE_MINUTES,
        token_budget: super::types::TOKEN_BUDGET,
        invocation_budget: u32::try_from(super::types::MAX_TURNS)?,
        expected_output: super::repo::content("projected-runtime-output")?,
        execution: None,
    })
}

fn run_fixture_exec(
    input: &ExecInput<'_>,
    prepared: &std::path::Path,
    template: &std::path::Path,
) -> super::types::Result<serde_json::Value> {
    let route_file = input.directory.join("route.json");
    let fence_str = input.attempt.fence.to_string();
    let (exit, stdout, stderr) = super::repo::command(
        &input.programs.fixture,
        &[
            "bind-execution".as_ref(),
            "--database".as_ref(),
            input.database.as_os_str(),
            "--enrollment".as_ref(),
            input.enrollment.as_os_str(),
            "--attempt".as_ref(),
            input.attempt.identity.as_str().as_ref(),
            "--fence".as_ref(),
            fence_str.as_ref(),
            "--worker-request".as_ref(),
            prepared.as_os_str(),
            "--dispatch-plan-template".as_ref(),
            template.as_os_str(),
            "--projected-workspace-route".as_ref(),
            route_file.as_os_str(),
        ],
    )?;
    if exit != 0 {
        return Err(format!("bind-execution failed: {stderr}").into());
    }
    let bound: serde_json::Value = serde_json::from_str(&stdout)?;
    if bound.get("projected_workspace_route") != Some(&serde_json::to_value(input.routed)?) {
        return Err("bind-execution did not emit the bound route".into());
    }
    Ok(bound)
}

fn finalize_bound(
    input: &ExecInput<'_>,
    bound: &serde_json::Value,
) -> super::types::Result<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf)> {
    let field = |name: &str| {
        bound
            .get(name)
            .ok_or_else(|| format!("bind-execution omitted {name}"))
    };
    let planned_seed = input.directory.join("seed-planned.json");
    super::repo::write_json(&planned_seed, field("worker_seed")?)?;
    let request = input.directory.join("request.json");
    let (exit, _, stderr) = super::repo::command(
        &input.programs.lattice,
        &[
            "implementation-attempt".as_ref(),
            "prepare".as_ref(),
            "--request".as_ref(),
            planned_seed.as_os_str(),
            "--output".as_ref(),
            request.as_os_str(),
        ],
    )?;
    if exit != 0 {
        return Err(format!("lattice prepare of the planned seed failed: {stderr}").into());
    }
    let plan_file = input.directory.join("plan.json");
    super::repo::write_json(&plan_file, field("dispatch_plan")?)?;
    let observations = input.directory.join("observations.json");
    super::repo::write_json(&observations, field("admission_observations")?)?;
    Ok((request, plan_file, observations))
}
