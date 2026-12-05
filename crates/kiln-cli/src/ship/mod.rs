//! Imperative shell for `kiln ship`.
//!
//! Handles bounded filesystem verification (optional local binary BLAKE3 check,
//! optional `--cas-peers` manifest read, atomic `--receipt-dir` persistence) and
//! delegates all parsing, validation, planning, receipt hashing, and rendering
//! to [`core`].

pub(crate) mod core;

use std::io::{Read, Write};
use std::os::unix::fs as unix_fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

/// Maximum accepted byte size for a `--cas-peers` manifest file.
const MAX_CAS_PEERS_BYTES: u64 = 1024 * 1024;

/// Streaming buffer size when computing a local file BLAKE3 digest.
const HASH_READ_BUFFER_BYTES: usize = 64 * 1024;

/// Timeout for post-swap HTTP/HTTPS SLO probes.
const SLO_PROBE_TIMEOUT_SECS: u64 = 10;

pub(crate) fn run(arguments: impl Iterator<Item = String>) -> i32 {
    let outcome = execute(arguments);
    if let Some(stdout) = outcome.stdout {
        println!("{stdout}");
    }
    if let Some(stderr) = outcome.stderr {
        eprintln!("{stderr}");
    }
    outcome.exit_code
}

pub(crate) fn execute(arguments: impl Iterator<Item = String>) -> core::ShipOutcome {
    let action = match core::parse_args(arguments) {
        Ok(action) => action,
        Err(core::ParseError::Usage(message)) => {
            return core::ShipOutcome {
                exit_code: EXIT_USAGE,
                stdout: None,
                stderr: Some(message),
            };
        }
    };

    match action {
        core::Action::Help => core::ShipOutcome {
            exit_code: EXIT_OK,
            stdout: Some(core::USAGE.to_owned()),
            stderr: None,
        },
        core::Action::Ship(args) => execute_ship(&args),
    }
}

fn execute_ship(args: &core::ShipArgs) -> core::ShipOutcome {
    execute_ship_with_ports(args, None, probe_slo_http)
}

fn execute_ship_with_ports<F>(
    args: &core::ShipArgs,
    store_root_override: Option<&Path>,
    slo_probe: F,
) -> core::ShipOutcome
where
    F: FnOnce(&str) -> Result<(), String>,
{
    let plan = match core::build_plan(args) {
        Ok(plan) => plan,
        Err(error) => return core::render_validation_error(&error, args.is_json),
    };

    if args.dry_run {
        return core::render_plan(&plan, args.is_json);
    }

    if args.execute {
        if let Some(ssh_target) = &args.ssh_target {
            return execute_remote_ssh_ship(args, &plan, ssh_target);
        }
        return execute_live_local_ship(args, &plan, store_root_override, slo_probe);
    }

    execute_local_stage_ship(args, &plan)
}

fn execute_local_stage_ship(args: &core::ShipArgs, plan: &core::ShipPlan) -> core::ShipOutcome {
    let mut steps = Vec::with_capacity(8);
    let mut failed = false;

    // 1. VerifyDigest
    let digest_step = verify_local_digest(&plan.store_path, &plan.binary_blake3);
    if matches!(digest_step.status, core::ShipStepStatus::Failed) {
        failed = true;
    }
    steps.push(digest_step);

    // 2. VerifyFence
    let fence_step = build_fence_step(plan.fence);
    steps.push(fence_step);

    // 3. PushToCasPeers
    let cas_step = build_cas_peers_step(args.cas_peers.as_deref(), failed);
    if matches!(cas_step.status, core::ShipStepStatus::Failed) {
        failed = true;
    }
    steps.push(cas_step);

    // 4. StageBundle
    steps.push(if failed {
        core::ExecutedStep {
            step: core::ShipStep::StageBundle,
            status: core::ShipStepStatus::Skipped,
            detail: "aborted before staging due to prior failure".to_owned(),
        }
    } else {
        core::ExecutedStep {
            step: core::ShipStep::StageBundle,
            status: core::ShipStepStatus::Staged,
            detail: format!(
                "staged {} ({}) for host {}",
                plan.service, plan.store_path, plan.host
            ),
        }
    });

    // 5. AtomicSwap
    steps.push(if failed {
        core::ExecutedStep {
            step: core::ShipStep::AtomicSwap,
            status: core::ShipStepStatus::Skipped,
            detail: "aborted before atomic swap due to prior failure".to_owned(),
        }
    } else if let Some(ssh_target) = &plan.ssh_target {
        core::ExecutedStep {
            step: core::ShipStep::AtomicSwap,
            status: core::ShipStepStatus::Staged,
            detail: format!(
                "remote POSIX atomic swap script staged for {} via {}",
                plan.service, ssh_target
            ),
        }
    } else {
        core::ExecutedStep {
            step: core::ShipStep::AtomicSwap,
            status: core::ShipStepStatus::Staged,
            detail: format!(
                "atomic swap prepared for {} on {}",
                plan.service, plan.host
            ),
        }
    });

    // 6. VerifySlo
    steps.push(match &plan.slo_url {
        Some(url) if !failed => core::ExecutedStep {
            step: core::ShipStep::VerifySlo,
            status: core::ShipStepStatus::Staged,
            detail: format!("SLO probe registered: {url}"),
        },
        Some(_) => core::ExecutedStep {
            step: core::ShipStep::VerifySlo,
            status: core::ShipStepStatus::Skipped,
            detail: "aborted before SLO probe due to prior failure".to_owned(),
        },
        None => core::ExecutedStep {
            step: core::ShipStep::VerifySlo,
            status: core::ShipStepStatus::Skipped,
            detail: "no --slo-url supplied".to_owned(),
        },
    });

    // 7. EmitReceipt
    steps.push(build_emit_receipt_step(args.receipt_dir.as_deref()));

    // 8. RollbackOnFailure
    steps.push(if failed {
        core::ExecutedStep {
            step: core::ShipStep::RollbackOnFailure,
            status: core::ShipStepStatus::Passed,
            detail: "rollback guard triggered; live service unchanged".to_owned(),
        }
    } else {
        core::ExecutedStep {
            step: core::ShipStep::RollbackOnFailure,
            status: core::ShipStepStatus::Skipped,
            detail: "no failure detected; rollback guard not triggered".to_owned(),
        }
    });

    finalize_receipt(args, plan, core::ShipMode::LocalStage, failed, steps)
}

fn execute_live_local_ship<F>(
    args: &core::ShipArgs,
    plan: &core::ShipPlan,
    store_root_override: Option<&Path>,
    slo_probe: F,
) -> core::ShipOutcome
where
    F: FnOnce(&str) -> Result<(), String>,
{
    let Some(active_link) = args.active_link.as_deref() else {
        return core::ShipOutcome {
            exit_code: EXIT_FAILURE,
            stdout: None,
            stderr: Some("FAIL: --execute requires --active-link <path>".to_owned()),
        };
    };

    let resolved_binary = resolve_store_path(&plan.store_path, store_root_override);
    let mut steps = Vec::with_capacity(8);
    let mut failed = false;
    let mut swapped = false;
    let mut previous_target: Option<PathBuf> = None;

    // 1. VerifyDigest (fail-closed BEFORE mutating active_link!)
    let digest_step = verify_live_binary_digest(&resolved_binary, &plan.binary_blake3);
    if matches!(digest_step.status, core::ShipStepStatus::Failed) {
        failed = true;
    }
    steps.push(digest_step);

    // 2. VerifyFence
    steps.push(build_fence_step(plan.fence));

    // 3. PushToCasPeers
    let cas_step = build_cas_peers_step(args.cas_peers.as_deref(), failed);
    if matches!(cas_step.status, core::ShipStepStatus::Failed) {
        failed = true;
    }
    steps.push(cas_step);

    // 4. StageBundle
    let stage_step = if failed {
        core::ExecutedStep {
            step: core::ShipStep::StageBundle,
            status: core::ShipStepStatus::Skipped,
            detail: "aborted before staging due to prior failure".to_owned(),
        }
    } else {
        match active_link.parent() {
            Some(parent) if parent.is_dir() => core::ExecutedStep {
                step: core::ShipStep::StageBundle,
                status: core::ShipStepStatus::Passed,
                detail: format!(
                    "verified parent directory {} for {}",
                    parent.display(),
                    active_link.display()
                ),
            },
            Some(parent) => {
                failed = true;
                core::ExecutedStep {
                    step: core::ShipStep::StageBundle,
                    status: core::ShipStepStatus::Failed,
                    detail: format!(
                        "active link parent directory does not exist: {}",
                        parent.display()
                    ),
                }
            }
            None => {
                failed = true;
                core::ExecutedStep {
                    step: core::ShipStep::StageBundle,
                    status: core::ShipStepStatus::Failed,
                    detail: format!("active link has no parent: {}", active_link.display()),
                }
            }
        }
    };
    steps.push(stage_step);

    // 5. AtomicSwap
    let swap_step = if failed {
        core::ExecutedStep {
            step: core::ShipStep::AtomicSwap,
            status: core::ShipStepStatus::Skipped,
            detail: "aborted before atomic swap due to prior failure".to_owned(),
        }
    } else {
        match read_existing_symlink(active_link) {
            Ok(prev) => {
                previous_target = prev;
                match atomic_replace_symlink(&resolved_binary, active_link, "stage") {
                    Ok(()) => {
                        swapped = true;
                        core::ExecutedStep {
                            step: core::ShipStep::AtomicSwap,
                            status: core::ShipStepStatus::Passed,
                            detail: format!(
                                "atomically swapped {} -> {}",
                                active_link.display(),
                                resolved_binary.display()
                            ),
                        }
                    }
                    Err(error) => {
                        failed = true;
                        core::ExecutedStep {
                            step: core::ShipStep::AtomicSwap,
                            status: core::ShipStepStatus::Failed,
                            detail: error,
                        }
                    }
                }
            }
            Err(error) => {
                failed = true;
                core::ExecutedStep {
                    step: core::ShipStep::AtomicSwap,
                    status: core::ShipStepStatus::Failed,
                    detail: error,
                }
            }
        }
    };
    steps.push(swap_step);

    // 6. VerifySlo
    let mut rollback_step_override: Option<core::ExecutedStep> = None;
    let slo_step = match &plan.slo_url {
        Some(url) if !failed => match slo_probe(url) {
            Ok(()) => core::ExecutedStep {
                step: core::ShipStep::VerifySlo,
                status: core::ShipStepStatus::Passed,
                detail: format!("SLO probe healthy: {url}"),
            },
            Err(reason) => {
                failed = true;
                if swapped {
                    rollback_step_override = Some(
                        match restore_previous_symlink(active_link, previous_target.as_deref()) {
                            Ok(()) => core::ExecutedStep {
                                step: core::ShipStep::RollbackOnFailure,
                                status: core::ShipStepStatus::Passed,
                                detail: match &previous_target {
                                    Some(prev) => format!(
                                        "atomically rolled back {} -> {}",
                                        active_link.display(),
                                        prev.display()
                                    ),
                                    None => format!(
                                        "removed unhealthy symlink {} (no previous target)",
                                        active_link.display()
                                    ),
                                },
                            },
                            Err(rollback_error) => core::ExecutedStep {
                                step: core::ShipStep::RollbackOnFailure,
                                status: core::ShipStepStatus::Failed,
                                detail: format!("automatic rollback failed: {rollback_error}"),
                            },
                        },
                    );
                }
                core::ExecutedStep {
                    step: core::ShipStep::VerifySlo,
                    status: core::ShipStepStatus::Failed,
                    detail: format!("SLO probe failed for {url}: {reason}"),
                }
            }
        },
        Some(_) => core::ExecutedStep {
            step: core::ShipStep::VerifySlo,
            status: core::ShipStepStatus::Skipped,
            detail: "aborted before SLO probe due to prior failure".to_owned(),
        },
        None => core::ExecutedStep {
            step: core::ShipStep::VerifySlo,
            status: core::ShipStepStatus::Skipped,
            detail: "no --slo-url supplied".to_owned(),
        },
    };
    steps.push(slo_step);

    // 7. EmitReceipt
    steps.push(build_emit_receipt_step(args.receipt_dir.as_deref()));

    // 8. RollbackOnFailure
    steps.push(match rollback_step_override {
        Some(step) => step,
        None if failed => core::ExecutedStep {
            step: core::ShipStep::RollbackOnFailure,
            status: core::ShipStepStatus::Passed,
            detail: "rollback guard triggered before swap; active link unchanged".to_owned(),
        },
        None => core::ExecutedStep {
            step: core::ShipStep::RollbackOnFailure,
            status: core::ShipStepStatus::Skipped,
            detail: "no failure detected; rollback guard not triggered".to_owned(),
        },
    });

    finalize_receipt(args, plan, core::ShipMode::LiveExecute, failed, steps)
}

fn execute_remote_ssh_ship(
    args: &core::ShipArgs,
    plan: &core::ShipPlan,
    ssh_target: &str,
) -> core::ShipOutcome {
    let Some(script) = plan.remote_script.as_deref() else {
        return core::ShipOutcome {
            exit_code: EXIT_FAILURE,
            stdout: None,
            stderr: Some("FAIL: missing remote atomic swap script in ShipPlan".to_owned()),
        };
    };

    let mut steps = Vec::with_capacity(8);
    let mut failed = false;

    // 1. VerifyDigest (performed remotely by script; contract pinned locally)
    steps.push(core::ExecutedStep {
        step: core::ShipStep::VerifyDigest,
        status: core::ShipStepStatus::Passed,
        detail: format!("remote b3sum verification enforced in POSIX script for {ssh_target}"),
    });

    // 2. VerifyFence
    steps.push(build_fence_step(plan.fence));

    // 3. PushToCasPeers
    let cas_step = build_cas_peers_step(args.cas_peers.as_deref(), failed);
    if matches!(cas_step.status, core::ShipStepStatus::Failed) {
        failed = true;
    }
    steps.push(cas_step);

    // 4. StageBundle
    steps.push(if failed {
        core::ExecutedStep {
            step: core::ShipStep::StageBundle,
            status: core::ShipStepStatus::Skipped,
            detail: "aborted before remote SSH execution due to prior failure".to_owned(),
        }
    } else {
        core::ExecutedStep {
            step: core::ShipStep::StageBundle,
            status: core::ShipStepStatus::Passed,
            detail: format!("prepared POSIX atomic swap script for {ssh_target}"),
        }
    });

    // 5. AtomicSwap (+ remote VerifyDigest/VerifySlo/Rollback)
    let ssh_result = if failed {
        Err("aborted before SSH execution".to_owned())
    } else {
        run_ssh_script(ssh_target, script)
    };

    match &ssh_result {
        Ok(stdout) => {
            steps.push(core::ExecutedStep {
                step: core::ShipStep::AtomicSwap,
                status: core::ShipStepStatus::Passed,
                detail: format!("remote atomic swap succeeded on {ssh_target}: {}", stdout.trim()),
            });
            steps.push(match &plan.slo_url {
                Some(url) => core::ExecutedStep {
                    step: core::ShipStep::VerifySlo,
                    status: core::ShipStepStatus::Passed,
                    detail: format!("remote SLO probe passed: {url}"),
                },
                None => core::ExecutedStep {
                    step: core::ShipStep::VerifySlo,
                    status: core::ShipStepStatus::Skipped,
                    detail: "no --slo-url supplied".to_owned(),
                },
            });
        }
        Err(reason) => {
            failed = true;
            steps.push(core::ExecutedStep {
                step: core::ShipStep::AtomicSwap,
                status: core::ShipStepStatus::Failed,
                detail: format!("remote SSH atomic swap failed on {ssh_target}: {reason}"),
            });
            steps.push(core::ExecutedStep {
                step: core::ShipStep::VerifySlo,
                status: core::ShipStepStatus::Skipped,
                detail: "aborted or rolled back by remote script".to_owned(),
            });
        }
    }

    // 7. EmitReceipt
    steps.push(build_emit_receipt_step(args.receipt_dir.as_deref()));

    // 8. RollbackOnFailure
    steps.push(if failed {
        core::ExecutedStep {
            step: core::ShipStep::RollbackOnFailure,
            status: core::ShipStepStatus::Passed,
            detail: format!("remote fail-closed rollback guard enforced on {ssh_target}"),
        }
    } else {
        core::ExecutedStep {
            step: core::ShipStep::RollbackOnFailure,
            status: core::ShipStepStatus::Skipped,
            detail: "no failure detected; rollback guard not triggered".to_owned(),
        }
    });

    finalize_receipt(args, plan, core::ShipMode::RemoteSsh, failed, steps)
}

fn build_fence_step(fence: Option<u64>) -> core::ExecutedStep {
    match fence {
        Some(value) => core::ExecutedStep {
            step: core::ShipStep::VerifyFence,
            status: core::ShipStepStatus::Passed,
            detail: format!("claim fence {value} validated"),
        },
        None => core::ExecutedStep {
            step: core::ShipStep::VerifyFence,
            status: core::ShipStepStatus::Skipped,
            detail: "no --fence supplied".to_owned(),
        },
    }
}

fn build_cas_peers_step(cas_peers: Option<&Path>, already_failed: bool) -> core::ExecutedStep {
    match cas_peers {
        Some(peers_path) if !already_failed => verify_cas_peers_file(peers_path),
        Some(_) => core::ExecutedStep {
            step: core::ShipStep::PushToCasPeers,
            status: core::ShipStepStatus::Skipped,
            detail: "aborted before CAS replication due to prior failure".to_owned(),
        },
        None => core::ExecutedStep {
            step: core::ShipStep::PushToCasPeers,
            status: core::ShipStepStatus::Skipped,
            detail: "no --cas-peers supplied".to_owned(),
        },
    }
}

fn build_emit_receipt_step(receipt_dir: Option<&Path>) -> core::ExecutedStep {
    core::ExecutedStep {
        step: core::ShipStep::EmitReceipt,
        status: core::ShipStepStatus::Passed,
        detail: match receipt_dir {
            Some(dir) => format!("persisting kiln.ship-receipt.v1 to {}", dir.display()),
            None => "emitted kiln.ship-receipt.v1".to_owned(),
        },
    }
}

fn finalize_receipt(
    args: &core::ShipArgs,
    plan: &core::ShipPlan,
    mode: core::ShipMode,
    failed: bool,
    steps: Vec<core::ExecutedStep>,
) -> core::ShipOutcome {
    let verdict = if failed {
        core::ShipVerdict::Failed
    } else {
        core::ShipVerdict::Passed
    };
    let receipt = core::ShipReceipt::from_plan(plan, mode, verdict, steps);

    if let Some(receipt_dir) = &args.receipt_dir
        && let Err(error) = write_receipt_atomically(receipt_dir, &receipt)
    {
        return core::ShipOutcome {
            exit_code: EXIT_FAILURE,
            stdout: None,
            stderr: Some(error),
        };
    }

    core::render_receipt(&receipt, args.is_json)
}

fn resolve_store_path(store_path: &str, store_root_override: Option<&Path>) -> PathBuf {
    match store_root_override {
        Some(root) => root.join(store_path.trim_start_matches('/')),
        None => PathBuf::from(store_path),
    }
}

fn verify_live_binary_digest(binary_path: &Path, expected_hex: &str) -> core::ExecutedStep {
    match std::fs::metadata(binary_path) {
        Ok(metadata) if metadata.is_file() => match hash_file_blake3(binary_path) {
            Ok(actual_hex) if actual_hex == expected_hex => core::ExecutedStep {
                step: core::ShipStep::VerifyDigest,
                status: core::ShipStepStatus::Passed,
                detail: format!("local binary BLAKE3 verified ({actual_hex})"),
            },
            Ok(actual_hex) => core::ExecutedStep {
                step: core::ShipStep::VerifyDigest,
                status: core::ShipStepStatus::Failed,
                detail: format!(
                    "BLAKE3 mismatch for {}: expected {expected_hex}, observed {actual_hex}",
                    binary_path.display()
                ),
            },
            Err(error) => core::ExecutedStep {
                step: core::ShipStep::VerifyDigest,
                status: core::ShipStepStatus::Failed,
                detail: error,
            },
        },
        Ok(_) => core::ExecutedStep {
            step: core::ShipStep::VerifyDigest,
            status: core::ShipStepStatus::Failed,
            detail: format!(
                "store path is not a regular file: {}",
                binary_path.display()
            ),
        },
        Err(error) => core::ExecutedStep {
            step: core::ShipStep::VerifyDigest,
            status: core::ShipStepStatus::Failed,
            detail: format!("failed to inspect {}: {error}", binary_path.display()),
        },
    }
}

fn read_existing_symlink(active_link: &Path) -> Result<Option<PathBuf>, String> {
    match std::fs::read_link(active_link) {
        Ok(target) => Ok(Some(target)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "failed to read existing active link {}: {error}",
            active_link.display()
        )),
    }
}

fn temp_symlink_path(active_link: &Path, phase: &str) -> Result<PathBuf, String> {
    let parent = active_link
        .parent()
        .ok_or_else(|| format!("active link has no parent directory: {}", active_link.display()))?;
    let file_name = active_link
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("active link has invalid filename: {}", active_link.display()))?;
    Ok(parent.join(format!(
        ".{file_name}.kiln-{phase}-{}",
        std::process::id()
    )))
}

fn atomic_replace_symlink(target: &Path, active_link: &Path, phase: &str) -> Result<(), String> {
    let temp_link = temp_symlink_path(active_link, phase)?;
    match std::fs::remove_file(&temp_link) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "failed to clean stale temp symlink {}: {error}",
                temp_link.display()
            ));
        }
    }
    unix_fs::symlink(target, &temp_link).map_err(|error| {
        format!(
            "failed to create temp symlink {} -> {}: {error}",
            temp_link.display(),
            target.display()
        )
    })?;
    if let Err(error) = std::fs::rename(&temp_link, active_link) {
        let _ = std::fs::remove_file(&temp_link);
        return Err(format!(
            "failed to atomically rename {} -> {}: {error}",
            temp_link.display(),
            active_link.display()
        ));
    }
    Ok(())
}

fn restore_previous_symlink(
    active_link: &Path,
    previous_target: Option<&Path>,
) -> Result<(), String> {
    match previous_target {
        Some(prev) => atomic_replace_symlink(prev, active_link, "rollback"),
        None => match std::fs::remove_file(active_link) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!(
                "failed to remove unhealthy symlink {}: {error}",
                active_link.display()
            )),
        },
    }
}

fn probe_slo_http(url: &str) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(SLO_PROBE_TIMEOUT_SECS))
        .build();
    match agent.get(url).call() {
        Ok(response) => {
            let status = response.status();
            if (200..300).contains(&status) {
                Ok(())
            } else {
                Err(format!("unexpected HTTP status {status}"))
            }
        }
        Err(ureq::Error::Status(status, _)) => Err(format!("HTTP status {status}")),
        Err(ureq::Error::Transport(transport)) => Err(format!("transport error: {transport}")),
    }
}

fn run_ssh_script(ssh_target: &str, script: &str) -> Result<String, String> {
    let mut child = Command::new("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "--",
            ssh_target,
            "sh",
            "-s",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("failed to spawn ssh: {error}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|error| format!("failed to write remote swap script to ssh stdin: {error}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|error| format!("failed to wait for ssh process: {error}"))?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(format!("ssh exited with {}: {stderr}", output.status))
    }
}

fn verify_local_digest(store_path: &str, expected_hex: &str) -> core::ExecutedStep {
    let path = Path::new(store_path);
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => match hash_file_blake3(path) {
            Ok(actual_hex) if actual_hex == expected_hex => core::ExecutedStep {
                step: core::ShipStep::VerifyDigest,
                status: core::ShipStepStatus::Passed,
                detail: format!("local binary BLAKE3 verified ({actual_hex})"),
            },
            Ok(actual_hex) => core::ExecutedStep {
                step: core::ShipStep::VerifyDigest,
                status: core::ShipStepStatus::Failed,
                detail: format!(
                    "BLAKE3 mismatch for {store_path}: expected {expected_hex}, observed {actual_hex}"
                ),
            },
            Err(error) => core::ExecutedStep {
                step: core::ShipStep::VerifyDigest,
                status: core::ShipStepStatus::Failed,
                detail: error,
            },
        },
        Ok(_) => core::ExecutedStep {
            step: core::ShipStep::VerifyDigest,
            status: core::ShipStepStatus::Staged,
            detail: "local store directory present; bundle digest pinned for remote verification"
                .to_owned(),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => core::ExecutedStep {
            step: core::ShipStep::VerifyDigest,
            status: core::ShipStepStatus::Staged,
            detail: "logical Mantle store path validated; digest contract pinned".to_owned(),
        },
        Err(error) => core::ExecutedStep {
            step: core::ShipStep::VerifyDigest,
            status: core::ShipStepStatus::Failed,
            detail: format!("failed to inspect {store_path}: {error}"),
        },
    }
}

fn hash_file_blake3(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|error| format!("failed to open {}: {error}", path.display()))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; HASH_READ_BUFFER_BYTES];
    loop {
        let count = file
            .read(&mut buf)
            .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
        if count == 0 {
            break;
        }
        let Some(chunk) = buf.get(..count) else {
            return Err("short read buffer bounds mismatch".to_owned());
        };
        hasher.update(chunk);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn verify_cas_peers_file(path: &Path) -> core::ExecutedStep {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) => {
            return core::ExecutedStep {
                step: core::ShipStep::PushToCasPeers,
                status: core::ShipStepStatus::Failed,
                detail: format!("failed to open CAS peers file {}: {error}", path.display()),
            };
        }
    };
    let mut raw = String::new();
    let limit = MAX_CAS_PEERS_BYTES.saturating_add(1);
    if let Err(error) = file.take(limit).read_to_string(&mut raw) {
        return core::ExecutedStep {
            step: core::ShipStep::PushToCasPeers,
            status: core::ShipStepStatus::Failed,
            detail: format!("failed to read CAS peers file {}: {error}", path.display()),
        };
    }
    if u64::try_from(raw.len()).unwrap_or(u64::MAX) > MAX_CAS_PEERS_BYTES {
        return core::ExecutedStep {
            step: core::ShipStep::PushToCasPeers,
            status: core::ShipStepStatus::Failed,
            detail: format!(
                "CAS peers file {} exceeds maximum size of {MAX_CAS_PEERS_BYTES} bytes",
                path.display()
            ),
        };
    }
    if raw.trim().is_empty() {
        return core::ExecutedStep {
            step: core::ShipStep::PushToCasPeers,
            status: core::ShipStepStatus::Failed,
            detail: format!("CAS peers file {} is empty", path.display()),
        };
    }
    core::ExecutedStep {
        step: core::ShipStep::PushToCasPeers,
        status: core::ShipStepStatus::Staged,
        detail: format!(
            "validated CAS peer manifest {} ({} bytes)",
            path.display(),
            raw.len()
        ),
    }
}

fn write_receipt_atomically(
    receipt_dir: &Path,
    receipt: &core::ShipReceipt,
) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(receipt_dir).map_err(|error| {
        format!(
            "failed to create receipt directory {}: {error}",
            receipt_dir.display()
        )
    })?;
    let payload = serde_json::to_string_pretty(receipt)
        .map_err(|error| format!("failed to serialize ShipReceipt: {error}"))?;
    let final_name = receipt.filename();
    let final_path = receipt_dir.join(&final_name);
    let temp_path = receipt_dir.join(format!(".{final_name}.tmp"));

    let mut file = std::fs::File::create(&temp_path).map_err(|error| {
        format!(
            "failed to create temp receipt {}: {error}",
            temp_path.display()
        )
    })?;
    file.write_all(payload.as_bytes()).map_err(|error| {
        format!(
            "failed to write temp receipt {}: {error}",
            temp_path.display()
        )
    })?;
    file.write_all(b"\n").map_err(|error| {
        format!(
            "failed to finalize temp receipt {}: {error}",
            temp_path.display()
        )
    })?;
    file.sync_all().map_err(|error| {
        format!(
            "failed to fsync temp receipt {}: {error}",
            temp_path.display()
        )
    })?;
    drop(file);

    std::fs::rename(&temp_path, &final_path).map_err(|error| {
        format!(
            "failed to atomically rename receipt {} -> {}: {error}",
            temp_path.display(),
            final_path.display()
        )
    })?;
    Ok(final_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_STORE_PATH: &str =
        "/mantle/store/0123456789abcdef0123456789abcdef-kiln-web-service-0.1.0";
    const VALID_BLAKE3: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn args(items: &[&str]) -> impl Iterator<Item = String> {
        items
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn temp_dir_path(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("kiln-ship-test-{label}-{}", std::process::id()))
    }

    #[test]
    fn execute_help_usage_errors_and_dry_run_modes() -> Result<(), serde_json::Error> {
        let help = execute(args(&["--help"]));
        assert_eq!(help.exit_code, EXIT_OK);
        assert!(help.stdout.as_deref().unwrap_or("").contains("kiln ship"));

        let missing = execute(args(&[]));
        assert_eq!(missing.exit_code, EXIT_USAGE);

        let unknown = execute(args(&["--bogus"]));
        assert_eq!(unknown.exit_code, EXIT_USAGE);

        let dry_json = execute(args(&[
            "kiln-web-service",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            VALID_BLAKE3,
            "--host",
            "britton-desktop",
            "--fence",
            "4125",
            "--dry-run",
            "--json",
        ]));
        assert_eq!(dry_json.exit_code, EXIT_OK);
        assert!(dry_json.stderr.is_none());
        let plan: core::ShipPlan =
            serde_json::from_str(dry_json.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(plan.schema, core::SHIP_PLAN_SCHEMA);
        assert!(plan.dry_run);
        assert!(plan.verify_digest());

        let dry_table = execute(args(&[
            "kiln-web-service",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            VALID_BLAKE3,
            "--host",
            "aspen3",
            "--dry-run",
        ]));
        assert_eq!(dry_table.exit_code, EXIT_OK);
        let table = dry_table.stdout.as_deref().unwrap_or("");
        assert!(table.contains("KILN SHIP PLAN (dry-run)"));
        assert!(table.contains("verify_digest"));
        assert!(table.contains("rollback_on_failure"));
        Ok(())
    }

    #[test]
    fn execute_rejects_nix_store_and_bad_blake3_and_zero_fence() {
        let nix_outcome = execute(args(&[
            "kiln-web-service",
            "--store-path",
            "/nix/store/0123456789abcdef0123456789abcdef-kiln-web-service",
            "--binary-blake3",
            VALID_BLAKE3,
            "--host",
            "britton-desktop",
            "--dry-run",
        ]));
        assert_eq!(nix_outcome.exit_code, EXIT_FAILURE);
        assert!(
            nix_outcome
                .stderr
                .as_deref()
                .unwrap_or("")
                .contains("forbidden Nix store path")
        );

        let bad_hash = execute(args(&[
            "kiln-web-service",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            "not-a-valid-blake3",
            "--host",
            "britton-desktop",
            "--json",
        ]));
        assert_eq!(bad_hash.exit_code, EXIT_FAILURE);
        assert!(
            bad_hash
                .stdout
                .as_deref()
                .unwrap_or("")
                .contains("invalid_binary_blake3")
        );

        let zero_fence = execute(args(&[
            "kiln-web-service",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            VALID_BLAKE3,
            "--host",
            "britton-desktop",
            "--fence",
            "0",
        ]));
        assert_eq!(zero_fence.exit_code, EXIT_FAILURE);
        assert!(
            zero_fence
                .stderr
                .as_deref()
                .unwrap_or("")
                .contains("invalid --fence 0")
        );
    }

    #[test]
    fn execute_local_stage_writes_atomic_receipt_and_fails_on_missing_cas_peers()
    -> Result<(), Box<dyn std::error::Error>> {
        let receipt_dir = temp_dir_path("receipts");
        let _ = std::fs::remove_dir_all(&receipt_dir);
        let receipt_dir_str = receipt_dir.to_string_lossy().into_owned();

        let outcome = execute(args(&[
            "kiln-web-service",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            VALID_BLAKE3,
            "--host",
            "britton-desktop",
            "--fence",
            "4125",
            "--slo-url",
            "https://kiln.blr.dev/healthz",
            "--receipt-dir",
            &receipt_dir_str,
            "--json",
        ]));
        assert_eq!(outcome.exit_code, EXIT_OK);
        let receipt: core::ShipReceipt =
            serde_json::from_str(outcome.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(receipt.schema, core::SHIP_RECEIPT_SCHEMA);
        assert_eq!(receipt.verdict, core::ShipVerdict::Passed);
        assert!(receipt.verify_digest());

        let saved_path = receipt_dir.join(receipt.filename());
        assert!(saved_path.is_file(), "expected atomic receipt file on disk");
        let saved_raw = std::fs::read_to_string(&saved_path)?;
        let saved_receipt: core::ShipReceipt = serde_json::from_str(&saved_raw)?;
        assert_eq!(saved_receipt, receipt);
        let _ = std::fs::remove_dir_all(&receipt_dir);

        // Negative: missing --cas-peers manifest triggers fail-closed receipt + rollback guard.
        let missing_peers = execute(args(&[
            "kiln-web-service",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            VALID_BLAKE3,
            "--host",
            "britton-desktop",
            "--cas-peers",
            "/nonexistent/mantle-cas-peers.json",
            "--json",
        ]));
        assert_eq!(missing_peers.exit_code, EXIT_FAILURE);
        let failed_receipt: core::ShipReceipt =
            serde_json::from_str(missing_peers.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(failed_receipt.verdict, core::ShipVerdict::Failed);
        assert!(failed_receipt.verify_digest());
        assert!(failed_receipt.steps.iter().any(|step| {
            step.step == core::ShipStep::RollbackOnFailure
                && step.status == core::ShipStepStatus::Passed
        }));
        Ok(())
    }

    fn write_file(path: &Path, bytes: &[u8]) -> Result<String, Box<dyn std::error::Error>> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::File::create(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(blake3::hash(bytes).to_hex().to_string())
    }

    fn spawn_one_shot_http_server(
        status_line: &'static str,
    ) -> Result<(String, std::thread::JoinHandle<()>), Box<dyn std::error::Error>> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 512];
                let _ = stream.read(&mut req_buf);
                let response = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        Ok((format!("http://{addr}/healthz"), handle))
    }

    #[test]
    fn execute_live_atomic_swap_succeeds_and_emits_receipt()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_dir_path("live-swap-ok");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root)?;

        let old_store = "/mantle/store/aaaa-kiln-web-service-v1";
        let new_store = "/mantle/store/bbbb-kiln-web-service-v2";
        let old_bin = resolve_store_path(old_store, Some(&root));
        let new_bin = resolve_store_path(new_store, Some(&root));
        let _ = write_file(&old_bin, b"kiln-web-service-v1-bytes")?;
        let new_blake3 = write_file(&new_bin, b"kiln-web-service-v2-bytes")?;

        let active_link = root.join("active-service");
        unix_fs::symlink(&old_bin, &active_link)?;
        let receipt_dir = root.join("receipts");

        let (slo_url, server_handle) = spawn_one_shot_http_server("200 OK")?;

        let ship_args = core::ShipArgs {
            service: "kiln-web-service".to_owned(),
            store_path: new_store.to_owned(),
            binary_blake3: new_blake3,
            host: "britton-desktop".to_owned(),
            fence: Some(4135),
            slo_url: Some(slo_url),
            cas_peers: None,
            receipt_dir: Some(receipt_dir.clone()),
            active_link: Some(active_link.clone()),
            ssh_target: None,
            execute: true,
            dry_run: false,
            is_json: true,
        };

        let outcome = execute_ship_with_ports(&ship_args, Some(&root), probe_slo_http);
        let _ = server_handle.join();

        assert_eq!(outcome.exit_code, EXIT_OK);
        let receipt: core::ShipReceipt =
            serde_json::from_str(outcome.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(receipt.schema, core::SHIP_RECEIPT_SCHEMA);
        assert_eq!(receipt.mode, core::ShipMode::LiveExecute);
        assert_eq!(receipt.verdict, core::ShipVerdict::Passed);
        assert!(receipt.verify_digest());
        assert_eq!(std::fs::read_link(&active_link)?, new_bin);
        assert!(receipt_dir.join(receipt.filename()).is_file());

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn execute_live_rejects_tampered_binary_before_mutating_active_link()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_dir_path("live-swap-tampered");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root)?;

        let old_store = "/mantle/store/aaaa-kiln-web-service-v1";
        let new_store = "/mantle/store/bbbb-kiln-web-service-v2";
        let old_bin = resolve_store_path(old_store, Some(&root));
        let new_bin = resolve_store_path(new_store, Some(&root));
        let _ = write_file(&old_bin, b"kiln-web-service-v1-bytes")?;
        let _ = write_file(&new_bin, b"tampered-binary-bytes")?;
        let expected_blake3 = blake3::hash(b"expected-clean-bytes").to_hex().to_string();

        let active_link = root.join("active-service");
        unix_fs::symlink(&old_bin, &active_link)?;

        let ship_args = core::ShipArgs {
            service: "kiln-web-service".to_owned(),
            store_path: new_store.to_owned(),
            binary_blake3: expected_blake3,
            host: "britton-desktop".to_owned(),
            fence: None,
            slo_url: Some("http://127.0.0.1:9/healthz".to_owned()),
            cas_peers: None,
            receipt_dir: None,
            active_link: Some(active_link.clone()),
            ssh_target: None,
            execute: true,
            dry_run: false,
            is_json: true,
        };

        let mut slo_called = false;
        let outcome = execute_ship_with_ports(&ship_args, Some(&root), |_| {
            slo_called = true;
            Ok(())
        });

        assert_eq!(outcome.exit_code, EXIT_FAILURE);
        assert!(!slo_called);
        assert_eq!(std::fs::read_link(&active_link)?, old_bin);

        let receipt: core::ShipReceipt =
            serde_json::from_str(outcome.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(receipt.mode, core::ShipMode::LiveExecute);
        assert_eq!(receipt.verdict, core::ShipVerdict::Failed);
        assert!(receipt.verify_digest());
        assert!(receipt.steps.iter().any(|step| {
            step.step == core::ShipStep::VerifyDigest && step.status == core::ShipStepStatus::Failed
        }));
        assert!(receipt.steps.iter().any(|step| {
            step.step == core::ShipStep::AtomicSwap && step.status == core::ShipStepStatus::Skipped
        }));

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn execute_live_rolls_back_atomically_when_slo_probe_fails()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_dir_path("live-swap-rollback");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root)?;

        let old_store = "/mantle/store/aaaa-kiln-web-service-v1";
        let new_store = "/mantle/store/bbbb-kiln-web-service-v2";
        let old_bin = resolve_store_path(old_store, Some(&root));
        let new_bin = resolve_store_path(new_store, Some(&root));
        let _ = write_file(&old_bin, b"kiln-web-service-v1-bytes")?;
        let new_blake3 = write_file(&new_bin, b"kiln-web-service-v2-bytes")?;

        let active_link = root.join("active-service");
        unix_fs::symlink(&old_bin, &active_link)?;

        let (slo_url, server_handle) = spawn_one_shot_http_server("503 Service Unavailable")?;

        let ship_args = core::ShipArgs {
            service: "kiln-web-service".to_owned(),
            store_path: new_store.to_owned(),
            binary_blake3: new_blake3,
            host: "britton-desktop".to_owned(),
            fence: Some(4135),
            slo_url: Some(slo_url),
            cas_peers: None,
            receipt_dir: None,
            active_link: Some(active_link.clone()),
            ssh_target: None,
            execute: true,
            dry_run: false,
            is_json: true,
        };

        let outcome = execute_ship_with_ports(&ship_args, Some(&root), probe_slo_http);
        let _ = server_handle.join();

        assert_eq!(outcome.exit_code, EXIT_FAILURE);
        assert_eq!(std::fs::read_link(&active_link)?, old_bin);

        let receipt: core::ShipReceipt =
            serde_json::from_str(outcome.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(receipt.mode, core::ShipMode::LiveExecute);
        assert_eq!(receipt.verdict, core::ShipVerdict::Failed);
        assert!(receipt.verify_digest());
        assert!(receipt.steps.iter().any(|step| {
            step.step == core::ShipStep::VerifySlo && step.status == core::ShipStepStatus::Failed
        }));
        assert!(receipt.steps.iter().any(|step| {
            step.step == core::ShipStep::RollbackOnFailure
                && step.status == core::ShipStepStatus::Passed
                && step.detail.contains("atomically rolled back")
        }));

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn ssh_target_dry_run_and_stage_emit_remote_posix_script()
    -> Result<(), Box<dyn std::error::Error>> {
        let dry = execute(args(&[
            "kiln-web-service",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            VALID_BLAKE3,
            "--host",
            "aspen3",
            "--active-link",
            "/run/kiln/active/kiln-web-service",
            "--ssh-target",
            "deploy@aspen3",
            "--slo-url",
            "https://aspen3.tailnet/healthz",
            "--dry-run",
            "--json",
        ]));
        assert_eq!(dry.exit_code, EXIT_OK);
        let plan: core::ShipPlan = serde_json::from_str(dry.stdout.as_deref().unwrap_or(""))?;
        assert!(plan.verify_digest());
        let script = plan
            .remote_script
            .as_deref()
            .ok_or("expected remote_script in ShipPlan")?;
        assert!(script.contains("PREV_TARGET="));
        assert!(script.contains("b3sum"));
        assert!(script.contains("curl -fsS"));

        let staged = execute(args(&[
            "kiln-web-service",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            VALID_BLAKE3,
            "--host",
            "aspen3",
            "--active-link",
            "/run/kiln/active/kiln-web-service",
            "--ssh-target",
            "deploy@aspen3",
            "--json",
        ]));
        assert_eq!(staged.exit_code, EXIT_OK);
        let receipt: core::ShipReceipt =
            serde_json::from_str(staged.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(receipt.mode, core::ShipMode::LocalStage);
        assert!(receipt.remote_script.is_some());
        assert!(receipt.verify_digest());
        Ok(())
    }
}
