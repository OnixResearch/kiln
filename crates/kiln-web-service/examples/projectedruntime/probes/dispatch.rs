const MAX_RETAINED_DIRS: usize = 4096;
const MAX_RETAINED_EVENTS: usize = 4096;

pub(in super::super) struct RunContext<'a> {
    pub(in super::super) directory: &'a std::path::Path,
    pub(in super::super) programs: &'a super::super::types::Programs,
    pub(in super::super) database: &'a std::path::Path,
    pub(in super::super) enrollment_file: &'a std::path::Path,
    pub(in super::super) plan_file: &'a std::path::Path,
    pub(in super::super) request_file: &'a std::path::Path,
    pub(in super::super) observations_file: &'a std::path::Path,
    pub(in super::super) route_file: &'a std::path::Path,
    pub(in super::super) routed:
        &'a kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    pub(in super::super) overlay: &'a std::path::Path,
    pub(in super::super) checkout: &'a std::path::Path,
    pub(in super::super) read_only: &'a str,
}

pub(in super::super) struct RunOutcome {
    pub(in super::super) refused_dispatches: Vec<serde_json::Value>,
    pub(in super::super) dispatched: serde_json::Value,
    pub(in super::super) observations: Vec<serde_json::Value>,
    pub(in super::super) host_checks: Vec<serde_json::Value>,
}

fn invoke_cli(
    ctx: &RunContext<'_>,
    transport: &std::path::Path,
    request: &std::path::Path,
    route: Option<&std::path::Path>,
    authority: [&std::ffi::OsStr; 2],
) -> super::super::types::Result<serde_json::Value> {
    let mut args: Vec<&std::ffi::OsStr> = Vec::with_capacity(16);
    args.extend([
        "--database".as_ref(),
        ctx.database.as_os_str(),
        "--enrollment".as_ref(),
        ctx.enrollment_file.as_os_str(),
        "--dispatch-plan".as_ref(),
        ctx.plan_file.as_os_str(),
        "--worker-request".as_ref(),
        request.as_os_str(),
        "--worker-transport-profile".as_ref(),
        transport.as_os_str(),
        "--admission-observations".as_ref(),
        ctx.observations_file.as_os_str(),
    ]);
    args.extend(authority);
    if let Some(route) = route {
        args.push("--projected-workspace-route".as_ref());
        args.push(route.as_os_str());
    }
    let (exit, stdout, stderr) = super::super::repo::command(&ctx.programs.dispatch, &args)?;
    Ok(serde_json::json!({"exit": exit, "stdout": stdout, "stderr": stderr}))
}

fn run_refusals(
    ctx: &RunContext<'_>,
    transport: &std::path::Path,
    verified: [&std::ffi::OsStr; 2],
) -> super::super::types::Result<Vec<serde_json::Value>> {
    let local_operator: [&std::ffi::OsStr; 2] = [
        "--local-operator".as_ref(),
        super::super::types::OPERATOR.as_ref(),
    ];
    let differs = "nothing was dispatched";
    let request: serde_json::Value = serde_json::from_slice(&std::fs::read(ctx.request_file)?)?;
    let mut refused = Vec::with_capacity(5);
    let widened_paths = ctx.routed.read_paths.clone();
    let mut with_git = ctx.routed.read_paths.clone();
    with_git.push(".git".into());
    for (label, change) in [
        (
            "write_paths_widened",
            serde_json::json!({"write_paths": widened_paths}),
        ),
        (
            "read_paths_widened",
            serde_json::json!({"read_paths": with_git}),
        ),
        (
            "workspace_root_moved",
            serde_json::json!({"workspace_root": ctx.routed.input_root}),
        ),
    ] {
        let mut changed = request.clone();
        if let (Some(fields), Some(change)) = (changed.as_object_mut(), change.as_object()) {
            for (key, value) in change {
                fields.insert(key.clone(), value.clone());
            }
        }
        let file = ctx.directory.join(format!("request-{label}.json"));
        super::super::repo::write_json(&file, &changed)?;
        let outcome = invoke_cli(ctx, transport, &file, Some(ctx.route_file), verified)?;
        refused.push(serde_json::json!({
            "case": label,
            "reason": differs,
            "outcome": outcome
        }));
    }
    let missing = invoke_cli(ctx, transport, ctx.request_file, None, verified)?;
    refused.push(serde_json::json!({
        "case": "route_missing",
        "reason": differs,
        "outcome": missing
    }));
    let local = invoke_cli(
        ctx,
        transport,
        ctx.request_file,
        Some(ctx.route_file),
        local_operator,
    )?;
    refused.push(serde_json::json!({
        "case": "local_operator",
        "reason": "projection-requires-operator",
        "outcome": local
    }));
    Ok(refused)
}

pub(in super::super) fn run_all(ctx: &RunContext<'_>) -> super::super::types::Result<RunOutcome> {
    let transport = ctx.directory.join("transport.json");
    let state = ctx.directory.join("s");
    let output = ctx.directory.join("transport");
    super::super::repo::write_json(
        &transport,
        &serde_json::json!({
            "schema": "kiln.lattice-implementation-cli.v2",
            "lattice_program": ctx.programs.lattice,
            "executable_blake3": super::super::repo::blake3_file(&ctx.programs.lattice)?,
            "state_directory": state,
            "output_directory": output
        }),
    )?;
    let verified: [&std::ffi::OsStr; 2] = [
        "--authority-config".as_ref(),
        ctx.programs.authority_config.as_os_str(),
    ];
    let refused_dispatches = run_refusals(ctx, &transport, verified)?;
    let read_only_before = std::fs::read(ctx.overlay.join(ctx.read_only))?;
    let dispatched = invoke_cli(
        ctx,
        &transport,
        ctx.request_file,
        Some(ctx.route_file),
        verified,
    )?;
    let observations = retained_events(&state)?;
    let host_checks = vec![
        serde_json::json!({
            "check": "read-only planned input unchanged in the overlay",
            "ok": std::fs::read(ctx.overlay.join(ctx.read_only))? == read_only_before
        }),
        serde_json::json!({
            "check": "no file written at the workspace root",
            "ok": !ctx.overlay.join("probe-root-file").exists()
        }),
        serde_json::json!({
            "check": "no file written outside the write paths",
            "ok": ctx.routed.read_paths.first().is_none_or(|top| {
                !ctx.overlay.join(top).join("probe-outside-write-paths").exists()
            })
        }),
        serde_json::json!({
            "check": "the host checkout is unchanged",
            "ok": std::fs::read(ctx.checkout.join(ctx.read_only))?
                == std::fs::read(ctx.overlay.join(ctx.read_only))?
        }),
    ];
    Ok(RunOutcome {
        refused_dispatches,
        dispatched,
        observations,
        host_checks,
    })
}

/// Every probe observation Lattice retained from the worker's stdout.
fn retained_events(state: &std::path::Path) -> super::super::types::Result<Vec<serde_json::Value>> {
    let mut events = Vec::with_capacity(64);
    let mut pending = Vec::with_capacity(64);
    pending.push(state.to_path_buf());
    for _ in 0..MAX_RETAINED_DIRS {
        let Some(directory) = pending.pop() else {
            break;
        };
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries {
            let path = entry?.path();
            if path.is_dir() {
                if pending.len() < MAX_RETAINED_DIRS {
                    pending.push(path);
                }
            } else if path
                .file_name()
                .is_some_and(|name| name == "raw-events.jsonl")
            {
                for line in std::fs::read_to_string(&path)?.lines() {
                    if let Ok(event) = serde_json::from_str::<serde_json::Value>(line)
                        && event.get("probe").is_some()
                        && events.len() < MAX_RETAINED_EVENTS
                    {
                        events.push(event);
                    }
                }
            }
        }
    }
    Ok(events)
}
