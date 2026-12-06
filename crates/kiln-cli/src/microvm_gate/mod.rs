//! Imperative shell for `kiln microvm-gate`.
//!
//! Reads optional `--audit-json`, `--onixos-worker-spec`, `--serial-log`, and
//! `--boot-audit` files with bounded size limits and delegates all validation,
//! planning, verdict evaluation, and rendering to [`core`] and [`onixos`].

pub(crate) mod core;
pub(crate) mod onixos;

use std::io::Read;
use std::path::Path;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

/// Maximum accepted byte size for an `--audit-json` file.
const MAX_AUDIT_JSON_BYTES: u64 = 4 * 1024 * 1024;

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

pub(crate) fn execute(arguments: impl Iterator<Item = String>) -> core::GateOutcome {
    let action = match core::parse_args(arguments) {
        Ok(action) => action,
        Err(core::ParseError::Usage(message)) => {
            return core::GateOutcome {
                exit_code: EXIT_USAGE,
                stdout: None,
                stderr: Some(message),
            };
        }
    };

    match action {
        core::Action::Help => core::GateOutcome {
            exit_code: EXIT_OK,
            stdout: Some(core::USAGE.to_owned()),
            stderr: None,
        },
        core::Action::Gate(options) => match &options.audit_json {
            None => core::render_plan_only(&options),
            Some(audit_path) => match read_json_file::<core::SystemdUnitAudit>(
                audit_path,
                "audit JSON",
                MAX_AUDIT_JSON_BYTES,
            ) {
                Ok(audit) => core::render_audit_evaluation(&options, &audit),
                Err(message) => core::GateOutcome {
                    exit_code: EXIT_FAILURE,
                    stdout: None,
                    stderr: Some(message),
                },
            },
        },
        core::Action::OnixosGate(options) => execute_onixos_gate(&options),
    }
}

fn execute_onixos_gate(options: &core::OnixosGateOptions) -> core::GateOutcome {
    let spec = match read_json_file::<onixos::OnixosWorkerVmSpec>(
        &options.spec_path,
        "OnixOS worker spec JSON",
        MAX_AUDIT_JSON_BYTES,
    ) {
        Ok(spec) => spec,
        Err(message) => {
            return core::GateOutcome {
                exit_code: EXIT_FAILURE,
                stdout: None,
                stderr: Some(message),
            };
        }
    };

    match &options.audit_input {
        core::OnixosAuditInput::PlanOnly => onixos::render_plan_only(&spec, options.is_json),
        core::OnixosAuditInput::SerialLog(path) => match read_serial_log(path) {
            Ok(serial_log) => onixos::render_serial_boot(&spec, &serial_log, options.is_json),
            Err(message) => core::GateOutcome {
                exit_code: EXIT_FAILURE,
                stdout: None,
                stderr: Some(message),
            },
        },
        core::OnixosAuditInput::BootAudit(path) => {
            match read_json_file::<onixos::OnixosWorkerBootAudit>(
                path,
                "OnixOS boot audit JSON",
                MAX_AUDIT_JSON_BYTES,
            ) {
                Ok(audit) => onixos::render_boot_audit(&spec, audit, options.is_json),
                Err(message) => core::GateOutcome {
                    exit_code: EXIT_FAILURE,
                    stdout: None,
                    stderr: Some(message),
                },
            }
        }
    }
}

fn read_json_file<T: serde::de::DeserializeOwned>(
    path: &Path,
    label: &str,
    max_bytes: u64,
) -> Result<T, String> {
    let file = std::fs::File::open(path)
        .map_err(|error| format!("failed to open {label} {}: {error}", path.display()))?;
    let mut raw = String::new();
    let limit = max_bytes.saturating_add(1);
    file.take(limit)
        .read_to_string(&mut raw)
        .map_err(|error| format!("failed to read {label} {}: {error}", path.display()))?;
    if u64::try_from(raw.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(format!(
            "{label} {} exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }
    serde_json::from_str(&raw)
        .map_err(|error| format!("failed to parse {label} {}: {error}", path.display()))
}

fn read_serial_log(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path)
        .map_err(|error| format!("failed to open serial log {}: {error}", path.display()))?;
    let mut raw = String::new();
    // Read up to MAX_SERIAL_LOG_BYTES + 1 so the pure extractor classifies oversize logs cleanly.
    let limit = u64::try_from(onixos::MAX_SERIAL_LOG_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    file.take(limit)
        .read_to_string(&mut raw)
        .map_err(|error| format!("failed to read serial log {}: {error}", path.display()))?;
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_CLOSURE: &str =
        "/nix/store/0123456789abcdef0123456789abcdef-nixos-system-aspen3-25.05";

    fn args(items: &[&str]) -> impl Iterator<Item = String> {
        items
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn temp_audit_path(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "kiln-microvm-gate-test-{label}-{}.json",
            std::process::id()
        ))
    }

    #[test]
    fn execute_plan_only_and_help_and_usage_errors() {
        let help = execute(args(&["--help"]));
        assert_eq!(help.exit_code, EXIT_OK);
        assert!(
            help.stdout
                .as_deref()
                .unwrap_or("")
                .contains("kiln microvm-gate")
        );

        let missing = execute(args(&[]));
        assert_eq!(missing.exit_code, EXIT_USAGE);

        let valid = execute(args(&[VALID_CLOSURE, "--host", "aspen3", "--json"]));
        assert_eq!(valid.exit_code, EXIT_OK);
        assert!(
            valid
                .stdout
                .as_deref()
                .unwrap_or("")
                .contains(VALID_CLOSURE)
        );

        let invalid = execute(args(&["/etc/passwd", "--host", "aspen3"]));
        assert_eq!(invalid.exit_code, EXIT_FAILURE);
        assert!(invalid.stderr.as_deref().unwrap_or("").contains("FAIL:"));
    }

    #[test]
    fn execute_reads_and_evaluates_audit_json_files() -> Result<(), Box<dyn std::error::Error>> {
        let pass_path = temp_audit_path("pass");
        let pass_json = serde_json::json!({
            "observed_units": [
                {"name": "mantle-rust-cache.service", "state": "active"},
                {"name": "herdr-kiln.service", "state": "active"}
            ],
            "smoke_exit_code": 0,
            "smoke_detail": "ALL CHECKS PASSED"
        });
        std::fs::write(&pass_path, serde_json::to_string_pretty(&pass_json)?)?;

        let pass_str = pass_path.to_string_lossy().into_owned();
        let outcome = execute(args(&[
            VALID_CLOSURE,
            "--host",
            "aspen3",
            "--audit-json",
            &pass_str,
            "--json",
        ]));
        let _ = std::fs::remove_file(&pass_path);
        assert_eq!(outcome.exit_code, EXIT_OK);
        let report: core::AuditEvaluationReport =
            serde_json::from_str(outcome.stdout.as_deref().unwrap_or(""))?;
        assert!(report.passed);
        assert_eq!(report.verdict, core::BootGateVerdict::Pass);

        let fail_path = temp_audit_path("fail");
        let fail_json = serde_json::json!({
            "observed_units": [
                {"name": "mantle-rust-cache.service", "state": "auto-restart"},
                {"name": "herdr-kiln.service", "state": "active"}
            ],
            "smoke_exit_code": 0
        });
        std::fs::write(&fail_path, serde_json::to_string_pretty(&fail_json)?)?;

        let fail_str = fail_path.to_string_lossy().into_owned();
        let fail_outcome = execute(args(&[
            VALID_CLOSURE,
            "--host",
            "aspen3",
            "--audit-json",
            &fail_str,
        ]));
        let _ = std::fs::remove_file(&fail_path);
        assert_eq!(fail_outcome.exit_code, EXIT_FAILURE);
        assert!(
            fail_outcome
                .stderr
                .as_deref()
                .unwrap_or("")
                .contains("auto-restart")
        );

        let missing_outcome = execute(args(&[
            VALID_CLOSURE,
            "--audit-json",
            "/nonexistent/kiln-microvm-audit.json",
        ]));
        assert_eq!(missing_outcome.exit_code, EXIT_FAILURE);
        assert!(
            missing_outcome
                .stderr
                .as_deref()
                .unwrap_or("")
                .contains("failed to open audit JSON")
        );
        Ok(())
    }

    fn valid_onixos_spec() -> onixos::OnixosWorkerVmSpec {
        onixos::OnixosWorkerVmSpec {
            schema: onixos::ONIXOS_WORKER_VM_SCHEMA.to_owned(),
            hostname: "onixos-worker-01".to_owned(),
            kernel_path: "/var/lib/kiln/onixos/vmlinux".to_owned(),
            initrd_path: "/var/lib/kiln/onixos/initrd.img".to_owned(),
            mantle_store_image: "/var/lib/kiln/onixos/mantle-store.ext4".to_owned(),
            claim_fence_epoch: 4147,
            tailscale_address: "100.101.42.7".to_owned(),
            cas_peers_file: "/etc/kiln/mantle-cas-peers.json".to_owned(),
            nix_required: false,
            vcpus: 4,
            memory_mib: 2048,
        }
    }

    #[test]
    fn execute_onixos_plan_only_and_spec_rejections() -> Result<(), Box<dyn std::error::Error>> {
        let spec_path = temp_audit_path("onixos-plan-spec");
        std::fs::write(
            &spec_path,
            serde_json::to_string_pretty(&valid_onixos_spec())?,
        )?;
        let spec_str = spec_path.to_string_lossy().into_owned();

        let outcome = execute(args(&["--onixos-worker-spec", &spec_str, "--json"]));
        let _ = std::fs::remove_file(&spec_path);
        assert_eq!(outcome.exit_code, EXIT_OK);
        let plan: onixos::OnixosWorkerVmPlan =
            serde_json::from_str(outcome.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(plan.schema, onixos::ONIXOS_WORKER_VM_PLAN_SCHEMA);
        assert!(plan.kernel_cmdline.contains("onixos.nix_free=1"));
        assert_eq!(plan.plan_digest.len(), 64);

        // Reject nix_required: true
        let mut nix_spec = valid_onixos_spec();
        nix_spec.nix_required = true;
        let nix_path = temp_audit_path("onixos-nix-req");
        std::fs::write(&nix_path, serde_json::to_string_pretty(&nix_spec)?)?;
        let nix_str = nix_path.to_string_lossy().into_owned();
        let nix_outcome = execute(args(&["--onixos-worker-spec", &nix_str, "--json"]));
        let _ = std::fs::remove_file(&nix_path);
        assert_eq!(nix_outcome.exit_code, EXIT_FAILURE);
        let nix_err: onixos::SerialBootExecError =
            serde_json::from_str(nix_outcome.stdout.as_deref().unwrap_or(""))?;
        assert!(matches!(
            nix_err,
            onixos::SerialBootExecError::InvalidSpec(_)
        ));

        // Reject /nix/store/ kernel_path
        let mut store_spec = valid_onixos_spec();
        store_spec.kernel_path = "/nix/store/abc-linux/bzImage".to_owned();
        let store_path = temp_audit_path("onixos-nix-store");
        std::fs::write(&store_path, serde_json::to_string_pretty(&store_spec)?)?;
        let store_str = store_path.to_string_lossy().into_owned();
        let store_outcome = execute(args(&["--onixos-worker-spec", &store_str]));
        let _ = std::fs::remove_file(&store_path);
        assert_eq!(store_outcome.exit_code, EXIT_FAILURE);
        assert!(
            store_outcome
                .stderr
                .as_deref()
                .unwrap_or("")
                .contains("/nix/store")
        );

        // Reject non-Tailscale IP
        let mut ip_spec = valid_onixos_spec();
        ip_spec.tailscale_address = "192.168.1.50".to_owned();
        let ip_path = temp_audit_path("onixos-bad-ip");
        std::fs::write(&ip_path, serde_json::to_string_pretty(&ip_spec)?)?;
        let ip_str = ip_path.to_string_lossy().into_owned();
        let ip_outcome = execute(args(&["--onixos-worker-spec", &ip_str]));
        let _ = std::fs::remove_file(&ip_path);
        assert_eq!(ip_outcome.exit_code, EXIT_FAILURE);
        assert!(
            ip_outcome
                .stderr
                .as_deref()
                .unwrap_or("")
                .contains("100.64.0.0/10")
        );
        Ok(())
    }

    #[test]
    fn execute_onixos_serial_log_covers_ready_and_failure_verdicts()
    -> Result<(), Box<dyn std::error::Error>> {
        let spec_path = temp_audit_path("onixos-serial-spec");
        std::fs::write(
            &spec_path,
            serde_json::to_string_pretty(&valid_onixos_spec())?,
        )?;
        let spec_str = spec_path.to_string_lossy().into_owned();

        // Clean serial log -> Ready + boot_proof_digest (exit 0)
        let ok_log_path = temp_audit_path("onixos-serial-ok");
        std::fs::write(
            &ok_log_path,
            format!(
                "[0.10] Linux boot\n[0.45] {}{{\"mantle_store_mounted\":true,\"rust_cache_socket_ready\":true,\"herdr_active\":true,\"branchfs_fuse_ready\":true,\"nix_daemon_absent\":true,\"failed_services\":[]}}\n",
                onixos::SERIAL_AUDIT_MARKER_PREFIX
            ),
        )?;
        let ok_log_str = ok_log_path.to_string_lossy().into_owned();
        let ok_outcome = execute(args(&[
            "--onixos-worker-spec",
            &spec_str,
            "--serial-log",
            &ok_log_str,
            "--json",
        ]));
        let _ = std::fs::remove_file(&ok_log_path);
        assert_eq!(ok_outcome.exit_code, EXIT_OK);
        let report: onixos::OnixosSerialBootReport =
            serde_json::from_str(ok_outcome.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(report.schema, onixos::ONIXOS_SERIAL_BOOT_REPORT_SCHEMA);
        assert_eq!(report.verdict, onixos::OnixosWorkerBootVerdict::Ready);
        assert_eq!(report.plan_digest.len(), 64);
        assert_eq!(report.boot_proof_digest.len(), 64);

        // Contaminated serial log -> NixContaminationDetected (exit 1)
        let nix_log_path = temp_audit_path("onixos-serial-nix");
        std::fs::write(
            &nix_log_path,
            format!(
                "{}{{\"mantle_store_mounted\":true,\"rust_cache_socket_ready\":true,\"herdr_active\":true,\"branchfs_fuse_ready\":true,\"nix_daemon_absent\":false,\"failed_services\":[]}}\n",
                onixos::SERIAL_AUDIT_MARKER_PREFIX
            ),
        )?;
        let nix_log_str = nix_log_path.to_string_lossy().into_owned();
        let nix_outcome = execute(args(&[
            "--onixos-worker-spec",
            &spec_str,
            "--serial-log",
            &nix_log_str,
            "--json",
        ]));
        let _ = std::fs::remove_file(&nix_log_path);
        assert_eq!(nix_outcome.exit_code, EXIT_FAILURE);
        let nix_report: onixos::OnixosSerialBootReport =
            serde_json::from_str(nix_outcome.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(
            nix_report.verdict,
            onixos::OnixosWorkerBootVerdict::NixContaminationDetected
        );

        // Missing marker -> SerialAuditError::MissingAuditMarker (exit 1)
        let missing_log_path = temp_audit_path("onixos-serial-missing");
        std::fs::write(&missing_log_path, "[0.10] boot completed without marker\n")?;
        let missing_log_str = missing_log_path.to_string_lossy().into_owned();
        let missing_outcome = execute(args(&[
            "--onixos-worker-spec",
            &spec_str,
            "--serial-log",
            &missing_log_str,
            "--json",
        ]));
        let _ = std::fs::remove_file(&missing_log_path);
        assert_eq!(missing_outcome.exit_code, EXIT_FAILURE);
        let missing_err: onixos::SerialBootExecError =
            serde_json::from_str(missing_outcome.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(
            missing_err,
            onixos::SerialBootExecError::SerialAudit(onixos::SerialAuditError::MissingAuditMarker)
        );

        let _ = std::fs::remove_file(&spec_path);
        Ok(())
    }

    #[test]
    fn execute_onixos_boot_audit_evaluates_json_directly() -> Result<(), Box<dyn std::error::Error>>
    {
        let spec_path = temp_audit_path("onixos-audit-spec");
        std::fs::write(
            &spec_path,
            serde_json::to_string_pretty(&valid_onixos_spec())?,
        )?;
        let spec_str = spec_path.to_string_lossy().into_owned();

        let pass_audit_path = temp_audit_path("onixos-audit-pass");
        let pass_audit_json = serde_json::json!({
            "mantle_store_mounted": true,
            "rust_cache_socket_ready": true,
            "herdr_active": true,
            "branchfs_fuse_ready": true,
            "nix_daemon_absent": true,
            "failed_services": []
        });
        std::fs::write(
            &pass_audit_path,
            serde_json::to_string_pretty(&pass_audit_json)?,
        )?;
        let pass_str = pass_audit_path.to_string_lossy().into_owned();

        let ok_outcome = execute(args(&[
            "--onixos-worker-spec",
            &spec_str,
            "--boot-audit",
            &pass_str,
            "--json",
        ]));
        let _ = std::fs::remove_file(&pass_audit_path);
        assert_eq!(ok_outcome.exit_code, EXIT_OK);
        let report: onixos::OnixosSerialBootReport =
            serde_json::from_str(ok_outcome.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(report.verdict, onixos::OnixosWorkerBootVerdict::Ready);

        // Unmounted mantle store -> exit 1
        let fail_audit_path = temp_audit_path("onixos-audit-unmounted");
        let fail_audit_json = serde_json::json!({
            "mantle_store_mounted": false,
            "rust_cache_socket_ready": true,
            "herdr_active": true,
            "branchfs_fuse_ready": true,
            "nix_daemon_absent": true,
            "failed_services": []
        });
        std::fs::write(
            &fail_audit_path,
            serde_json::to_string_pretty(&fail_audit_json)?,
        )?;
        let fail_str = fail_audit_path.to_string_lossy().into_owned();

        let fail_outcome = execute(args(&[
            "--onixos-worker-spec",
            &spec_str,
            "--boot-audit",
            &fail_str,
        ]));
        let _ = std::fs::remove_file(&fail_audit_path);
        let _ = std::fs::remove_file(&spec_path);
        assert_eq!(fail_outcome.exit_code, EXIT_FAILURE);
        assert!(
            fail_outcome
                .stderr
                .as_deref()
                .unwrap_or("")
                .contains("/mantle/store is not mounted")
        );
        Ok(())
    }
}
