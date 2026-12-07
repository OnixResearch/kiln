//! `--kvm-preflight`: a terminating diagnostic that reports whether this
//! process can act as a ChaosControl KVM guest, as JSON, without ever entering
//! the PID-1 guest loop.

use std::fs::OpenOptions;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::REQUIRED_VCPUS;

/// Schema identifier of the preflight report.
pub const KVM_PREFLIGHT_SCHEMA: &str = "kiln.chaoscontrol-kvm-preflight.v1";
/// KVM device node probed by the preflight.
pub const DEV_KVM_PATH: &str = "/dev/kvm";

/// Raw facts gathered from the environment; the report is a pure function of
/// these so every branch is unit tested without KVM hardware.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreflightFacts {
    pub dev_kvm_exists: bool,
    pub dev_kvm_read_write: bool,
    pub dev_kvm_error: Option<String>,
    pub in_vm: bool,
    pub pid1: bool,
    pub observed_vcpus: Option<u32>,
}

/// Machine-readable KVM/guest readiness report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct KvmPreflightReport {
    pub schema: String,
    pub dev_kvm_path: String,
    pub dev_kvm_exists: bool,
    pub dev_kvm_read_write: bool,
    pub in_vm: bool,
    pub pid1: bool,
    /// Whether the binary would enter the PID-1 guest loop without `--campaign`.
    pub guest_mode_selected: bool,
    pub required_vcpus: u32,
    pub observed_vcpus: Option<u32>,
    pub vcpu_constraint_satisfied: bool,
    /// True only inside a ChaosControl VM honoring the single-vCPU contract.
    pub guest_ready: bool,
    pub diagnostics: Vec<String>,
}

/// Build the report from gathered facts.
#[must_use]
pub fn build_report(facts: &PreflightFacts) -> KvmPreflightReport {
    let vcpu_constraint_satisfied = facts.observed_vcpus == Some(REQUIRED_VCPUS);
    let guest_mode_selected = facts.pid1 || facts.in_vm;
    let guest_ready = facts.in_vm && vcpu_constraint_satisfied;

    let mut diagnostics = Vec::new();
    if !facts.dev_kvm_exists {
        diagnostics.push(format!("{DEV_KVM_PATH} is absent"));
    } else if !facts.dev_kvm_read_write {
        diagnostics.push(format!(
            "{DEV_KVM_PATH} is not openable read/write: {}",
            facts
                .dev_kvm_error
                .as_deref()
                .unwrap_or("permission denied")
        ));
    }
    if !facts.in_vm {
        diagnostics.push("not running inside a ChaosControl VM (is_in_vm() == false)".to_owned());
    }
    match facts.observed_vcpus {
        Some(observed) if observed != REQUIRED_VCPUS => diagnostics.push(format!(
            "observed {observed} vCPUs; the deterministic contract requires exactly {REQUIRED_VCPUS}"
        )),
        None => diagnostics.push("vCPU count could not be determined".to_owned()),
        Some(_) => {}
    }

    KvmPreflightReport {
        schema: KVM_PREFLIGHT_SCHEMA.to_owned(),
        dev_kvm_path: DEV_KVM_PATH.to_owned(),
        dev_kvm_exists: facts.dev_kvm_exists,
        dev_kvm_read_write: facts.dev_kvm_read_write,
        in_vm: facts.in_vm,
        pid1: facts.pid1,
        guest_mode_selected,
        required_vcpus: REQUIRED_VCPUS,
        observed_vcpus: facts.observed_vcpus,
        vcpu_constraint_satisfied,
        guest_ready,
        diagnostics,
    }
}

/// Probe the live environment. Never blocks and never enters the guest loop.
#[must_use]
pub fn probe(in_vm: bool, pid1: bool) -> KvmPreflightReport {
    let exists = Path::new(DEV_KVM_PATH).exists();
    let (read_write, error) = if exists {
        match OpenOptions::new().read(true).write(true).open(DEV_KVM_PATH) {
            Ok(_) => (true, None),
            Err(error) => (false, Some(error.to_string())),
        }
    } else {
        (false, None)
    };
    let observed_vcpus = std::thread::available_parallelism()
        .ok()
        .and_then(|count| u32::try_from(count.get()).ok());
    build_report(&PreflightFacts {
        dev_kvm_exists: exists,
        dev_kvm_read_write: read_write,
        dev_kvm_error: error,
        in_vm,
        pid1,
        observed_vcpus,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(in_vm: bool, vcpus: Option<u32>, kvm: bool) -> PreflightFacts {
        PreflightFacts {
            dev_kvm_exists: kvm,
            dev_kvm_read_write: kvm,
            dev_kvm_error: None,
            in_vm,
            pid1: false,
            observed_vcpus: vcpus,
        }
    }

    #[test]
    fn guest_is_ready_only_in_a_vm_with_exactly_one_vcpu() {
        assert!(build_report(&facts(true, Some(1), true)).guest_ready);
        assert!(!build_report(&facts(true, Some(2), true)).guest_ready);
        assert!(!build_report(&facts(false, Some(1), true)).guest_ready);
        assert!(!build_report(&facts(true, None, true)).guest_ready);
    }

    #[test]
    fn missing_kvm_and_smp_are_reported_as_diagnostics() {
        let report = build_report(&facts(false, Some(8), false));
        assert!(!report.guest_ready);
        assert!(!report.vcpu_constraint_satisfied);
        assert_eq!(report.required_vcpus, REQUIRED_VCPUS);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.contains("/dev/kvm is absent"))
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.contains("observed 8 vCPUs"))
        );
    }

    #[test]
    fn live_probe_terminates_and_serializes_as_json() -> Result<(), String> {
        let report = probe(false, false);
        assert_eq!(report.schema, KVM_PREFLIGHT_SCHEMA);
        assert!(!report.guest_mode_selected);
        let rendered = serde_json::to_string(&report).map_err(|e| e.to_string())?;
        let parsed: KvmPreflightReport =
            serde_json::from_str(&rendered).map_err(|e| e.to_string())?;
        assert_eq!(parsed, report);
        Ok(())
    }
}
