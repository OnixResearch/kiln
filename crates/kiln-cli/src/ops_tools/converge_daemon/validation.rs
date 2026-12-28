//! Pure validation, digest, and parser helpers for `converge_daemon`.

use std::path::{Path, PathBuf};

use kiln_adapter_iroh::{FleetStateError, validate_nix_store_path};

use super::config::{
    BLAKE3_HEX_LEN, ConvergeDaemonError, DEFAULT_NIX_STORE_DIR, MAX_COLLECTED_FAILED_UNITS_USIZE,
    MAX_PROFILE_NAME_BYTES, MAX_URI_BYTES,
};
use crate::ops_tools::iroh_converge::validate_nonflag_cli_arg;

/// Compute the canonical generation BLAKE3 identity for a validated `/nix/store/<32char>-<name>` path.
///
/// # Errors
/// Returns [`ConvergeDaemonError::FleetState`] if `gen_store_path` is not a valid Nix store path.
pub fn compute_generation_path_blake3(gen_store_path: &str) -> Result<String, ConvergeDaemonError> {
    validate_nix_store_path(gen_store_path, "gen_store_path")?;
    Ok(blake3::hash(gen_store_path.as_bytes()).to_hex().to_string())
}

/// Validate a `--nix-copy-from` URI fail-closed (no leading `-`, no whitespace/controls).
///
/// # Errors
/// Returns [`ConvergeDaemonError::InvalidConfig`] on any disallowed URI.
pub fn validate_nix_copy_source_uri(uri: &str) -> Result<(), ConvergeDaemonError> {
    validate_nonflag_cli_arg(
        uri,
        "--nix-copy-from URI",
        Some(MAX_URI_BYTES),
        |b| b.is_ascii_control() || b.is_ascii_whitespace(),
        "must be non-empty, <= 1024 bytes, not start with '-', and contain no whitespace/control chars",
    )
    .map_err(|reason| ConvergeDaemonError::InvalidConfig { reason })
}

pub(super) fn validate_safe_path_argument(
    path: &Path,
    field: &str,
) -> Result<(), ConvergeDaemonError> {
    let raw = path.to_string_lossy();
    validate_nonflag_cli_arg(
        &raw,
        field,
        Some(MAX_URI_BYTES),
        |b| b.is_ascii_control() || b.is_ascii_whitespace(),
        "must be non-empty, <= 1024 bytes, not start with '-', and contain no whitespace or control characters",
    )
    .map_err(|reason| ConvergeDaemonError::InvalidConfig { reason })
}

/// Validate a NixOS profile name (e.g. `"system"`) fail-closed against traversal, flags, or controls.
///
/// # Errors
/// Returns [`ConvergeDaemonError::InvalidConfig`] if `profile_name` is invalid.
pub fn validate_profile_name(profile_name: &str) -> Result<(), ConvergeDaemonError> {
    if profile_name.is_empty()
        || profile_name.len() > MAX_PROFILE_NAME_BYTES
        || profile_name.starts_with('-')
        || profile_name.starts_with('.')
        || profile_name.contains("..")
        || !profile_name
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'_' | b'.'))
    {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "invalid profile_name '{profile_name}': must be 1..={MAX_PROFILE_NAME_BYTES} chars of [A-Za-z0-9._-], not starting with '-' or '.', and contain no '..'"
            ),
        });
    }
    Ok(())
}

/// Parse a strict `<profile_name>-<N>-link` entry name where `<N>` is a positive canonical decimal integer.
#[must_use]
pub fn parse_profile_generation_link_name(profile_name: &str, entry_name: &str) -> Option<u64> {
    let prefix = format!("{profile_name}-");
    let rest = entry_name.strip_prefix(&prefix)?;
    let digits = rest.strip_suffix("-link")?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|n| *n > 0)
}

/// Resolve a validated `/mantle/store/<32char>-<name>` or `/nix/store/<32char>-<name>`
/// path on disk fail-closed.
///
/// When `store_root` is the default host store (`/nix/store`) and `gen_store_path`
/// targets `/mantle/store/<leaf>`, resolves directly under `/mantle/store/<leaf>`
/// so pure `/mantle/store` generations work alongside legacy `/nix/store` hosts.
/// When a test or custom `store_root` is supplied, resolves strictly under `store_root`.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] if `gen_store_path` is not a valid canonical store path.
pub fn resolve_store_path_on_disk(
    store_root: &Path,
    gen_store_path: &str,
) -> Result<PathBuf, ConvergeDaemonError> {
    validate_nix_store_path(gen_store_path, "gen_store_path")?;
    if let Some(leaf) =
        gen_store_path.strip_prefix(onix_fleet_wire_core::store_path::MANTLE_STORE_PREFIX)
    {
        if store_root == Path::new(DEFAULT_NIX_STORE_DIR) {
            return Ok(Path::new("/mantle/store").join(leaf));
        }
        return Ok(store_root.join(leaf));
    }
    let Some(leaf) =
        gen_store_path.strip_prefix(onix_fleet_wire_core::store_path::NIX_STORE_PREFIX)
    else {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "generation store path '{gen_store_path}' missing /mantle/store/ or /nix/store/ prefix"
            ),
        });
    };
    Ok(store_root.join(leaf))
}

pub(super) fn parse_mantle_fetch_stdout_verified(
    stdout: &str,
    expected_store_path: &str,
    expected_gen_blake3: &str,
) -> Result<(), ConvergeDaemonError> {
    let parsed: serde_json::Value =
        serde_json::from_str(stdout.trim()).map_err(|err| ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: format!("mantle-iroh-mesh stdout is not valid verification JSON: {err}"),
        })?;
    let Some(obj) = parsed.as_object() else {
        return Err(ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: "mantle-iroh-mesh verification JSON must be a top-level object".to_owned(),
        });
    };
    if let Some(verified_val) = obj.get("verified")
        && verified_val.as_bool() != Some(true)
    {
        return Err(ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: "mantle-iroh-mesh reported verified != true".to_owned(),
        });
    }
    if let Some(store_val) = obj.get("store_path") {
        let Some(actual_store) = store_val.as_str() else {
            return Err(ConvergeDaemonError::HostPort {
                stage: "fetch_store_closure.mantle_verify".to_owned(),
                detail: "mantle-iroh-mesh store_path field must be a string".to_owned(),
            });
        };
        if actual_store != expected_store_path {
            return Err(ConvergeDaemonError::HostPort {
                stage: "fetch_store_closure.mantle_verify".to_owned(),
                detail: format!(
                    "mantle-iroh-mesh returned store_path '{actual_store}', expected '{expected_store_path}'"
                ),
            });
        }
    }
    let actual_b3 = obj
        .get("generation_blake3")
        .or_else(|| obj.get("blake3"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: "mantle-iroh-mesh verification JSON missing 'generation_blake3'/'blake3'"
                .to_owned(),
        })?;
    if actual_b3 != expected_gen_blake3 {
        return Err(ConvergeDaemonError::HostPort {
            stage: "fetch_store_closure.mantle_verify".to_owned(),
            detail: format!(
                "mantle-iroh-mesh generation_blake3 '{actual_b3}' does not match expected '{expected_gen_blake3}'"
            ),
        });
    }
    Ok(())
}

/// Parse `systemctl --failed --no-legend --plain --no-pager` stdout into a bounded list of
/// failed unit names.
#[must_use]
pub fn parse_systemctl_failed_units(stdout: &str) -> Vec<String> {
    let mut failed = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(unit) = trimmed.split_whitespace().next() else {
            continue;
        };
        if !unit.is_empty()
            && unit.len() <= 128
            && !unit.bytes().any(|b| b.is_ascii_control())
            && failed.len() < MAX_COLLECTED_FAILED_UNITS_USIZE
        {
            failed.push(unit.to_owned());
        }
    }
    failed
}

pub(super) fn validate_canonical_blake3_hex(
    hex: &str,
    field: &str,
) -> Result<(), ConvergeDaemonError> {
    if hex.len() != BLAKE3_HEX_LEN
        || !hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::InvalidDigest {
                field: field.to_owned(),
            },
        ));
    }
    Ok(())
}
