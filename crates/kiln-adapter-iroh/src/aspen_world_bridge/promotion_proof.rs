use std::collections::BTreeSet;
use std::path::{Component, Path};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use onix_fleet_wire_core::hex::{decode_hex_32_lower, decode_hex_64_lower, encode_hex_lower};
use onix_fleet_wire_core::parse_ed25519_public_key_hex;

use super::error::AspenBridgeError;
use super::preflight::{
    AspenQemuGateReceiptWire, AspenWorldPromotionWireBundle, FleetPromotionProofBundle,
    compute_generation_content_blake3, is_non_zero_blake3_hex, is_valid_host_identifier,
};
use super::systemd_dag::domain_blake3_canonical_json;
use super::systemd_parse::{read_bounded_regular_bytes, read_bounded_regular_utf8};
use super::{
    ASPEN_QEMU_ALL_11_GATES_MASK, FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA,
    FLEET_PROMOTION_PROOF_DOMAIN, MAX_PROOF_BUNDLE_BYTES, MAX_SIGNING_KEY_FILE_BYTES,
};

pub(super) fn validate_canonical_generation_path(raw: &str) -> Result<(), AspenBridgeError> {
    if raw.trim().is_empty() || raw.bytes().any(|b| b.is_ascii_control()) {
        return Err(AspenBridgeError::ProofVerificationFailed {
            reason: "generation_path is empty or contains control characters".to_owned(),
        });
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(AspenBridgeError::ProofVerificationFailed {
            reason: format!("generation_path '{raw}' must be an absolute canonical path"),
        });
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir | Component::CurDir) {
            return Err(AspenBridgeError::ProofVerificationFailed {
                reason: format!("generation_path '{raw}' must not contain '.' or '..' components"),
            });
        }
    }
    Ok(())
}

/// Strictly parse a canonical lowercase 64-hex Ed25519 verifying key, rejecting
/// small-order / weak public keys fail-closed.
///
/// # Errors
/// Returns [`AspenBridgeError`] if malformed, invalid curve point, or weak.
pub fn parse_strict_ed25519_public_key_hex(
    hex_str: &str,
    field: &str,
) -> Result<VerifyingKey, AspenBridgeError> {
    let vk = parse_ed25519_public_key_hex(hex_str, field).map_err(|err| {
        AspenBridgeError::SignatureVerificationFailed {
            reason: err.to_string(),
        }
    })?;
    if vk.is_weak() {
        return Err(AspenBridgeError::WeakSigningKey {
            field: field.to_owned(),
        });
    }
    Ok(vk)
}

/// Load a 32-byte Ed25519 signing seed from a regular non-symlink file (either raw
/// 32 bytes or trimmed lowercase 64-hex text).
///
/// # Errors
/// Returns [`AspenBridgeError`] on I/O, symlink, size, or seed-format failure.
pub fn load_ed25519_signing_key_file(path: &Path) -> Result<SigningKey, AspenBridgeError> {
    let raw = read_bounded_regular_bytes(path, MAX_SIGNING_KEY_FILE_BYTES)?;
    if raw.len() == 32 {
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&raw);
        let key = SigningKey::from_bytes(&seed);
        if key.verifying_key().is_weak() {
            return Err(AspenBridgeError::WeakSigningKey {
                field: path.display().to_string(),
            });
        }
        return Ok(key);
    }
    let text = String::from_utf8(raw).map_err(|err| AspenBridgeError::Io {
        path: path.display().to_string(),
        detail: format!("signing key file is neither 32 raw bytes nor valid UTF-8 hex: {err}"),
    })?;
    let trimmed = text.trim();
    let Some(seed) = decode_hex_32_lower(trimmed) else {
        return Err(AspenBridgeError::SignatureVerificationFailed {
            reason: format!(
                "signing key file '{}' must contain 32 raw bytes or canonical lowercase 64-hex seed",
                path.display()
            ),
        });
    };
    let key = SigningKey::from_bytes(&seed);
    if key.verifying_key().is_weak() {
        return Err(AspenBridgeError::WeakSigningKey {
            field: path.display().to_string(),
        });
    }
    Ok(key)
}

/// Compute the deterministic domain-separated BLAKE3 digest for a [`FleetPromotionProofBundle`].
///
/// # Errors
/// Returns [`AspenBridgeError::CanonicalJsonFailed`] if canonical JSON encoding fails.
pub fn compute_promotion_proof_bundle_blake3(
    bundle: &FleetPromotionProofBundle,
) -> Result<String, AspenBridgeError> {
    let mut payload = serde_json::json!({
        "schema": bundle.schema,
        "host": bundle.host,
        "epoch": bundle.epoch,
        "generation_path": bundle.generation_path,
        "generation_content_blake3": bundle.generation_content_blake3,
        "systemd_dag_passed": bundle.systemd_dag_passed,
        "systemd_dag_proof_digest": bundle.systemd_dag_proof_digest,
        "config_preflight_passed": bundle.config_preflight_passed,
        "config_preflight_proof_digest": bundle.config_preflight_proof_digest,
    });
    if let Some(qemu_digest) = &bundle.qemu_gate_receipt_digest
        && let Some(map) = payload.as_object_mut()
    {
        let _ = map.insert(
            "qemu_gate_receipt_digest".to_owned(),
            serde_json::Value::String(qemu_digest.clone()),
        );
    }
    domain_blake3_canonical_json(FLEET_PROMOTION_PROOF_DOMAIN, &payload)
}

/// Attach a deterministic Ed25519 signature over the bundle's verified `bundle_blake3` digest.
///
/// # Errors
/// Returns [`AspenBridgeError`] if the bundle digest cannot be computed or the key is weak.
pub fn sign_promotion_proof_bundle(
    bundle: &FleetPromotionProofBundle,
    signing_key: &SigningKey,
) -> Result<FleetPromotionProofBundle, AspenBridgeError> {
    if signing_key.verifying_key().is_weak() {
        return Err(AspenBridgeError::WeakSigningKey {
            field: "signing_key".to_owned(),
        });
    }
    let mut signed = bundle.clone();
    let digest = compute_promotion_proof_bundle_blake3(&signed)?;
    signed.bundle_blake3 = digest.clone();

    let message = promotion_signature_message(&digest);
    let sig = signing_key.sign(&message);
    let pk_hex = encode_hex_lower(&signing_key.verifying_key().to_bytes());
    let sig_hex = encode_hex_lower(&sig.to_bytes());

    signed.signer_public_key = Some(pk_hex);
    signed.signature_ed25519 = Some(sig_hex);
    Ok(signed)
}

fn promotion_signature_message(bundle_blake3: &str) -> Vec<u8> {
    let mut msg = Vec::with_capacity(FLEET_PROMOTION_PROOF_DOMAIN.len() + 1 + bundle_blake3.len());
    msg.extend_from_slice(FLEET_PROMOTION_PROOF_DOMAIN.as_bytes());
    msg.push(0);
    msg.extend_from_slice(bundle_blake3.as_bytes());
    msg
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn verify_promotion_proof_bundle_structure_and_digest(
    bundle: &FleetPromotionProofBundle,
) -> Result<(), AspenBridgeError> {
    if bundle.schema != FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA {
        return Err(AspenBridgeError::InvalidSchema {
            expected: FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA.to_owned(),
            actual: bundle.schema.clone(),
        });
    }
    if !is_valid_host_identifier(&bundle.host) {
        return Err(AspenBridgeError::InvalidHostName {
            host: bundle.host.clone(),
        });
    }
    validate_canonical_generation_path(&bundle.generation_path)?;
    if !is_non_zero_blake3_hex(&bundle.generation_content_blake3) {
        return Err(AspenBridgeError::InvalidDigest {
            field: "generation_content_blake3".to_owned(),
        });
    }
    if !is_non_zero_blake3_hex(&bundle.systemd_dag_proof_digest) {
        return Err(AspenBridgeError::InvalidDigest {
            field: "systemd_dag_proof_digest".to_owned(),
        });
    }
    if !is_non_zero_blake3_hex(&bundle.config_preflight_proof_digest) {
        return Err(AspenBridgeError::InvalidDigest {
            field: "config_preflight_proof_digest".to_owned(),
        });
    }
    if let Some(qemu_digest) = &bundle.qemu_gate_receipt_digest
        && !is_non_zero_blake3_hex(qemu_digest)
    {
        return Err(AspenBridgeError::InvalidDigest {
            field: "qemu_gate_receipt_digest".to_owned(),
        });
    }
    if !is_non_zero_blake3_hex(&bundle.bundle_blake3) {
        return Err(AspenBridgeError::InvalidDigest {
            field: "bundle_blake3".to_owned(),
        });
    }

    let expected_blake3 = compute_promotion_proof_bundle_blake3(bundle)?;
    if !constant_time_eq_bytes(expected_blake3.as_bytes(), bundle.bundle_blake3.as_bytes()) {
        return Err(AspenBridgeError::ProofDigestMismatch {
            expected: expected_blake3,
            actual: bundle.bundle_blake3.clone(),
        });
    }

    if !bundle.systemd_dag_passed {
        return Err(AspenBridgeError::ProofVerificationFailed {
            reason: "systemd_dag_passed is false".to_owned(),
        });
    }
    if !bundle.config_preflight_passed {
        return Err(AspenBridgeError::ProofVerificationFailed {
            reason: "config_preflight_passed is false".to_owned(),
        });
    }
    Ok(())
}

/// Fail-closed, cryptographically authenticated verification of a [`FleetPromotionProofBundle`].
///
/// Requires:
/// 1. Non-empty `trusted_signers` set of valid non-weak 64-hex Ed25519 verifying keys.
/// 2. Valid schema, host identifier, canonical absolute `generation_path`, non-zero
///    `generation_content_blake3`, and constant-time verified `bundle_blake3`.
/// 3. Both `systemd_dag_passed` and `config_preflight_passed` equal `true`.
/// 4. Present `signer_public_key` ∈ `trusted_signers` AND strict Ed25519 signature
///    (`VerifyingKey::verify_strict`) over `(FLEET_PROMOTION_PROOF_DOMAIN || "\0" || bundle_blake3)`.
///
/// # Errors
/// Returns [`AspenBridgeError`] on unsigned bundles, untrusted/weak signers, malleable or
/// invalid signatures, tampered digests, or failed gate flags.
pub fn verify_promotion_proof_bundle(
    bundle: &FleetPromotionProofBundle,
    trusted_signers: &BTreeSet<String>,
) -> Result<(), AspenBridgeError> {
    if trusted_signers.is_empty() {
        return Err(AspenBridgeError::NoTrustedSigners);
    }
    for key_hex in trusted_signers {
        let _vk = parse_strict_ed25519_public_key_hex(key_hex, "trusted_signers")?;
    }

    verify_promotion_proof_bundle_structure_and_digest(bundle)?;

    let (Some(pk_hex), Some(sig_hex)) = (&bundle.signer_public_key, &bundle.signature_ed25519)
    else {
        return Err(AspenBridgeError::SignatureVerificationFailed {
            reason: "unsigned promotion proof bundle rejected; trusted Ed25519 signature required"
                .to_owned(),
        });
    };

    let vk = parse_strict_ed25519_public_key_hex(pk_hex, "signer_public_key")?;
    if !trusted_signers.contains(pk_hex) {
        return Err(AspenBridgeError::UntrustedSigner {
            signer_public_key: pk_hex.clone(),
        });
    }
    let Some(sig_bytes) = decode_hex_64_lower(sig_hex) else {
        return Err(AspenBridgeError::SignatureVerificationFailed {
            reason: "signature_ed25519 must be canonical lowercase 128-hex".to_owned(),
        });
    };
    let signature = Signature::from_bytes(&sig_bytes);
    let message = promotion_signature_message(&bundle.bundle_blake3);
    vk.verify_strict(&message, &signature).map_err(|err| {
        AspenBridgeError::SignatureVerificationFailed {
            reason: format!("strict Ed25519 verification failed: {err}"),
        }
    })?;

    Ok(())
}

/// Unauthenticated **integrity-only** check of a [`FleetPromotionProofBundle`].
///
/// Verifies schema, canonical path, non-zero digests, constant-time `bundle_blake3`,
/// gate pass flags, and (if a signature happens to be attached) rejects malformed/weak
/// signatures via `verify_strict` — but does **NOT** authenticate signer identity against
/// any trusted authority set. Callers MUST label results as `INTEGRITY-ONLY (UNAUTHENTICATED)`.
///
/// # Errors
/// Returns [`AspenBridgeError`] if structure, digest, gate status, or attached signature is invalid.
pub fn verify_promotion_proof_bundle_integrity_only(
    bundle: &FleetPromotionProofBundle,
) -> Result<(), AspenBridgeError> {
    verify_promotion_proof_bundle_structure_and_digest(bundle)?;
    match (&bundle.signer_public_key, &bundle.signature_ed25519) {
        (Some(pk_hex), Some(sig_hex)) => {
            let vk = parse_strict_ed25519_public_key_hex(pk_hex, "signer_public_key")?;
            let Some(sig_bytes) = decode_hex_64_lower(sig_hex) else {
                return Err(AspenBridgeError::SignatureVerificationFailed {
                    reason: "signature_ed25519 must be canonical lowercase 128-hex".to_owned(),
                });
            };
            let signature = Signature::from_bytes(&sig_bytes);
            let message = promotion_signature_message(&bundle.bundle_blake3);
            vk.verify_strict(&message, &signature).map_err(|err| {
                AspenBridgeError::SignatureVerificationFailed {
                    reason: format!("strict Ed25519 verification failed: {err}"),
                }
            })?;
        }
        (None, None) => {}
        _ => {
            return Err(AspenBridgeError::SignatureVerificationFailed {
                reason:
                    "signer_public_key and signature_ed25519 must both be present or both absent"
                        .to_owned(),
            });
        }
    }
    Ok(())
}

/// Verify a [`FleetPromotionProofBundle`] with trusted Ed25519 authentication AND re-hash
/// `generation_dir` to prove its parsed units, drop-ins, `/etc/fstab`, `sshd_config`,
/// `artifacts.plan`, and `boot-bless-policy.json` match `bundle.generation_content_blake3`.
///
/// Prevents replay of a valid proof bundle against a mutated generation behind a symlink.
///
/// # Errors
/// Returns [`AspenBridgeError`] if signature verification fails or directory content diverges.
pub fn verify_promotion_proof_bundle_against_generation(
    bundle: &FleetPromotionProofBundle,
    generation_dir: &Path,
    trusted_signers: &BTreeSet<String>,
) -> Result<(), AspenBridgeError> {
    verify_promotion_proof_bundle(bundle, trusted_signers)?;
    let actual_content = compute_generation_content_blake3(generation_dir);
    if !constant_time_eq_bytes(
        bundle.generation_content_blake3.as_bytes(),
        actual_content.as_bytes(),
    ) {
        return Err(AspenBridgeError::GenerationContentMismatch {
            expected: bundle.generation_content_blake3.clone(),
            actual: actual_content,
        });
    }
    Ok(())
}

fn read_promotion_proof_bundle(path: &Path) -> Result<FleetPromotionProofBundle, AspenBridgeError> {
    let raw = read_bounded_regular_utf8(path, MAX_PROOF_BUNDLE_BYTES)?;
    serde_json::from_str(&raw).map_err(|err| AspenBridgeError::InvalidJson {
        context: path.display().to_string(),
        detail: err.to_string(),
    })
}

/// Load a [`FleetPromotionProofBundle`] from a regular non-symlink JSON file and verify
/// it fail-closed against `trusted_signers`.
///
/// # Errors
/// Returns [`AspenBridgeError`] on I/O, symlink, size, JSON, digest, signer, or gate failure.
pub fn load_and_verify_promotion_proof_bundle(
    path: &Path,
    trusted_signers: &BTreeSet<String>,
) -> Result<FleetPromotionProofBundle, AspenBridgeError> {
    let bundle = read_promotion_proof_bundle(path)?;
    verify_promotion_proof_bundle(&bundle, trusted_signers)?;
    Ok(bundle)
}

/// Load a [`FleetPromotionProofBundle`] from a regular non-symlink JSON file and perform
/// unauthenticated **integrity-only** verification.
///
/// # Errors
/// Returns [`AspenBridgeError`] on I/O, symlink, size, JSON, digest, or gate failure.
pub fn load_and_verify_promotion_proof_bundle_integrity_only(
    path: &Path,
) -> Result<FleetPromotionProofBundle, AspenBridgeError> {
    let bundle = read_promotion_proof_bundle(path)?;
    verify_promotion_proof_bundle_integrity_only(&bundle)?;
    Ok(bundle)
}

impl FleetPromotionProofBundle {
    /// Adapt a verified Kiln [`FleetPromotionProofBundle`] into Aspen `molten-fleet-world`'s
    /// wire input shape (`blake3:`-prefixed digests, strict single-step `target_epoch ==
    /// expected_current_epoch + 1`, and QEMU Gate 1–11 receipt mask `0x07FF`).
    ///
    /// # Errors
    /// Returns [`AspenBridgeError`] if `self` fails trusted verification, `expected_current_epoch`
    /// overflows `u64`, `candidate_generation_seq` is zero, or `qemu_gate_receipt_digest` is absent.
    pub fn to_aspen_world_promotion_wire(
        &self,
        trusted_signers: &BTreeSet<String>,
        expected_current_epoch: u64,
        candidate_generation_seq: u64,
    ) -> Result<AspenWorldPromotionWireBundle, AspenBridgeError> {
        verify_promotion_proof_bundle(self, trusted_signers)?;
        let Some(target_epoch) = expected_current_epoch.checked_add(1) else {
            return Err(AspenBridgeError::ProofVerificationFailed {
                reason: "expected_current_epoch overflow (u64::MAX)".to_owned(),
            });
        };
        if candidate_generation_seq == 0 {
            return Err(AspenBridgeError::ProofVerificationFailed {
                reason: "candidate_generation_seq must be >= 1".to_owned(),
            });
        }
        let Some(qemu_hex) = &self.qemu_gate_receipt_digest else {
            return Err(AspenBridgeError::ProofVerificationFailed {
                reason: "qemu_gate_receipt_digest is required for Aspen WorldPromotion".to_owned(),
            });
        };
        Ok(AspenWorldPromotionWireBundle {
            target_host: self.host.clone(),
            candidate_generation_id: self.generation_path.clone(),
            candidate_generation_seq,
            candidate_generation_digest: format!("blake3:{}", self.generation_content_blake3),
            expected_current_epoch,
            target_epoch,
            systemd_dag_cycle_free_proof: format!("blake3:{}", self.systemd_dag_proof_digest),
            config_preflight_proof: format!("blake3:{}", self.config_preflight_proof_digest),
            qemu_gate_receipt: AspenQemuGateReceiptWire {
                receipt_digest: format!("blake3:{qemu_hex}"),
                gates_passed_mask: ASPEN_QEMU_ALL_11_GATES_MASK,
            },
        })
    }
}
