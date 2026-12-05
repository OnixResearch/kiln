//! Pure FCIS KVM serial console boot-audit parser and proof report evaluator
//! for Nix-free OnixOS worker microVMs.
//!
//! Performs no I/O, process spawning, or clock reads. Scans bounded KVM serial
//! output for `KILN_ONIXOS_BOOT_AUDIT={<json>}`, composes
//! [`crate::onixos_worker::plan_onixos_worker_vm`] and
//! [`crate::onixos_worker::evaluate_boot_audit`], and produces an
//! [`OnixosSerialBootReport`] sealed with a deterministic BLAKE3
//! `boot_proof_digest`.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::onixos_worker::{
    OnixosWorkerBootAudit, OnixosWorkerBootVerdict, OnixosWorkerVmError, OnixosWorkerVmSpec,
    evaluate_boot_audit, plan_onixos_worker_vm,
};

/// Canonical schema identifier for OnixOS KVM serial boot-audit reports.
pub const ONIXOS_SERIAL_BOOT_REPORT_SCHEMA: &str = "kiln.onixos-serial-boot-report.v1";

/// Line marker prefix emitted by the OnixOS worker guest init on `ttyS0`.
pub const SERIAL_AUDIT_MARKER_PREFIX: &str = "KILN_ONIXOS_BOOT_AUDIT=";

/// Maximum accepted byte length for a captured KVM serial console log (1 MiB).
pub const MAX_SERIAL_LOG_BYTES: usize = 1024 * 1024;

/// Domain separator for deterministic BLAKE3 boot proof digests.
const BOOT_PROOF_DIGEST_DOMAIN: &str = "kiln.onixos-serial-boot-proof.v1";

/// Exhaustive error taxonomy for parsing a KVM serial console log into an
/// [`OnixosWorkerBootAudit`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "error", content = "detail", rename_all = "snake_case")]
pub enum SerialAuditError {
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

impl std::error::Error for SerialAuditError {}

/// Exhaustive error taxonomy for [`evaluate_onixos_worker_serial_boot`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "error", content = "detail", rename_all = "snake_case")]
pub enum SerialBootExecError {
    InvalidSpec(String),
    SerialAudit(SerialAuditError),
}

impl From<OnixosWorkerVmError> for SerialBootExecError {
    fn from(error: OnixosWorkerVmError) -> Self {
        Self::InvalidSpec(error.to_string())
    }
}

impl From<SerialAuditError> for SerialBootExecError {
    fn from(error: SerialAuditError) -> Self {
        Self::SerialAudit(error)
    }
}

impl fmt::Display for SerialBootExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSpec(detail) => write!(f, "invalid OnixOS worker VM spec: {detail}"),
            Self::SerialAudit(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for SerialBootExecError {}

/// Deterministic boot-audit report sealed with a BLAKE3 `boot_proof_digest`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixosSerialBootReport {
    pub schema: String,
    pub hostname: String,
    pub plan_digest: String,
    pub audit: OnixosWorkerBootAudit,
    pub verdict: OnixosWorkerBootVerdict,
    pub boot_proof_digest: String,
}

impl OnixosSerialBootReport {
    /// Returns `true` iff the underlying boot verdict is [`OnixosWorkerBootVerdict::Ready`].
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.verdict.is_ready()
    }
}

/// Evaluate observed worker microVM boot facts against its [`OnixosWorkerVmSpec`].
#[must_use]
pub fn evaluate_onixos_worker_boot(
    spec: &OnixosWorkerVmSpec,
    audit: &OnixosWorkerBootAudit,
) -> OnixosWorkerBootVerdict {
    evaluate_boot_audit(spec, audit)
}

/// Scan bounded KVM serial console output for `KILN_ONIXOS_BOOT_AUDIT={<json>}`
/// and parse it into a typed [`OnixosWorkerBootAudit`].
///
/// Rejects oversize logs (`> MAX_SERIAL_LOG_BYTES`), missing markers, malformed
/// JSON payloads, and conflicting duplicate markers. Identical repeated markers
/// (e.g. from serial echo) are accepted idempotently.
pub fn extract_boot_audit_from_serial(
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
                detail: "audit payload must be a JSON object enclosed in '{' and '}'".to_string(),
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

/// Compose [`plan_onixos_worker_vm`] and [`evaluate_onixos_worker_boot`] for an
/// already-parsed [`OnixosWorkerBootAudit`], returning a sealed
/// [`OnixosSerialBootReport`].
pub fn evaluate_onixos_worker_boot_report(
    spec: &OnixosWorkerVmSpec,
    audit: OnixosWorkerBootAudit,
) -> Result<OnixosSerialBootReport, OnixosWorkerVmError> {
    let plan = plan_onixos_worker_vm(spec)?;
    let verdict = evaluate_onixos_worker_boot(spec, &audit);
    let boot_proof_digest = compute_boot_proof_digest(&plan.plan_digest, &audit, &verdict);
    Ok(OnixosSerialBootReport {
        schema: ONIXOS_SERIAL_BOOT_REPORT_SCHEMA.to_string(),
        hostname: plan.hostname,
        plan_digest: plan.plan_digest,
        audit,
        verdict,
        boot_proof_digest,
    })
}

/// Compose [`plan_onixos_worker_vm`], [`extract_boot_audit_from_serial`], and
/// [`evaluate_onixos_worker_boot`] into a deterministic, BLAKE3-sealed
/// [`OnixosSerialBootReport`].
pub fn evaluate_onixos_worker_serial_boot(
    spec: &OnixosWorkerVmSpec,
    serial_log: &str,
) -> Result<OnixosSerialBootReport, SerialBootExecError> {
    let plan = plan_onixos_worker_vm(spec)?;
    let audit = extract_boot_audit_from_serial(serial_log)?;
    let verdict = evaluate_onixos_worker_boot(spec, &audit);
    let boot_proof_digest = compute_boot_proof_digest(&plan.plan_digest, &audit, &verdict);
    Ok(OnixosSerialBootReport {
        schema: ONIXOS_SERIAL_BOOT_REPORT_SCHEMA.to_string(),
        hostname: plan.hostname,
        plan_digest: plan.plan_digest,
        audit,
        verdict,
        boot_proof_digest,
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onixos_worker::ONIXOS_WORKER_VM_SCHEMA;

    fn valid_spec() -> OnixosWorkerVmSpec {
        OnixosWorkerVmSpec {
            schema: ONIXOS_WORKER_VM_SCHEMA.to_string(),
            hostname: "onixos-worker-01".to_string(),
            kernel_path: "/var/lib/kiln/onixos/vmlinux".to_string(),
            initrd_path: "/var/lib/kiln/onixos/initrd.img".to_string(),
            mantle_store_image: "/var/lib/kiln/onixos/mantle-store.ext4".to_string(),
            claim_fence_epoch: 4147,
            tailscale_address: "100.101.42.7".to_string(),
            cas_peers_file: "/etc/kiln/mantle-cas-peers.json".to_string(),
            nix_required: false,
            vcpus: 4,
            memory_mib: 2048,
        }
    }

    fn clean_audit_json() -> &'static str {
        r#"{"mantle_store_mounted":true,"rust_cache_socket_ready":true,"herdr_active":true,"branchfs_fuse_ready":true,"nix_daemon_absent":true,"failed_services":[]}"#
    }

    #[test]
    fn clean_serial_boot_produces_ready_report_with_deterministic_proof_digest()
    -> Result<(), Box<dyn std::error::Error>> {
        let spec = valid_spec();
        let serial_log = format!(
            "[    0.000000] Linux version 6.12.0-onixos\r\n\
             [    0.421000] onixos-init: mounted /mantle/store\r\n\
             [    0.892000] {SERIAL_AUDIT_MARKER_PREFIX}{}\r\n\
             [    0.900000] onixos-init: ready\r\n",
            clean_audit_json()
        );

        let report_a = evaluate_onixos_worker_serial_boot(&spec, &serial_log)?;
        let report_b = evaluate_onixos_worker_serial_boot(&spec, &serial_log)?;
        assert_eq!(report_a, report_b);
        assert_eq!(report_a.schema, ONIXOS_SERIAL_BOOT_REPORT_SCHEMA);
        assert_eq!(report_a.hostname, "onixos-worker-01");
        assert!(report_a.is_ready());
        assert_eq!(report_a.verdict, OnixosWorkerBootVerdict::Ready);
        assert!(crate::is_identity(&report_a.plan_digest));
        assert!(crate::is_identity(&report_a.boot_proof_digest));
        assert_ne!(report_a.plan_digest, report_a.boot_proof_digest);

        // JSON roundtrip preserves every field.
        let encoded = serde_json::to_string(&report_a)?;
        let decoded: OnixosSerialBootReport = serde_json::from_str(&encoded)?;
        assert_eq!(report_a, decoded);
        Ok(())
    }

    #[test]
    fn identical_duplicate_markers_are_accepted_idempotently()
    -> Result<(), Box<dyn std::error::Error>> {
        let serial_log = format!(
            "{SERIAL_AUDIT_MARKER_PREFIX}{}\n{SERIAL_AUDIT_MARKER_PREFIX}{}\n",
            clean_audit_json(),
            clean_audit_json()
        );
        let audit = extract_boot_audit_from_serial(&serial_log)?;
        assert!(audit.nix_daemon_absent);
        assert!(audit.mantle_store_mounted);
        Ok(())
    }

    #[test]
    fn nix_contamination_in_serial_log_yields_nix_contamination_verdict()
    -> Result<(), Box<dyn std::error::Error>> {
        let spec = valid_spec();
        let serial_log = format!(
            "booting onixos...\n\
             {SERIAL_AUDIT_MARKER_PREFIX}{{\"mantle_store_mounted\":true,\"rust_cache_socket_ready\":true,\"herdr_active\":true,\"branchfs_fuse_ready\":true,\"nix_daemon_absent\":false,\"failed_services\":[]}}\n"
        );
        let report = evaluate_onixos_worker_serial_boot(&spec, &serial_log)?;
        assert!(!report.is_ready());
        assert_eq!(
            report.verdict,
            OnixosWorkerBootVerdict::NixContaminationDetected
        );
        assert!(crate::is_identity(&report.boot_proof_digest));

        // Proof digest differs from a clean boot.
        let clean_report = evaluate_onixos_worker_serial_boot(
            &spec,
            &format!("{SERIAL_AUDIT_MARKER_PREFIX}{}\n", clean_audit_json()),
        )?;
        assert_ne!(report.boot_proof_digest, clean_report.boot_proof_digest);
        Ok(())
    }

    #[test]
    fn missing_marker_is_rejected() {
        let spec = valid_spec();
        let serial_log = "[ 0.1] Linux boot\n[ 0.2] systemd-free init started\n";
        assert_eq!(
            extract_boot_audit_from_serial(serial_log),
            Err(SerialAuditError::MissingAuditMarker)
        );
        assert_eq!(
            evaluate_onixos_worker_serial_boot(&spec, serial_log),
            Err(SerialBootExecError::SerialAudit(
                SerialAuditError::MissingAuditMarker
            ))
        );
    }

    #[test]
    fn corrupted_json_is_rejected_with_line_number() {
        let spec = valid_spec();
        let serial_log = format!(
            "line 1\nline 2\n{SERIAL_AUDIT_MARKER_PREFIX}{{\"mantle_store_mounted\":true,CORRUPTED}}\n"
        );
        let err = extract_boot_audit_from_serial(&serial_log);
        assert!(matches!(
            err,
            Err(SerialAuditError::MalformedAuditJson { line_number: 3, .. })
        ));

        let non_object = format!("{SERIAL_AUDIT_MARKER_PREFIX}true\n");
        assert!(matches!(
            extract_boot_audit_from_serial(&non_object),
            Err(SerialAuditError::MalformedAuditJson { line_number: 1, .. })
        ));

        let eval_err = evaluate_onixos_worker_serial_boot(&spec, &serial_log);
        assert!(matches!(
            eval_err,
            Err(SerialBootExecError::SerialAudit(
                SerialAuditError::MalformedAuditJson { line_number: 3, .. }
            ))
        ));
    }

    #[test]
    fn conflicting_duplicate_markers_are_rejected() {
        let serial_log = format!(
            "[0.5] {SERIAL_AUDIT_MARKER_PREFIX}{}\n\
             [0.9] {SERIAL_AUDIT_MARKER_PREFIX}{{\"mantle_store_mounted\":false,\"rust_cache_socket_ready\":true,\"herdr_active\":true,\"branchfs_fuse_ready\":true,\"nix_daemon_absent\":true,\"failed_services\":[]}}\n",
            clean_audit_json()
        );
        assert_eq!(
            extract_boot_audit_from_serial(&serial_log),
            Err(SerialAuditError::ConflictingAuditMarkers {
                first_line: 1,
                second_line: 2,
            })
        );
    }

    #[test]
    fn oversize_serial_log_is_rejected() {
        let spec = valid_spec();
        let oversize = "a".repeat(MAX_SERIAL_LOG_BYTES + 1);
        assert_eq!(
            extract_boot_audit_from_serial(&oversize),
            Err(SerialAuditError::OversizeSerialLog {
                actual_bytes: MAX_SERIAL_LOG_BYTES + 1,
                max_bytes: MAX_SERIAL_LOG_BYTES,
            })
        );
        assert_eq!(
            evaluate_onixos_worker_serial_boot(&spec, &oversize),
            Err(SerialBootExecError::SerialAudit(
                SerialAuditError::OversizeSerialLog {
                    actual_bytes: MAX_SERIAL_LOG_BYTES + 1,
                    max_bytes: MAX_SERIAL_LOG_BYTES,
                }
            ))
        );
    }

    #[test]
    fn invalid_spec_is_rejected_before_serial_parsing() {
        let mut bad_spec = valid_spec();
        bad_spec.nix_required = true;
        let err = evaluate_onixos_worker_serial_boot(&bad_spec, "no marker here");
        assert!(matches!(err, Err(SerialBootExecError::InvalidSpec(_))));
    }
}
