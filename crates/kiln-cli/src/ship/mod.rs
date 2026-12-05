//! Imperative shell for `kiln ship`.
//!
//! Handles bounded filesystem verification (optional local binary BLAKE3 check,
//! optional `--cas-peers` manifest read, atomic `--receipt-dir` persistence) and
//! delegates all parsing, validation, planning, receipt hashing, and rendering
//! to [`core`].

pub(crate) mod core;

use std::io::{Read, Write};
use std::path::Path;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

/// Maximum accepted byte size for a `--cas-peers` manifest file.
const MAX_CAS_PEERS_BYTES: u64 = 1024 * 1024;

/// Streaming buffer size when computing a local file BLAKE3 digest.
const HASH_READ_BUFFER_BYTES: usize = 64 * 1024;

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
    let plan = match core::build_plan(args) {
        Ok(plan) => plan,
        Err(error) => return core::render_validation_error(&error, args.is_json),
    };

    if args.dry_run {
        return core::render_plan(&plan, args.is_json);
    }

    let mut steps = Vec::with_capacity(8);
    let mut failed = false;

    // 1. VerifyDigest
    let digest_step = verify_local_digest(&plan.store_path, &plan.binary_blake3);
    if matches!(digest_step.status, core::ShipStepStatus::Failed) {
        failed = true;
    }
    steps.push(digest_step);

    // 2. VerifyFence
    let fence_step = match plan.fence {
        Some(fence) => core::ExecutedStep {
            step: core::ShipStep::VerifyFence,
            status: core::ShipStepStatus::Passed,
            detail: format!("claim fence {fence} validated"),
        },
        None => core::ExecutedStep {
            step: core::ShipStep::VerifyFence,
            status: core::ShipStepStatus::Skipped,
            detail: "no --fence supplied".to_owned(),
        },
    };
    steps.push(fence_step);

    // 3. PushToCasPeers
    let cas_step = match &args.cas_peers {
        Some(peers_path) if !failed => {
            let step = verify_cas_peers_file(peers_path);
            if matches!(step.status, core::ShipStepStatus::Failed) {
                failed = true;
            }
            step
        }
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
    };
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
    steps.push(core::ExecutedStep {
        step: core::ShipStep::EmitReceipt,
        status: core::ShipStepStatus::Passed,
        detail: match &args.receipt_dir {
            Some(dir) => format!("persisting kiln.ship-receipt.v1 to {}", dir.display()),
            None => "emitted kiln.ship-receipt.v1".to_owned(),
        },
    });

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

    let verdict = if failed {
        core::ShipVerdict::Failed
    } else {
        core::ShipVerdict::Passed
    };
    let receipt = core::ShipReceipt::from_plan(&plan, core::ShipMode::LocalStage, verdict, steps);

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
}
