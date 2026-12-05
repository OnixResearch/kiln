//! Pure FCIS core for pre-deploy NixOS closure verification inside `kiln-microvm`.
//!
//! Validates NixOS system closure store paths, plans a deterministic microVM
//! boot-gate specification, and evaluates systemd unit audits plus
//! `kiln-factory-smoke` results into a typed [`BootGateVerdict`].
//!
//! This module performs no I/O: all guest execution, serial-console capture,
//! and systemd/smoke collection live in imperative shells.

use std::collections::BTreeSet;

/// Required prefix for every NixOS system closure store path.
pub const NIX_STORE_PREFIX: &str = "/nix/store/";

/// Maximum accepted byte length for a closure store path.
pub const MAX_CLOSURE_PATH_BYTES: usize = 512;

/// Default microVM boot timeout in seconds for pre-deploy closure verification.
pub const DEFAULT_BOOT_TIMEOUT_SECS: u64 = 60;

/// Minimum allowed microVM boot timeout in seconds.
pub const MIN_BOOT_TIMEOUT_SECS: u64 = 5;

/// Maximum allowed microVM boot timeout in seconds.
pub const MAX_BOOT_TIMEOUT_SECS: u64 = 600;

/// Default vCPU allocation for a pre-deploy verification microVM.
pub const DEFAULT_VCPU_COUNT: u8 = 2;

/// Default memory allocation (MiB) for a pre-deploy verification microVM.
pub const DEFAULT_MEMORY_MIB: u32 = 2048;

/// Services required to be `active` on every Factory fleet host.
pub const BASE_REQUIRED_SERVICES: [&str; 2] = [
    "mantle-rust-cache.service",
    "herdr-kiln.service",
];

/// Additional services required to be `active` on coordinator hosts.
pub const COORDINATOR_REQUIRED_SERVICES: [&str; 2] = [
    "kiln-fleet.service",
    "kiln-web-service.service",
];

/// Shell metacharacters forbidden inside NixOS closure store paths.
const FORBIDDEN_PATH_METACHARS: &[u8] = b";|&$`()<>\\'\"*?[]{}!~#=\0";

/// NixOS system closure boot specification for a pre-deploy microVM check.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClosureBootSpec {
    /// Absolute `/nix/store/<hash>-nixos-system-<host>-...` closure path.
    pub store_path: String,
    /// Optional extra kernel command-line parameters appended during boot.
    pub kernel_args: Option<String>,
}

impl ClosureBootSpec {
    /// Construct a new closure boot specification.
    #[must_use]
    pub fn new(store_path: impl Into<String>) -> Self {
        Self {
            store_path: store_path.into(),
            kernel_args: None,
        }
    }

    /// Attach optional kernel command-line arguments.
    #[must_use]
    pub fn with_kernel_args(mut self, kernel_args: impl Into<String>) -> Self {
        self.kernel_args = Some(kernel_args.into());
        self
    }

    /// Validate that `store_path` is a safe, canonical `/nix/store/...` path.
    pub fn validate(&self) -> Result<(), BootGateVerdict> {
        validate_closure_store_path(&self.store_path)
    }
}

/// Validate a NixOS closure store path against prefix, traversal, whitespace,
/// control-character, and shell-metacharacter invariants.
pub fn validate_closure_store_path(path: &str) -> Result<(), BootGateVerdict> {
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
    if !path.starts_with(NIX_STORE_PREFIX) {
        return Err(BootGateVerdict::InvalidClosurePath {
            path: path.to_owned(),
            reason: format!("closure store path must start with {NIX_STORE_PREFIX}"),
        });
    }
    let remainder = &path[NIX_STORE_PREFIX.len()..];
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
pub enum SystemdUnitState {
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
pub struct ObservedUnit {
    pub name: String,
    pub state: SystemdUnitState,
}

impl ObservedUnit {
    /// Construct an observed systemd unit entry.
    #[must_use]
    pub fn new(name: impl Into<String>, state: SystemdUnitState) -> Self {
        Self {
            name: name.into(),
            state,
        }
    }
}

/// Post-boot systemd and smoke-check audit collected from the verification microVM.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SystemdUnitAudit {
    /// All observed units and their typed systemd states.
    pub observed_units: Vec<ObservedUnit>,
    /// Additional explicitly reported failed unit names (e.g. from `systemctl --failed`).
    pub failed_units: Vec<String>,
    /// Additional explicitly reported `auto-restart` unit names.
    pub auto_restart_units: Vec<String>,
    /// Exit code of `kiln-factory-smoke` inside the microVM (`Some(0)` means pass).
    pub smoke_exit_code: Option<i32>,
    /// Optional diagnostic output from `kiln-factory-smoke`.
    pub smoke_detail: Option<String>,
}

impl SystemdUnitAudit {
    /// Return a sorted, deduplicated list of all failed units across both
    /// `failed_units` and `observed_units`.
    #[must_use]
    pub fn all_failed_units(&self) -> Vec<String> {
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
    pub fn all_auto_restart_units(&self) -> Vec<String> {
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
    pub fn is_unit_active(&self, unit_name: &str) -> bool {
        self.observed_units
            .iter()
            .any(|unit| unit.name == unit_name && matches!(unit.state, SystemdUnitState::Active))
    }
}

/// Pure plan describing how to boot and verify a NixOS closure inside `kiln-microvm`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MicroVmDeployGatePlan {
    /// Target host identity (e.g. `britton-desktop`, `aspen3`).
    pub host: String,
    /// Closure boot specification to verify.
    pub closure: ClosureBootSpec,
    /// Systemd units that must be `active` after boot.
    pub required_services: Vec<String>,
    /// Whether `kiln-factory-smoke` must exit `0`.
    pub require_smoke_pass: bool,
    /// Boot verification timeout in seconds.
    pub boot_timeout_secs: u64,
    /// vCPU count for the verification microVM.
    pub vcpu_count: u8,
    /// Memory in MiB for the verification microVM.
    pub memory_mib: u32,
}

impl MicroVmDeployGatePlan {
    /// Build a standard pre-deploy verification plan for a fleet host.
    ///
    /// Coordinator hosts (`is_coordinator == true`) require the coordinator
    /// services (`kiln-fleet.service`, `kiln-web-service.service`) in addition
    /// to the base fleet services (`mantle-rust-cache.service`, `herdr-kiln.service`).
    #[must_use]
    pub fn for_host(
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

    /// Add an extra required systemd unit (deduplicated).
    #[must_use]
    pub fn with_required_service(mut self, service: impl Into<String>) -> Self {
        let name = service.into();
        if !self.required_services.iter().any(|existing| existing == &name) {
            self.required_services.push(name);
        }
        self
    }

    /// Override the boot timeout, clamped to `[MIN_BOOT_TIMEOUT_SECS, MAX_BOOT_TIMEOUT_SECS]`.
    #[must_use]
    pub fn with_boot_timeout_secs(mut self, secs: u64) -> Self {
        self.boot_timeout_secs = secs.clamp(MIN_BOOT_TIMEOUT_SECS, MAX_BOOT_TIMEOUT_SECS);
        self
    }

    /// Validate the plan before booting a microVM.
    pub fn validate(&self) -> Result<(), BootGateVerdict> {
        self.closure.validate()
    }

    /// Purely evaluate a collected [`SystemdUnitAudit`] against this plan.
    #[must_use]
    pub fn evaluate(&self, audit: &SystemdUnitAudit) -> BootGateVerdict {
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
pub enum BootGateVerdict {
    /// Closure path is valid, zero failed/auto-restart units, all required
    /// services are active, and `kiln-factory-smoke` passed.
    Pass,
    /// One or more systemd units entered the `failed` state.
    FailedUnits(Vec<String>),
    /// One or more systemd units are crash-looping in `auto-restart`.
    AutoRestartUnits(Vec<String>),
    /// One or more required services are not `active`.
    MissingRequiredService(Vec<String>),
    /// `kiln-factory-smoke` failed or did not run.
    SmokeCheckFailed {
        exit_code: Option<i32>,
        detail: String,
    },
    /// Closure store path failed `/nix/store/...` safety validation.
    InvalidClosurePath { path: String, reason: String },
}

impl BootGateVerdict {
    /// True iff the pre-deploy microVM boot gate passed.
    #[must_use]
    pub const fn is_pass(&self) -> bool {
        matches!(self, Self::Pass)
    }

    /// Stable, operator-readable one-line summary for logs and CLI output.
    #[must_use]
    pub fn summary(&self) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_CLOSURE: &str =
        "/nix/store/0123456789abcdef0123456789abcdef-nixos-system-britton-desktop-25.05";

    fn healthy_worker_audit() -> SystemdUnitAudit {
        SystemdUnitAudit {
            observed_units: vec![
                ObservedUnit::new("mantle-rust-cache.service", SystemdUnitState::Active),
                ObservedUnit::new("herdr-kiln.service", SystemdUnitState::Active),
            ],
            failed_units: Vec::new(),
            auto_restart_units: Vec::new(),
            smoke_exit_code: Some(0),
            smoke_detail: Some("ALL CHECKS PASSED".to_owned()),
        }
    }

    fn healthy_coordinator_audit() -> SystemdUnitAudit {
        let mut audit = healthy_worker_audit();
        audit.observed_units.push(ObservedUnit::new(
            "kiln-fleet.service",
            SystemdUnitState::Active,
        ));
        audit.observed_units.push(ObservedUnit::new(
            "kiln-web-service.service",
            SystemdUnitState::Active,
        ));
        audit
    }

    #[test]
    fn valid_worker_and_coordinator_plans_pass() {
        let worker_plan =
            MicroVmDeployGatePlan::for_host("aspen3", ClosureBootSpec::new(VALID_CLOSURE), false);
        let worker_verdict = worker_plan.evaluate(&healthy_worker_audit());
        assert_eq!(worker_verdict, BootGateVerdict::Pass);
        assert!(worker_verdict.is_pass());
        assert!(worker_verdict.summary().starts_with("PASS:"));

        let coord_plan = MicroVmDeployGatePlan::for_host(
            "britton-desktop",
            ClosureBootSpec::new(VALID_CLOSURE).with_kernel_args("loglevel=4"),
            true,
        );
        let coord_verdict = coord_plan.evaluate(&healthy_coordinator_audit());
        assert_eq!(coord_verdict, BootGateVerdict::Pass);
    }

    #[test]
    fn invalid_closure_paths_are_rejected() {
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
            let plan = MicroVmDeployGatePlan::for_host("aspen3", ClosureBootSpec::new(path), false);
            let verdict = plan.evaluate(&healthy_worker_audit());
            assert!(
                matches!(verdict, BootGateVerdict::InvalidClosurePath { .. }),
                "expected InvalidClosurePath for {path:?}, got {verdict:?}"
            );
            assert!(!verdict.is_pass());
        }
    }

    #[test]
    fn failed_units_fail_gate_and_are_sorted_and_deduped() {
        let plan =
            MicroVmDeployGatePlan::for_host("aspen3", ClosureBootSpec::new(VALID_CLOSURE), false);
        let mut audit = healthy_worker_audit();
        audit.failed_units = vec!["zeta.service".to_owned(), "alpha.service".to_owned()];
        audit
            .observed_units
            .push(ObservedUnit::new("alpha.service", SystemdUnitState::Failed));

        let verdict = plan.evaluate(&audit);
        assert_eq!(
            verdict,
            BootGateVerdict::FailedUnits(vec![
                "alpha.service".to_owned(),
                "zeta.service".to_owned(),
            ])
        );
        assert!(verdict.summary().contains("alpha.service, zeta.service"));
    }

    #[test]
    fn auto_restart_units_fail_gate() {
        let plan =
            MicroVmDeployGatePlan::for_host("aspen3", ClosureBootSpec::new(VALID_CLOSURE), false);
        let mut audit = healthy_worker_audit();
        audit.observed_units.push(ObservedUnit::new(
            "herdr-kiln.service",
            SystemdUnitState::AutoRestart,
        ));
        audit.auto_restart_units.push("crashy.service".to_owned());

        let verdict = plan.evaluate(&audit);
        assert_eq!(
            verdict,
            BootGateVerdict::AutoRestartUnits(vec![
                "crashy.service".to_owned(),
                "herdr-kiln.service".to_owned(),
            ])
        );
        assert!(verdict.summary().contains("auto-restart"));
    }

    #[test]
    fn missing_required_service_fails_gate() {
        let coord_plan = MicroVmDeployGatePlan::for_host(
            "britton-desktop",
            ClosureBootSpec::new(VALID_CLOSURE),
            true,
        );
        // Worker audit lacks coordinator units kiln-fleet.service & kiln-web-service.service.
        let verdict = coord_plan.evaluate(&healthy_worker_audit());
        assert_eq!(
            verdict,
            BootGateVerdict::MissingRequiredService(vec![
                "kiln-fleet.service".to_owned(),
                "kiln-web-service.service".to_owned(),
            ])
        );
        assert!(verdict.summary().contains("kiln-fleet.service"));
    }

    #[test]
    fn smoke_check_failure_and_missing_exit_code_fail_gate() {
        let plan =
            MicroVmDeployGatePlan::for_host("aspen3", ClosureBootSpec::new(VALID_CLOSURE), false);

        let mut failed_smoke = healthy_worker_audit();
        failed_smoke.smoke_exit_code = Some(1);
        failed_smoke.smoke_detail = Some("fleet healthz returned 503".to_owned());
        let verdict = plan.evaluate(&failed_smoke);
        assert_eq!(
            verdict,
            BootGateVerdict::SmokeCheckFailed {
                exit_code: Some(1),
                detail: "fleet healthz returned 503".to_owned(),
            }
        );

        let mut missing_smoke = healthy_worker_audit();
        missing_smoke.smoke_exit_code = None;
        missing_smoke.smoke_detail = None;
        let missing_verdict = plan.evaluate(&missing_smoke);
        assert!(matches!(
            missing_verdict,
            BootGateVerdict::SmokeCheckFailed {
                exit_code: None,
                ..
            }
        ));
    }

    #[test]
    fn verdict_and_plan_round_trip_json() -> Result<(), serde_json::Error> {
        let plan = MicroVmDeployGatePlan::for_host(
            "britton-desktop",
            ClosureBootSpec::new(VALID_CLOSURE),
            true,
        )
        .with_required_service("custom.service")
        .with_boot_timeout_secs(9999);
        assert_eq!(plan.boot_timeout_secs, MAX_BOOT_TIMEOUT_SECS);

        let raw_plan = serde_json::to_string(&plan)?;
        let decoded_plan: MicroVmDeployGatePlan = serde_json::from_str(&raw_plan)?;
        assert_eq!(decoded_plan, plan);

        let verdict = BootGateVerdict::AutoRestartUnits(vec!["herdr-kiln.service".to_owned()]);
        let raw_verdict = serde_json::to_string(&verdict)?;
        let decoded_verdict: BootGateVerdict = serde_json::from_str(&raw_verdict)?;
        assert_eq!(decoded_verdict, verdict);
        Ok(())
    }
}
