//! AES-256-GCM envelope encryption with per-version random DEKs, canonical AAD
//! binding, BLAKE3 integrity commitments, and automatic zeroization of DEKs.

use alloc::string::ToString;
use alloc::vec::Vec;
use core::fmt;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use zeroize::Zeroize;

use crate::model::{
    ClusterKek, EnvelopeCiphertext, MAX_PLAINTEXT_BYTES, SecretError, SecretId, SecretPlaintext,
    ct_eq_str,
};

/// Byte length of the cluster KEK (256-bit AES key).
pub const CLUSTER_KEK_BYTES: usize = 32;
/// Byte length of each per-version Data Encryption Key (256-bit AES key).
pub const DEK_BYTES: usize = 32;
/// Byte length of each AES-256-GCM nonce (96-bit).
pub const AEAD_NONCE_BYTES: usize = 12;
/// Byte length of the AES-256-GCM authentication tag (128-bit).
pub const AEAD_TAG_BYTES: usize = 16;
/// Byte length of a wrapped 32-byte DEK (32-byte plaintext + 16-byte GCM tag).
pub const WRAPPED_DEK_BYTES: usize = DEK_BYTES + AEAD_TAG_BYTES;
/// Canonical algorithm label stored in [`EnvelopeCiphertext::algorithm`].
pub const ENVELOPE_ALGORITHM: &str = "aes-256-gcm/aes-256-gcm-kw";

const PAYLOAD_AAD_DOMAIN: &[u8] = b"kiln.secrets.payload.v1\0";
const WRAP_AAD_DOMAIN: &[u8] = b"kiln.secrets.dek-wrap.v1\0";
const CIPHERTEXT_DIGEST_DOMAIN: &[u8] = b"kiln.secrets.ciphertext-commitment.v1\0";

/// Explicit entropy bundle for deterministic testing of envelope sealing.
pub struct EnvelopeEntropy {
    pub dek: [u8; DEK_BYTES],
    pub nonce: [u8; AEAD_NONCE_BYTES],
    pub dek_nonce: [u8; AEAD_NONCE_BYTES],
}

impl EnvelopeEntropy {
    /// Generate fresh CSPRNG entropy for one envelope version.
    ///
    /// # Errors
    /// Returns [`SecretError::Crypto`] if OS randomness fails.
    pub fn generate() -> Result<Self, SecretError> {
        let mut dek = [0_u8; DEK_BYTES];
        let mut nonce = [0_u8; AEAD_NONCE_BYTES];
        let mut dek_nonce = [0_u8; AEAD_NONCE_BYTES];
        getrandom::fill(&mut dek)
            .map_err(|_| SecretError::crypto("failed to generate random DEK"))?;
        getrandom::fill(&mut nonce)
            .map_err(|_| SecretError::crypto("failed to generate random payload nonce"))?;
        getrandom::fill(&mut dek_nonce)
            .map_err(|_| SecretError::crypto("failed to generate random DEK wrap nonce"))?;
        Ok(Self {
            dek,
            nonce,
            dek_nonce,
        })
    }
}

impl Drop for EnvelopeEntropy {
    fn drop(&mut self) {
        self.dek.zeroize();
        self.nonce.zeroize();
        self.dek_nonce.zeroize();
    }
}

impl fmt::Debug for EnvelopeEntropy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EnvelopeEntropy([REDACTED])")
    }
}

struct ZeroizingDek([u8; DEK_BYTES]);

impl Drop for ZeroizingDek {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Construct canonical payload AAD bound to `(scope, artifact, file, version)`.
#[must_use]
pub fn canonical_payload_aad(id: &SecretId, version: u64) -> Vec<u8> {
    build_aad(PAYLOAD_AAD_DOMAIN, id, version)
}

/// Construct canonical DEK key-wrap AAD bound to `(scope, artifact, file, version)`.
#[must_use]
pub fn canonical_wrap_aad(id: &SecretId, version: u64) -> Vec<u8> {
    build_aad(WRAP_AAD_DOMAIN, id, version)
}

fn build_aad(domain: &[u8], id: &SecretId, version: u64) -> Vec<u8> {
    let canonical = id.canonical_string();
    let mut aad = Vec::with_capacity(domain.len() + canonical.len() + 10);
    aad.extend_from_slice(domain);
    aad.extend_from_slice(canonical.as_bytes());
    aad.extend_from_slice(b"\0v");
    aad.extend_from_slice(&version.to_be_bytes());
    aad
}

pub(crate) fn compute_aad_blake3(id: &SecretId, version: u64) -> alloc::string::String {
    let aad = canonical_payload_aad(id, version);
    blake3::hash(&aad).to_hex().to_string()
}

pub(crate) fn compute_ciphertext_blake3(envelope: &EnvelopeCiphertext) -> alloc::string::String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CIPHERTEXT_DIGEST_DOMAIN);
    hasher.update(&envelope.version.to_be_bytes());
    update_len_prefixed(&mut hasher, envelope.algorithm.as_bytes());
    update_len_prefixed(&mut hasher, envelope.aad_blake3.as_bytes());
    update_len_prefixed(&mut hasher, &envelope.dek_nonce);
    update_len_prefixed(&mut hasher, &envelope.wrapped_dek);
    update_len_prefixed(&mut hasher, &envelope.nonce);
    update_len_prefixed(&mut hasher, &envelope.ciphertext);
    hasher.finalize().to_hex().to_string()
}

fn update_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_be_bytes());
    hasher.update(bytes);
}

/// Seal `plaintext` into a fresh [`EnvelopeCiphertext`] bound to `(id, version)`
/// using fresh OS CSPRNG DEK and nonces.
///
/// # Errors
/// Returns [`SecretError::Validation`] or [`SecretError::Crypto`] on invalid
/// inputs or encryption failure.
pub fn seal_secret(
    kek: &ClusterKek,
    id: &SecretId,
    version: u64,
    plaintext: &[u8],
    now_ms: u64,
) -> Result<EnvelopeCiphertext, SecretError> {
    let entropy = EnvelopeEntropy::generate()?;
    seal_secret_with_entropy(kek, id, version, plaintext, now_ms, entropy)
}

/// Seal `plaintext` with caller-supplied [`EnvelopeEntropy`] (for deterministic tests).
///
/// # Errors
/// Returns [`SecretError::Validation`] or [`SecretError::Crypto`] on invalid
/// inputs or encryption failure.
pub fn seal_secret_with_entropy(
    kek: &ClusterKek,
    id: &SecretId,
    version: u64,
    plaintext: &[u8],
    now_ms: u64,
    entropy: EnvelopeEntropy,
) -> Result<EnvelopeCiphertext, SecretError> {
    id.validate()?;
    if version == 0 {
        return Err(SecretError::validation("secret version must be >= 1"));
    }
    if plaintext.len() > MAX_PLAINTEXT_BYTES {
        return Err(SecretError::validation(
            "secret plaintext exceeds 1 MiB maximum size",
        ));
    }

    let payload_aad = canonical_payload_aad(id, version);
    let wrap_aad = canonical_wrap_aad(id, version);
    let aad_blake3 = blake3::hash(&payload_aad).to_hex().to_string();

    let dek_cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&entropy.dek));
    let payload_nonce = Nonce::from_slice(&entropy.nonce);
    let ciphertext = dek_cipher
        .encrypt(
            payload_nonce,
            Payload {
                msg: plaintext,
                aad: &payload_aad,
            },
        )
        .map_err(|_| SecretError::crypto("failed to encrypt secret payload"))?;

    let kek_cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(kek.as_bytes()));
    let wrap_nonce = Nonce::from_slice(&entropy.dek_nonce);
    let wrapped_dek = kek_cipher
        .encrypt(
            wrap_nonce,
            Payload {
                msg: &entropy.dek,
                aad: &wrap_aad,
            },
        )
        .map_err(|_| SecretError::crypto("failed to wrap secret DEK"))?;

    let mut envelope = EnvelopeCiphertext {
        version,
        algorithm: ENVELOPE_ALGORITHM.to_string(),
        nonce: entropy.nonce.to_vec(),
        wrapped_dek,
        dek_nonce: entropy.dek_nonce.to_vec(),
        ciphertext,
        aad_blake3,
        ciphertext_blake3: alloc::string::String::new(),
        created_ms: now_ms,
    };
    envelope.ciphertext_blake3 = compute_ciphertext_blake3(&envelope);
    drop(entropy);
    Ok(envelope)
}

/// Verify commitments, unwrap the DEK with `kek`, and AEAD-decrypt `envelope`
/// bound to `(id, envelope.version)`.
///
/// # Errors
/// Returns [`SecretError::Crypto`] if commitments fail, KEK is wrong, AAD/version/id
/// mismatches, or ciphertext/wrapped_dek was tampered with.
pub fn open_secret(
    kek: &ClusterKek,
    id: &SecretId,
    envelope: &EnvelopeCiphertext,
) -> Result<SecretPlaintext, SecretError> {
    envelope.validate(id)?;

    let payload_aad = canonical_payload_aad(id, envelope.version);
    let wrap_aad = canonical_wrap_aad(id, envelope.version);

    let expected_aad_blake3 = blake3::hash(&payload_aad).to_hex().to_string();
    if !ct_eq_str(&envelope.aad_blake3, &expected_aad_blake3) {
        return Err(SecretError::crypto("envelope AAD digest mismatch"));
    }

    let kek_cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(kek.as_bytes()));
    let wrap_nonce = Nonce::from_slice(&envelope.dek_nonce);
    let mut raw_dek = kek_cipher
        .decrypt(
            wrap_nonce,
            Payload {
                msg: &envelope.wrapped_dek,
                aad: &wrap_aad,
            },
        )
        .map_err(|_| SecretError::crypto("failed to unwrap secret DEK (authentication failed)"))?;

    if raw_dek.len() != DEK_BYTES {
        raw_dek.zeroize();
        return Err(SecretError::crypto("unwrapped DEK has invalid length"));
    }
    let mut dek_arr = [0_u8; DEK_BYTES];
    dek_arr.copy_from_slice(&raw_dek);
    raw_dek.zeroize();
    let dek = ZeroizingDek(dek_arr);

    let dek_cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&dek.0));
    let payload_nonce = Nonce::from_slice(&envelope.nonce);
    let plaintext = dek_cipher
        .decrypt(
            payload_nonce,
            Payload {
                msg: &envelope.ciphertext,
                aad: &payload_aad,
            },
        )
        .map_err(|_| {
            SecretError::crypto("failed to decrypt secret payload (tampered or wrong AAD)")
        })?;

    drop(dek);
    Ok(SecretPlaintext::new(plaintext))
}
