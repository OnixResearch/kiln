//! Canonical NixOS host deployment CLI (`onix-deploy`) with Kiln claims,
//! background renewal, smoke gate, auto-rollback, provenance receipts, and fleet canary lockstep.

use std::collections::BTreeSet;
use std::env;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use signal_hook::SigId;
use signal_hook::consts::signal::{SIGINT, SIGTERM};

use super::common::{is_control_char, local_hostname, shell_join, which_on_path};
use super::deploy_claims::{
    ClaimHandle, ClaimRenewer, ClaimsClient, build_claim_payload, check_slo_url,
    validate_fence_for_host,
};
pub use super::deploy_cli::{
    BranchPolicy, CmdResult, CommandRunner, DefaultRunner, DeployArgs, DirtyTreePolicy,
    ParseOutcome, parse_args, run_preflight,
};
use super::deploy_scripts::{
    DeployError, DeployReceiptInput, DryRunPlanInput, HTTP_TIMEOUT_SECS, MAX_AGENT_FIELD_BYTES,
    OSC_7501_APP, RaftClusterSnapshot, SWITCH_PARTIAL_FAILURE_EXIT_CODE, build_canary_slo_script,
    build_clan_update_cmd, build_deploy_guard_confirm_script, build_deploy_receipt,
    build_kiln_machine_drain_cmd, build_kiln_microvm_gate_cmd, build_microvm_gate_cmd,
    build_nix_build_cmd, build_nix_copy_cmd, build_onix_deploy_cmd, build_onix_prev_gen_script,
    build_onix_session_restart_lint_script, build_post_switch_status_script, build_prev_gen_script,
    build_rollback_script, build_rollback_timer_arm_script, build_rollback_timer_disarm_script,
    build_session_restart_lint_script, build_smoke_script, build_ssh_command, build_switch_script,
    check_raft_rolling_step_gate, encode_osc7501, evaluate_switch_exit_4, format_dry_run_plan,
    format_raft_rolling_dry_run_plan, has_converged_onixos_host, make_deploy_id,
    onix_inventory_path, parse_gen_and_failed_units, parse_raft_cluster_snapshot,
    parse_switch_warning_failed_units, plan_raft_rolling_deploy, resolve_fleet_canary_targets,
    resolve_raft_target_hosts, rollback_unit_name, ssh_destination, validate_host,
    validate_lease_minutes, validate_mantle_substituter_url, validate_rollback_timer_secs,
    validate_session, validate_slo_url, write_deploy_receipt,
};

fn emit_osc(err: &mut dyn Write, enabled: bool, state: &str, msg: &str) {
    if enabled && let Ok(seq) = encode_osc7501(state, Some(msg), OSC_7501_APP) {
        let _ = err.write_all(seq.as_bytes());
        let _ = err.flush();
    }
}

fn run_ssh_script(
    runner: &mut dyn CommandRunner,
    ssh_dest: &str,
    script: &str,
    stream: Option<(&mut dyn Write, &mut dyn Write)>,
) -> CmdResult {
    let cmd = build_ssh_command(ssh_dest);
    let res = runner.run(&cmd, Some(script));
    if let Some((out_io, err_io)) = stream {
        if !res.stdout.is_empty() {
            let _ = out_io.write_all(res.stdout.as_bytes());
            let _ = out_io.flush();
        }
        if !res.stderr.is_empty() {
            let _ = err_io.write_all(res.stderr.as_bytes());
            let _ = err_io.flush();
        }
    }
    res
}

struct SignalTrap {
    flag: Arc<AtomicUsize>,
    ids: Vec<SigId>,
}

impl SignalTrap {
    fn install(enabled: bool) -> Self {
        let flag = Arc::new(AtomicUsize::new(0));
        let mut ids = Vec::new();
        if enabled {
            if let Ok(id) = signal_hook::flag::register_usize(
                SIGINT,
                Arc::clone(&flag),
                usize::try_from(SIGINT).unwrap_or(2),
            ) {
                ids.push(id);
            }
            if let Ok(id) = signal_hook::flag::register_usize(
                SIGTERM,
                Arc::clone(&flag),
                usize::try_from(SIGTERM).unwrap_or(15),
            ) {
                ids.push(id);
            }
        }
        Self { flag, ids }
    }

    fn check(&self) -> Result<(), i32> {
        let sig = self.flag.load(Ordering::SeqCst);
        if sig != 0 {
            Err(i32::try_from(sig).unwrap_or(15))
        } else {
            Ok(())
        }
    }
}

impl Drop for SignalTrap {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

/// Runtime hooks allowing deterministic tests without global process state.
pub struct DeployEnv<'a> {
    pub local_hostname: String,
    pub install_signals: bool,
    pub stderr_is_tty: bool,
    pub which_fn: &'a dyn Fn(&str) -> Option<PathBuf>,
    pub renew_interval_seconds: Option<f64>,
    pub renew_retry_seconds: Option<f64>,
    pub raft_gate_attempts: Option<usize>,
    pub raft_gate_delay_ms: Option<u64>,
}

impl std::fmt::Debug for DeployEnv<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeployEnv")
            .field("local_hostname", &self.local_hostname)
            .field("install_signals", &self.install_signals)
            .field("stderr_is_tty", &self.stderr_is_tty)
            .field("renew_interval_seconds", &self.renew_interval_seconds)
            .field("renew_retry_seconds", &self.renew_retry_seconds)
            .field("raft_gate_attempts", &self.raft_gate_attempts)
            .field("raft_gate_delay_ms", &self.raft_gate_delay_ms)
            .finish()
    }
}

const DEFAULT_RAFT_GATE_ATTEMPTS: usize = 15;
const DEFAULT_RAFT_GATE_DELAY_MS: u64 = 2_000;

fn http_get_json_optional(
    url: &str,
    timeout: Duration,
) -> Result<Option<serde_json::Value>, DeployError> {
    let agent = ureq::AgentBuilder::new().timeout(timeout).build();
    match agent.get(url).set("Accept", "application/json").call() {
        Ok(resp) => {
            let status = resp.status();
            let text = resp.into_string().map_err(|e| {
                DeployError::new(format!("failed reading response from {url}: {e}"), 1)
            })?;
            if !(200..300).contains(&status) {
                return Err(DeployError::new(
                    format!("GET {url} returned HTTP {status}"),
                    1,
                ));
            }
            let val: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| DeployError::new(format!("invalid JSON from {url}: {e}"), 1))?;
            Ok(Some(val))
        }
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(ureq::Error::Status(400, resp)) => {
            let txt = resp.into_string().unwrap_or_default();
            if txt.contains("unknown fleet-serve route") {
                Ok(None)
            } else {
                Err(DeployError::new(format!("GET {url} returned HTTP 400"), 1))
            }
        }
        Err(ureq::Error::Status(code, _)) => Err(DeployError::new(
            format!("GET {url} returned HTTP {code}"),
            1,
        )),
        Err(ureq::Error::Transport(err)) => Err(DeployError::new(
            format!("cannot reach Kiln control plane endpoint {url}: {err}"),
            1,
        )),
    }
}

fn fetch_raft_cluster_snapshot(claims_url: &str) -> Result<RaftClusterSnapshot, DeployError> {
    let base = claims_url.trim_end_matches('/');
    let timeout = Duration::from_secs(HTTP_TIMEOUT_SECS);
    let health_url = format!("{base}/v1/health");
    let health_json = match http_get_json_optional(&health_url, timeout)? {
        Some(v) => v,
        None => {
            let status_url = format!("{base}/v1/status");
            http_get_json_optional(&status_url, timeout)?.ok_or_else(|| {
                DeployError::new(
                    format!("Kiln Raft topology endpoints {health_url} and {status_url} returned HTTP 404"),
                    1,
                )
            })?
        }
    };
    let machines_url = format!("{base}/v1/machines");
    let machines_json = http_get_json_optional(&machines_url, timeout)?;
    parse_raft_cluster_snapshot(&health_json, machines_json.as_ref())
}

fn wait_for_raft_rolling_step_gate(
    claims_url: &str,
    completed_host: &str,
    trap: &SignalTrap,
    denv: &DeployEnv<'_>,
) -> Result<RaftClusterSnapshot, ExecOutcome> {
    let max_attempts = denv
        .raft_gate_attempts
        .unwrap_or(DEFAULT_RAFT_GATE_ATTEMPTS)
        .max(1);
    let delay_ms = denv
        .raft_gate_delay_ms
        .unwrap_or(DEFAULT_RAFT_GATE_DELAY_MS);
    let mut last_err = DeployError::new(
        format!("raft-rolling post-step gate did not complete for {completed_host}"),
        1,
    );
    for attempt in 0..max_attempts {
        check_sig(trap)?;
        match fetch_raft_cluster_snapshot(claims_url)
            .and_then(|snap| check_raft_rolling_step_gate(completed_host, &snap).map(|()| snap))
        {
            Ok(snap) => return Ok(snap),
            Err(err) => {
                last_err = err;
                if attempt.saturating_add(1) < max_attempts && delay_ms > 0 {
                    // Sleep in bounded slices so SIGINT/SIGTERM interrupts promptly.
                    let mut remaining_ms = delay_ms;
                    while remaining_ms > 0 {
                        check_sig(trap)?;
                        let slice_ms = remaining_ms.min(200);
                        std::thread::sleep(Duration::from_millis(slice_ms));
                        remaining_ms = remaining_ms.saturating_sub(slice_ms);
                    }
                }
            }
        }
    }
    Err(ExecOutcome::DeployErr(last_err))
}

fn build_single_host_forwarded_argv(
    args: &DeployArgs,
    target_host: &str,
    step_session: &str,
    lease_minutes: i64,
    rollback_timer_secs: u64,
    include_ssh_target: bool,
) -> Vec<String> {
    let mut step_argv = vec![
        target_host.to_owned(),
        String::from("--repo"),
        args.repo.clone(),
        String::from("--lease-minutes"),
        lease_minutes.to_string(),
        String::from("--claims-url"),
        args.claims_url.clone(),
        String::from("--session"),
        step_session.to_owned(),
        String::from("--backend"),
        args.backend.clone(),
        String::from("--clan-bin"),
        args.clan_bin.clone(),
        String::from("--onix-bin"),
        args.onix_bin.clone(),
    ];
    if include_ssh_target && let Some(ref target) = args.ssh_target {
        step_argv.push(String::from("--ssh-target"));
        step_argv.push(target.clone());
    }
    if args.remote_builders {
        step_argv.push(String::from("--remote-builders"));
    }
    if args.allow_dirty {
        step_argv.push(String::from("--allow-dirty"));
    }
    if args.allow_branch {
        step_argv.push(String::from("--allow-branch"));
    }
    if args.no_claim {
        step_argv.push(String::from("--no-claim"));
    }
    if args.no_pause {
        step_argv.push(String::from("--no-pause"));
    }
    if args.skip_smoke {
        step_argv.push(String::from("--skip-smoke"));
    }
    if args.confirm_guard {
        step_argv.push(String::from("--confirm-guard"));
    }
    if args.require_deploy_guard {
        step_argv.push(String::from("--require-deploy-guard"));
    }
    if args.require_fence {
        step_argv.push(String::from("--require-fence"));
    }
    if args.osc7501 {
        step_argv.push(String::from("--osc7501"));
    }
    if args.drain {
        step_argv.push(String::from("--drain"));
    }
    if args.microvm_gate {
        step_argv.push(String::from("--microvm-gate"));
    }
    if let Some(ref gate_cmd) = args.microvm_gate_cmd {
        step_argv.push(String::from("--microvm-gate-cmd"));
        step_argv.push(gate_cmd.clone());
    }
    if let Some(ref url) = args.slo_url {
        step_argv.push(String::from("--slo-url"));
        step_argv.push(url.clone());
    }
    if let Some(ref url) = args.mantle_substituter {
        step_argv.push(String::from("--mantle-substituter"));
        step_argv.push(url.clone());
    } else {
        step_argv.push(String::from("--no-mantle-substituter"));
    }
    if args.allow_session_restart {
        step_argv.push(String::from("--allow-session-restart"));
    }
    step_argv.push(String::from("--rollback-timer-secs"));
    step_argv.push(rollback_timer_secs.to_string());
    step_argv.push(String::from("--receipt-dir"));
    step_argv.push(args.receipt_dir.clone());
    step_argv
}

fn execute_raft_rolling(
    args: &DeployArgs,
    osc_enabled: bool,
    runner: &mut dyn CommandRunner,
    out: &mut dyn Write,
    err: &mut dyn Write,
    denv: &DeployEnv<'_>,
) -> i32 {
    let validated = (|| -> Result<(String, i64, u64, Vec<String>), DeployError> {
        let s = validate_session(&args.session)?;
        let l = validate_lease_minutes(args.lease_minutes)?;
        let rts = validate_rollback_timer_secs(args.rollback_timer_secs)?;
        if args.fleet_canary {
            return Err(DeployError::new(
                "--raft-rolling cannot be combined with --fleet-canary",
                2,
            ));
        }
        if args.smoke_only {
            return Err(DeployError::new(
                "--raft-rolling cannot be combined with --smoke-only",
                2,
            ));
        }
        if args.check {
            return Err(DeployError::new(
                "--raft-rolling cannot be combined with --check",
                2,
            ));
        }
        if args.require_fence && args.no_claim {
            return Err(DeployError::new(
                "--require-fence cannot be combined with --no-claim",
                2,
            ));
        }
        if args.microvm_gate && args.microvm_gate_cmd.is_some() {
            return Err(DeployError::new(
                "--microvm-gate cannot be combined with --microvm-gate-cmd",
                2,
            ));
        }
        if let Some(u) = args.slo_url.as_deref() {
            let _ = validate_slo_url(u)?;
        }
        if let Some(u) = args.mantle_substituter.as_deref() {
            let _ = validate_mantle_substituter_url(u)?;
        }
        let targets = resolve_raft_target_hosts(&args.host, args.raft_hosts.as_deref())?;
        Ok((s, l, rts, targets))
    })();

    let (session, lease_minutes, rollback_timer_secs, target_hosts) = match validated {
        Ok(v) => v,
        Err(exc) => {
            let _ = writeln!(err, "ERROR: {exc}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &exc.message);
            return exc.exit_code;
        }
    };

    let dirty_policy = if args.allow_dirty {
        DirtyTreePolicy::Allow
    } else {
        DirtyTreePolicy::Reject
    };
    let branch_policy = if args.allow_branch {
        BranchPolicy::AllowAny
    } else {
        BranchPolicy::MainOnly
    };
    let preflight = match run_preflight(&args.repo, dirty_policy, branch_policy, runner) {
        Ok(p) => p,
        Err(exc) => {
            let _ = writeln!(err, "ERROR: {exc}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &exc.message);
            return exc.exit_code;
        }
    };

    let initial_snapshot = match fetch_raft_cluster_snapshot(&args.claims_url) {
        Ok(s) => s,
        Err(exc) => {
            let _ = writeln!(err, "ERROR: {exc}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &exc.message);
            return exc.exit_code;
        }
    };

    let plan = match plan_raft_rolling_deploy(&target_hosts, &initial_snapshot) {
        Ok(p) => p,
        Err(exc) => {
            let _ = writeln!(err, "ERROR: {exc}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &exc.message);
            return exc.exit_code;
        }
    };

    let clan_resolved = (denv.which_fn)(&args.clan_bin);
    let onix_resolved = (denv.which_fn)(&args.onix_bin);
    let effective_backend = if args.backend == "onix" {
        "onix"
    } else if args.backend == "clan" {
        "clan"
    } else if args.backend == "auto" {
        if !plan.steps.is_empty()
            && onix_resolved.is_some()
            && plan
                .steps
                .iter()
                .all(|s| has_converged_onixos_host(&args.repo, &s.host))
        {
            "onix"
        } else if clan_resolved.is_some() {
            "clan"
        } else {
            "raw"
        }
    } else {
        "raw"
    };

    if plan.steps.len() > 1 && args.ssh_target.is_some() {
        let msg = "--ssh-target cannot be used with multi-host --raft-rolling";
        let _ = writeln!(err, "ERROR: {msg}");
        let _ = err.flush();
        emit_osc(err, osc_enabled, "error", msg);
        return 2;
    }

    if args.dry_run {
        let rendered = format_raft_rolling_dry_run_plan(
            &plan,
            &preflight,
            &args.claims_url,
            effective_backend,
        );
        let _ = out.write_all(rendered.as_bytes());
        let _ = out.flush();
        return 0;
    }

    let trap = SignalTrap::install(denv.install_signals);
    let total_steps = plan.steps.len();
    let mut remaining_hosts: Vec<String> = plan.steps.iter().map(|s| s.host.clone()).collect();
    let mut current_snap = initial_snapshot;
    let mut current_leader = plan.leader.clone();
    let mut completed_order: Vec<String> = Vec::with_capacity(total_steps);

    while !remaining_hosts.is_empty() {
        if let Err(sig) = trap.check() {
            let note = format!("raft-rolling aborted by signal {sig}");
            let _ = writeln!(err, "ERROR: {note}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &note);
            return 128i32.saturating_add(sig);
        }

        // Re-plan remaining hosts against the latest Raft topology snapshot so any
        // mid-rollout leadership transfer automatically moves the new leader to last
        // (and fails closed if quorum/health degraded).
        let active_plan = match plan_raft_rolling_deploy(&remaining_hosts, &current_snap) {
            Ok(p) => p,
            Err(exc) => {
                let _ = writeln!(err, "ERROR: {exc}");
                let _ = err.flush();
                emit_osc(err, osc_enabled, "error", &exc.message);
                return exc.exit_code;
            }
        };
        if active_plan.leader != current_leader {
            let reordered: Vec<&str> = active_plan.steps.iter().map(|s| s.host.as_str()).collect();
            let _ = writeln!(
                out,
                "RAFT_ROLLING_REPLAN previous_leader={} new_leader={} remaining={}",
                current_leader,
                active_plan.leader,
                reordered.join(",")
            );
            let _ = out.flush();
            current_leader = active_plan.leader.clone();
        }
        let Some(step) = active_plan.steps.first().cloned() else {
            break;
        };
        let step_num = completed_order.len().saturating_add(1);
        let _ = writeln!(
            out,
            "RAFT_ROLLING_STEP {step_num}/{total_steps} host={} role={}",
            step.host,
            step.role.as_str()
        );
        let _ = out.flush();
        let raw_step_session = format!("{session}-{}", step.host);
        let step_session = raw_step_session
            .get(..MAX_AGENT_FIELD_BYTES)
            .unwrap_or(&raw_step_session);
        let step_argv = build_single_host_forwarded_argv(
            args,
            &step.host,
            step_session,
            lease_minutes,
            rollback_timer_secs,
            total_steps == 1,
        );
        let step_rc = run_with_env(&step_argv, runner, out, err, denv);
        if step_rc != 0 {
            let msg = format!(
                "raft-rolling halted on {} [role={}] (exit {step_rc})",
                step.host,
                step.role.as_str()
            );
            let _ = writeln!(err, "ERROR: {msg}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &msg);
            return step_rc;
        }

        match wait_for_raft_rolling_step_gate(&args.claims_url, &step.host, &trap, denv) {
            Ok(post_snap) => {
                let post_leader = post_snap.leader.as_deref().unwrap_or("unknown");
                let _ = writeln!(
                    out,
                    "RAFT_ROLLING_GATE_PASSED host={} has_quorum=true leader={post_leader}",
                    step.host
                );
                let _ = out.flush();
                current_snap = post_snap;
                completed_order.push(step.host.clone());
                remaining_hosts.retain(|h| h != &step.host);
            }
            Err(ExecOutcome::SignalAbort(sig)) => {
                let note = format!("raft-rolling aborted by signal {sig}");
                let _ = writeln!(err, "ERROR: {note}");
                let _ = err.flush();
                emit_osc(err, osc_enabled, "error", &note);
                return 128i32.saturating_add(sig);
            }
            Err(ExecOutcome::DeployErr(exc)) => {
                let _ = writeln!(err, "ERROR: {exc}");
                let _ = err.flush();
                emit_osc(err, osc_enabled, "error", &exc.message);
                return exc.exit_code;
            }
            Err(ExecOutcome::Ok) => {}
        }
    }
    drop(trap);

    let _ = writeln!(
        out,
        "RAFT_ROLLING_COMPLETE order={}",
        completed_order.join(",")
    );
    let _ = out.flush();
    emit_osc(err, osc_enabled, "done", "raft-rolling deploy complete");
    0
}

#[derive(Debug)]
enum ExecOutcome {
    Ok,
    DeployErr(DeployError),
    SignalAbort(i32),
}

fn check_sig(trap: &SignalTrap) -> Result<(), ExecOutcome> {
    trap.check().map_err(ExecOutcome::SignalAbort)
}

/// Full testable entrypoint for `onix-deploy`.
pub fn run_with_env(
    argv: &[String],
    runner: &mut dyn CommandRunner,
    out: &mut dyn Write,
    err: &mut dyn Write,
    denv: &DeployEnv<'_>,
) -> i32 {
    let args = match parse_args(argv) {
        Ok(ParseOutcome::Help(text)) => {
            let _ = write!(out, "{text}");
            return 0;
        }
        Ok(ParseOutcome::Args(a)) => *a,
        Err(e) => {
            let _ = writeln!(err, "ERROR: {e}");
            let _ = err.flush();
            return e.exit_code;
        }
    };

    let osc_enabled = args.osc7501 || denv.stderr_is_tty;

    if args.raft_rolling {
        return execute_raft_rolling(&args, osc_enabled, runner, out, err, denv);
    }

    let (
        host,
        session,
        lease_minutes,
        rollback_timer_secs,
        slo_url,
        mantle_substituter,
        fleet_canary_targets,
    ) = match (|| {
        let h = validate_host(&args.host)?;
        let s = validate_session(&args.session)?;
        let l = validate_lease_minutes(args.lease_minutes)?;
        let rts = validate_rollback_timer_secs(args.rollback_timer_secs)?;
        if args.require_fence && args.no_claim {
            return Err(DeployError::new(
                "--require-fence cannot be combined with --no-claim",
                2,
            ));
        }
        if args.microvm_gate && args.microvm_gate_cmd.is_some() {
            return Err(DeployError::new(
                "--microvm-gate cannot be combined with --microvm-gate-cmd",
                2,
            ));
        }
        let slo = match args.slo_url.as_deref() {
            Some(u) => Some(validate_slo_url(u)?),
            None => None,
        };
        let mantle_sub = match args.mantle_substituter.as_deref() {
            Some(u) => Some(validate_mantle_substituter_url(u)?),
            None => None,
        };
        if let Some(ref tmpl) = args.microvm_gate_cmd {
            build_microvm_gate_cmd(tmpl, &h, None)?;
        }
        let targets = if args.fleet_canary {
            resolve_fleet_canary_targets(&h, args.fleet_hosts.as_deref())?
        } else {
            Vec::new()
        };
        Ok((h, s, l, rts, slo, mantle_sub, targets))
    })() {
        Ok(v) => v,
        Err(exc) => {
            let _ = writeln!(err, "ERROR: {exc}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &exc.message);
            return exc.exit_code;
        }
    };

    let (mut ssh_dest, mut is_local) =
        ssh_destination(&host, &denv.local_hostname, Some(&args.repo));
    let mut explicit_ssh_target: Option<String> = None;
    if let Some(ref raw_target) = args.ssh_target {
        let trimmed = raw_target.trim();
        if trimmed.is_empty()
            || trimmed
                .chars()
                .any(|c| c.is_whitespace() || is_control_char(c))
        {
            let msg = format!("invalid --ssh-target: {raw_target:?}");
            let _ = writeln!(err, "ERROR: {msg}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &msg);
            return 2;
        }
        ssh_dest = trimmed.to_owned();
        explicit_ssh_target = Some(trimmed.to_owned());
        is_local = trimmed == "localhost" || trimmed == "root@localhost";
    }

    if args.smoke_only {
        emit_osc(err, osc_enabled, "working", &format!("smoke-check {host}"));
        let smoke_res = run_ssh_script(
            runner,
            &ssh_dest,
            &build_smoke_script(&host, &[], false, false),
            Some((out, err)),
        );
        if smoke_res.code != 0 {
            let msg = format!("smoke check failed on {host} (exit {})", smoke_res.code);
            let _ = writeln!(err, "ERROR: {msg}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &msg);
            return if smoke_res.code == 0 {
                1
            } else {
                smoke_res.code
            };
        }
        emit_osc(
            err,
            osc_enabled,
            "done",
            &format!("smoke passed for {host}"),
        );
        return 0;
    }

    let dirty_policy = if args.allow_dirty {
        DirtyTreePolicy::Allow
    } else {
        DirtyTreePolicy::Reject
    };
    let branch_policy = if args.allow_branch {
        BranchPolicy::AllowAny
    } else {
        BranchPolicy::MainOnly
    };
    let preflight = match run_preflight(&args.repo, dirty_policy, branch_policy, runner) {
        Ok(p) => p,
        Err(exc) => {
            let _ = writeln!(err, "ERROR: {exc}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &exc.message);
            return exc.exit_code;
        }
    };

    let clan_resolved = (denv.which_fn)(&args.clan_bin).map(|p| p.to_string_lossy().into_owned());
    let mut onix_resolved: Option<String> = None;
    let effective_backend = if args.backend == "onix" {
        let Some(resolved) =
            (denv.which_fn)(&args.onix_bin).map(|p| p.to_string_lossy().into_owned())
        else {
            let msg = format!(
                "--backend onix requested, but {:?} was not found on PATH",
                args.onix_bin
            );
            let _ = writeln!(err, "ERROR: {msg}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &msg);
            return 2;
        };
        let inventory_path = onix_inventory_path(&args.repo);
        if !inventory_path.is_file() {
            let msg = format!(
                "--backend onix requested, but OnixOS inventory was not found at {}",
                inventory_path.display()
            );
            let _ = writeln!(err, "ERROR: {msg}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &msg);
            return 2;
        }
        onix_resolved = Some(resolved);
        "onix"
    } else if args.backend == "clan" {
        if clan_resolved.is_none() {
            let msg = format!(
                "--backend clan requested, but {:?} was not found on PATH",
                args.clan_bin
            );
            let _ = writeln!(err, "ERROR: {msg}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &msg);
            return 2;
        }
        "clan"
    } else if args.backend == "auto" {
        if has_converged_onixos_host(&args.repo, &host)
            && let Some(resolved) =
                (denv.which_fn)(&args.onix_bin).map(|p| p.to_string_lossy().into_owned())
        {
            onix_resolved = Some(resolved);
            "onix"
        } else if clan_resolved.is_some() {
            "clan"
        } else {
            "raw"
        }
    } else {
        "raw"
    };

    let mut kiln_resolved: Option<String> = None;
    let mut dry_run_microvm_gate_cmd = args.microvm_gate_cmd.clone();
    let mut dry_run_drain_cmd: Option<String> = None;
    if args.microvm_gate || args.drain {
        let Some(kpath) = (denv.which_fn)("kiln").map(|p| p.to_string_lossy().into_owned()) else {
            let flag = if args.drain {
                "--drain"
            } else {
                "--microvm-gate"
            };
            let msg = format!("{flag} requested, but 'kiln' was not found on PATH");
            let _ = writeln!(err, "ERROR: {msg}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &msg);
            return 2;
        };
        if args.microvm_gate {
            dry_run_microvm_gate_cmd = Some(shell_join(&build_kiln_microvm_gate_cmd(
                &kpath, &host, "<TARGET>",
            )));
        }
        if args.drain {
            dry_run_drain_cmd = Some(shell_join(&build_kiln_machine_drain_cmd(
                &kpath,
                &host,
                &args.claims_url,
                true,
            )));
        }
        kiln_resolved = Some(kpath);
    }

    let build_cmd = build_nix_build_cmd(
        &args.repo,
        &host,
        args.remote_builders,
        mantle_substituter.as_ref(),
    );
    let clan_target_host = explicit_ssh_target.as_deref().or(if is_local {
        Some("root@localhost")
    } else {
        None
    });
    let clan_cmd = if effective_backend == "clan" {
        Some(build_clan_update_cmd(
            &args.repo,
            &host,
            clan_resolved.as_deref().unwrap_or(&args.clan_bin),
            args.remote_builders,
            clan_target_host,
            is_local,
            mantle_substituter.as_ref(),
        ))
    } else {
        None
    };
    let onix_cmd = if effective_backend == "onix" {
        Some(build_onix_deploy_cmd(
            &args.repo,
            &host,
            onix_resolved.as_deref().unwrap_or(&args.onix_bin),
            explicit_ssh_target.as_deref(),
        ))
    } else {
        None
    };

    let claim_payload = if args.no_claim {
        None
    } else {
        Some(build_claim_payload(&host, &session, lease_minutes, None))
    };

    if args.dry_run {
        let plan = format_dry_run_plan(&DryRunPlanInput {
            host: &host,
            preflight: &preflight,
            ssh_dest: &ssh_dest,
            is_local,
            claims_url: &args.claims_url,
            claim_payload: claim_payload.as_ref(),
            build_cmd: &build_cmd,
            skip_smoke: args.skip_smoke,
            backend: effective_backend,
            clan_cmd: clan_cmd.as_deref(),
            onix_cmd: onix_cmd.as_deref(),
            confirm_guard: args.confirm_guard,
            require_deploy_guard: args.require_deploy_guard,
            require_fence: args.require_fence,
            drain_cmd: dry_run_drain_cmd.as_deref(),
            microvm_gate_cmd: dry_run_microvm_gate_cmd.as_deref(),
            fleet_canary_targets: &fleet_canary_targets,
            slo_url: slo_url.as_deref(),
            allow_session_restart: args.allow_session_restart,
            rollback_timer_secs,
        });
        let _ = out.write_all(plan.as_bytes());
        let _ = out.flush();
        return 0;
    }

    if args.check {
        let (check_label, check_cmd) = if effective_backend == "onix"
            && let Some(ref ocmd) = onix_cmd
        {
            let mut dry_onix = ocmd.clone();
            dry_onix.insert(2.min(dry_onix.len()), String::from("--dry-run"));
            ("onix deploy check", dry_onix)
        } else {
            ("nix build check", build_cmd.clone())
        };
        emit_osc(
            err,
            osc_enabled,
            "working",
            &format!("{check_label} {host}"),
        );
        let build_res = runner.run(&check_cmd, None);
        if !build_res.stdout.is_empty() {
            let _ = out.write_all(build_res.stdout.as_bytes());
            let _ = out.flush();
        }
        if !build_res.stderr.is_empty() {
            let _ = err.write_all(build_res.stderr.as_bytes());
            let _ = err.flush();
        }
        if build_res.code != 0 {
            let msg = format!("{check_label} failed for {host} (exit {})", build_res.code);
            let _ = writeln!(err, "ERROR: {msg}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &msg);
            return build_res.code;
        }
        emit_osc(
            err,
            osc_enabled,
            "done",
            &format!("check passed for {host}"),
        );
        return 0;
    }

    emit_osc(err, osc_enabled, "working", &format!("deploying {host}"));

    let claims_client = ClaimsClient::with_default_timeout(&args.claims_url);
    let mut claim_handle: Option<ClaimHandle> = None;
    let mut renewer: Option<ClaimRenewer> = None;
    let mut paused_by_deploy = false;
    let mut deployed_target_path: Option<String> = None;

    let trap = SignalTrap::install(denv.install_signals);

    let mut ctx = PrimaryDeployCtx {
        args: &args,
        host: &host,
        ssh_dest: &ssh_dest,
        is_local,
        effective_backend,
        build_cmd: &build_cmd,
        clan_cmd: clan_cmd.as_deref(),
        onix_cmd: onix_cmd.as_deref(),
        kiln_resolved: kiln_resolved.as_deref(),
        slo_url: slo_url.as_deref(),
        claim_payload: claim_payload.as_ref(),
        claims_client: &claims_client,
        claim_handle: &mut claim_handle,
        renewer: &mut renewer,
        paused_by_deploy: &mut paused_by_deploy,
        deployed_target_path: &mut deployed_target_path,
        trap: &trap,
        runner,
        out,
        err,
        denv,
        lease_minutes,
    };
    let outcome = execute_primary_deploy(&mut ctx);

    let (release_note, exit_code, primary_succeeded) = match outcome {
        ExecOutcome::Ok => {
            emit_osc(err, osc_enabled, "done", &format!("deployed {host}"));
            (format!("deploy succeeded for {host}"), 0, true)
        }
        ExecOutcome::SignalAbort(sig) => {
            let note = format!("aborted by signal {sig}");
            let _ = writeln!(err, "ERROR: {note}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &note);
            (note, 128i32.saturating_add(sig), false)
        }
        ExecOutcome::DeployErr(exc) => {
            let note = format!("deploy failed: {exc}");
            let _ = writeln!(err, "ERROR: {exc}");
            let _ = err.flush();
            emit_osc(err, osc_enabled, "error", &exc.message);
            (note, exc.exit_code, false)
        }
    };

    // Unconditional cleanup: stop renewer (capturing latest bumped fence) and release claim.
    if let Some(mut ren) = renewer.take() {
        claim_handle = Some(ren.stop_and_drain(out, err));
    }
    if let Some(ref handle) = claim_handle {
        match claims_client.release(handle, &release_note) {
            Ok(()) => {
                let _ = writeln!(
                    out,
                    "RELEASED {host} system (identity={}, fence={})",
                    handle.identity, handle.fence
                );
                let _ = out.flush();
            }
            Err(rel_exc) => {
                let _ = writeln!(err, "WARNING: failed to release claim: {rel_exc}");
                let _ = err.flush();
            }
        }
    }
    drop(trap);

    if !primary_succeeded {
        return exit_code;
    }

    if !fleet_canary_targets.is_empty() {
        for sec_host in &fleet_canary_targets {
            let raw_sec_session = format!("{session}-{sec_host}");
            let sec_session = raw_sec_session
                .get(..MAX_AGENT_FIELD_BYTES)
                .unwrap_or(&raw_sec_session)
                .to_owned();
            let mut sec_argv = vec![
                sec_host.clone(),
                String::from("--repo"),
                args.repo.clone(),
                String::from("--lease-minutes"),
                lease_minutes.to_string(),
                String::from("--claims-url"),
                args.claims_url.clone(),
                String::from("--session"),
                sec_session,
                String::from("--backend"),
                args.backend.clone(),
                String::from("--clan-bin"),
                args.clan_bin.clone(),
                String::from("--onix-bin"),
                args.onix_bin.clone(),
            ];
            if args.remote_builders {
                sec_argv.push(String::from("--remote-builders"));
            }
            if args.allow_dirty {
                sec_argv.push(String::from("--allow-dirty"));
            }
            if args.allow_branch {
                sec_argv.push(String::from("--allow-branch"));
            }
            if args.no_claim {
                sec_argv.push(String::from("--no-claim"));
            }
            if args.no_pause {
                sec_argv.push(String::from("--no-pause"));
            }
            if args.skip_smoke {
                sec_argv.push(String::from("--skip-smoke"));
            }
            if args.confirm_guard {
                sec_argv.push(String::from("--confirm-guard"));
            }
            if args.require_deploy_guard {
                sec_argv.push(String::from("--require-deploy-guard"));
            }
            if args.require_fence {
                sec_argv.push(String::from("--require-fence"));
            }
            if args.osc7501 {
                sec_argv.push(String::from("--osc7501"));
            }
            if args.drain {
                sec_argv.push(String::from("--drain"));
            }
            if args.microvm_gate {
                sec_argv.push(String::from("--microvm-gate"));
            }
            if let Some(ref gate_cmd) = args.microvm_gate_cmd {
                sec_argv.push(String::from("--microvm-gate-cmd"));
                sec_argv.push(gate_cmd.clone());
            }
            if let Some(ref url) = args.mantle_substituter {
                sec_argv.push(String::from("--mantle-substituter"));
                sec_argv.push(url.clone());
            } else {
                sec_argv.push(String::from("--no-mantle-substituter"));
            }
            if args.allow_session_restart {
                sec_argv.push(String::from("--allow-session-restart"));
            }
            sec_argv.push(String::from("--rollback-timer-secs"));
            sec_argv.push(rollback_timer_secs.to_string());
            sec_argv.push(String::from("--receipt-dir"));
            sec_argv.push(args.receipt_dir.clone());

            let sec_rc = run_with_env(&sec_argv, runner, out, err, denv);
            if sec_rc != 0 {
                let _ = writeln!(
                    err,
                    "ERROR: fleet-canary rollout halted on secondary host {sec_host} (exit {sec_rc})"
                );
                let _ = err.flush();
                return sec_rc;
            }
        }
        let _ = writeln!(
            out,
            "FLEET_CANARY_COMPLETE primary={host} secondaries={}",
            fleet_canary_targets.join(",")
        );
        let _ = out.flush();
    }

    0
}

struct PrimaryDeployCtx<'a, 'b> {
    args: &'a DeployArgs,
    host: &'a str,
    ssh_dest: &'a str,
    is_local: bool,
    effective_backend: &'a str,
    build_cmd: &'a [String],
    clan_cmd: Option<&'a [String]>,
    onix_cmd: Option<&'a [String]>,
    kiln_resolved: Option<&'a str>,
    slo_url: Option<&'a str>,
    claim_payload: Option<&'a serde_json::Value>,
    claims_client: &'a ClaimsClient,
    claim_handle: &'a mut Option<ClaimHandle>,
    renewer: &'a mut Option<ClaimRenewer>,
    paused_by_deploy: &'a mut bool,
    deployed_target_path: &'a mut Option<String>,
    trap: &'a SignalTrap,
    runner: &'a mut dyn CommandRunner,
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    denv: &'a DeployEnv<'b>,
    lease_minutes: i64,
}

fn execute_primary_deploy(ctx: &mut PrimaryDeployCtx<'_, '_>) -> ExecOutcome {
    let args = ctx.args;
    let host = ctx.host;
    let ssh_dest = ctx.ssh_dest;
    let is_local = ctx.is_local;
    let effective_backend = ctx.effective_backend;
    let build_cmd = ctx.build_cmd;
    let clan_cmd = ctx.clan_cmd;
    let onix_cmd = ctx.onix_cmd;
    let kiln_resolved = ctx.kiln_resolved;
    let slo_url = ctx.slo_url;
    let claim_payload = ctx.claim_payload;
    let claims_client = ctx.claims_client;
    let claim_handle = &mut *ctx.claim_handle;
    let renewer = &mut *ctx.renewer;
    let paused_by_deploy = &mut *ctx.paused_by_deploy;
    let deployed_target_path = &mut *ctx.deployed_target_path;
    let trap = ctx.trap;
    let runner = &mut *ctx.runner;
    let out = &mut *ctx.out;
    let err = &mut *ctx.err;
    let denv = ctx.denv;
    let lease_minutes = ctx.lease_minutes;
    let deploy_id = make_deploy_id(host);
    let mut rollback_timer_armed = false;
    let run_result = (|| -> Result<(), ExecOutcome> {
        check_sig(trap)?;

        if let Some(payload) = claim_payload {
            let acquired = claims_client
                .acquire(payload)
                .map_err(ExecOutcome::DeployErr)?;
            if args.require_fence {
                validate_fence_for_host(Some(&acquired), host, None)
                    .map_err(ExecOutcome::DeployErr)?;
            }
            let _ = writeln!(
                out,
                "CLAIMED {host} system (identity={}, fence={})",
                acquired.identity, acquired.fence
            );
            let _ = out.flush();
            let ren = ClaimRenewer::start(
                claims_client.clone(),
                host.to_owned(),
                acquired.clone(),
                lease_minutes,
                denv.renew_interval_seconds,
                denv.renew_retry_seconds,
                None,
            )
            .map_err(|e| ExecOutcome::DeployErr(DeployError::new(e, 1)))?;
            *claim_handle = Some(acquired);
            *renewer = Some(ren);

            if !args.no_pause {
                let paused = claims_client
                    .pause(host, &format!("onix-deploy {host}"))
                    .map_err(ExecOutcome::DeployErr)?;
                if paused {
                    *paused_by_deploy = true;
                    let _ = writeln!(out, "PAUSED {host}");
                    let _ = out.flush();
                }
            }
        }

        if args.drain {
            check_sig(trap)?;
            let Some(kbin) = kiln_resolved else {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    "--drain requested, but 'kiln' was not resolved",
                    2,
                )));
            };
            let drain_cmd = build_kiln_machine_drain_cmd(kbin, host, &args.claims_url, false);
            let drain_res = runner.run(&drain_cmd, None);
            if !drain_res.stdout.is_empty() {
                let _ = out.write_all(drain_res.stdout.as_bytes());
                let _ = out.flush();
            }
            if !drain_res.stderr.is_empty() {
                let _ = err.write_all(drain_res.stderr.as_bytes());
                let _ = err.flush();
            }
            check_sig(trap)?;
            if drain_res.code != 0 {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!(
                        "pre-deploy zero-downtime drain failed for {host} (exit {})",
                        drain_res.code
                    ),
                    drain_res.code,
                )));
            }
            let _ = writeln!(out, "DRAINED {host}");
            let _ = out.flush();
        }

        let capture_prev_gen = |runner: &mut dyn CommandRunner,
                                out: &mut dyn Write,
                                err: &mut dyn Write|
         -> Result<(String, Vec<String>), ExecOutcome> {
            check_sig(trap)?;
            let prev_res = run_ssh_script(runner, ssh_dest, &build_prev_gen_script(), None);
            if !prev_res.stderr.is_empty() {
                let _ = err.write_all(prev_res.stderr.as_bytes());
                let _ = err.flush();
            }
            check_sig(trap)?;
            if prev_res.code != 0 {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!(
                        "failed to capture PREV_GEN on {ssh_dest} (exit {})",
                        prev_res.code
                    ),
                    prev_res.code,
                )));
            }
            let (generation, baseline_failed) =
                parse_gen_and_failed_units(&prev_res.stdout, "PRE_FAILED:");
            if onix_fleet_wire_core::store_path::strip_canonical_store_prefix(&generation).is_none()
            {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!(
                        "unexpected PREV_GEN path on {ssh_dest}: {:?}",
                        prev_res.stdout
                    ),
                    1,
                )));
            }
            let _ = writeln!(out, "PREV_GEN {generation}");
            if !baseline_failed.is_empty() {
                let _ = writeln!(out, "PRE_FAILED {}", baseline_failed.join(", "));
            }
            let _ = out.flush();
            Ok((generation, baseline_failed))
        };

        let arm_rollback_timer = |prev_gen_path: &str,
                                  armed: &mut bool,
                                  runner: &mut dyn CommandRunner,
                                  out: &mut dyn Write,
                                  err: &mut dyn Write|
         -> Result<(), ExecOutcome> {
            if args.rollback_timer_secs == 0 {
                return Ok(());
            }
            check_sig(trap)?;
            let arm_res = run_ssh_script(
                runner,
                ssh_dest,
                &build_rollback_timer_arm_script(
                    prev_gen_path,
                    &deploy_id,
                    args.rollback_timer_secs,
                ),
                Some((out, err)),
            );
            check_sig(trap)?;
            if arm_res.code != 0 {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!(
                        "failed to arm host-side dead-man rollback timer on {host} (exit {})",
                        arm_res.code
                    ),
                    arm_res.code,
                )));
            }
            *armed = true;
            Ok(())
        };

        let disarm_rollback_timer = |armed: &mut bool,
                                     strict: bool,
                                     runner: &mut dyn CommandRunner,
                                     out: &mut dyn Write,
                                     err: &mut dyn Write|
         -> Result<(), ExecOutcome> {
            if !*armed {
                return Ok(());
            }
            let disarm_res = run_ssh_script(
                runner,
                ssh_dest,
                &build_rollback_timer_disarm_script(&deploy_id),
                Some((out, err)),
            );
            if disarm_res.code == 0 {
                *armed = false;
                return Ok(());
            }
            let unit = rollback_unit_name(&deploy_id);
            if strict {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!(
                        "failed to disarm host-side rollback timer {unit}.timer on {host} (exit {})",
                        disarm_res.code
                    ),
                    disarm_res.code,
                )));
            }
            let _ = writeln!(
                err,
                "WARNING: failed to disarm host-side rollback timer {unit}.timer on {host} (exit {})",
                disarm_res.code
            );
            let _ = err.flush();
            Ok(())
        };

        let rollback_and_err = |prev_gen_path: &str,
                                reason: &str,
                                code: i32,
                                has_claim: bool,
                                armed: &mut bool,
                                runner: &mut dyn CommandRunner,
                                out: &mut dyn Write,
                                err: &mut dyn Write|
         -> ExecOutcome {
            if effective_backend == "onix" {
                if has_claim && !args.no_pause {
                    let _ = claims_client.report_status(
                        host,
                        None,
                        Some(prev_gen_path),
                        false,
                        false,
                        Some(reason),
                    );
                }
                return ExecOutcome::DeployErr(DeployError::new(
                    format!(
                        "{reason} on {host} (OnixOS host; recover via OnixOS generation rollback, prev_gen={prev_gen_path})"
                    ),
                    if code == 0 { 1 } else { code },
                ));
            }
            if has_claim && !args.no_pause {
                let _ = claims_client.report_status(
                    host,
                    None,
                    Some(prev_gen_path),
                    false,
                    false,
                    Some(&format!("{reason}; rolled back")),
                );
            }
            let _ = writeln!(
                err,
                "ROLLBACK on {host}: {reason}; rolling back to {prev_gen_path}"
            );
            let _ = err.flush();
            let rb_res = run_ssh_script(
                runner,
                ssh_dest,
                &build_rollback_script(prev_gen_path),
                Some((out, err)),
            );
            if rb_res.code != 0 {
                if *armed {
                    let unit = rollback_unit_name(&deploy_id);
                    let _ = writeln!(
                        err,
                        "WARNING: dead-man rollback timer {unit}.timer remains armed on {host} as fallback to {prev_gen_path}"
                    );
                    let _ = err.flush();
                }
                return ExecOutcome::DeployErr(DeployError::new(
                    format!(
                        "{reason} AND rollback to {prev_gen_path} failed on {host} (exit {})",
                        rb_res.code
                    ),
                    rb_res.code,
                ));
            }
            let _ = disarm_rollback_timer(armed, false, runner, out, err);
            ExecOutcome::DeployErr(DeployError::new(
                format!("{reason} on {host}; rolled back to {prev_gen_path}"),
                if code == 0 { 1 } else { code },
            ))
        };

        let run_microvm_gate = |closure_path: Option<&str>,
                                runner: &mut dyn CommandRunner,
                                out: &mut dyn Write,
                                err: &mut dyn Write|
         -> Result<(), ExecOutcome> {
            check_sig(trap)?;
            let gate_cmd = if args.microvm_gate {
                let Some(kbin) = kiln_resolved else {
                    return Err(ExecOutcome::DeployErr(DeployError::new(
                        "--microvm-gate requested, but 'kiln' was not resolved",
                        2,
                    )));
                };
                let Some(cp) = closure_path else {
                    return Err(ExecOutcome::DeployErr(DeployError::new(
                        "--microvm-gate requires a built NixOS closure path (use --backend raw)",
                        2,
                    )));
                };
                build_kiln_microvm_gate_cmd(kbin, host, cp)
            } else if let Some(ref tmpl) = args.microvm_gate_cmd {
                build_microvm_gate_cmd(tmpl, host, closure_path).map_err(ExecOutcome::DeployErr)?
            } else {
                return Ok(());
            };
            let gate_res = runner.run(&gate_cmd, None);
            if !gate_res.stdout.is_empty() {
                let _ = out.write_all(gate_res.stdout.as_bytes());
                let _ = out.flush();
            }
            if !gate_res.stderr.is_empty() {
                let _ = err.write_all(gate_res.stderr.as_bytes());
                let _ = err.flush();
            }
            check_sig(trap)?;
            if gate_res.code != 0 {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!("microvm gate failed for {host} (exit {})", gate_res.code),
                    gate_res.code,
                )));
            }
            let _ = writeln!(out, "MICROVM_GATE_PASSED {host}");
            let _ = out.flush();
            Ok(())
        };

        let assert_fence_before_switch = |claim_handle: &Option<ClaimHandle>,
                                          renewer: &Option<ClaimRenewer>|
         -> Result<(), ExecOutcome> {
            if !args.require_fence {
                return Ok(());
            }
            let active = renewer
                .as_ref()
                .map(ClaimRenewer::current_handle)
                .or_else(|| claim_handle.clone());
            let stopped = renewer.as_ref().and_then(ClaimRenewer::stopped_reason);
            validate_fence_for_host(active.as_ref(), host, stopped.as_deref())
                .map_err(ExecOutcome::DeployErr)
        };

        let (prev_gen, pre_failed) = if effective_backend == "onix" {
            let Some(ocmd) = onix_cmd else {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    "internal error: missing onix deploy command",
                    1,
                )));
            };
            run_microvm_gate(None, runner, out, err)?;
            assert_fence_before_switch(claim_handle, renewer)?;
            if args.allow_session_restart {
                let _ = writeln!(
                    err,
                    "WARNING: skipping pre-switch session/transport suicide lint (--allow-session-restart)"
                );
                let _ = err.flush();
            } else {
                check_sig(trap)?;
                let lint_res = run_ssh_script(
                    runner,
                    ssh_dest,
                    &build_onix_session_restart_lint_script(),
                    Some((out, err)),
                );
                check_sig(trap)?;
                if lint_res.code != 0 {
                    return Err(ExecOutcome::DeployErr(DeployError::new(
                        format!(
                            "pre-switch session/transport suicide lint failed on {host} (exit {}); pass --allow-session-restart to override or set `X-RestartIfChanged=false`",
                            lint_res.code
                        ),
                        lint_res.code,
                    )));
                }
            }
            check_sig(trap)?;
            let prev_res = run_ssh_script(runner, ssh_dest, &build_onix_prev_gen_script(), None);
            if !prev_res.stderr.is_empty() {
                let _ = err.write_all(prev_res.stderr.as_bytes());
                let _ = err.flush();
            }
            check_sig(trap)?;
            if prev_res.code != 0 {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!(
                        "failed to capture PREV_GEN on {ssh_dest} (exit {})",
                        prev_res.code
                    ),
                    prev_res.code,
                )));
            }
            let (raw_pg, pf) = parse_gen_and_failed_units(&prev_res.stdout, "PRE_FAILED:");
            let pg = if raw_pg.is_empty() {
                String::from("onixos-unknown")
            } else {
                raw_pg
            };
            let _ = writeln!(out, "PREV_GEN {pg}");
            if !pf.is_empty() {
                let _ = writeln!(out, "PRE_FAILED {}", pf.join(", "));
            }
            let _ = out.flush();
            check_sig(trap)?;
            let onix_res = runner.run(ocmd, None);
            if !onix_res.stdout.is_empty() {
                let _ = out.write_all(onix_res.stdout.as_bytes());
                let _ = out.flush();
            }
            if !onix_res.stderr.is_empty() {
                let _ = err.write_all(onix_res.stderr.as_bytes());
                let _ = err.flush();
            }
            check_sig(trap)?;
            if onix_res.code != 0 {
                if claim_handle.is_some() && !args.no_pause {
                    let _ = claims_client.report_status(
                        host,
                        None,
                        Some(&pg),
                        false,
                        false,
                        Some(&format!("onix deploy failed (exit {})", onix_res.code)),
                    );
                }
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!("onix deploy failed for {host} (exit {})", onix_res.code),
                    onix_res.code,
                )));
            }
            (pg, pf)
        } else if effective_backend == "clan" {
            let Some(ccmd) = clan_cmd else {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    "internal error: missing clan command",
                    1,
                )));
            };
            run_microvm_gate(None, runner, out, err)?;
            assert_fence_before_switch(claim_handle, renewer)?;
            let (pg, pf) = capture_prev_gen(runner, out, err)?;
            arm_rollback_timer(&pg, &mut rollback_timer_armed, runner, out, err)?;
            let clan_res = runner.run(ccmd, None);
            if !clan_res.stdout.is_empty() {
                let _ = out.write_all(clan_res.stdout.as_bytes());
                let _ = out.flush();
            }
            if !clan_res.stderr.is_empty() {
                let _ = err.write_all(clan_res.stderr.as_bytes());
                let _ = err.flush();
            }
            check_sig(trap)?;
            if clan_res.code != 0 {
                return Err(rollback_and_err(
                    &pg,
                    &format!("clan machines update failed (exit {})", clan_res.code),
                    clan_res.code,
                    claim_handle.is_some(),
                    &mut rollback_timer_armed,
                    runner,
                    out,
                    err,
                ));
            }
            (pg, pf)
        } else {
            check_sig(trap)?;
            let build_res = runner.run(build_cmd, None);
            if !build_res.stderr.is_empty() {
                let _ = err.write_all(build_res.stderr.as_bytes());
                let _ = err.flush();
            }
            check_sig(trap)?;
            if build_res.code != 0 {
                if !build_res.stdout.is_empty() {
                    let _ = out.write_all(build_res.stdout.as_bytes());
                    let _ = out.flush();
                }
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!("nix build failed for {host} (exit {})", build_res.code),
                    build_res.code,
                )));
            }
            let target_path = build_res
                .stdout
                .lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .filter(|l| {
                    onix_fleet_wire_core::store_path::strip_canonical_store_prefix(l).is_some()
                })
                .ok_or_else(|| {
                    ExecOutcome::DeployErr(DeployError::new(
                        format!(
                            "build did not return a /mantle/store or /nix/store path: {:?}",
                            build_res.stdout
                        ),
                        1,
                    ))
                })?
                .to_owned();
            *deployed_target_path = Some(target_path.clone());
            let _ = writeln!(out, "BUILT {target_path}");
            let _ = out.flush();

            run_microvm_gate(Some(&target_path), runner, out, err)?;
            assert_fence_before_switch(claim_handle, renewer)?;

            if !is_local {
                let copy_cmd = build_nix_copy_cmd(ssh_dest, &target_path);
                let copy_res = runner.run(&copy_cmd, None);
                if !copy_res.stdout.is_empty() {
                    let _ = out.write_all(copy_res.stdout.as_bytes());
                    let _ = out.flush();
                }
                if !copy_res.stderr.is_empty() {
                    let _ = err.write_all(copy_res.stderr.as_bytes());
                    let _ = err.flush();
                }
                check_sig(trap)?;
                if copy_res.code != 0 {
                    if copy_res.stderr.contains("nix-store: command not found") {
                        let _ = writeln!(
                            err,
                            "HINT: target {ssh_dest} appears to be a Nix-free OnixOS host (`nix-store: command not found`); re-run with `--backend onix` (e.g. `onix-deploy {host} --backend onix`)"
                        );
                        let _ = err.flush();
                        return Err(ExecOutcome::DeployErr(DeployError::new(
                            format!(
                                "nix copy to {ssh_dest} failed (exit {}): target appears to be a Nix-free OnixOS host; use --backend onix",
                                copy_res.code
                            ),
                            copy_res.code,
                        )));
                    }
                    return Err(ExecOutcome::DeployErr(DeployError::new(
                        format!("nix copy to {ssh_dest} failed (exit {})", copy_res.code),
                        copy_res.code,
                    )));
                }
            }

            if args.allow_session_restart {
                let _ = writeln!(
                    err,
                    "WARNING: skipping pre-switch session/transport suicide lint (--allow-session-restart)"
                );
                let _ = err.flush();
            } else {
                check_sig(trap)?;
                let lint_res = run_ssh_script(
                    runner,
                    ssh_dest,
                    &build_session_restart_lint_script(&target_path),
                    Some((out, err)),
                );
                check_sig(trap)?;
                if lint_res.code != 0 {
                    return Err(ExecOutcome::DeployErr(DeployError::new(
                        format!(
                            "pre-switch session/transport suicide lint failed on {host} (exit {}); pass --allow-session-restart to override or add `restartIfChanged = false;`",
                            lint_res.code
                        ),
                        lint_res.code,
                    )));
                }
            }

            let (pg, pf) = capture_prev_gen(runner, out, err)?;
            arm_rollback_timer(&pg, &mut rollback_timer_armed, runner, out, err)?;
            let switch_res = run_ssh_script(
                runner,
                ssh_dest,
                &build_switch_script(&target_path, &deploy_id),
                Some((out, err)),
            );
            check_sig(trap)?;

            if switch_res.code == SWITCH_PARTIAL_FAILURE_EXIT_CODE {
                let post_res =
                    run_ssh_script(runner, ssh_dest, &build_post_switch_status_script(), None);
                if !post_res.stderr.is_empty() {
                    let _ = err.write_all(post_res.stderr.as_bytes());
                    let _ = err.flush();
                }
                if post_res.code != 0 {
                    return Err(rollback_and_err(
                        &pg,
                        &format!(
                            "switch-to-configuration exited 4 and post-switch unit check failed (exit {})",
                            post_res.code
                        ),
                        SWITCH_PARTIAL_FAILURE_EXIT_CODE,
                        claim_handle.is_some(),
                        &mut rollback_timer_armed,
                        runner,
                        out,
                        err,
                    ));
                }
                let (active_gen, post_failed_systemd) =
                    parse_gen_and_failed_units(&post_res.stdout, "POST_FAILED:");
                let combined_switch = format!("{}\n{}", switch_res.stdout, switch_res.stderr);
                let switch_warn_failed = parse_switch_warning_failed_units(&combined_switch);
                let post_union: BTreeSet<String> = post_failed_systemd
                    .into_iter()
                    .chain(switch_warn_failed)
                    .collect();
                let post_failed: Vec<String> = post_union.into_iter().collect();
                let eval_res =
                    evaluate_switch_exit_4(Some(&target_path), &active_gen, &pf, &post_failed);
                if eval_res.ok {
                    let unchanged_label = if eval_res.unchanged_pre_failed.is_empty() {
                        String::from("(none)")
                    } else {
                        eval_res.unchanged_pre_failed.join(", ")
                    };
                    let _ = writeln!(
                        err,
                        "WARNING: switch-to-configuration exited 4 on {host} with unchanged pre-existing failed unit(s) ({unchanged_label}); active generation switched to {active_gen}; continuing to smoke checks"
                    );
                    let _ = err.flush();
                } else {
                    let reason = eval_res.reason.as_deref().unwrap_or("unknown");
                    return Err(rollback_and_err(
                        &pg,
                        &format!("switch-to-configuration exited 4 ({reason})"),
                        SWITCH_PARTIAL_FAILURE_EXIT_CODE,
                        claim_handle.is_some(),
                        &mut rollback_timer_armed,
                        runner,
                        out,
                        err,
                    ));
                }
            } else if switch_res.code != 0 {
                return Err(rollback_and_err(
                    &pg,
                    &format!("switch-to-configuration failed (exit {})", switch_res.code),
                    switch_res.code,
                    claim_handle.is_some(),
                    &mut rollback_timer_armed,
                    runner,
                    out,
                    err,
                ));
            }
            (pg, pf)
        };

        let explicit_confirm_guard = args.confirm_guard || args.require_deploy_guard;
        if !args.skip_smoke {
            check_sig(trap)?;
            let smoke_res = run_ssh_script(
                runner,
                ssh_dest,
                &build_smoke_script(host, &pre_failed, !explicit_confirm_guard, true),
                Some((out, err)),
            );
            check_sig(trap)?;
            if smoke_res.code != 0 {
                if effective_backend == "onix" {
                    if claim_handle.is_some() && !args.no_pause {
                        let _ = claims_client.report_status(
                            host,
                            None,
                            Some(&prev_gen),
                            false,
                            false,
                            Some(&format!("smoke failed (exit {})", smoke_res.code)),
                        );
                    }
                    let _ = writeln!(
                        err,
                        "SMOKE FAILED on {host} (exit {}); OnixOS host requires generation rollback (prev_gen={prev_gen})",
                        smoke_res.code
                    );
                    let _ = err.flush();
                    return Err(ExecOutcome::DeployErr(DeployError::new(
                        format!(
                            "smoke failed on {host} (exit {}); OnixOS host requires generation rollback (prev_gen={prev_gen})",
                            smoke_res.code
                        ),
                        smoke_res.code,
                    )));
                }
                if claim_handle.is_some() && !args.no_pause {
                    let _ = claims_client.report_status(
                        host,
                        None,
                        Some(&prev_gen),
                        false,
                        false,
                        Some(&format!(
                            "smoke failed (exit {}); rolled back",
                            smoke_res.code
                        )),
                    );
                }
                let _ = writeln!(
                    err,
                    "SMOKE FAILED on {host} (exit {}); rolling back to {prev_gen}",
                    smoke_res.code
                );
                let _ = err.flush();
                let rb_res = run_ssh_script(
                    runner,
                    ssh_dest,
                    &build_rollback_script(&prev_gen),
                    Some((out, err)),
                );
                if rb_res.code != 0 {
                    if rollback_timer_armed {
                        let unit = rollback_unit_name(&deploy_id);
                        let _ = writeln!(
                            err,
                            "WARNING: dead-man rollback timer {unit}.timer remains armed on {host} as fallback to {prev_gen}"
                        );
                        let _ = err.flush();
                    }
                    return Err(ExecOutcome::DeployErr(DeployError::new(
                        format!(
                            "smoke failed AND rollback to {prev_gen} failed on {host} (exit {})",
                            rb_res.code
                        ),
                        rb_res.code,
                    )));
                }
                let _ = disarm_rollback_timer(&mut rollback_timer_armed, false, runner, out, err);
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!("smoke failed on {host}; rolled back to {prev_gen}"),
                    smoke_res.code,
                )));
            }
        }

        if args.fleet_canary || slo_url.is_some() {
            check_sig(trap)?;
            let slo_res = run_ssh_script(
                runner,
                ssh_dest,
                &build_canary_slo_script(&pre_failed),
                Some((out, err)),
            );
            if slo_res.code != 0 {
                return Err(rollback_and_err(
                    &prev_gen,
                    &format!("canary SLO check failed (exit {})", slo_res.code),
                    slo_res.code,
                    claim_handle.is_some(),
                    &mut rollback_timer_armed,
                    runner,
                    out,
                    err,
                ));
            }
            if let Some(url) = slo_url
                && let Err(slo_exc) = check_slo_url(url, Duration::from_secs(HTTP_TIMEOUT_SECS))
            {
                return Err(rollback_and_err(
                    &prev_gen,
                    &slo_exc.message,
                    slo_exc.exit_code,
                    claim_handle.is_some(),
                    &mut rollback_timer_armed,
                    runner,
                    out,
                    err,
                ));
            }
            let _ = writeln!(out, "SLO_PASSED {host}");
            let _ = out.flush();
        }

        check_sig(trap)?;
        disarm_rollback_timer(&mut rollback_timer_armed, true, runner, out, err)?;

        if explicit_confirm_guard {
            check_sig(trap)?;
            let confirm_res = run_ssh_script(
                runner,
                ssh_dest,
                &build_deploy_guard_confirm_script(args.require_deploy_guard, true),
                Some((out, err)),
            );
            if confirm_res.code != 0 {
                return Err(ExecOutcome::DeployErr(DeployError::new(
                    format!(
                        "deploy-guard confirmation failed on {host} (exit {})",
                        confirm_res.code
                    ),
                    confirm_res.code,
                )));
            }
        }

        let rev_res = runner.run(
            &[
                String::from("git"),
                String::from("-C"),
                args.repo.clone(),
                String::from("rev-parse"),
                String::from("HEAD"),
            ],
            None,
        );
        let observed_rev = (rev_res.code == 0 && !rev_res.stdout.trim().is_empty())
            .then(|| rev_res.stdout.trim().to_owned());

        if claim_handle.is_some() && !args.no_pause {
            let status_update = (|| -> Result<(), DeployError> {
                claims_client.report_status(
                    host,
                    observed_rev.as_deref(),
                    deployed_target_path.as_deref(),
                    !args.skip_smoke,
                    true,
                    None,
                )?;
                if *paused_by_deploy && claims_client.resume(host)? {
                    *paused_by_deploy = false;
                    let _ = writeln!(out, "RESUMED {host}");
                    let _ = out.flush();
                }
                Ok(())
            })();
            if let Err(status_exc) = status_update {
                let _ = writeln!(
                    err,
                    "WARNING: post-deploy fleet status/resume update failed: {status_exc}"
                );
                let _ = err.flush();
            }
        }

        let latest_handle = renewer
            .as_ref()
            .map(ClaimRenewer::current_handle)
            .or_else(|| claim_handle.clone());
        let receipt = build_deploy_receipt(&DeployReceiptInput {
            host,
            git_commit: observed_rev.as_deref(),
            prev_gen: &prev_gen,
            target_gen: deployed_target_path.as_deref(),
            claim_identity: latest_handle.as_ref().map(|h| h.identity.as_str()),
            fence: latest_handle.as_ref().map(|h| h.fence),
            smoke_passed: !args.skip_smoke,
            slo_url,
            now_utc_secs: None,
        });
        let receipt_path =
            write_deploy_receipt(&args.receipt_dir, &receipt).map_err(ExecOutcome::DeployErr)?;
        let _ = writeln!(out, "RECEIPT {receipt_path}");
        let _ = out.flush();

        Ok(())
    })();

    match run_result {
        Ok(()) => ExecOutcome::Ok,
        Err(outcome) => outcome,
    }
}

/// Process entrypoint for the `onix-deploy` binary.
#[must_use]
pub fn main_entry() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut runner = DefaultRunner;
    let stderr_tty = std::io::stderr().is_terminal();
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    let denv = DeployEnv {
        local_hostname: local_hostname(),
        install_signals: true,
        stderr_is_tty: stderr_tty,
        which_fn: &which_on_path,
        renew_interval_seconds: None,
        renew_retry_seconds: None,
        raft_gate_attempts: None,
        raft_gate_delay_ms: None,
    };
    let code = run_with_env(&args, &mut runner, &mut stdout, &mut stderr, &denv);
    ExitCode::from(u8::try_from(code.clamp(0, 255)).unwrap_or(1))
}

#[cfg(test)]
#[path = "deploy_tests.rs"]
mod tests;
