//! Imperative shell for `kiln microvm-gate`.
//!
//! Reads optional `--audit-json` files with bounded size limits and delegates
//! all validation, planning, verdict evaluation, and rendering to [`core`].

pub(crate) mod core;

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
            Some(audit_path) => match read_audit_json(audit_path) {
                Ok(audit) => core::render_audit_evaluation(&options, &audit),
                Err(message) => core::GateOutcome {
                    exit_code: EXIT_FAILURE,
                    stdout: None,
                    stderr: Some(message),
                },
            },
        },
    }
}

fn read_audit_json(path: &Path) -> Result<core::SystemdUnitAudit, String> {
    let file = std::fs::File::open(path)
        .map_err(|error| format!("failed to open audit JSON {}: {error}", path.display()))?;
    let mut raw = String::new();
    let limit = MAX_AUDIT_JSON_BYTES.saturating_add(1);
    file.take(limit)
        .read_to_string(&mut raw)
        .map_err(|error| format!("failed to read audit JSON {}: {error}", path.display()))?;
    if u64::try_from(raw.len()).unwrap_or(u64::MAX) > MAX_AUDIT_JSON_BYTES {
        return Err(format!(
            "audit JSON {} exceeds maximum size of {MAX_AUDIT_JSON_BYTES} bytes",
            path.display()
        ));
    }
    serde_json::from_str(&raw)
        .map_err(|error| format!("failed to parse audit JSON {}: {error}", path.display()))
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
        assert!(help.stdout.as_deref().unwrap_or("").contains("kiln microvm-gate"));

        let missing = execute(args(&[]));
        assert_eq!(missing.exit_code, EXIT_USAGE);

        let valid = execute(args(&[VALID_CLOSURE, "--host", "aspen3", "--json"]));
        assert_eq!(valid.exit_code, EXIT_OK);
        assert!(valid.stdout.as_deref().unwrap_or("").contains(VALID_CLOSURE));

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
}
