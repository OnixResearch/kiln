//! CLI parsing, process runner abstraction, and git preflight checks for `onix-deploy`.

use std::collections::BTreeMap;
use std::env;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use super::deploy_scripts::{
    DEFAULT_LEASE_MINUTES, DEFAULT_RECEIPT_DIR, DEFAULT_REPO, DEFAULT_ROLLBACK_TIMER_SECS,
    DeployError,
};

/// Result of running a subprocess command.
#[derive(Debug, Clone)]
pub struct CmdResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Abstraction over external process execution for unit and integration testing.
pub trait CommandRunner {
    fn run(&mut self, cmd: &[String], input_text: Option<&str>) -> CmdResult;
}

/// Real subprocess runner executing commands on the host.
#[derive(Debug, Default)]
pub struct DefaultRunner;

impl CommandRunner for DefaultRunner {
    fn run(&mut self, cmd: &[String], input_text: Option<&str>) -> CmdResult {
        let Some(program) = cmd.first() else {
            return CmdResult {
                code: 1,
                stdout: String::new(),
                stderr: String::from("empty command"),
            };
        };
        let mut command = Command::new(program);
        if let Some(args) = cmd.get(1..) {
            command.args(args);
        }
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        if input_text.is_some() {
            command.stdin(Stdio::piped());
        } else {
            command.stdin(Stdio::null());
        }
        let mut child = match command.spawn() {
            Ok(c) => c,
            Err(err) => {
                return CmdResult {
                    code: 1,
                    stdout: String::new(),
                    stderr: format!("failed to spawn {program}: {err}"),
                };
            }
        };
        if let Some(text) = input_text
            && let Some(mut stdin) = child.stdin.take()
            && let Err(err) = stdin.write_all(text.as_bytes())
        {
            drop(err);
        }
        match child.wait_with_output() {
            Ok(out) => CmdResult {
                code: out.status.code().unwrap_or(1),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            },
            Err(err) => CmdResult {
                code: 1,
                stdout: String::new(),
                stderr: format!("failed waiting for {program}: {err}"),
            },
        }
    }
}

/// Parsed CLI options for `onix-deploy`.
#[derive(Debug, Clone)]
pub struct DeployArgs {
    pub host: String,
    pub repo: String,
    pub lease_minutes: i64,
    pub remote_builders: bool,
    pub allow_dirty: bool,
    pub allow_branch: bool,
    pub dry_run: bool,
    pub check: bool,
    pub smoke_only: bool,
    pub no_claim: bool,
    pub no_pause: bool,
    pub skip_smoke: bool,
    pub confirm_guard: bool,
    pub require_deploy_guard: bool,
    pub claims_url: String,
    pub osc7501: bool,
    pub session: String,
    pub ssh_target: Option<String>,
    pub backend: String,
    pub clan_bin: String,
    pub onix_bin: String,
    pub require_fence: bool,
    pub drain: bool,
    pub microvm_gate: bool,
    pub microvm_gate_cmd: Option<String>,
    pub receipt_dir: String,
    pub fleet_canary: bool,
    pub fleet_hosts: Option<String>,
    pub raft_rolling: bool,
    pub raft_hosts: Option<String>,
    pub slo_url: Option<String>,
    pub mantle_substituter: Option<String>,
    pub allow_session_restart: bool,
    pub rollback_timer_secs: u64,
}

const HELP_TEXT: &str = "\
usage: onix-deploy <host> [OPTIONS]
       onix-deploy [host] --raft-rolling [--raft-hosts CSV] [OPTIONS]

Deploy a NixOS host configuration safely with Kiln claims, smoke gate, and auto-rollback.

Options:
  --repo PATH                 Path to onix-core flake git repo
  --lease-minutes N           Whole-machine Kiln claim lease (1..=30, default 30)
  --remote-builders           Allow remote Nix builders (omits --option builders '')
  --allow-dirty               Allow deploying from a dirty git working tree
  --allow-branch, --allow-non-main
                              Allow deploying from a git branch other than main
  --dry-run                   Run preflight and print planned steps without mutating or claiming
  --check, --check-only       Run preflight and nix build only (no claim or activation)
  --smoke-only                Run only the canary smoke gate on the host (read-only, no claim)
  --no-claim                  Skip acquiring and releasing a Kiln2 claim
  --no-pause                  Skip pausing/resuming the host in Kiln during deploy
  --skip-smoke                Skip the post-switch canary smoke gate
  --confirm-guard             Invoke kiln-deploy-guard-confirm explicitly after smoke passes
  --require-deploy-guard      Fail deploy if kiln-deploy-guard-confirm is not installed
  --claims-url URL            Kiln2 HTTP base URL (default: http://127.0.0.1:8096; auto-uses /run/kiln2/kiln2.sock on loopback)
  --osc7501                   Emit Rex OSC 7501 status sequences to stderr
  --session ID                Agent session identifier recorded on the Kiln claim
  --ssh-target DEST           Override SSH destination while keeping <host> identity
  --backend auto|clan|raw|onix
                              Deploy backend (default: auto; OnixOS-first when converged, else clan/raw)
  --clan-bin PATH             Path or name of clan CLI binary
  --onix-bin PATH             Path or name of onix CLI binary (default: onix)
  --require-fence             Assert active Kiln claim with positive fence before switching
  --drain                     Run zero-downtime pre-deploy evacuation via 'kiln machine drain <host> --evacuate --json'
  --microvm-gate              Run pre-flight kiln microvm-gate before touching live hosts
  --microvm-gate-cmd CMD      Pre-flight closure verification command template
  --receipt-dir PATH          Directory for deterministic deploy provenance JSON receipts
  --fleet-canary, --fleet     Lockstep canary rollout to primary then secondary hosts
  --fleet-hosts CSV           Comma-separated secondary fleet hosts for --fleet-canary
  --raft-rolling              Raft-aware rolling deploy: followers-first, leader-last with quorum gates
  --raft-hosts CSV            Comma-separated target hosts for --raft-rolling (defaults to all voters)
  --slo-url URL               Optional HTTP(S) URL checked for HTTP 200 during SLO gate
  --mantle-substituter URL    Loopback Mantle/Aspen binary-cache URL (http://127.0.0.1:<port>)
                              passed to nix build via --option extra-substituters (env: MANTLE_SUBSTITUTER_URL)
  --no-mantle-substituter     Disable MANTLE_SUBSTITUTER_URL for this deploy
  --allow-session-restart     Override pre-switch suicide lint for session/transport units
  --rollback-timer-secs N     Dead-man rollback timer seconds on target (0 disables, 10..=3600, default 180)
";

/// Result of parsing `onix-deploy` CLI arguments.
#[derive(Debug)]
pub enum ParseOutcome {
    Help(String),
    Args(Box<DeployArgs>),
}

pub fn parse_args(argv: &[String]) -> Result<ParseOutcome, DeployError> {
    parse_args_with_env(argv, |key| env::var(key).ok())
}

/// Parse `onix-deploy` CLI arguments using an injectable environment lookup (for deterministic tests).
pub fn parse_args_with_env<F>(argv: &[String], get_env: F) -> Result<ParseOutcome, DeployError>
where
    F: Fn(&str) -> Option<String>,
{
    let default_repo = get_env("ONIX_CORE_REPO")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from(DEFAULT_REPO));
    let default_claims_url =
        super::common::resolve_kiln_coordinator_url_with(None, &get_env, |path| {
            super::common::read_bounded_regular_config(
                path,
                super::common::MAX_COORDINATOR_CONFIG_BYTES,
            )
        });
    let default_clan_bin = get_env("CLAN_BIN")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("clan"));
    let default_onix_bin = get_env("ONIX_BIN")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("onix"));
    let default_receipt_dir = get_env("KILN_DEPLOY_RECEIPT_DIR")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from(DEFAULT_RECEIPT_DIR));
    let default_mantle_substituter = get_env("MANTLE_SUBSTITUTER_URL")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let default_rollback_timer_secs = match get_env("ONIX_DEPLOY_ROLLBACK_SECS") {
        Some(raw) if !raw.trim().is_empty() => raw.trim().parse::<u64>().map_err(|_| {
            DeployError::new(format!("invalid ONIX_DEPLOY_ROLLBACK_SECS: {raw:?}"), 2)
        })?,
        _ => DEFAULT_ROLLBACK_TIMER_SECS,
    };

    let mut host: Option<String> = None;
    let mut args = DeployArgs {
        host: String::new(),
        repo: default_repo,
        lease_minutes: DEFAULT_LEASE_MINUTES,
        remote_builders: false,
        allow_dirty: false,
        allow_branch: false,
        dry_run: false,
        check: false,
        smoke_only: false,
        no_claim: false,
        no_pause: false,
        skip_smoke: false,
        confirm_guard: false,
        require_deploy_guard: false,
        claims_url: default_claims_url,
        osc7501: false,
        session: format!("onix-deploy-{}", std::process::id()),
        ssh_target: None,
        backend: String::from("auto"),
        clan_bin: default_clan_bin,
        onix_bin: default_onix_bin,
        require_fence: false,
        drain: false,
        microvm_gate: false,
        microvm_gate_cmd: None,
        receipt_dir: default_receipt_dir,
        fleet_canary: false,
        fleet_hosts: None,
        raft_rolling: false,
        raft_hosts: None,
        slo_url: None,
        mantle_substituter: default_mantle_substituter,
        allow_session_restart: false,
        rollback_timer_secs: default_rollback_timer_secs,
    };

    let mut idx = 0usize;
    while let Some(raw) = argv.get(idx) {
        let arg = raw.as_str();
        let next_val = |flag: &str, i: usize| -> Result<String, DeployError> {
            argv.get(i.saturating_add(1))
                .cloned()
                .ok_or_else(|| DeployError::new(format!("{flag} requires a value"), 2))
        };

        match arg {
            "-h" | "--help" => return Ok(ParseOutcome::Help(String::from(HELP_TEXT))),
            "--remote-builders" => {
                args.remote_builders = true;
                idx = idx.saturating_add(1);
            }
            "--allow-dirty" => {
                args.allow_dirty = true;
                idx = idx.saturating_add(1);
            }
            "--allow-branch" | "--allow-non-main" => {
                args.allow_branch = true;
                idx = idx.saturating_add(1);
            }
            "--dry-run" => {
                args.dry_run = true;
                idx = idx.saturating_add(1);
            }
            "--check" | "--check-only" => {
                args.check = true;
                idx = idx.saturating_add(1);
            }
            "--smoke-only" => {
                args.smoke_only = true;
                idx = idx.saturating_add(1);
            }
            "--no-claim" => {
                args.no_claim = true;
                idx = idx.saturating_add(1);
            }
            "--no-pause" => {
                args.no_pause = true;
                idx = idx.saturating_add(1);
            }
            "--skip-smoke" => {
                args.skip_smoke = true;
                idx = idx.saturating_add(1);
            }
            "--confirm-guard" => {
                args.confirm_guard = true;
                idx = idx.saturating_add(1);
            }
            "--require-deploy-guard" => {
                args.require_deploy_guard = true;
                idx = idx.saturating_add(1);
            }
            "--osc7501" => {
                args.osc7501 = true;
                idx = idx.saturating_add(1);
            }
            "--require-fence" => {
                args.require_fence = true;
                idx = idx.saturating_add(1);
            }
            "--drain" => {
                args.drain = true;
                idx = idx.saturating_add(1);
            }
            "--microvm-gate" => {
                args.microvm_gate = true;
                idx = idx.saturating_add(1);
            }
            "--fleet-canary" | "--fleet" => {
                args.fleet_canary = true;
                idx = idx.saturating_add(1);
            }
            "--raft-rolling" => {
                args.raft_rolling = true;
                idx = idx.saturating_add(1);
            }
            "--allow-session-restart" => {
                args.allow_session_restart = true;
                idx = idx.saturating_add(1);
            }
            "--no-mantle-substituter" => {
                args.mantle_substituter = None;
                idx = idx.saturating_add(1);
            }
            "--repo" => {
                args.repo = next_val(arg, idx)?;
                idx = idx.saturating_add(2);
            }
            "--lease-minutes" => {
                let raw_val = next_val(arg, idx)?;
                args.lease_minutes = raw_val.parse::<i64>().map_err(|_| {
                    DeployError::new(format!("invalid --lease-minutes: {raw_val:?}"), 2)
                })?;
                idx = idx.saturating_add(2);
            }
            "--claims-url" => {
                args.claims_url = next_val(arg, idx)?;
                idx = idx.saturating_add(2);
            }
            "--session" => {
                args.session = next_val(arg, idx)?;
                idx = idx.saturating_add(2);
            }
            "--ssh-target" => {
                args.ssh_target = Some(next_val(arg, idx)?);
                idx = idx.saturating_add(2);
            }
            "--backend" => {
                let v = next_val(arg, idx)?;
                if !matches!(v.as_str(), "auto" | "clan" | "raw" | "onix") {
                    return Err(DeployError::new(
                        format!("invalid --backend {v:?}: expected auto, clan, raw, or onix"),
                        2,
                    ));
                }
                args.backend = v;
                idx = idx.saturating_add(2);
            }
            "--clan-bin" => {
                args.clan_bin = next_val(arg, idx)?;
                idx = idx.saturating_add(2);
            }
            "--onix-bin" => {
                args.onix_bin = next_val(arg, idx)?;
                idx = idx.saturating_add(2);
            }
            "--microvm-gate-cmd" => {
                args.microvm_gate_cmd = Some(next_val(arg, idx)?);
                idx = idx.saturating_add(2);
            }
            "--receipt-dir" => {
                args.receipt_dir = next_val(arg, idx)?;
                idx = idx.saturating_add(2);
            }
            "--fleet-hosts" => {
                args.fleet_hosts = Some(next_val(arg, idx)?);
                idx = idx.saturating_add(2);
            }
            "--raft-hosts" => {
                args.raft_hosts = Some(next_val(arg, idx)?);
                idx = idx.saturating_add(2);
            }
            "--slo-url" => {
                args.slo_url = Some(next_val(arg, idx)?);
                idx = idx.saturating_add(2);
            }
            "--mantle-substituter" => {
                args.mantle_substituter = Some(next_val(arg, idx)?);
                idx = idx.saturating_add(2);
            }
            "--rollback-timer-secs" => {
                let raw_val = next_val(arg, idx)?;
                args.rollback_timer_secs = raw_val.parse::<u64>().map_err(|_| {
                    DeployError::new(format!("invalid --rollback-timer-secs: {raw_val:?}"), 2)
                })?;
                idx = idx.saturating_add(2);
            }
            other => {
                if let Some((flag, val)) = other.split_once('=')
                    && flag.starts_with("--")
                {
                    match flag {
                        "--repo" => args.repo = val.to_owned(),
                        "--lease-minutes" => {
                            args.lease_minutes = val.parse::<i64>().map_err(|_| {
                                DeployError::new(format!("invalid --lease-minutes: {val:?}"), 2)
                            })?;
                        }
                        "--claims-url" => args.claims_url = val.to_owned(),
                        "--session" => args.session = val.to_owned(),
                        "--ssh-target" => args.ssh_target = Some(val.to_owned()),
                        "--backend" => {
                            if !matches!(val, "auto" | "clan" | "raw" | "onix") {
                                return Err(DeployError::new(
                                    format!(
                                        "invalid --backend {val:?}: expected auto, clan, raw, or onix"
                                    ),
                                    2,
                                ));
                            }
                            args.backend = val.to_owned();
                        }
                        "--clan-bin" => args.clan_bin = val.to_owned(),
                        "--onix-bin" => args.onix_bin = val.to_owned(),
                        "--microvm-gate-cmd" => args.microvm_gate_cmd = Some(val.to_owned()),
                        "--receipt-dir" => args.receipt_dir = val.to_owned(),
                        "--fleet-hosts" => args.fleet_hosts = Some(val.to_owned()),
                        "--raft-hosts" => args.raft_hosts = Some(val.to_owned()),
                        "--slo-url" => args.slo_url = Some(val.to_owned()),
                        "--mantle-substituter" => args.mantle_substituter = Some(val.to_owned()),
                        "--rollback-timer-secs" => {
                            args.rollback_timer_secs = val.parse::<u64>().map_err(|_| {
                                DeployError::new(
                                    format!("invalid --rollback-timer-secs: {val:?}"),
                                    2,
                                )
                            })?;
                        }
                        _ => {
                            return Err(DeployError::new(
                                format!("unrecognized argument: {other}"),
                                2,
                            ));
                        }
                    }
                    idx = idx.saturating_add(1);
                } else if other.starts_with('-') {
                    return Err(DeployError::new(
                        format!("unrecognized argument: {other}"),
                        2,
                    ));
                } else if host.is_none() {
                    host = Some(other.to_owned());
                    idx = idx.saturating_add(1);
                } else {
                    return Err(DeployError::new(
                        format!("unexpected positional argument: {other}"),
                        2,
                    ));
                }
            }
        }
    }

    if let Some(h) = host {
        args.host = h;
    } else if args.raft_rolling {
        args.host = String::new();
    } else {
        return Err(DeployError::new(
            "missing required positional argument <host>",
            2,
        ));
    }
    Ok(ParseOutcome::Args(Box::new(args)))
}

/// Policy governing whether preflight accepts a dirty git working tree.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DirtyTreePolicy {
    Reject,
    Allow,
}

/// Policy governing whether preflight accepts deploying from a non-`main` branch.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum BranchPolicy {
    MainOnly,
    AllowAny,
}

/// Run git repository preflight checks (repo exists, flake.nix present, main branch, clean tree).
pub fn run_preflight(
    repo: &str,
    dirty_policy: DirtyTreePolicy,
    branch_policy: BranchPolicy,
    runner: &mut dyn CommandRunner,
) -> Result<BTreeMap<String, String>, DeployError> {
    let repo_path = Path::new(repo);
    if !repo_path.is_dir() {
        return Err(DeployError::new(
            format!("repo path does not exist or is not a directory: {repo}"),
            1,
        ));
    }
    if !repo_path.join("flake.nix").is_file() {
        return Err(DeployError::new(
            format!("flake.nix not found in repo: {repo}"),
            1,
        ));
    }

    let git_check = runner.run(
        &[
            String::from("git"),
            String::from("-C"),
            repo.to_owned(),
            String::from("rev-parse"),
            String::from("--is-inside-work-tree"),
        ],
        None,
    );
    if git_check.code != 0 || git_check.stdout.trim() != "true" {
        let detail = if git_check.stderr.trim().is_empty() {
            git_check.stdout.trim()
        } else {
            git_check.stderr.trim()
        };
        return Err(DeployError::new(
            format!("not a git repository: {repo} ({detail})"),
            1,
        ));
    }

    let branch_res = runner.run(
        &[
            String::from("git"),
            String::from("-C"),
            repo.to_owned(),
            String::from("rev-parse"),
            String::from("--abbrev-ref"),
            String::from("HEAD"),
        ],
        None,
    );
    if branch_res.code != 0 {
        let detail = if branch_res.stderr.trim().is_empty() {
            branch_res.stdout.trim()
        } else {
            branch_res.stderr.trim()
        };
        return Err(DeployError::new(
            format!("failed to determine git branch in {repo}: {detail}"),
            1,
        ));
    }
    let branch = branch_res.stdout.trim().to_owned();
    if branch != "main" && branch_policy == BranchPolicy::MainOnly {
        return Err(DeployError::new(
            format!(
                "refusing deploy from branch {branch:?} (expected 'main'; pass --allow-branch to override)"
            ),
            1,
        ));
    }

    let status_res = runner.run(
        &[
            String::from("git"),
            String::from("-C"),
            repo.to_owned(),
            String::from("status"),
            String::from("--porcelain"),
        ],
        None,
    );
    if status_res.code != 0 {
        let detail = if status_res.stderr.trim().is_empty() {
            status_res.stdout.trim()
        } else {
            status_res.stderr.trim()
        };
        return Err(DeployError::new(
            format!("failed to check git status in {repo}: {detail}"),
            1,
        ));
    }
    let dirty = !status_res.stdout.trim().is_empty();
    if dirty && dirty_policy == DirtyTreePolicy::Reject {
        return Err(DeployError::new(
            format!(
                "refusing deploy from dirty working tree in {repo} (pass --allow-dirty to override)"
            ),
            1,
        ));
    }

    let mut map = BTreeMap::new();
    map.insert(String::from("repo"), repo.to_owned());
    map.insert(String::from("branch"), branch);
    map.insert(
        String::from("dirty"),
        String::from(if dirty { "yes" } else { "no" }),
    );
    Ok(map)
}
