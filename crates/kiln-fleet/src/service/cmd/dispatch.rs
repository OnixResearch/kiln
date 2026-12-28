//! Top-level command routing and interactive session handlers.

/// Run the command line; returns the process exit code.
#[must_use]
pub fn main_with(arguments: &[String]) -> i32 {
    let Some((command, rest)) = arguments.split_first() else {
        return super::transport::usage("missing command");
    };
    if matches!(command.as_str(), "--help" | "-h" | "help") {
        println!("{}", super::USAGE);
        return super::EXIT_OK;
    }
    route_command(command.as_str(), rest)
        .unwrap_or_else(|super::args::Usage(message)| super::transport::usage(&message))
}

fn route_command(command: &str, rest: &[String]) -> Result<i32, super::args::Usage> {
    match command {
        "run" => super::decode::options::parse_run(rest).map(|options| super::host::run(&options)),
        "check-config" => super::decode::options::parse_check_config(rest)
            .map(|options| super::host::check_config(&options)),
        "render-verification-profile" => {
            super::args::flags(rest, &[], &["--repository"]).and_then(|parsed| {
                let repo = super::args::required(&parsed, "--repository")?;
                Ok(super::host::render_verification_profile(&repo))
            })
        }
        "mcp" => super::args::flags(rest, &[], &["--server", "--tool"])
            .and_then(|parsed| handle_mcp(&parsed)),
        "acp" => super::decode::options::parse_acp_flags(rest).and_then(
            |(parsed, is_permission_required)| handle_acp(&parsed, is_permission_required),
        ),
        "claim" | "renew" | "renew-session" | "release" => {
            super::actions::handle_claims(command, rest)
        }
        "guard" => super::guard::hook::handle(rest),
        "touched" => super::guard::touched::handle(rest),
        "claims" | "work" | "attempts" | "decisions" | "snapshot" | "finalizers" => {
            super::args::flags(rest, &[], &["--server"]).and_then(|parsed| {
                super::transport::call(&parsed, "GET", format!("/v1/{command}"), None)
            })
        }
        "tokens" | "approvals" | "id-token" | "token-create" | "token-revoke" | "approve"
        | "remediate-plan" | "remediate-apply" | "config-reload" | "scale-apply" => {
            route_parsed_request(command, rest)
        }
        "scale-plan" => {
            if rest.iter().any(|arg| arg == "--local") {
                super::decode::local_plan::run_scale_plan_local(rest)
            } else {
                route_parsed_request(command, rest)
            }
        }
        "placement-plan" => super::decode::local_plan::run_local_plan(
            rest,
            "placement-plan",
            "fleet_placement_io",
            super::decode::local_plan::evaluate_placement_plan_local,
        ),
        "mantle-plan" => super::decode::local_plan::run_local_plan(
            rest,
            "mantle-plan",
            "fleet_mantle_io",
            super::decode::mantle_plan::evaluate_mantle_plan_local,
        ),
        "pre-commit-vein-gate" => super::pre_commit_vein_gate::handle(rest),
        "mneme-compile-guards" => super::mneme_guards::handle_compile_guards(rest),
        "mneme-record-incident" => super::mneme_guards::handle_record_incident(rest),
        "install-shift-left-hooks" => super::install_shift_left_hooks::handle(rest),
        "speculative-plan" => super::decode::rollout_plan::run_rollout_plan(false, rest),
        "canary-plan" => super::decode::rollout_plan::run_rollout_plan(true, rest),
        "report-watchdog-probe" => super::decode::rollout_plan::run_report_watchdog_probe(rest),
        "watchdog-probes" => super::decode::rollout_plan::run_watchdog_probes(rest),
        "rollout-status" => super::decode::rollout_plan::run_rollout_status(rest),
        "drift" | "budgets" | "reconcile-plan" | "events" | "pause" | "resume"
        | "report-status" | "forget-machine" => {
            super::actions::handle_queries_and_machines(command, rest)
        }
        "machine" => super::decode::machine_drain::handle_machine(rest),
        "force-clear" | "handoff" | "answer" | "cancel" => {
            super::actions::handle_attempt_controls(command, rest)
        }
        "status" => super::args::flags(rest, &[], &["--format", "--server"])
            .and_then(|parsed| super::live::status(&parsed)),
        "watch" => super::args::flags(rest, &[], &["--interval", "--iterations", "--server"])
            .and_then(|parsed| super::live::monitor::watch(&parsed)),
        "hold" => handle_hold(rest),
        "swarm" => super::swarm::handle(rest),
        other => Err(super::args::Usage(format!("unknown command {other}"))),
    }
}

fn route_parsed_request(command: &str, rest: &[String]) -> Result<i32, super::args::Usage> {
    let request = match command {
        "tokens" => super::decode::parse_simple_get(rest, "/v1/tokens")?,
        "approvals" => super::decode::parse_simple_get(rest, "/v1/approvals")?,
        "id-token" => super::decode::identity::parse_id_token(rest)?,
        "token-create" => super::decode::identity::parse_token_create(rest)?,
        "token-revoke" => super::decode::identity::parse_token_revoke(rest)?,
        "approve" => super::decode::review::parse_approve(rest)?,
        "remediate-plan" => {
            super::decode::review::parse_remediate_request(rest, "/v1/remediate/plan")?
        }
        "remediate-apply" => {
            super::decode::review::parse_remediate_request(rest, "/v1/remediate/apply")?
        }
        "config-reload" => super::decode::policy::parse_config_reload(rest)?,
        "scale-plan" => {
            super::decode::capacity::parse_scale_request(rest, "/v1/compute/scale/plan")?
        }
        "scale-apply" => {
            super::decode::capacity::parse_scale_request(rest, "/v1/compute/scale/apply")?
        }
        other => return Err(super::args::Usage(format!("unknown command {other}"))),
    };
    super::transport::execute_parsed(request)
}

fn handle_hold(arguments: &[String]) -> Result<i32, super::args::Usage> {
    let Some(separator) = arguments.iter().position(|argument| argument == "--") else {
        return Err(super::args::Usage(
            "hold requires -- <command> [args...]".into(),
        ));
    };
    let flag_args = arguments
        .get(..separator)
        .ok_or_else(|| super::args::Usage("hold requires -- <command> [args...]".into()))?;
    let command_args = arguments
        .get(separator.saturating_add(1)..)
        .ok_or_else(|| super::args::Usage("hold requires a command after --".into()))?;
    if command_args.is_empty() {
        return Err(super::args::Usage(
            "hold requires a command after --".into(),
        ));
    }
    let parsed = super::args::flags(
        flag_args,
        &["--scope", "--tool", "--session", "--purpose"],
        &["--lease-minutes", "--server"],
    )?;
    let lease_minutes = if parsed.contains_key("--lease-minutes") {
        let minutes = super::args::number(&parsed, "--lease-minutes")?;
        if !(crate::hold::MIN_HOLD_LEASE_MINUTES..=crate::hold::MAX_HOLD_LEASE_MINUTES)
            .contains(&minutes)
        {
            return Err(super::args::Usage(format!(
                "--lease-minutes must be between {} and {}",
                crate::hold::MIN_HOLD_LEASE_MINUTES,
                crate::hold::MAX_HOLD_LEASE_MINUTES
            )));
        }
        minutes
    } else {
        crate::hold::DEFAULT_HOLD_LEASE_MINUTES
    };
    let client = super::transport::server(&parsed)?;
    let spec = crate::hold::HoldSpec {
        scope: super::args::required(&parsed, "--scope")?,
        tool: super::args::required(&parsed, "--tool")?,
        session: super::args::required(&parsed, "--session")?,
        purpose: super::args::required(&parsed, "--purpose")?,
        lease_minutes,
        command: command_args.to_vec(),
    };
    Ok(crate::hold::run(&client, &spec))
}

fn handle_mcp(flags: &super::args::Flags) -> Result<i32, super::args::Usage> {
    let client = super::transport::server(flags)?;
    let mut session = crate::mcp::McpServer::new(client, flags.get("--tool").cloned());
    let stdin = std::io::stdin().lock();
    let stdout = std::io::stdout().lock();
    Ok(match session.run(stdin, stdout) {
        Ok(()) => super::EXIT_OK,
        Err(error) => super::transport::refused(&serde_json::json!({ "error": error })),
    })
}

fn handle_acp(
    flags: &super::args::Flags,
    is_permission_required: bool,
) -> Result<i32, super::args::Usage> {
    let client = super::transport::server(flags)?;
    let mode = match flags.get("--mode") {
        Some(raw) => kiln_fleet_core::acp::AcpMode::parse(raw).ok_or_else(|| {
            super::args::Usage(format!(
                "invalid --mode `{raw}` (expected fleet-ops, cairn-dag, swarm, or read-only)"
            ))
        })?,
        None => kiln_fleet_core::acp::AcpMode::FleetOps,
    };
    let mut session = crate::acp::AcpServer::new(client, mode, is_permission_required);
    let stdin = std::io::stdin().lock();
    let stdout = std::io::stdout().lock();
    Ok(match session.run(stdin, stdout) {
        Ok(()) => super::EXIT_OK,
        Err(error) => super::transport::refused(&serde_json::json!({ "error": error.to_string() })),
    })
}
