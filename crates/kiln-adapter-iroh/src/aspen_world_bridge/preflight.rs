use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use onix_fleet_wire_core::hex::is_canonical_blake3_hex;
use serde::{Deserialize, Serialize};

use super::promotion_proof::compute_promotion_proof_bundle_blake3;
use super::systemd_dag::{domain_blake3_canonical_json, finalize_dag_report};
use super::systemd_loader::load_systemd_units_and_fstab;
use super::systemd_parse::{
    LoadedGenerationUnits, SystemdDagReport, read_bounded_utf8_allowing_unit_symlink,
    resolve_unit_alias, split_systemd_tokens,
};
use super::{
    BOOT_BLESS_POLICY_SCHEMA, EXPECTED_KEXEC_WATCHDOG_SEC, EXPECTED_REBOOT_WATCHDOG_SEC,
    EXPECTED_RUNTIME_WATCHDOG_SEC, FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA,
    FLEET_PROMOTION_PROOF_DOMAIN, GENERATION_CONTENT_DIGEST_DOMAIN,
    GENERATION_PREFLIGHT_PROOF_DOMAIN, GENERATION_PREFLIGHT_REPORT_SCHEMA,
    GENESIS_WORLD_HEAD_BLAKE3, MAX_CONFIG_FILE_BYTES, MAX_HOST_NAME_BYTES,
};

// ---------------------------------------------------------------------------
// 2. Generation Preflight, Content Binding, Strict Ed25519 Auth & Aspen Wire Adapter
// ---------------------------------------------------------------------------

/// Result of one named generation preflight invariant check.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreflightCheckResult {
    pub check_id: String,
    pub passed: bool,
    pub detail: String,
}

/// Optional metadata attached when emitting a [`FleetPromotionProofBundle`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreflightOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_override: Option<String>,
    #[serde(default)]
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qemu_gate_receipt_digest: Option<String>,
}

/// Deterministic content-bound, BLAKE3-addressed, Ed25519-signable promotion proof bundle
/// produced by Kiln's static systemd DAG + preflight verifiers.
///
/// Use [`FleetPromotionProofBundle::to_aspen_world_promotion_wire`] to adapt a verified
/// Kiln proof bundle into Aspen's `molten-fleet-world` JSON wire format.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetPromotionProofBundle {
    pub schema: String,
    pub host: String,
    pub epoch: u64,
    /// Canonicalized absolute path to the verified generation directory.
    pub generation_path: String,
    /// Domain-separated BLAKE3 digest over all parsed systemd units, drop-ins, masks,
    /// `/etc/fstab`, `sshd_config`, `artifacts.plan`, and `boot-bless-policy.json`.
    pub generation_content_blake3: String,
    pub systemd_dag_passed: bool,
    pub systemd_dag_proof_digest: String,
    pub config_preflight_passed: bool,
    pub config_preflight_proof_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qemu_gate_receipt_digest: Option<String>,
    pub bundle_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_ed25519: Option<String>,
}

/// Explicit wire adapter mirroring Aspen `molten_fleet_world::QemuGateReceipt`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenQemuGateReceiptWire {
    pub receipt_digest: String,
    pub gates_passed_mask: u16,
}

/// Explicit wire adapter mirroring Aspen `molten_fleet_world::PromotionProofBundleInput`
/// (`blake3:`-prefixed digests, strict single-step `target_epoch == expected_current_epoch + 1`,
/// and QEMU Gate 1–11 mask `0x07FF`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenWorldPromotionWireBundle {
    pub target_host: String,
    pub candidate_generation_id: String,
    pub candidate_generation_seq: u64,
    pub candidate_generation_digest: String,
    pub expected_current_epoch: u64,
    pub target_epoch: u64,
    pub systemd_dag_cycle_free_proof: String,
    pub config_preflight_proof: String,
    pub qemu_gate_receipt: AspenQemuGateReceiptWire,
}

/// Combined static systemd DAG + generation configuration preflight report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GenerationPreflightReport {
    pub schema: String,
    pub passed: bool,
    pub host: String,
    pub dag_report: SystemdDagReport,
    pub checks: Vec<PreflightCheckResult>,
    pub preflight_proof_digest: String,
    pub proof_bundle: FleetPromotionProofBundle,
}

#[derive(Debug, Deserialize)]
struct BootBlessWatchdogConfig {
    runtime_watchdog_sec: Option<String>,
    reboot_watchdog_sec: Option<String>,
    kexec_watchdog_sec: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BootBlessPolicyDoc {
    schema: Option<String>,
    host: Option<String>,
    watchdog: Option<BootBlessWatchdogConfig>,
}

fn parse_sshd_host_keys(raw: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (directive, rest) = if let Some((k, v)) = trimmed.split_once('=') {
            (k.trim(), v.trim())
        } else {
            let mut parts = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
            let Some(k) = parts.next() else {
                continue;
            };
            let v = parts.next().unwrap_or("").trim();
            (k, v)
        };
        if directive.eq_ignore_ascii_case("HostKey") {
            let token = rest
                .split_ascii_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .trim_matches('\'');
            if !token.is_empty() {
                keys.push(token.to_owned());
            }
        }
    }
    keys
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DeclaredArtifactEntry {
    artifact_ref: String,
    target_path: String,
}

fn parse_artifacts_plan(raw: &str) -> Vec<DeclaredArtifactEntry> {
    let mut entries = Vec::new();
    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_ascii_whitespace().collect();
        let artifact_ref = tokens.first().copied().unwrap_or("").to_owned();
        let target_path = tokens
            .get(2)
            .copied()
            .filter(|t| t.starts_with('/'))
            .or_else(|| {
                tokens
                    .iter()
                    .copied()
                    .find(|t| t.starts_with("/run/artifacts/"))
            })
            .unwrap_or("")
            .to_owned();
        if !artifact_ref.is_empty() || !target_path.is_empty() {
            entries.push(DeclaredArtifactEntry {
                artifact_ref,
                target_path,
            });
        }
    }
    entries
}

fn check_sshd_host_keys(
    generation_dir: &Path,
    content_entries: &mut BTreeMap<String, Vec<u8>>,
) -> PreflightCheckResult {
    let sshd_config_path = generation_dir.join("etc/ssh/sshd_config");
    let mut host_keys = Vec::new();

    if sshd_config_path.exists() {
        match read_bounded_utf8_allowing_unit_symlink(&sshd_config_path, MAX_CONFIG_FILE_BYTES) {
            Ok(content) => {
                let _ = content_entries.insert(
                    "etc/ssh/sshd_config".to_owned(),
                    content.as_bytes().to_vec(),
                );
                host_keys.extend(parse_sshd_host_keys(&content));
            }
            Err(err) => {
                return PreflightCheckResult {
                    check_id: "sshd_host_keys".to_owned(),
                    passed: false,
                    detail: format!("failed to read etc/ssh/sshd_config: {err}"),
                };
            }
        }
    }

    let sshd_dropin_dir = generation_dir.join("etc/ssh/sshd_config.d");
    if sshd_dropin_dir.is_dir() {
        match fs::read_dir(&sshd_dropin_dir) {
            Ok(entries) => {
                let mut files: Vec<PathBuf> = Vec::new();
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(std::ffi::OsStr::to_str) == Some("conf")
                        && path.is_file()
                    {
                        files.push(path);
                    }
                }
                files.sort();
                for conf_path in files {
                    match read_bounded_utf8_allowing_unit_symlink(&conf_path, MAX_CONFIG_FILE_BYTES)
                    {
                        Ok(content) => {
                            if let Some(fname) =
                                conf_path.file_name().and_then(std::ffi::OsStr::to_str)
                            {
                                let _ = content_entries.insert(
                                    format!("etc/ssh/sshd_config.d/{fname}"),
                                    content.as_bytes().to_vec(),
                                );
                            }
                            host_keys.extend(parse_sshd_host_keys(&content));
                        }
                        Err(err) => {
                            return PreflightCheckResult {
                                check_id: "sshd_host_keys".to_owned(),
                                passed: false,
                                detail: format!("failed to read '{}': {err}", conf_path.display()),
                            };
                        }
                    }
                }
            }
            Err(err) => {
                return PreflightCheckResult {
                    check_id: "sshd_host_keys".to_owned(),
                    passed: false,
                    detail: format!("failed to list etc/ssh/sshd_config.d: {err}"),
                };
            }
        }
    }

    let artifacts_plan_path = generation_dir.join("artifacts.plan");
    let plan_entries = if artifacts_plan_path.exists() {
        match read_bounded_utf8_allowing_unit_symlink(&artifacts_plan_path, MAX_CONFIG_FILE_BYTES) {
            Ok(raw) => {
                let _ =
                    content_entries.insert("artifacts.plan".to_owned(), raw.as_bytes().to_vec());
                parse_artifacts_plan(&raw)
            }
            Err(err) => {
                return PreflightCheckResult {
                    check_id: "sshd_host_keys".to_owned(),
                    passed: false,
                    detail: format!("failed to read artifacts.plan: {err}"),
                };
            }
        }
    } else {
        Vec::new()
    };

    let artifact_host_keys: Vec<&String> = host_keys
        .iter()
        .filter(|path| path.starts_with("/run/artifacts/"))
        .collect();
    if artifact_host_keys.is_empty() {
        return PreflightCheckResult {
            check_id: "sshd_host_keys".to_owned(),
            passed: true,
            detail: format!(
                "checked {} HostKey directive(s); none depend on /run/artifacts",
                host_keys.len()
            ),
        };
    }

    let mut missing = Vec::new();
    for key_path in &artifact_host_keys {
        let is_openssh_artifact = key_path.starts_with("/run/artifacts/openssh/");
        let declared = plan_entries.iter().any(|entry| {
            entry.target_path == **key_path
                && (!is_openssh_artifact
                    || entry.artifact_ref.starts_with("openssh/")
                    || entry.artifact_ref == "openssh")
        });
        if !declared {
            missing.push((*key_path).clone());
        }
    }

    if missing.is_empty() {
        PreflightCheckResult {
            check_id: "sshd_host_keys".to_owned(),
            passed: true,
            detail: format!(
                "all {} /run/artifacts HostKey path(s) declared in artifacts.plan",
                artifact_host_keys.len()
            ),
        }
    } else {
        let plan_state = if plan_entries.is_empty() {
            "artifacts.plan is empty or missing"
        } else {
            "missing matching declaration in artifacts.plan"
        };
        PreflightCheckResult {
            check_id: "sshd_host_keys".to_owned(),
            passed: false,
            detail: format!(
                "sshd_config HostKey path(s) [{}] not provisioned ({plan_state})",
                missing.join(", ")
            ),
        }
    }
}

fn exec_start_has_authority_key_flag(exec_lines: &[String]) -> bool {
    for line in exec_lines {
        let tokens = split_systemd_tokens(line);
        let mut idx = 0usize;
        while let Some(tok) = tokens.get(idx) {
            if let Some(val) = tok.strip_prefix("--authority-key=")
                && !val.is_empty()
            {
                return true;
            }
            if let Some(val) = tok.strip_prefix("--authority-keys-file=")
                && !val.is_empty()
            {
                return true;
            }
            if (tok == "--authority-key" || tok == "--authority-keys-file")
                && let Some(next_val) = tokens.get(idx.saturating_add(1))
                && !next_val.is_empty()
                && !next_val.starts_with('-')
            {
                return true;
            }
            idx = idx.saturating_add(1);
        }
    }
    false
}

fn check_onixos_converged_authority(loaded: &LoadedGenerationUnits) -> PreflightCheckResult {
    const UNIT_NAME: &str = "onixos-converged.service";
    let canonical = resolve_unit_alias(UNIT_NAME, &loaded.unit_aliases);
    if loaded.masked_units.contains(&canonical) {
        return PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: true,
            detail: "onixos-converged.service is masked (/dev/null)".to_owned(),
        };
    }
    let Some(unit) = loaded.units.get(&canonical) else {
        return PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: true,
            detail: "onixos-converged.service is not enabled in generation".to_owned(),
        };
    };
    if unit.exec_start.is_empty() {
        return PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: false,
            detail: "onixos-converged.service is enabled but missing ExecStart=".to_owned(),
        };
    }
    if exec_start_has_authority_key_flag(&unit.exec_start) {
        PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: true,
            detail:
                "onixos-converged.service ExecStart configures --authority-key or --authority-keys-file"
                    .to_owned(),
        }
    } else {
        PreflightCheckResult {
            check_id: "onixos_converged_authority".to_owned(),
            passed: false,
            detail:
                "onixos-converged.service ExecStart is missing --authority-key or --authority-keys-file"
                    .to_owned(),
        }
    }
}

fn check_nix_gc_masked(generation_dir: &Path) -> PreflightCheckResult {
    let required_masked = ["nix-gc.service", "nix-gc.timer"];
    let mut problems = Vec::new();
    for unit_name in required_masked {
        let unit_path = generation_dir.join("etc/systemd/system").join(unit_name);
        match fs::symlink_metadata(&unit_path) {
            Ok(meta) => {
                if !meta.file_type().is_symlink() {
                    problems.push(format!(
                        "{unit_name} exists but is not a symlink to /dev/null"
                    ));
                } else {
                    match fs::read_link(&unit_path) {
                        Ok(target) if target == Path::new("/dev/null") => {}
                        Ok(target) => problems.push(format!(
                            "{unit_name} symlinks to '{}' instead of /dev/null",
                            target.display()
                        )),
                        Err(err) => problems.push(format!(
                            "failed to read symlink target for {unit_name}: {err}"
                        )),
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                problems.push(format!(
                    "{unit_name} is not masked (missing symlink to /dev/null)"
                ));
            }
            Err(err) => {
                problems.push(format!("failed to stat {unit_name}: {err}"));
            }
        }
    }

    if problems.is_empty() {
        PreflightCheckResult {
            check_id: "nix_gc_masked".to_owned(),
            passed: true,
            detail: "nix-gc.service and nix-gc.timer are both masked to /dev/null".to_owned(),
        }
    } else {
        PreflightCheckResult {
            check_id: "nix_gc_masked".to_owned(),
            passed: false,
            detail: problems.join("; "),
        }
    }
}

fn check_boot_bless_policy(
    generation_dir: &Path,
    content_entries: &mut BTreeMap<String, Vec<u8>>,
) -> (PreflightCheckResult, Option<String>) {
    let policy_path = generation_dir.join("etc/onix/boot-bless-policy.json");
    let raw = match read_bounded_utf8_allowing_unit_symlink(&policy_path, MAX_CONFIG_FILE_BYTES) {
        Ok(content) => {
            let _ = content_entries.insert(
                "etc/onix/boot-bless-policy.json".to_owned(),
                content.as_bytes().to_vec(),
            );
            content
        }
        Err(err) => {
            return (
                PreflightCheckResult {
                    check_id: "boot_bless_watchdog".to_owned(),
                    passed: false,
                    detail: format!("failed to read etc/onix/boot-bless-policy.json: {err}"),
                },
                None,
            );
        }
    };

    let doc: BootBlessPolicyDoc = match serde_json::from_str(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            return (
                PreflightCheckResult {
                    check_id: "boot_bless_watchdog".to_owned(),
                    passed: false,
                    detail: format!("invalid JSON in etc/onix/boot-bless-policy.json: {err}"),
                },
                None,
            );
        }
    };

    let detected_host = doc.host.clone().filter(|h| !h.trim().is_empty());
    let mut problems = Vec::new();
    match doc.schema.as_deref() {
        Some(BOOT_BLESS_POLICY_SCHEMA) => {}
        Some(other) => problems.push(format!(
            "schema '{other}' does not match expected '{BOOT_BLESS_POLICY_SCHEMA}'"
        )),
        None => problems.push(format!(
            "missing required schema '{BOOT_BLESS_POLICY_SCHEMA}'"
        )),
    }

    match doc.watchdog {
        Some(wd) => {
            if wd.runtime_watchdog_sec.as_deref() != Some(EXPECTED_RUNTIME_WATCHDOG_SEC) {
                problems.push(format!(
                    "runtime_watchdog_sec={:?} (expected '{EXPECTED_RUNTIME_WATCHDOG_SEC}')",
                    wd.runtime_watchdog_sec
                ));
            }
            if wd.reboot_watchdog_sec.as_deref() != Some(EXPECTED_REBOOT_WATCHDOG_SEC) {
                problems.push(format!(
                    "reboot_watchdog_sec={:?} (expected '{EXPECTED_REBOOT_WATCHDOG_SEC}')",
                    wd.reboot_watchdog_sec
                ));
            }
            if wd.kexec_watchdog_sec.as_deref() != Some(EXPECTED_KEXEC_WATCHDOG_SEC) {
                problems.push(format!(
                    "kexec_watchdog_sec={:?} (expected '{EXPECTED_KEXEC_WATCHDOG_SEC}')",
                    wd.kexec_watchdog_sec
                ));
            }
        }
        None => {
            problems.push("missing required 'watchdog' object".to_owned());
        }
    }

    let result = if problems.is_empty() {
        PreflightCheckResult {
            check_id: "boot_bless_watchdog".to_owned(),
            passed: true,
            detail: format!(
                "boot-bless-policy.json watchdog verified ({EXPECTED_RUNTIME_WATCHDOG_SEC}/{EXPECTED_REBOOT_WATCHDOG_SEC}/{EXPECTED_KEXEC_WATCHDOG_SEC})"
            ),
        }
    } else {
        PreflightCheckResult {
            check_id: "boot_bless_watchdog".to_owned(),
            passed: false,
            detail: problems.join("; "),
        }
    };

    (result, detected_host)
}

fn compute_content_entries_blake3(entries: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(GENERATION_CONTENT_DIGEST_DOMAIN.as_bytes());
    hasher.update(b"\0");
    let count_u64 = u64::try_from(entries.len()).unwrap_or(u64::MAX);
    hasher.update(&count_u64.to_le_bytes());
    for (rel_path, bytes) in entries {
        let path_len = u64::try_from(rel_path.len()).unwrap_or(u64::MAX);
        hasher.update(&path_len.to_le_bytes());
        hasher.update(rel_path.as_bytes());
        let body_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        hasher.update(&body_len.to_le_bytes());
        hasher.update(bytes);
    }
    hasher.finalize().to_hex().to_string()
}

/// Compute the canonical content BLAKE3 digest of all systemd unit, drop-in, mask,
/// `/etc/fstab`, `sshd_config`, `artifacts.plan`, and `boot-bless-policy.json` inputs
/// inside `generation_dir`.
#[must_use]
pub fn compute_generation_content_blake3(generation_dir: &Path) -> String {
    let mut loaded = load_systemd_units_and_fstab(generation_dir);
    let _ = check_sshd_host_keys(generation_dir, &mut loaded.raw_content_entries);
    let _ = check_boot_bless_policy(generation_dir, &mut loaded.raw_content_entries);
    compute_content_entries_blake3(&loaded.raw_content_entries)
}

fn detect_generation_host(generation_dir: &Path, policy_host: Option<String>) -> String {
    if let Some(host) = policy_host
        && is_valid_host_identifier(&host)
    {
        return host;
    }
    let hostname_path = generation_dir.join("etc/hostname");
    if let Ok(raw) = read_bounded_utf8_allowing_unit_symlink(&hostname_path, 256) {
        let trimmed = raw.trim();
        if is_valid_host_identifier(trimmed) {
            return trimmed.to_owned();
        }
    }
    "unknown".to_owned()
}

pub(super) fn is_valid_host_identifier(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_HOST_NAME_BYTES
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !host.starts_with('.')
        && !host.contains("..")
}

pub(super) fn is_non_zero_blake3_hex(digest: &str) -> bool {
    is_canonical_blake3_hex(digest) && digest != GENESIS_WORLD_HEAD_BLAKE3
}

/// Run the full static systemd DAG verifier plus all OnixOS generation preflight checks
/// (`sshd_config` vs `artifacts.plan`, `onixos-converged.service` authority key,
/// `nix-gc` masking, and `boot-bless-policy.json` watchdog policy), emitting a
/// content-bound deterministic BLAKE3-addressed [`FleetPromotionProofBundle`].
#[must_use]
pub fn verify_generation_preflight(generation_dir: &Path) -> GenerationPreflightReport {
    verify_generation_preflight_with_options(generation_dir, &PreflightOptions::default())
}

/// Variant of [`verify_generation_preflight`] accepting explicit host, epoch, and
/// optional QEMU Gate 1–11 receipt digest.
#[must_use]
pub fn verify_generation_preflight_with_options(
    generation_dir: &Path,
    options: &PreflightOptions,
) -> GenerationPreflightReport {
    let mut loaded = load_systemd_units_and_fstab(generation_dir);
    let dag_report = finalize_dag_report(&loaded);
    let dag_passed = dag_report.passed;
    let dag_proof_digest = dag_report.proof_digest_blake3.clone();

    let sshd_check = check_sshd_host_keys(generation_dir, &mut loaded.raw_content_entries);
    let converged_check = check_onixos_converged_authority(&loaded);
    let nix_gc_check = check_nix_gc_masked(generation_dir);
    let (watchdog_check, policy_host) =
        check_boot_bless_policy(generation_dir, &mut loaded.raw_content_entries);

    let generation_content_blake3 = compute_content_entries_blake3(&loaded.raw_content_entries);
    let canonical_generation_path = fs::canonicalize(generation_dir)
        .unwrap_or_else(|_| generation_dir.to_path_buf())
        .display()
        .to_string();

    let checks = vec![sshd_check, converged_check, nix_gc_check, watchdog_check];
    let config_preflight_passed = checks.iter().all(|c| c.passed);
    let host = match options.host_override.as_deref() {
        Some(explicit) if is_valid_host_identifier(explicit) => explicit.to_owned(),
        _ => detect_generation_host(generation_dir, policy_host),
    };

    let preflight_payload = serde_json::json!({
        "schema": GENERATION_PREFLIGHT_REPORT_SCHEMA,
        "host": host,
        "generation_content_blake3": generation_content_blake3,
        "config_preflight_passed": config_preflight_passed,
        "checks": checks,
    });
    let preflight_proof_digest =
        domain_blake3_canonical_json(GENERATION_PREFLIGHT_PROOF_DOMAIN, &preflight_payload)
            .unwrap_or_else(|_| {
                let mut hasher = blake3::Hasher::new();
                hasher.update(GENERATION_PREFLIGHT_PROOF_DOMAIN.as_bytes());
                hasher.update(b"\0fallback");
                hasher.finalize().to_hex().to_string()
            });

    let mut proof_bundle = FleetPromotionProofBundle {
        schema: FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA.to_owned(),
        host: host.clone(),
        epoch: options.epoch,
        generation_path: canonical_generation_path,
        generation_content_blake3,
        systemd_dag_passed: dag_passed,
        systemd_dag_proof_digest: dag_proof_digest,
        config_preflight_passed,
        config_preflight_proof_digest: preflight_proof_digest.clone(),
        qemu_gate_receipt_digest: options.qemu_gate_receipt_digest.clone(),
        bundle_blake3: String::new(),
        signer_public_key: None,
        signature_ed25519: None,
    };
    proof_bundle.bundle_blake3 = compute_promotion_proof_bundle_blake3(&proof_bundle)
        .unwrap_or_else(|_| {
            let mut hasher = blake3::Hasher::new();
            hasher.update(FLEET_PROMOTION_PROOF_DOMAIN.as_bytes());
            hasher.update(b"\0fallback");
            hasher.finalize().to_hex().to_string()
        });

    let passed = dag_passed && config_preflight_passed;

    GenerationPreflightReport {
        schema: GENERATION_PREFLIGHT_REPORT_SCHEMA.to_owned(),
        passed,
        host,
        dag_report,
        checks,
        preflight_proof_digest,
        proof_bundle,
    }
}
