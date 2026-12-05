//! Pure FCIS core for `kiln microvm-gate` pre-deploy NixOS closure verification.
//!
//! Keeps an exact wire-compatible contract with `kiln_microvm::deploy_gate`
//! (`MicroVmDeployGatePlan`, `ClosureBootSpec`, `SystemdUnitAudit`, `BootGateVerdict`)
//! without altering workspace lockfile edges. Performs no I/O.

use std::collections::BTreeSet;
use std::path::PathBuf;

/// Required prefix for every NixOS system closure store path.
pub(crate) const NIX_STORE_PREFIX: &str = "/nix/store/";

/// Maximum accepted byte length for a closure store path.
pub(crate) const MAX_CLOSURE_PATH_BYTES: usize = 512;

/// Maximum accepted byte length for a target hostname.
pub(crate) const MAX_HOST_BYTES: usize = 64;

/// Default target host when `--host` is omitted.
pub(crate) const DEFAULT_HOST: &str = "localhost";

/// Default microVM boot timeout in seconds for pre-deploy closure verification.
pub(crate) const DEFAULT_BOOT_TIMEOUT_SECS: u64 = 60;

/// Default vCPU allocation for a pre-deploy verification microVM.
pub(crate) const DEFAULT_VCPU_COUNT: u8 = 2;

/// Default memory allocation (MiB) for a pre-deploy verification microVM.
pub(crate) const DEFAULT_MEMORY_MIB: u32 = 2048;

/// Services required to be `active` on every Factory fleet host.
pub(crate) const BASE_REQUIRED_SERVICES: [&str; 2] = [
    "mantle-rust-cache.service",
    "herdr-kiln.service",
];

/// Additional services required to be `active` on coordinator hosts.
pub(crate) const COORDINATOR_REQUIRED_SERVICES: [&str; 2] = [
    "kiln-fleet.service",
    "kiln-web-service.service",
];

/// Shell metacharacters forbidden inside NixOS closure store paths.
const FORBIDDEN_PATH_METACHARS: &[u8] = b";|&$`()<>\\'\"*?[]{}!~#=\0";

pub(crate) const USAGE: &str = "\
usage:
  kiln microvm-gate <closure-path> [--host <hostname>] [--coordinator] [--audit-json <path>] [--json]
  kiln microvm-gate --onixos-worker-spec <path> [--serial-log <path> | --boot-audit <path>] [--json]

Validate a NixOS system closure path or a Nix-free OnixOS worker microVM spec
against pre-deploy microVM gate invariants, emit the canonical plan JSON, or
evaluate observed boot audits (including KVM serial console logs) into a typed
verdict report.

options:
  --host <hostname>            target host identity (NixOS closure mode; default: localhost)
  --coordinator                include coordinator services (NixOS closure mode)
  --audit-json <path>          evaluate observed SystemdUnitAudit JSON (NixOS closure mode)
  --onixos-worker-spec <path>  validate a Nix-free OnixOS worker VM spec JSON
  --serial-log <path>          extract KILN_ONIXOS_BOOT_AUDIT={...} from KVM serial log
  --boot-audit <path>          evaluate an OnixosWorkerBootAudit JSON directly
  --json                       emit structured JSON output
  -h, --help                   print this help text";

/// Parsed CLI action for `kiln microvm-gate`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Help,
    Gate(GateOptions),
    OnixosGate(OnixosGateOptions),
}

/// Optional boot-audit input mode for `--onixos-worker-spec`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OnixosAuditInput {
    PlanOnly,
    SerialLog(PathBuf),
    BootAudit(PathBuf),
}

/// Validated CLI options for OnixOS worker microVM gate mode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct OnixosGateOptions {
    pub(crate) spec_path: PathBuf,
    pub(crate) audit_input: OnixosAuditInput,
    pub(crate) is_json: bool,
}

/// Validated CLI options for `kiln microvm-gate`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct GateOptions {
    pub(crate) closure_path: String,
    pub(crate) host: String,
    pub(crate) is_coordinator: bool,
    pub(crate) audit_json: Option<PathBuf>,
    pub(crate) is_json: bool,
}

/// Usage/argument parsing error for `kiln microvm-gate`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ParseError {
    Usage(String),
}

/// NixOS system closure boot specification for a pre-deploy microVM check.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ClosureBootSpec {
    /// Absolute `/nix/store/<hash>-nixos-system-<host>-...` closure path.
    pub(crate) store_path: String,
    /// Optional extra kernel command-line parameters appended during boot.
    pub(crate) kernel_args: Option<String>,
}

impl ClosureBootSpec {
    #[must_use]
    pub(crate) fn new(store_path: impl Into<String>) -> Self {
        Self {
            store_path: store_path.into(),
            kernel_args: None,
        }
    }

    /// Validate that `store_path` is a safe, canonical `/nix/store/...` path.
    pub(crate) fn validate(&self) -> Result<(), BootGateVerdict> {
        validate_closure_store_path(&self.store_path)
    }
}

/// Validate a NixOS closure store path against prefix, traversal, whitespace,
/// control-character, and shell-metacharacter invariants.
pub(crate) fn validate_closure_store_path(path: &str) -> Result<(), BootGateVerdict> {
    if path.is_empty() {
        return Err(BootGateVerdict::InvalidClosurePath {
            path: path.to_owned(),
            reason: "closure store path must not be empty".to_owned(),
        });
    }
    if path.len() > MAX_CLOSURE_PATH_BYTES {
        return Err(BootGateVerdict::InvalidClosurePath {
            path: path.to_owned(),
            reason: format!(
                "closure store path exceeds maximum length of {MAX_CLOSURE_PATH_BYTES} bytes"
            ),
        });
    }
    if !path.is_ascii() {
        return Err(BootGateVerdict::InvalidClosurePath {
            path: path.to_owned(),
            reason: "closure store path must be ASCII".to_owned(),
        });
    }
    let Some(remainder) = path.strip_prefix(NIX_STORE_PREFIX) else {
        return Err(BootGateVerdict::InvalidClosurePath {
            path: path.to_owned(),
            reason: format!("closure store path must start with {NIX_STORE_PREFIX}"),
        });
    };
    if remainder.is_empty() || remainder.starts_with('/') {
        return Err(BootGateVerdict::InvalidClosurePath {
            path: path.to_owned(),
            reason: "closure store path must name a store entry under /nix/store/".to_owned(),
        });
    }
    for byte in path.bytes() {
        if byte.is_ascii_control() || byte.is_ascii_whitespace() {
            return Err(BootGateVerdict::InvalidClosurePath {
                path: path.to_owned(),
                reason: "closure store path must not contain whitespace or control characters"
                    .to_owned(),
            });
        }
        if FORBIDDEN_PATH_METACHARS.contains(&byte) {
            return Err(BootGateVerdict::InvalidClosurePath {
                path: path.to_owned(),
                reason: format!(
                    "closure store path contains forbidden metacharacter '{}'",
                    char::from(byte)
                ),
            });
        }
    }
    for segment in remainder.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(BootGateVerdict::InvalidClosurePath {
                path: path.to_owned(),
                reason: "closure store path must not contain empty or traversal segments"
                    .to_owned(),
            });
        }
    }
    Ok(())
}

/// Typed systemd service state observed inside the verification microVM.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum SystemdUnitState {
    Active,
    Inactive,
    Failed,
    AutoRestart,
    Activating,
    Deactivating,
    NotFound,
}

/// One systemd unit observation captured from the booted microVM.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ObservedUnit {
    pub(crate) name: String,
    pub(crate) state: SystemdUnitState,
}

/// Post-boot systemd and smoke-check audit collected from the verification microVM.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SystemdUnitAudit {
    #[serde(default)]
    pub(crate) observed_units: Vec<ObservedUnit>,
    #[serde(default)]
    pub(crate) failed_units: Vec<String>,
    #[serde(default)]
    pub(crate) auto_restart_units: Vec<String>,
    #[serde(default)]
    pub(crate) smoke_exit_code: Option<i32>,
    #[serde(default)]
    pub(crate) smoke_detail: Option<String>,
}

impl SystemdUnitAudit {
    /// Return a sorted, deduplicated list of all failed units across both
    /// `failed_units` and `observed_units`.
    #[must_use]
    pub(crate) fn all_failed_units(&self) -> Vec<String> {
        let mut units = BTreeSet::new();
        for name in &self.failed_units {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                units.insert(trimmed.to_owned());
            }
        }
        for unit in &self.observed_units {
            if matches!(unit.state, SystemdUnitState::Failed) {
                let trimmed = unit.name.trim();
                if !trimmed.is_empty() {
                    units.insert(trimmed.to_owned());
                }
            }
        }
        units.into_iter().collect()
    }

    /// Return a sorted, deduplicated list of all `auto-restart` units across
    /// both `auto_restart_units` and `observed_units`.
    #[must_use]
    pub(crate) fn all_auto_restart_units(&self) -> Vec<String> {
        let mut units = BTreeSet::new();
        for name in &self.auto_restart_units {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                units.insert(trimmed.to_owned());
            }
        }
        for unit in &self.observed_units {
            if matches!(unit.state, SystemdUnitState::AutoRestart) {
                let trimmed = unit.name.trim();
                if !trimmed.is_empty() {
                    units.insert(trimmed.to_owned());
                }
            }
        }
        units.into_iter().collect()
    }

    /// True iff `unit_name` was observed in `SystemdUnitState::Active`.
    #[must_use]
    pub(crate) fn is_unit_active(&self, unit_name: &str) -> bool {
        self.observed_units
            .iter()
            .any(|unit| unit.name == unit_name && matches!(unit.state, SystemdUnitState::Active))
    }
}

/// Pure plan describing how to boot and verify a NixOS closure inside `kiln-microvm`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct MicroVmDeployGatePlan {
    pub(crate) host: String,
    pub(crate) closure: ClosureBootSpec,
    pub(crate) required_services: Vec<String>,
    pub(crate) require_smoke_pass: bool,
    pub(crate) boot_timeout_secs: u64,
    pub(crate) vcpu_count: u8,
    pub(crate) memory_mib: u32,
}

impl MicroVmDeployGatePlan {
    /// Build a standard pre-deploy verification plan for a fleet host.
    #[must_use]
    pub(crate) fn for_host(
        host: impl Into<String>,
        closure: ClosureBootSpec,
        is_coordinator: bool,
    ) -> Self {
        let mut required_services: Vec<String> = BASE_REQUIRED_SERVICES
            .iter()
            .map(|unit| (*unit).to_owned())
            .collect();
        if is_coordinator {
            required_services.extend(
                COORDINATOR_REQUIRED_SERVICES
                    .iter()
                    .map(|unit| (*unit).to_owned()),
            );
        }
        Self {
            host: host.into(),
            closure,
            required_services,
            require_smoke_pass: true,
            boot_timeout_secs: DEFAULT_BOOT_TIMEOUT_SECS,
            vcpu_count: DEFAULT_VCPU_COUNT,
            memory_mib: DEFAULT_MEMORY_MIB,
        }
    }

    /// Validate the plan before booting a microVM.
    pub(crate) fn validate(&self) -> Result<(), BootGateVerdict> {
        self.closure.validate()
    }

    /// Purely evaluate a collected [`SystemdUnitAudit`] against this plan.
    #[must_use]
    pub(crate) fn evaluate(&self, audit: &SystemdUnitAudit) -> BootGateVerdict {
        if let Err(verdict) = self.validate() {
            return verdict;
        }

        let failed = audit.all_failed_units();
        if !failed.is_empty() {
            return BootGateVerdict::FailedUnits(failed);
        }

        let auto_restart = audit.all_auto_restart_units();
        if !auto_restart.is_empty() {
            return BootGateVerdict::AutoRestartUnits(auto_restart);
        }

        let mut missing = BTreeSet::new();
        for required in &self.required_services {
            if !audit.is_unit_active(required) {
                missing.insert(required.clone());
            }
        }
        if !missing.is_empty() {
            return BootGateVerdict::MissingRequiredService(missing.into_iter().collect());
        }

        if self.require_smoke_pass {
            match audit.smoke_exit_code {
                Some(0) => {}
                other => {
                    let detail = audit.smoke_detail.clone().unwrap_or_else(|| match other {
                        Some(code) => format!("kiln-factory-smoke exited with status {code}"),
                        None => "kiln-factory-smoke did not report an exit status".to_owned(),
                    });
                    return BootGateVerdict::SmokeCheckFailed {
                        exit_code: other,
                        detail,
                    };
                }
            }
        }

        BootGateVerdict::Pass
    }
}

/// Deterministic verdict returned by [`MicroVmDeployGatePlan::evaluate`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "verdict", content = "detail", rename_all = "snake_case")]
pub(crate) enum BootGateVerdict {
    Pass,
    FailedUnits(Vec<String>),
    AutoRestartUnits(Vec<String>),
    MissingRequiredService(Vec<String>),
    SmokeCheckFailed {
        exit_code: Option<i32>,
        detail: String,
    },
    InvalidClosurePath {
        path: String,
        reason: String,
    },
}

impl BootGateVerdict {
    #[must_use]
    pub(crate) const fn is_pass(&self) -> bool {
        matches!(self, Self::Pass)
    }

    #[must_use]
    pub(crate) fn summary(&self) -> String {
        match self {
            Self::Pass => "PASS: closure boot gate succeeded".to_owned(),
            Self::FailedUnits(units) => {
                format!("FAIL: failed systemd unit(s): {}", units.join(", "))
            }
            Self::AutoRestartUnits(units) => {
                format!(
                    "FAIL: auto-restart systemd unit(s): {}",
                    units.join(", ")
                )
            }
            Self::MissingRequiredService(units) => {
                format!(
                    "FAIL: required service(s) not active: {}",
                    units.join(", ")
                )
            }
            Self::SmokeCheckFailed { exit_code, detail } => match exit_code {
                Some(code) => format!("FAIL: smoke check failed (exit {code}): {detail}"),
                None => format!("FAIL: smoke check missing: {detail}"),
            },
            Self::InvalidClosurePath { path, reason } => {
                format!("FAIL: invalid closure path {path:?}: {reason}")
            }
        }
    }
}

/// Structured JSON envelope emitted when evaluating an audit with `--json`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct AuditEvaluationReport {
    pub(crate) passed: bool,
    pub(crate) summary: String,
    pub(crate) verdict: BootGateVerdict,
    pub(crate) plan: MicroVmDeployGatePlan,
}

/// Pure outcome returned to the imperative shell for printing and exit status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct GateOutcome {
    pub(crate) exit_code: i32,
    pub(crate) stdout: Option<String>,
    pub(crate) stderr: Option<String>,
}

fn validate_host_name(host: &str) -> Result<(), ParseError> {
    if host.is_empty()
        || host.len() > MAX_HOST_BYTES
        || !host.is_ascii()
        || host
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        || host.contains('/')
        || host.contains("..")
    {
        return Err(ParseError::Usage(format!(
            "invalid --host {host:?}: must be 1..={MAX_HOST_BYTES} ASCII non-whitespace chars without '/' or '..'\n\n{USAGE}"
        )));
    }
    Ok(())
}

/// Pure argument parser for `kiln microvm-gate`.
pub(crate) fn parse_args(arguments: impl Iterator<Item = String>) -> Result<Action, ParseError> {
    let mut iter = arguments;
    let mut closure_path: Option<String> = None;
    let mut host: Option<String> = None;
    let mut is_coordinator = false;
    let mut audit_json: Option<PathBuf> = None;
    let mut onixos_worker_spec: Option<PathBuf> = None;
    let mut serial_log: Option<PathBuf> = None;
    let mut boot_audit: Option<PathBuf> = None;
    let mut is_json = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                if closure_path.is_none()
                    && host.is_none()
                    && !is_coordinator
                    && audit_json.is_none()
                    && onixos_worker_spec.is_none()
                    && serial_log.is_none()
                    && boot_audit.is_none()
                    && !is_json
                {
                    return Ok(Action::Help);
                }
                return Err(ParseError::Usage(USAGE.to_owned()));
            }
            "--host" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--host requires a hostname value\n\n{USAGE}"
                    )));
                };
                validate_host_name(&value)?;
                host = Some(value);
            }
            "--coordinator" => {
                is_coordinator = true;
            }
            "--audit-json" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--audit-json requires a file path\n\n{USAGE}"
                    )));
                };
                if value.is_empty() {
                    return Err(ParseError::Usage(format!(
                        "--audit-json path must not be empty\n\n{USAGE}"
                    )));
                }
                audit_json = Some(PathBuf::from(value));
            }
            "--onixos-worker-spec" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--onixos-worker-spec requires a file path\n\n{USAGE}"
                    )));
                };
                if value.is_empty() {
                    return Err(ParseError::Usage(format!(
                        "--onixos-worker-spec path must not be empty\n\n{USAGE}"
                    )));
                }
                onixos_worker_spec = Some(PathBuf::from(value));
            }
            "--serial-log" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--serial-log requires a file path\n\n{USAGE}"
                    )));
                };
                if value.is_empty() {
                    return Err(ParseError::Usage(format!(
                        "--serial-log path must not be empty\n\n{USAGE}"
                    )));
                }
                serial_log = Some(PathBuf::from(value));
            }
            "--boot-audit" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--boot-audit requires a file path\n\n{USAGE}"
                    )));
                };
                if value.is_empty() {
                    return Err(ParseError::Usage(format!(
                        "--boot-audit path must not be empty\n\n{USAGE}"
                    )));
                }
                boot_audit = Some(PathBuf::from(value));
            }
            "--json" => {
                is_json = true;
            }
            flag if flag.starts_with('-') => {
                return Err(ParseError::Usage(format!(
                    "unknown option: {flag}\n\n{USAGE}"
                )));
            }
            positional => {
                if closure_path.is_some() {
                    return Err(ParseError::Usage(format!(
                        "unexpected extra argument: {positional}\n\n{USAGE}"
                    )));
                }
                closure_path = Some(positional.to_owned());
            }
        }
    }

    if let Some(spec_path) = onixos_worker_spec {
        if closure_path.is_some() || host.is_some() || is_coordinator || audit_json.is_some() {
            return Err(ParseError::Usage(format!(
                "--onixos-worker-spec cannot be combined with NixOS closure flags (<closure-path>, --host, --coordinator, --audit-json)\n\n{USAGE}"
            )));
        }
        let audit_input = match (serial_log, boot_audit) {
            (Some(_), Some(_)) => {
                return Err(ParseError::Usage(format!(
                    "--serial-log and --boot-audit are mutually exclusive\n\n{USAGE}"
                )));
            }
            (Some(path), None) => OnixosAuditInput::SerialLog(path),
            (None, Some(path)) => OnixosAuditInput::BootAudit(path),
            (None, None) => OnixosAuditInput::PlanOnly,
        };
        return Ok(Action::OnixosGate(OnixosGateOptions {
            spec_path,
            audit_input,
            is_json,
        }));
    }

    if serial_log.is_some() || boot_audit.is_some() {
        return Err(ParseError::Usage(format!(
            "--serial-log and --boot-audit require --onixos-worker-spec <path>\n\n{USAGE}"
        )));
    }

    let Some(closure_path) = closure_path else {
        return Err(ParseError::Usage(format!(
            "missing required <closure-path> or --onixos-worker-spec <path> argument\n\n{USAGE}"
        )));
    };

    Ok(Action::Gate(GateOptions {
        closure_path,
        host: host.unwrap_or_else(|| DEFAULT_HOST.to_owned()),
        is_coordinator,
        audit_json,
        is_json,
    }))
}

/// Purely build the [`MicroVmDeployGatePlan`] for parsed [`GateOptions`].
#[must_use]
pub(crate) fn build_plan(options: &GateOptions) -> MicroVmDeployGatePlan {
    MicroVmDeployGatePlan::for_host(
        options.host.clone(),
        ClosureBootSpec::new(options.closure_path.clone()),
        options.is_coordinator,
    )
}

/// Purely validate the plan (when `--audit-json` is omitted) and format output.
#[must_use]
pub(crate) fn render_plan_only(options: &GateOptions) -> GateOutcome {
    let plan = build_plan(options);
    match plan.validate() {
        Ok(()) => match serde_json::to_string_pretty(&plan) {
            Ok(rendered) => GateOutcome {
                exit_code: 0,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(error) => GateOutcome {
                exit_code: 1,
                stdout: None,
                stderr: Some(format!("failed to serialize MicroVmDeployGatePlan: {error}")),
            },
        },
        Err(verdict) => {
            if options.is_json {
                match serde_json::to_string_pretty(&verdict) {
                    Ok(rendered) => GateOutcome {
                        exit_code: 1,
                        stdout: Some(rendered),
                        stderr: None,
                    },
                    Err(error) => GateOutcome {
                        exit_code: 1,
                        stdout: None,
                        stderr: Some(format!("failed to serialize BootGateVerdict: {error}")),
                    },
                }
            } else {
                GateOutcome {
                    exit_code: 1,
                    stdout: None,
                    stderr: Some(verdict.summary()),
                }
            }
        }
    }
}

/// Purely evaluate a parsed [`SystemdUnitAudit`] against the plan and format output.
#[must_use]
pub(crate) fn render_audit_evaluation(
    options: &GateOptions,
    audit: &SystemdUnitAudit,
) -> GateOutcome {
    let plan = build_plan(options);
    let verdict = plan.evaluate(audit);
    let passed = verdict.is_pass();
    let exit_code = i32::from(!passed);
    let summary = verdict.summary();

    if options.is_json {
        let report = AuditEvaluationReport {
            passed,
            summary,
            verdict,
            plan,
        };
        match serde_json::to_string_pretty(&report) {
            Ok(rendered) => GateOutcome {
                exit_code,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(error) => GateOutcome {
                exit_code: 1,
                stdout: None,
                stderr: Some(format!("failed to serialize AuditEvaluationReport: {error}")),
            },
        }
    } else if passed {
        GateOutcome {
            exit_code: 0,
            stdout: Some(summary),
            stderr: None,
        }
    } else {
        GateOutcome {
            exit_code: 1,
            stdout: None,
            stderr: Some(summary),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_CLOSURE: &str =
        "/nix/store/0123456789abcdef0123456789abcdef-nixos-system-britton-desktop-25.05";

    fn args(items: &[&str]) -> impl Iterator<Item = String> {
        items
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn healthy_worker_audit() -> SystemdUnitAudit {
        SystemdUnitAudit {
            observed_units: vec![
                ObservedUnit {
                    name: "mantle-rust-cache.service".to_owned(),
                    state: SystemdUnitState::Active,
                },
                ObservedUnit {
                    name: "herdr-kiln.service".to_owned(),
                    state: SystemdUnitState::Active,
                },
            ],
            failed_units: Vec::new(),
            auto_restart_units: Vec::new(),
            smoke_exit_code: Some(0),
            smoke_detail: Some("ALL CHECKS PASSED".to_owned()),
        }
    }

    fn healthy_coordinator_audit() -> SystemdUnitAudit {
        let mut audit = healthy_worker_audit();
        audit.observed_units.push(ObservedUnit {
            name: "kiln-fleet.service".to_owned(),
            state: SystemdUnitState::Active,
        });
        audit.observed_units.push(ObservedUnit {
            name: "kiln-web-service.service".to_owned(),
            state: SystemdUnitState::Active,
        });
        audit
    }

    #[test]
    fn parse_args_accepts_all_valid_forms() {
        assert_eq!(parse_args(args(&["--help"])), Ok(Action::Help));
        assert_eq!(parse_args(args(&["-h"])), Ok(Action::Help));

        let parsed = parse_args(args(&[
            VALID_CLOSURE,
            "--host",
            "britton-desktop",
            "--coordinator",
            "--audit-json",
            "/tmp/audit.json",
            "--json",
        ]));
        assert_eq!(
            parsed,
            Ok(Action::Gate(GateOptions {
                closure_path: VALID_CLOSURE.to_owned(),
                host: "britton-desktop".to_owned(),
                is_coordinator: true,
                audit_json: Some(PathBuf::from("/tmp/audit.json")),
                is_json: true,
            }))
        );

        let flags_first = parse_args(args(&["--host", "aspen3", "--json", VALID_CLOSURE]));
        assert_eq!(
            flags_first,
            Ok(Action::Gate(GateOptions {
                closure_path: VALID_CLOSURE.to_owned(),
                host: "aspen3".to_owned(),
                is_coordinator: false,
                audit_json: None,
                is_json: true,
            }))
        );
    }

    #[test]
    fn parse_args_rejects_missing_or_invalid_flags() {
        assert!(parse_args(args(&[])).is_err());
        assert!(parse_args(args(&["--host"])).is_err());
        assert!(parse_args(args(&["--host", "../bad", VALID_CLOSURE])).is_err());
        assert!(parse_args(args(&["--audit-json"])).is_err());
        assert!(parse_args(args(&["--audit-json", "", VALID_CLOSURE])).is_err());
        assert!(parse_args(args(&["--unknown", VALID_CLOSURE])).is_err());
        assert!(parse_args(args(&[VALID_CLOSURE, "/nix/store/extra"])).is_err());
    }

    #[test]
    fn plan_only_emits_canonical_plan_json_on_valid_closure() -> Result<(), serde_json::Error> {
        let options = GateOptions {
            closure_path: VALID_CLOSURE.to_owned(),
            host: "britton-desktop".to_owned(),
            is_coordinator: true,
            audit_json: None,
            is_json: true,
        };
        let outcome = render_plan_only(&options);
        assert_eq!(outcome.exit_code, 0);
        assert!(outcome.stderr.is_none());
        let raw = outcome.stdout.as_deref().unwrap_or("");
        let decoded: MicroVmDeployGatePlan = serde_json::from_str(raw)?;
        assert_eq!(decoded.host, "britton-desktop");
        assert_eq!(decoded.closure.store_path, VALID_CLOSURE);
        assert_eq!(decoded.required_services.len(), 4);
        assert_eq!(decoded.boot_timeout_secs, DEFAULT_BOOT_TIMEOUT_SECS);
        assert_eq!(decoded.vcpu_count, DEFAULT_VCPU_COUNT);
        assert_eq!(decoded.memory_mib, DEFAULT_MEMORY_MIB);
        assert!(decoded.require_smoke_pass);
        Ok(())
    }

    #[test]
    fn plan_only_rejects_invalid_closure_paths_in_text_and_json() {
        let bad_paths = [
            "",
            "/etc/passwd",
            "/nix/store/",
            "/nix/store//double-slash",
            "/nix/store/../etc/shadow",
            "/nix/store/abc/..",
            "/nix/store/abc;rm -rf /",
            "/nix/store/abc$(whoami)",
            "/nix/store/abc|cat",
            "/nix/store/abc with space",
            "/nix/store/abc\nnewline",
            "/nix/store/ünicode",
        ];
        for path in bad_paths {
            let text_opts = GateOptions {
                closure_path: path.to_owned(),
                host: "aspen3".to_owned(),
                is_coordinator: false,
                audit_json: None,
                is_json: false,
            };
            let text_outcome = render_plan_only(&text_opts);
            assert_eq!(text_outcome.exit_code, 1, "expected failure for {path:?}");
            assert!(
                text_outcome
                    .stderr
                    .as_deref()
                    .unwrap_or("")
                    .contains("invalid closure path")
            );

            let json_opts = GateOptions {
                is_json: true,
                ..text_opts
            };
            let json_outcome = render_plan_only(&json_opts);
            assert_eq!(json_outcome.exit_code, 1, "expected JSON failure for {path:?}");
            let parsed: Result<BootGateVerdict, _> =
                serde_json::from_str(json_outcome.stdout.as_deref().unwrap_or(""));
            assert!(matches!(
                parsed,
                Ok(BootGateVerdict::InvalidClosurePath { .. })
            ));
        }
    }

    #[test]
    fn audit_evaluation_covers_pass_and_every_failure_verdict() -> Result<(), serde_json::Error> {
        let coord_opts = GateOptions {
            closure_path: VALID_CLOSURE.to_owned(),
            host: "britton-desktop".to_owned(),
            is_coordinator: true,
            audit_json: Some(PathBuf::from("audit.json")),
            is_json: true,
        };
        let pass = render_audit_evaluation(&coord_opts, &healthy_coordinator_audit());
        assert_eq!(pass.exit_code, 0);
        let pass_report: AuditEvaluationReport =
            serde_json::from_str(pass.stdout.as_deref().unwrap_or(""))?;
        assert!(pass_report.passed);
        assert_eq!(pass_report.verdict, BootGateVerdict::Pass);

        // Missing coordinator services
        let missing = render_audit_evaluation(&coord_opts, &healthy_worker_audit());
        assert_eq!(missing.exit_code, 1);
        let missing_report: AuditEvaluationReport =
            serde_json::from_str(missing.stdout.as_deref().unwrap_or(""))?;
        assert!(!missing_report.passed);
        assert_eq!(
            missing_report.verdict,
            BootGateVerdict::MissingRequiredService(vec![
                "kiln-fleet.service".to_owned(),
                "kiln-web-service.service".to_owned(),
            ])
        );

        // Failed units
        let mut failed_audit = healthy_coordinator_audit();
        failed_audit.failed_units.push("broken.service".to_owned());
        let failed = render_audit_evaluation(&coord_opts, &failed_audit);
        assert_eq!(failed.exit_code, 1);
        let failed_report: AuditEvaluationReport =
            serde_json::from_str(failed.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(
            failed_report.verdict,
            BootGateVerdict::FailedUnits(vec!["broken.service".to_owned()])
        );

        // Auto-restart units
        let mut restart_audit = healthy_coordinator_audit();
        restart_audit.observed_units.push(ObservedUnit {
            name: "crashy.service".to_owned(),
            state: SystemdUnitState::AutoRestart,
        });
        let restart = render_audit_evaluation(&coord_opts, &restart_audit);
        assert_eq!(restart.exit_code, 1);
        let restart_report: AuditEvaluationReport =
            serde_json::from_str(restart.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(
            restart_report.verdict,
            BootGateVerdict::AutoRestartUnits(vec!["crashy.service".to_owned()])
        );

        // Smoke failure
        let mut smoke_fail_audit = healthy_coordinator_audit();
        smoke_fail_audit.smoke_exit_code = Some(2);
        smoke_fail_audit.smoke_detail = Some("healthz 503".to_owned());
        let smoke_fail = render_audit_evaluation(&coord_opts, &smoke_fail_audit);
        assert_eq!(smoke_fail.exit_code, 1);
        let smoke_report: AuditEvaluationReport =
            serde_json::from_str(smoke_fail.stdout.as_deref().unwrap_or(""))?;
        assert_eq!(
            smoke_report.verdict,
            BootGateVerdict::SmokeCheckFailed {
                exit_code: Some(2),
                detail: "healthz 503".to_owned(),
            }
        );

        // Invalid closure path takes precedence even when audit is healthy
        let invalid_opts = GateOptions {
            closure_path: "/tmp/not-nix-store".to_owned(),
            ..coord_opts
        };
        let invalid = render_audit_evaluation(&invalid_opts, &healthy_coordinator_audit());
        assert_eq!(invalid.exit_code, 1);
        let invalid_report: AuditEvaluationReport =
            serde_json::from_str(invalid.stdout.as_deref().unwrap_or(""))?;
        assert!(matches!(
            invalid_report.verdict,
            BootGateVerdict::InvalidClosurePath { .. }
        ));
        Ok(())
    }

    #[test]
    fn parse_args_accepts_onixos_worker_modes() {
        assert_eq!(
            parse_args(args(&["--onixos-worker-spec", "/tmp/spec.json", "--json"])),
            Ok(Action::OnixosGate(OnixosGateOptions {
                spec_path: PathBuf::from("/tmp/spec.json"),
                audit_input: OnixosAuditInput::PlanOnly,
                is_json: true,
            }))
        );

        assert_eq!(
            parse_args(args(&[
                "--onixos-worker-spec",
                "/tmp/spec.json",
                "--serial-log",
                "/tmp/console.log",
                "--json",
            ])),
            Ok(Action::OnixosGate(OnixosGateOptions {
                spec_path: PathBuf::from("/tmp/spec.json"),
                audit_input: OnixosAuditInput::SerialLog(PathBuf::from("/tmp/console.log")),
                is_json: true,
            }))
        );

        assert_eq!(
            parse_args(args(&[
                "--boot-audit",
                "/tmp/audit.json",
                "--onixos-worker-spec",
                "/tmp/spec.json",
            ])),
            Ok(Action::OnixosGate(OnixosGateOptions {
                spec_path: PathBuf::from("/tmp/spec.json"),
                audit_input: OnixosAuditInput::BootAudit(PathBuf::from("/tmp/audit.json")),
                is_json: false,
            }))
        );
    }

    #[test]
    fn parse_args_rejects_invalid_onixos_flag_combinations() {
        assert!(parse_args(args(&["--onixos-worker-spec"])).is_err());
        assert!(parse_args(args(&["--onixos-worker-spec", ""])).is_err());
        assert!(parse_args(args(&["--serial-log", "/tmp/console.log"])).is_err());
        assert!(parse_args(args(&["--boot-audit", "/tmp/audit.json"])).is_err());
        assert!(
            parse_args(args(&[
                "--onixos-worker-spec",
                "/tmp/spec.json",
                "--serial-log",
                "/tmp/console.log",
                "--boot-audit",
                "/tmp/audit.json",
            ]))
            .is_err()
        );
        assert!(
            parse_args(args(&[
                "--onixos-worker-spec",
                "/tmp/spec.json",
                VALID_CLOSURE,
            ]))
            .is_err()
        );
        assert!(
            parse_args(args(&[
                "--onixos-worker-spec",
                "/tmp/spec.json",
                "--host",
                "aspen3",
            ]))
            .is_err()
        );
        assert!(
            parse_args(args(&[
                "--onixos-worker-spec",
                "/tmp/spec.json",
                "--coordinator",
            ]))
            .is_err()
        );
    }
}
