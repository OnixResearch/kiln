//! Pure FCIS wire-compatible OnixOS worker microVM planning, KVM serial
//! boot-audit extraction, and proof-report rendering for `kiln microvm-gate`.
//!
//! Keeps an exact wire- and BLAKE3-digest-compatible contract with
//! `kiln_microvm::onixos_worker` and `kiln_microvm::onixos_boot_exec` without
//! altering workspace lockfile edges. Performs no I/O.

use std::fmt;
use std::net::Ipv4Addr;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use super::core::GateOutcome;

/// Kernel boot args matching `kiln_microvm::BOOT_ARGS`.
const BOOT_ARGS: &str = "console=ttyS0 reboot=k panic=-1 pci=off quiet rdinit=/init i8042.nokbd i8042.noaux 8250.nr_uarts=1 tsc=reliable";

/// Canonical schema identifier for Nix-free OnixOS worker microVM specs.
pub(crate) const ONIXOS_WORKER_VM_SCHEMA: &str = "kiln.onixos-worker-vm.v1";

/// Canonical schema identifier for compiled Nix-free OnixOS worker microVM plans.
pub(crate) const ONIXOS_WORKER_VM_PLAN_SCHEMA: &str = "kiln.onixos-worker-vm-plan.v1";

/// Canonical schema identifier for OnixOS KVM serial boot-audit reports.
pub(crate) const ONIXOS_SERIAL_BOOT_REPORT_SCHEMA: &str = "kiln.onixos-serial-boot-report.v1";

/// Line marker prefix emitted by the OnixOS worker guest init on `ttyS0`.
pub(crate) const SERIAL_AUDIT_MARKER_PREFIX: &str = "KILN_ONIXOS_BOOT_AUDIT=";

/// Maximum accepted byte length for a captured KVM serial console log (1 MiB).
pub(crate) const MAX_SERIAL_LOG_BYTES: usize = 1024 * 1024;

/// Minimum permitted vCPU count for an OnixOS worker microVM.
const MIN_VCPUS: u16 = 1;

/// Maximum permitted vCPU count for an OnixOS worker microVM.
const MAX_VCPUS: u16 = 64;

/// Minimum permitted guest memory in MiB for an OnixOS worker microVM.
const MIN_MEMORY_MIB: u32 = 256;

/// Maximum permitted hostname length (RFC 1123 label bound).
const MAX_HOSTNAME_BYTES: usize = 63;

/// Maximum permitted path length for kernel, initrd, image, and peer config paths.
const MAX_PATH_BYTES: usize = 4_096;

/// Legacy Nix store path fragment forbidden anywhere in a Nix-free worker spec.
const NIX_STORE_FRAGMENT: &str = "/nix/store";

/// Domain separator for deterministic BLAKE3 plan digests.
const PLAN_DIGEST_DOMAIN: &str = "kiln.onixos-worker-vm-plan.v1";

/// Domain separator for deterministic BLAKE3 boot proof digests.
const BOOT_PROOF_DIGEST_DOMAIN: &str = "kiln.onixos-serial-boot-proof.v1";

/// Pure FCIS specification for booting a Nix-free OnixOS worker microVM.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OnixosWorkerVmSpec {
    pub(crate) schema: String,
    pub(crate) hostname: String,
    pub(crate) kernel_path: String,
    pub(crate) initrd_path: String,
    pub(crate) mantle_store_image: String,
    pub(crate) claim_fence_epoch: u64,
    pub(crate) tailscale_address: String,
    pub(crate) cas_peers_file: String,
    pub(crate) nix_required: bool,
    pub(crate) vcpus: u16,
    pub(crate) memory_mib: u32,
}

/// Exhaustive validation error taxonomy for [`OnixosWorkerVmSpec`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OnixosWorkerVmError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidHostname {
        hostname: String,
    },
    NixRequiredForbidden,
    NixStorePathRejected {
        field: &'static str,
        path: String,
    },
    PathTraversalRejected {
        field: &'static str,
        path: String,
    },
    InvalidPath {
        field: &'static str,
        path: String,
    },
    NonPositiveClaimFenceEpoch,
    InvalidTailscaleAddress {
        address: String,
    },
    InvalidVcpus {
        vcpus: u16,
        min: u16,
        max: u16,
    },
    InsufficientMemoryMib {
        memory_mib: u32,
        min: u32,
    },
}

impl fmt::Display for OnixosWorkerVmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(
                    f,
                    "invalid OnixOS worker VM schema: expected {expected}, got {actual}"
                )
            }
            Self::InvalidHostname { hostname } => {
                write!(f, "invalid worker hostname: {hostname:?}")
            }
            Self::NixRequiredForbidden => {
                write!(
                    f,
                    "nix_required must be false for Nix-free OnixOS worker microVMs"
                )
            }
            Self::NixStorePathRejected { field, path } => {
                write!(f, "legacy /nix/store path rejected in {field}: {path}")
            }
            Self::PathTraversalRejected { field, path } => {
                write!(f, "path traversal rejected in {field}: {path}")
            }
            Self::InvalidPath { field, path } => {
                write!(f, "invalid absolute path in {field}: {path}")
            }
            Self::NonPositiveClaimFenceEpoch => {
                write!(f, "claim_fence_epoch must be greater than zero")
            }
            Self::InvalidTailscaleAddress { address } => {
                write!(
                    f,
                    "tailscale_address must be in 100.64.0.0/10 or 127.0.0.1: {address}"
                )
            }
            Self::InvalidVcpus { vcpus, min, max } => {
                write!(f, "vcpus {vcpus} out of admitted range {min}..={max}")
            }
            Self::InsufficientMemoryMib { memory_mib, min } => {
                write!(
                    f,
                    "memory_mib {memory_mib} is below minimum required {min} MiB"
                )
            }
        }
    }
}

/// Deterministic Firecracker / ChaosControl KVM boot plan for an OnixOS worker microVM.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OnixosWorkerVmPlan {
    pub(crate) schema: String,
    pub(crate) hostname: String,
    pub(crate) kernel_path: String,
    pub(crate) initrd_path: String,
    pub(crate) mantle_store_image: String,
    pub(crate) claim_fence_epoch: u64,
    pub(crate) tailscale_address: String,
    pub(crate) cas_peers_file: String,
    pub(crate) vcpus: u16,
    pub(crate) memory_mib: u32,
    pub(crate) kernel_cmdline: String,
    pub(crate) plan_digest: String,
}

/// Observed boot-time facts from a booted Nix-free OnixOS worker microVM.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OnixosWorkerBootAudit {
    pub(crate) mantle_store_mounted: bool,
    pub(crate) rust_cache_socket_ready: bool,
    pub(crate) herdr_active: bool,
    pub(crate) branchfs_fuse_ready: bool,
    pub(crate) nix_daemon_absent: bool,
    #[serde(default)]
    pub(crate) failed_services: Vec<String>,
}

/// Exhaustive boot-audit gate verdict for a Nix-free OnixOS worker microVM.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum OnixosWorkerBootVerdict {
    Ready,
    NixContaminationDetected,
    MantleStoreUnmounted,
    ServiceNotReady(Vec<String>),
    InvalidSpec(String),
}

impl OnixosWorkerBootVerdict {
    #[must_use]
    pub(crate) const fn is_ready(&self) -> bool {
        match self {
            Self::Ready => true,
            Self::NixContaminationDetected
            | Self::MantleStoreUnmounted
            | Self::ServiceNotReady(_)
            | Self::InvalidSpec(_) => false,
        }
    }

    #[must_use]
    pub(crate) fn summary(&self) -> String {
        match self {
            Self::Ready => "PASS: OnixOS worker boot gate ready".to_owned(),
            Self::NixContaminationDetected => {
                "FAIL: Nix contamination detected (nix_daemon_absent=false)".to_owned()
            }
            Self::MantleStoreUnmounted => {
                "FAIL: /mantle/store is not mounted in OnixOS worker microVM".to_owned()
            }
            Self::ServiceNotReady(services) => {
                format!(
                    "FAIL: OnixOS worker service(s) not ready: {}",
                    services.join(", ")
                )
            }
            Self::InvalidSpec(reason) => {
                format!("FAIL: invalid OnixOS worker VM spec: {reason}")
            }
        }
    }
}

/// Exhaustive error taxonomy for parsing a KVM serial console log.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "error", content = "detail", rename_all = "snake_case")]
pub(crate) enum SerialAuditError {
    OversizeSerialLog {
        actual_bytes: usize,
        max_bytes: usize,
    },
    MissingAuditMarker,
    MalformedAuditJson {
        line_number: usize,
        detail: String,
    },
    ConflictingAuditMarkers {
        first_line: usize,
        second_line: usize,
    },
}

impl fmt::Display for SerialAuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OversizeSerialLog {
                actual_bytes,
                max_bytes,
            } => write!(
                f,
                "KVM serial log size {actual_bytes} bytes exceeds maximum bound of {max_bytes} bytes"
            ),
            Self::MissingAuditMarker => write!(
                f,
                "KVM serial log does not contain a {SERIAL_AUDIT_MARKER_PREFIX}{{...}} audit marker"
            ),
            Self::MalformedAuditJson {
                line_number,
                detail,
            } => write!(
                f,
                "malformed {SERIAL_AUDIT_MARKER_PREFIX} JSON on line {line_number}: {detail}"
            ),
            Self::ConflictingAuditMarkers {
                first_line,
                second_line,
            } => write!(
                f,
                "conflicting {SERIAL_AUDIT_MARKER_PREFIX} markers on lines {first_line} and {second_line}"
            ),
        }
    }
}

/// Exhaustive error taxonomy for OnixOS worker boot evaluation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "error", content = "detail", rename_all = "snake_case")]
pub(crate) enum SerialBootExecError {
    InvalidSpec(String),
    SerialAudit(SerialAuditError),
}

impl fmt::Display for SerialBootExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSpec(detail) => write!(f, "FAIL: invalid OnixOS worker VM spec: {detail}"),
            Self::SerialAudit(error) => write!(f, "FAIL: {error}"),
        }
    }
}

/// Deterministic boot-audit report sealed with a BLAKE3 `boot_proof_digest`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OnixosSerialBootReport {
    pub(crate) schema: String,
    pub(crate) hostname: String,
    pub(crate) plan_digest: String,
    pub(crate) audit: OnixosWorkerBootAudit,
    pub(crate) verdict: OnixosWorkerBootVerdict,
    pub(crate) boot_proof_digest: String,
}

pub(crate) fn validate_vm_spec(spec: &OnixosWorkerVmSpec) -> Result<(), OnixosWorkerVmError> {
    if spec.schema != ONIXOS_WORKER_VM_SCHEMA {
        return Err(OnixosWorkerVmError::InvalidSchema {
            expected: ONIXOS_WORKER_VM_SCHEMA,
            actual: spec.schema.clone(),
        });
    }
    validate_hostname(&spec.hostname)?;
    if spec.nix_required {
        return Err(OnixosWorkerVmError::NixRequiredForbidden);
    }
    validate_path("kernel_path", &spec.kernel_path)?;
    validate_path("initrd_path", &spec.initrd_path)?;
    validate_path("mantle_store_image", &spec.mantle_store_image)?;
    validate_path("cas_peers_file", &spec.cas_peers_file)?;
    if spec.claim_fence_epoch == 0 {
        return Err(OnixosWorkerVmError::NonPositiveClaimFenceEpoch);
    }
    validate_tailscale_address(&spec.tailscale_address)?;
    if spec.vcpus < MIN_VCPUS || spec.vcpus > MAX_VCPUS {
        return Err(OnixosWorkerVmError::InvalidVcpus {
            vcpus: spec.vcpus,
            min: MIN_VCPUS,
            max: MAX_VCPUS,
        });
    }
    if spec.memory_mib < MIN_MEMORY_MIB {
        return Err(OnixosWorkerVmError::InsufficientMemoryMib {
            memory_mib: spec.memory_mib,
            min: MIN_MEMORY_MIB,
        });
    }
    Ok(())
}

pub(crate) fn plan_onixos_worker_vm(
    spec: &OnixosWorkerVmSpec,
) -> Result<OnixosWorkerVmPlan, OnixosWorkerVmError> {
    validate_vm_spec(spec)?;

    let kernel_cmdline = format!(
        "{} onixos.nix_free=1 onixos.hostname={} onixos.mantle_store={} onixos.claim_fence_epoch={} onixos.tailscale_addr={} onixos.cas_peers={}",
        BOOT_ARGS,
        spec.hostname,
        spec.mantle_store_image,
        spec.claim_fence_epoch,
        spec.tailscale_address,
        spec.cas_peers_file,
    );

    let plan_digest = compute_plan_digest(spec, &kernel_cmdline);

    Ok(OnixosWorkerVmPlan {
        schema: ONIXOS_WORKER_VM_PLAN_SCHEMA.to_owned(),
        hostname: spec.hostname.clone(),
        kernel_path: spec.kernel_path.clone(),
        initrd_path: spec.initrd_path.clone(),
        mantle_store_image: spec.mantle_store_image.clone(),
        claim_fence_epoch: spec.claim_fence_epoch,
        tailscale_address: spec.tailscale_address.clone(),
        cas_peers_file: spec.cas_peers_file.clone(),
        vcpus: spec.vcpus,
        memory_mib: spec.memory_mib,
        kernel_cmdline,
        plan_digest,
    })
}

#[must_use]
pub(crate) fn evaluate_boot_audit(
    spec: &OnixosWorkerVmSpec,
    audit: &OnixosWorkerBootAudit,
) -> OnixosWorkerBootVerdict {
    if let Err(error) = validate_vm_spec(spec) {
        return OnixosWorkerBootVerdict::InvalidSpec(error.to_string());
    }
    if !audit.nix_daemon_absent {
        return OnixosWorkerBootVerdict::NixContaminationDetected;
    }
    if !audit.mantle_store_mounted {
        return OnixosWorkerBootVerdict::MantleStoreUnmounted;
    }

    let mut not_ready = Vec::new();
    if !audit.rust_cache_socket_ready {
        not_ready.push("mantle-rust-cache".to_owned());
    }
    if !audit.herdr_active {
        not_ready.push("herdr".to_owned());
    }
    if !audit.branchfs_fuse_ready {
        not_ready.push("kiln-branchfs-fuse".to_owned());
    }
    for service in &audit.failed_services {
        let trimmed = service.trim();
        if !trimmed.is_empty() && !not_ready.iter().any(|existing| existing == trimmed) {
            not_ready.push(trimmed.to_owned());
        }
    }
    if !not_ready.is_empty() {
        return OnixosWorkerBootVerdict::ServiceNotReady(not_ready);
    }

    OnixosWorkerBootVerdict::Ready
}

pub(crate) fn extract_boot_audit_from_serial(
    serial_log: &str,
) -> Result<OnixosWorkerBootAudit, SerialAuditError> {
    if serial_log.len() > MAX_SERIAL_LOG_BYTES {
        return Err(SerialAuditError::OversizeSerialLog {
            actual_bytes: serial_log.len(),
            max_bytes: MAX_SERIAL_LOG_BYTES,
        });
    }

    let mut found: Option<(usize, OnixosWorkerBootAudit)> = None;

    for (zero_idx, raw_line) in serial_log.lines().enumerate() {
        let line_number = zero_idx.saturating_add(1);
        let line = raw_line.trim_end_matches('\r');
        let Some((prefix, raw_payload)) = line.split_once(SERIAL_AUDIT_MARKER_PREFIX) else {
            continue;
        };
        if let Some(&prev) = prefix.as_bytes().last()
            && !prev.is_ascii_whitespace()
            && prev != b']'
            && prev != b':'
        {
            continue;
        }

        let payload = raw_payload.trim();
        if !payload.starts_with('{') || !payload.ends_with('}') {
            return Err(SerialAuditError::MalformedAuditJson {
                line_number,
                detail: "audit payload must be a JSON object enclosed in '{' and '}'".to_owned(),
            });
        }

        let parsed: OnixosWorkerBootAudit = serde_json::from_str(payload).map_err(|error| {
            SerialAuditError::MalformedAuditJson {
                line_number,
                detail: error.to_string(),
            }
        })?;

        match &found {
            None => {
                found = Some((line_number, parsed));
            }
            Some((first_line, first_audit)) => {
                if first_audit != &parsed {
                    return Err(SerialAuditError::ConflictingAuditMarkers {
                        first_line: *first_line,
                        second_line: line_number,
                    });
                }
            }
        }
    }

    match found {
        Some((_, audit)) => Ok(audit),
        None => Err(SerialAuditError::MissingAuditMarker),
    }
}

pub(crate) fn evaluate_onixos_worker_boot_report(
    spec: &OnixosWorkerVmSpec,
    audit: OnixosWorkerBootAudit,
) -> Result<OnixosSerialBootReport, SerialBootExecError> {
    let plan = plan_onixos_worker_vm(spec)
        .map_err(|error| SerialBootExecError::InvalidSpec(error.to_string()))?;
    let verdict = evaluate_boot_audit(spec, &audit);
    let boot_proof_digest = compute_boot_proof_digest(&plan.plan_digest, &audit, &verdict);
    Ok(OnixosSerialBootReport {
        schema: ONIXOS_SERIAL_BOOT_REPORT_SCHEMA.to_owned(),
        hostname: plan.hostname,
        plan_digest: plan.plan_digest,
        audit,
        verdict,
        boot_proof_digest,
    })
}

pub(crate) fn evaluate_onixos_worker_serial_boot(
    spec: &OnixosWorkerVmSpec,
    serial_log: &str,
) -> Result<OnixosSerialBootReport, SerialBootExecError> {
    let plan = plan_onixos_worker_vm(spec)
        .map_err(|error| SerialBootExecError::InvalidSpec(error.to_string()))?;
    let audit =
        extract_boot_audit_from_serial(serial_log).map_err(SerialBootExecError::SerialAudit)?;
    let verdict = evaluate_boot_audit(spec, &audit);
    let boot_proof_digest = compute_boot_proof_digest(&plan.plan_digest, &audit, &verdict);
    Ok(OnixosSerialBootReport {
        schema: ONIXOS_SERIAL_BOOT_REPORT_SCHEMA.to_owned(),
        hostname: plan.hostname,
        plan_digest: plan.plan_digest,
        audit,
        verdict,
        boot_proof_digest,
    })
}

/// Purely validate an OnixOS worker spec and emit the canonical [`OnixosWorkerVmPlan`] JSON.
#[must_use]
pub(crate) fn render_plan_only(spec: &OnixosWorkerVmSpec, is_json: bool) -> GateOutcome {
    match plan_onixos_worker_vm(spec) {
        Ok(plan) => match serde_json::to_string_pretty(&plan) {
            Ok(rendered) => GateOutcome {
                exit_code: 0,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(error) => GateOutcome {
                exit_code: 1,
                stdout: None,
                stderr: Some(format!("failed to serialize OnixosWorkerVmPlan: {error}")),
            },
        },
        Err(error) => render_exec_error(
            &SerialBootExecError::InvalidSpec(error.to_string()),
            is_json,
        ),
    }
}

/// Purely evaluate a KVM serial console log against an OnixOS worker spec.
#[must_use]
pub(crate) fn render_serial_boot(
    spec: &OnixosWorkerVmSpec,
    serial_log: &str,
    is_json: bool,
) -> GateOutcome {
    match evaluate_onixos_worker_serial_boot(spec, serial_log) {
        Ok(report) => render_report(&report, is_json),
        Err(error) => render_exec_error(&error, is_json),
    }
}

/// Purely evaluate an already-parsed [`OnixosWorkerBootAudit`] against an OnixOS worker spec.
#[must_use]
pub(crate) fn render_boot_audit(
    spec: &OnixosWorkerVmSpec,
    audit: OnixosWorkerBootAudit,
    is_json: bool,
) -> GateOutcome {
    match evaluate_onixos_worker_boot_report(spec, audit) {
        Ok(report) => render_report(&report, is_json),
        Err(error) => render_exec_error(&error, is_json),
    }
}

fn render_report(report: &OnixosSerialBootReport, is_json: bool) -> GateOutcome {
    let passed = report.verdict.is_ready();
    let exit_code = i32::from(!passed);
    if is_json {
        match serde_json::to_string_pretty(report) {
            Ok(rendered) => GateOutcome {
                exit_code,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(error) => GateOutcome {
                exit_code: 1,
                stdout: None,
                stderr: Some(format!(
                    "failed to serialize OnixosSerialBootReport: {error}"
                )),
            },
        }
    } else if passed {
        GateOutcome {
            exit_code: 0,
            stdout: Some(format!(
                "{} (hostname={}, plan_digest={}, boot_proof_digest={})",
                report.verdict.summary(),
                report.hostname,
                report.plan_digest,
                report.boot_proof_digest
            )),
            stderr: None,
        }
    } else {
        GateOutcome {
            exit_code: 1,
            stdout: None,
            stderr: Some(report.verdict.summary()),
        }
    }
}

fn render_exec_error(error: &SerialBootExecError, is_json: bool) -> GateOutcome {
    if is_json {
        match serde_json::to_string_pretty(error) {
            Ok(rendered) => GateOutcome {
                exit_code: 1,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(ser_err) => GateOutcome {
                exit_code: 1,
                stdout: None,
                stderr: Some(format!(
                    "failed to serialize SerialBootExecError: {ser_err}"
                )),
            },
        }
    } else {
        GateOutcome {
            exit_code: 1,
            stdout: None,
            stderr: Some(error.to_string()),
        }
    }
}

fn validate_hostname(hostname: &str) -> Result<(), OnixosWorkerVmError> {
    let valid = !hostname.is_empty()
        && hostname.len() <= MAX_HOSTNAME_BYTES
        && !hostname.starts_with('-')
        && !hostname.ends_with('-')
        && hostname
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if !valid {
        return Err(OnixosWorkerVmError::InvalidHostname {
            hostname: hostname.to_owned(),
        });
    }
    Ok(())
}

fn validate_path(field: &'static str, path: &str) -> Result<(), OnixosWorkerVmError> {
    if path.contains(NIX_STORE_FRAGMENT) {
        return Err(OnixosWorkerVmError::NixStorePathRejected {
            field,
            path: path.to_owned(),
        });
    }
    if path.contains('\0')
        || path.contains("//")
        || Path::new(path)
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(OnixosWorkerVmError::PathTraversalRejected {
            field,
            path: path.to_owned(),
        });
    }
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || !Path::new(path).is_absolute()
        || path
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(OnixosWorkerVmError::InvalidPath {
            field,
            path: path.to_owned(),
        });
    }
    Ok(())
}

fn validate_tailscale_address(address: &str) -> Result<Ipv4Addr, OnixosWorkerVmError> {
    let parsed: Ipv4Addr =
        address
            .parse()
            .map_err(|_| OnixosWorkerVmError::InvalidTailscaleAddress {
                address: address.to_owned(),
            })?;
    let [first, second, _, _] = parsed.octets();
    let is_cgnat_tailscale = first == 100 && (64..=127).contains(&second);
    if parsed == Ipv4Addr::LOCALHOST || is_cgnat_tailscale {
        Ok(parsed)
    } else {
        Err(OnixosWorkerVmError::InvalidTailscaleAddress {
            address: address.to_owned(),
        })
    }
}

fn compute_plan_digest(spec: &OnixosWorkerVmSpec, kernel_cmdline: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    update_str(&mut hasher, PLAN_DIGEST_DOMAIN);
    update_str(&mut hasher, &spec.schema);
    update_str(&mut hasher, &spec.hostname);
    update_str(&mut hasher, &spec.kernel_path);
    update_str(&mut hasher, &spec.initrd_path);
    update_str(&mut hasher, &spec.mantle_store_image);
    hasher.update(&spec.claim_fence_epoch.to_le_bytes());
    update_str(&mut hasher, &spec.tailscale_address);
    update_str(&mut hasher, &spec.cas_peers_file);
    hasher.update(&[u8::from(spec.nix_required)]);
    hasher.update(&spec.vcpus.to_le_bytes());
    hasher.update(&spec.memory_mib.to_le_bytes());
    update_str(&mut hasher, kernel_cmdline);
    hasher.finalize().to_hex().to_string()
}

fn compute_boot_proof_digest(
    plan_digest: &str,
    audit: &OnixosWorkerBootAudit,
    verdict: &OnixosWorkerBootVerdict,
) -> String {
    let mut hasher = blake3::Hasher::new();
    update_str(&mut hasher, BOOT_PROOF_DIGEST_DOMAIN);
    update_str(&mut hasher, plan_digest);
    hasher.update(&[
        u8::from(audit.mantle_store_mounted),
        u8::from(audit.rust_cache_socket_ready),
        u8::from(audit.herdr_active),
        u8::from(audit.branchfs_fuse_ready),
        u8::from(audit.nix_daemon_absent),
    ]);
    hasher.update(&(audit.failed_services.len() as u64).to_le_bytes());
    for service in &audit.failed_services {
        update_str(&mut hasher, service);
    }
    match verdict {
        OnixosWorkerBootVerdict::Ready => {
            hasher.update(&[0]);
        }
        OnixosWorkerBootVerdict::NixContaminationDetected => {
            hasher.update(&[1]);
        }
        OnixosWorkerBootVerdict::MantleStoreUnmounted => {
            hasher.update(&[2]);
        }
        OnixosWorkerBootVerdict::ServiceNotReady(services) => {
            hasher.update(&[3]);
            hasher.update(&(services.len() as u64).to_le_bytes());
            for service in services {
                update_str(&mut hasher, service);
            }
        }
        OnixosWorkerBootVerdict::InvalidSpec(reason) => {
            hasher.update(&[4]);
            update_str(&mut hasher, reason);
        }
    }
    hasher.finalize().to_hex().to_string()
}

fn update_str(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}
