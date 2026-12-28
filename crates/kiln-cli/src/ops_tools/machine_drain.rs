//! Operator CLI surface for `kiln machine drain` and `kiln machine resume`.
//!
//! Exposes `kiln machine drain <host> [--evacuate] [--dry-run] [--json]` with
//! deterministic receipts and fail-closed verification via `kiln doctor host`.

use std::io::Write;

use serde_json::{Value, json};

use super::common::{
    MAX_COORDINATOR_CONFIG_BYTES, next_flag_value, read_bounded_regular_config,
    resolve_kiln_coordinator_url_with, sanitize_single_line,
};
use super::deploy_claims::ClaimsClient;
use super::deploy_cli::{CommandRunner, DefaultRunner};
use super::deploy_scripts::{MAX_PURPOSE_BYTES, validate_host};

pub const MACHINE_DRAIN_RECEIPT_SCHEMA: &str = "kiln.machine-drain-cli-receipt.v1";
pub const MACHINE_DRAIN_ISSUE_SCHEMA: &str = "kiln.machine-drain-cli-issue.v1";

pub const MACHINE_USAGE: &str = "\
usage: kiln machine <drain|resume> <host> [options]

subcommands:
  drain <host> [--evacuate] [--dry-run] [--json] [--allow-pinned-stop]
               [--reason TEXT] [--request-id ID] [--server URL | --claims-url URL]
      cordon a host and optionally orchestrate staged zero-downtime evacuation
      (Raft leader handoff, guest-move evacuation, Rex agent migration with atomic
      Kiln claim holder.host transfer, and kiln doctor host verification gate)
  resume <host> [--json] [--server URL | --claims-url URL]
      resume a drained/paused host back into active fleet scheduling
  -h, --help";

const EVACUATION_STAGES: [&str; 6] = [
    "cordon_host",
    "transfer_raft_leader",
    "drain_reservations",
    "evacuate_guests",
    "migrate_agents",
    "verify_evacuation",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineDrainOptions {
    pub host: String,
    pub evacuate: bool,
    pub dry_run: bool,
    pub json: bool,
    pub allow_pinned_stop: bool,
    pub reason: String,
    pub request_id: Option<String>,
    pub server_url: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineResumeOptions {
    pub host: String,
    pub json: bool,
    pub server_url: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MachineCliCommand {
    Help,
    Drain(MachineDrainOptions),
    Resume(MachineResumeOptions),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineCliIssue {
    pub code: &'static str,
    pub message: String,
    pub exit_code: i32,
}

impl MachineCliIssue {
    #[must_use]
    pub fn usage(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            exit_code: 2,
        }
    }

    #[must_use]
    pub fn refused(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            exit_code: 1,
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "schema": MACHINE_DRAIN_ISSUE_SCHEMA,
            "ok": false,
            "code": self.code,
            "message": self.message,
        })
    }
}

/// Parse `kiln machine ...` CLI arguments using an injectable environment lookup.
// r[impl cairn.developer_experience.orchestrate_zero_downtime_host_drain.cli]
// r[impl cairn.developer_experience.orchestrate_zero_downtime_host_drain.cli.use]
pub fn parse_machine_args_with_env<F>(
    args: &[String],
    get_env: F,
) -> Result<MachineCliCommand, MachineCliIssue>
where
    F: Fn(&str) -> Option<String>,
{
    let Some((first, rest)) = args.split_first() else {
        return Ok(MachineCliCommand::Help);
    };
    let default_server = resolve_kiln_coordinator_url_with(None, &get_env, |path| {
        read_bounded_regular_config(path, MAX_COORDINATOR_CONFIG_BYTES)
    });
    match first.as_str() {
        "-h" | "--help" | "help" => Ok(MachineCliCommand::Help),
        "drain" => parse_drain_args(rest, default_server),
        "resume" => parse_resume_args(rest, default_server),
        other => Err(MachineCliIssue::usage(
            "machine_subcommand_invalid",
            format!("unknown machine subcommand '{other}' (expected 'drain' or 'resume')"),
        )),
    }
}

fn parse_drain_args(
    args: &[String],
    default_server: String,
) -> Result<MachineCliCommand, MachineCliIssue> {
    let mut host: Option<String> = None;
    let mut evacuate = false;
    let mut dry_run = false;
    let mut json = false;
    let mut allow_pinned_stop = false;
    let mut reason: Option<String> = None;
    let mut request_id: Option<String> = None;
    let mut server_url = default_server;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(MachineCliCommand::Help),
            "--evacuate" => evacuate = true,
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            "--allow-pinned-stop" => allow_pinned_stop = true,
            "--reason" => {
                let raw = next_flag_value(args, &mut idx, "--reason")
                    .map_err(|msg| MachineCliIssue::usage("machine_drain_flag_value", msg))?;
                let clean = sanitize_single_line(&raw, MAX_PURPOSE_BYTES);
                if clean.is_empty() {
                    return Err(MachineCliIssue::usage(
                        "machine_drain_reason_invalid",
                        "--reason must be a non-empty single-line string",
                    ));
                }
                reason = Some(clean);
            }
            "--request-id" => {
                let raw = next_flag_value(args, &mut idx, "--request-id")
                    .map_err(|msg| MachineCliIssue::usage("machine_drain_flag_value", msg))?;
                if raw.trim().is_empty() {
                    return Err(MachineCliIssue::usage(
                        "machine_drain_request_id_invalid",
                        "--request-id must not be empty",
                    ));
                }
                request_id = Some(raw.trim().to_owned());
            }
            "--server" | "--claims-url" => {
                let flag = arg.as_str();
                server_url = next_flag_value(args, &mut idx, flag)
                    .map_err(|msg| MachineCliIssue::usage("machine_drain_flag_value", msg))?;
            }
            "--machine" => {
                let raw = next_flag_value(args, &mut idx, "--machine")
                    .map_err(|msg| MachineCliIssue::usage("machine_drain_flag_value", msg))?;
                let valid = validate_host(&raw).map_err(|err| {
                    MachineCliIssue::usage("machine_drain_host_invalid", err.message)
                })?;
                host = Some(valid);
            }
            other if other.starts_with('-') => {
                return Err(MachineCliIssue::usage(
                    "machine_drain_unknown_flag",
                    format!("unexpected flag '{other}' for kiln machine drain"),
                ));
            }
            positional => {
                if host.is_some() {
                    return Err(MachineCliIssue::usage(
                        "machine_drain_unexpected_arg",
                        format!("unexpected positional argument '{positional}'"),
                    ));
                }
                let valid = validate_host(positional).map_err(|err| {
                    MachineCliIssue::usage("machine_drain_host_invalid", err.message)
                })?;
                host = Some(valid);
            }
        }
        idx = idx.saturating_add(1);
    }

    let Some(host) = host else {
        return Err(MachineCliIssue::usage(
            "machine_drain_host_missing",
            "missing required <host> argument for kiln machine drain",
        ));
    };

    let effective_reason = reason.unwrap_or_else(|| format!("kiln machine drain {host}"));
    Ok(MachineCliCommand::Drain(MachineDrainOptions {
        host,
        evacuate,
        dry_run,
        json,
        allow_pinned_stop,
        reason: effective_reason,
        request_id,
        server_url,
    }))
}

fn parse_resume_args(
    args: &[String],
    default_server: String,
) -> Result<MachineCliCommand, MachineCliIssue> {
    let mut host: Option<String> = None;
    let mut json = false;
    let mut server_url = default_server;

    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(MachineCliCommand::Help),
            "--json" => json = true,
            "--server" | "--claims-url" => {
                let flag = arg.as_str();
                server_url = next_flag_value(args, &mut idx, flag)
                    .map_err(|msg| MachineCliIssue::usage("machine_resume_flag_value", msg))?;
            }
            "--machine" => {
                let raw = next_flag_value(args, &mut idx, "--machine")
                    .map_err(|msg| MachineCliIssue::usage("machine_resume_flag_value", msg))?;
                let valid = validate_host(&raw).map_err(|err| {
                    MachineCliIssue::usage("machine_resume_host_invalid", err.message)
                })?;
                host = Some(valid);
            }
            other if other.starts_with('-') => {
                return Err(MachineCliIssue::usage(
                    "machine_resume_unknown_flag",
                    format!("unexpected flag '{other}' for kiln machine resume"),
                ));
            }
            positional => {
                if host.is_some() {
                    return Err(MachineCliIssue::usage(
                        "machine_resume_unexpected_arg",
                        format!("unexpected positional argument '{positional}'"),
                    ));
                }
                let valid = validate_host(positional).map_err(|err| {
                    MachineCliIssue::usage("machine_resume_host_invalid", err.message)
                })?;
                host = Some(valid);
            }
        }
        idx = idx.saturating_add(1);
    }

    let Some(host) = host else {
        return Err(MachineCliIssue::usage(
            "machine_resume_host_missing",
            "missing required <host> argument for kiln machine resume",
        ));
    };

    Ok(MachineCliCommand::Resume(MachineResumeOptions {
        host,
        json,
        server_url,
    }))
}

/// Build the deterministic receipt JSON for a `kiln machine drain` invocation.
#[must_use]
pub fn build_drain_receipt(
    opts: &MachineDrainOptions,
    cordon_response: Option<&Value>,
    doctor_verification: Option<&Value>,
) -> Value {
    let stages: Vec<&str> = if opts.evacuate {
        EVACUATION_STAGES.to_vec()
    } else {
        vec!["cordon_host"]
    };
    let endpoint = format!(
        "{}/v1/machines/{}/drain",
        opts.server_url.trim_end_matches('/'),
        opts.host
    );
    json!({
        "schema": MACHINE_DRAIN_RECEIPT_SCHEMA,
        "ok": true,
        "host": opts.host,
        "evacuate": opts.evacuate,
        "dry_run": opts.dry_run,
        "allow_pinned_stop": opts.allow_pinned_stop,
        "reason": opts.reason,
        "cordon_endpoint": endpoint,
        "ordered_stages": stages,
        "cordon_response": cordon_response,
        "doctor_verification": doctor_verification,
        "ready_for_maintenance": !opts.dry_run && (!opts.evacuate || doctor_verification.is_some()),
    })
}

/// Inspect `kiln doctor host <host> --json` output and fail closed if the host
/// still has critical findings or active host-bound claims.
pub fn verify_doctor_evacuation_json(raw_stdout: &str) -> Result<Value, MachineCliIssue> {
    let parsed: Value = serde_json::from_str(raw_stdout).map_err(|err| {
        MachineCliIssue::refused(
            "host_drain_doctor_invalid_json",
            format!("kiln doctor host did not return valid JSON: {err}"),
        )
    })?;
    let crit_count = parsed
        .pointer("/counts/crit")
        .or_else(|| parsed.pointer("/severity_counts/crit"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if crit_count > 0 {
        return Err(MachineCliIssue::refused(
            "host_drain_doctor_critical",
            format!(
                "kiln doctor host reported {crit_count} critical issue(s); refusing maintenance admission"
            ),
        ));
    }
    let host_claims = parsed
        .pointer("/claims/active_count")
        .or_else(|| parsed.pointer("/host_bound_claims"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if host_claims > 0 {
        return Err(MachineCliIssue::refused(
            "host_drain_not_empty",
            format!("kiln doctor host reported {host_claims} active host-bound claim(s) remaining"),
        ));
    }
    Ok(parsed)
}

fn format_human_drain_receipt(receipt: &Value) -> String {
    let host = receipt
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let evacuate = receipt
        .get("evacuate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let dry_run = receipt
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ready = receipt
        .get("ready_for_maintenance")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let stages = receipt
        .get("ordered_stages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" -> ")
        })
        .unwrap_or_default();
    format!(
        "MACHINE_DRAIN host={host} evacuate={evacuate} dry_run={dry_run} ready_for_maintenance={ready} stages=[{stages}]"
    )
}

/// Execute `kiln machine ...` with injectable fleet API callbacks and command runner.
pub fn run_with_hooks<FD, FR>(
    args: &[String],
    kiln_bin: &str,
    runner: &mut dyn CommandRunner,
    mut drain_api: FD,
    mut resume_api: FR,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32
where
    FD: FnMut(&MachineDrainOptions) -> Result<Value, MachineCliIssue>,
    FR: FnMut(&MachineResumeOptions) -> Result<bool, MachineCliIssue>,
{
    let wants_json = args.iter().any(|arg| arg == "--json");
    let parsed = match parse_machine_args_with_env(args, |k| std::env::var(k).ok()) {
        Ok(cmd) => cmd,
        Err(issue) => {
            if wants_json {
                let _ = writeln!(err, "{}", issue.to_json());
            } else {
                let _ = writeln!(err, "kiln machine: [{}] {}", issue.code, issue.message);
            }
            let _ = err.flush();
            return issue.exit_code;
        }
    };

    match parsed {
        MachineCliCommand::Help => {
            let _ = writeln!(out, "{MACHINE_USAGE}");
            let _ = out.flush();
            0
        }
        MachineCliCommand::Drain(opts) => {
            if opts.dry_run {
                let receipt = build_drain_receipt(&opts, None, None);
                emit_receipt(&receipt, opts.json, out);
                return 0;
            }

            let cordon_resp = match drain_api(&opts) {
                Ok(val) => val,
                Err(issue) => {
                    emit_issue(&issue, opts.json, err);
                    return issue.exit_code;
                }
            };

            let doctor_verification = if opts.evacuate {
                let doctor_cmd = vec![
                    kiln_bin.to_owned(),
                    String::from("doctor"),
                    String::from("host"),
                    opts.host.clone(),
                    String::from("--json"),
                    String::from("--claims-url"),
                    opts.server_url.clone(),
                ];
                let res = runner.run(&doctor_cmd, None);
                if res.code != 0 {
                    let detail = if res.stderr.trim().is_empty() {
                        res.stdout.trim().to_owned()
                    } else {
                        res.stderr.trim().to_owned()
                    };
                    let issue = MachineCliIssue::refused(
                        "host_drain_evacuation_unverified",
                        format!(
                            "kiln doctor host verification gate failed for {} (exit {}): {detail}",
                            opts.host, res.code
                        ),
                    );
                    emit_issue(&issue, opts.json, err);
                    return issue.exit_code;
                }
                match verify_doctor_evacuation_json(&res.stdout) {
                    Ok(verified) => Some(verified),
                    Err(issue) => {
                        emit_issue(&issue, opts.json, err);
                        return issue.exit_code;
                    }
                }
            } else {
                None
            };

            let receipt =
                build_drain_receipt(&opts, Some(&cordon_resp), doctor_verification.as_ref());
            emit_receipt(&receipt, opts.json, out);
            0
        }
        MachineCliCommand::Resume(opts) => match resume_api(&opts) {
            Ok(resumed) => {
                let receipt = json!({
                    "schema": "kiln.machine-resume-cli-receipt.v1",
                    "ok": true,
                    "host": opts.host,
                    "resumed": resumed,
                });
                if opts.json {
                    let _ = writeln!(out, "{receipt}");
                } else {
                    let _ = writeln!(out, "MACHINE_RESUME host={} resumed={resumed}", opts.host);
                }
                let _ = out.flush();
                0
            }
            Err(issue) => {
                emit_issue(&issue, opts.json, err);
                issue.exit_code
            }
        },
    }
}

fn emit_receipt(receipt: &Value, is_json: bool, out: &mut dyn Write) {
    if is_json {
        let _ = writeln!(out, "{receipt}");
    } else {
        let _ = writeln!(out, "{}", format_human_drain_receipt(receipt));
    }
    let _ = out.flush();
}

fn emit_issue(issue: &MachineCliIssue, is_json: bool, err: &mut dyn Write) {
    if is_json {
        let _ = writeln!(err, "{}", issue.to_json());
    } else {
        let _ = writeln!(err, "kiln machine: [{}] {}", issue.code, issue.message);
    }
    let _ = err.flush();
}

/// Process entrypoint used by `kiln machine ...`.
#[must_use]
pub fn run_subcommand(args: &[String], current_exe: Option<&std::path::Path>) -> i32 {
    let kiln_bin = current_exe
        .and_then(|p| p.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("kiln");
    let mut runner = DefaultRunner;
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    run_with_hooks(
        args,
        kiln_bin,
        &mut runner,
        |opts| {
            let client = ClaimsClient::with_default_timeout(&opts.server_url);
            client
                .drain_machine(
                    &opts.host,
                    true,
                    Some(&opts.reason),
                    opts.request_id.as_deref(),
                )
                .map_err(|err| MachineCliIssue::refused("host_drain_api_failed", err.message))
        },
        |opts| {
            let client = ClaimsClient::with_default_timeout(&opts.server_url);
            client
                .resume(&opts.host)
                .map_err(|err| MachineCliIssue::refused("host_resume_api_failed", err.message))
        },
        &mut stdout,
        &mut stderr,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops_tools::deploy_cli::CmdResult;

    struct StubRunner {
        commands: Vec<Vec<String>>,
        result: CmdResult,
    }

    impl CommandRunner for StubRunner {
        fn run(&mut self, cmd: &[String], _input_text: Option<&str>) -> CmdResult {
            self.commands.push(cmd.to_vec());
            self.result.clone()
        }
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_owned()).collect()
    }

    // r[verify cairn.developer_experience.orchestrate_zero_downtime_host_drain.cli.use]
    #[test]
    fn machine_drain_evacuate_dry_run_json_emits_deterministic_receipt_without_mutations() {
        let mut runner = StubRunner {
            commands: Vec::new(),
            result: CmdResult {
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            },
        };
        let mut api_called = false;
        let mut out = Vec::new();
        let mut err = Vec::new();

        let code = run_with_hooks(
            &s(&[
                "drain",
                "aspen1",
                "--evacuate",
                "--dry-run",
                "--json",
                "--server",
                "http://127.0.0.1:8095",
            ]),
            "kiln",
            &mut runner,
            |_| {
                api_called = true;
                Ok(json!({}))
            },
            |_| Ok(true),
            &mut out,
            &mut err,
        );

        assert_eq!(code, 0);
        assert!(!api_called, "dry-run must not call drain API");
        assert!(
            runner.commands.is_empty(),
            "dry-run must not spawn commands"
        );
        assert!(err.is_empty());

        let parsed: Value = serde_json::from_slice(&out).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(parsed["schema"], MACHINE_DRAIN_RECEIPT_SCHEMA);
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["host"], "aspen1");
        assert_eq!(parsed["evacuate"], true);
        assert_eq!(parsed["dry_run"], true);
        assert_eq!(parsed["ordered_stages"].as_array().map(Vec::len), Some(6));
    }

    #[test]
    fn machine_drain_invalid_input_emits_stable_issue_code() {
        let mut runner = StubRunner {
            commands: Vec::new(),
            result: CmdResult {
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            },
        };
        let mut out = Vec::new();
        let mut err = Vec::new();

        let code = run_with_hooks(
            &s(&["drain", "../evil", "--evacuate", "--json"]),
            "kiln",
            &mut runner,
            |_| Ok(json!({})),
            |_| Ok(true),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 2);
        let parsed: Value = serde_json::from_slice(&err).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(parsed["schema"], MACHINE_DRAIN_ISSUE_SCHEMA);
        assert_eq!(parsed["code"], "machine_drain_host_invalid");
    }

    #[test]
    fn machine_drain_evacuate_live_gates_on_clean_doctor_and_fails_closed_on_residual_claims() {
        // 1. Clean doctor JSON -> ready_for_maintenance == true, exit 0.
        let mut runner = StubRunner {
            commands: Vec::new(),
            result: CmdResult {
                code: 0,
                stdout: json!({
                    "counts": { "ok": 5, "warn": 0, "crit": 0 },
                    "claims": { "active_count": 0 }
                })
                .to_string(),
                stderr: String::new(),
            },
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_hooks(
            &s(&[
                "drain",
                "aspen1",
                "--evacuate",
                "--json",
                "--server",
                "http://127.0.0.1:8095",
            ]),
            "/usr/bin/kiln",
            &mut runner,
            |opts| {
                Ok(json!({
                    "machine": opts.host,
                    "draining": true
                }))
            },
            |_| Ok(true),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        assert_eq!(runner.commands.len(), 1);
        let parsed: Value = serde_json::from_slice(&out).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(parsed["ready_for_maintenance"], true);

        // 2. Residual active host-bound claim in doctor JSON -> fail closed with host_drain_not_empty!
        let mut dirty_runner = StubRunner {
            commands: Vec::new(),
            result: CmdResult {
                code: 0,
                stdout: json!({
                    "counts": { "ok": 4, "warn": 1, "crit": 0 },
                    "claims": { "active_count": 2 }
                })
                .to_string(),
                stderr: String::new(),
            },
        };
        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        let code2 = run_with_hooks(
            &s(&[
                "drain",
                "aspen1",
                "--evacuate",
                "--json",
                "--server",
                "http://127.0.0.1:8095",
            ]),
            "/usr/bin/kiln",
            &mut dirty_runner,
            |opts| Ok(json!({ "machine": opts.host, "draining": true })),
            |_| Ok(true),
            &mut out2,
            &mut err2,
        );
        assert_eq!(code2, 1);
        let issue: Value = serde_json::from_slice(&err2).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(issue["code"], "host_drain_not_empty");
    }
}
