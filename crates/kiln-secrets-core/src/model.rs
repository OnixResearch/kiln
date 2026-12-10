//! Core domain types for the Kiln Secret Authority.
//!
//! Every secret value and key-encryption key type redacts its `Debug` output,
//! zeroizes its backing bytes on `Drop`, and omits `Serialize` so raw secret
//! material cannot accidentally enter Raft logs, snapshots, or audit trails.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use zeroize::Zeroize;

/// Maximum byte length for any slug segment (`machine`, `artifact`, `file`, `unit`).
pub const MAX_SLUG_BYTES: usize = 128;
/// Maximum byte length for operator/actor labels.
pub const MAX_ACTOR_BYTES: usize = 128;
/// Maximum byte length for revocation or denial reason strings.
pub const MAX_REASON_BYTES: usize = 256;
/// Maximum number of distinct secrets stored in one catalog.
pub const MAX_SECRETS: usize = 4_096;
/// Maximum number of entries in an ACL machine or unit set.
pub const MAX_ACL_ENTRIES: usize = 256;
/// Maximum plaintext size per secret (1 MiB).
pub const MAX_PLAINTEXT_BYTES: usize = 1_048_576;
/// Bounded ring-buffer size for secret audit events.
pub const MAX_AUDIT_EVENTS: usize = 4_096;
/// Default secret lease duration in seconds (1 hour).
pub const DEFAULT_LEASE_SECS: u64 = 3_600;
/// Maximum permitted secret lease duration in seconds (30 days).
pub const MAX_LEASE_SECS: u64 = 30 * 86_400;

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

/// Scope of a secret in the Kiln Secret Authority.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "machine", rename_all = "snake_case")]
pub enum SecretScope {
    /// Bound strictly to a single host machine.
    Machine(String),
    /// Shared across an explicit allowlist of machines in `SecretAcl`.
    Shared,
}

impl SecretScope {
    /// Validate scope invariants.
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] if a machine label is invalid.
    pub fn validate(&self) -> Result<(), SecretError> {
        match self {
            Self::Shared => Ok(()),
            Self::Machine(machine) => validate_slug("scope.machine", machine),
        }
    }

    /// Canonical string form (`shared` or `machine:<name>`).
    #[must_use]
    pub fn canonical_string(&self) -> String {
        match self {
            Self::Shared => "shared".to_string(),
            Self::Machine(machine) => format!("machine:{machine}"),
        }
    }

    /// Parse canonical string form (`shared` or `machine:<name>`).
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] on malformed input.
    pub fn parse(raw: &str) -> Result<Self, SecretError> {
        if raw == "shared" {
            return Ok(Self::Shared);
        }
        if let Some(machine) = raw.strip_prefix("machine:") {
            validate_slug("scope.machine", machine)?;
            return Ok(Self::Machine(machine.to_string()));
        }
        Err(SecretError::validation(
            "scope must be `shared` or `machine:<name>`",
        ))
    }
}

impl fmt::Display for SecretScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical_string())
    }
}

/// Strictly validated identifier for one secret artifact file.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretId {
    pub scope: SecretScope,
    pub artifact: String,
    pub file: String,
}

impl SecretId {
    /// Construct and validate a [`SecretId`].
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] if any component fails strict ASCII slug rules.
    pub fn new(
        scope: SecretScope,
        artifact: impl Into<String>,
        file: impl Into<String>,
    ) -> Result<Self, SecretError> {
        let id = Self {
            scope,
            artifact: artifact.into(),
            file: file.into(),
        };
        id.validate()?;
        Ok(id)
    }

    /// Validate all fields of this [`SecretId`].
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] on invalid slugs, empty components, or path traversal.
    pub fn validate(&self) -> Result<(), SecretError> {
        self.scope.validate()?;
        validate_slug("artifact", &self.artifact)?;
        validate_slug("file", &self.file)?;
        Ok(())
    }

    /// Canonical slash-delimited identifier: `<scope>/<artifact>/<file>`.
    #[must_use]
    pub fn canonical_string(&self) -> String {
        format!(
            "{}/{}/{}",
            self.scope.canonical_string(),
            self.artifact,
            self.file
        )
    }

    /// Parse `<scope>/<artifact>/<file>` (e.g. `shared/postgres/password` or
    /// `machine:aspen3/wireguard/key`).
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] if the format or any slug is invalid.
    pub fn parse(raw: &str) -> Result<Self, SecretError> {
        let mut parts = raw.split('/');
        let Some(scope_raw) = parts.next() else {
            return Err(SecretError::validation(
                "secret id must have format `<scope>/<artifact>/<file>`",
            ));
        };
        let Some(artifact) = parts.next() else {
            return Err(SecretError::validation(
                "secret id must have format `<scope>/<artifact>/<file>`",
            ));
        };
        let Some(file) = parts.next() else {
            return Err(SecretError::validation(
                "secret id must have format `<scope>/<artifact>/<file>`",
            ));
        };
        if parts.next().is_some() {
            return Err(SecretError::validation(
                "secret id must contain exactly three `/`-separated segments",
            ));
        }
        let scope = SecretScope::parse(scope_raw)?;
        Self::new(scope, artifact, file)
    }
}

impl fmt::Display for SecretId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical_string())
    }
}

/// Fail-closed access control list governing which machines and systemd/workload
/// units may fetch a secret, and how long it may be leased/cached.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretAcl {
    pub allowed_machines: BTreeSet<String>,
    pub allowed_units: BTreeSet<String>,
    pub max_lease_secs: u64,
    pub allow_offline_cache: bool,
}

impl SecretAcl {
    /// Validate ACL bounds and identifiers against the target secret scope.
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] if unit list is empty, bounds are exceeded,
    /// or any identifier is invalid.
    pub fn validate(&self, scope: &SecretScope) -> Result<(), SecretError> {
        if self.allowed_units.is_empty() || self.allowed_units.len() > MAX_ACL_ENTRIES {
            return Err(SecretError::validation(
                "acl.allowed_units must contain between 1 and 256 unit names",
            ));
        }
        if self.allowed_machines.len() > MAX_ACL_ENTRIES {
            return Err(SecretError::validation(
                "acl.allowed_machines must contain at most 256 machine names",
            ));
        }
        if matches!(scope, SecretScope::Shared) && self.allowed_machines.is_empty() {
            return Err(SecretError::validation(
                "shared secret acl.allowed_machines must list at least one machine",
            ));
        }
        for machine in &self.allowed_machines {
            validate_slug("acl.allowed_machines", machine)?;
        }
        for unit in &self.allowed_units {
            validate_unit_name(unit)?;
        }
        if self.max_lease_secs == 0 || self.max_lease_secs > MAX_LEASE_SECS {
            return Err(SecretError::validation(
                "acl.max_lease_secs must be between 1 and 2592000",
            ));
        }
        Ok(())
    }
}

/// Zeroizing secret plaintext container.
///
/// Intentionally does NOT implement `Serialize` or `Display`, and its `Debug`
/// implementation always redacts the underlying bytes.
#[derive(Clone, Eq, PartialEq)]
pub struct SecretPlaintext(Vec<u8>);

impl SecretPlaintext {
    /// Wrap raw plaintext bytes.
    #[must_use]
    pub const fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Borrow the plaintext bytes for immediate cryptographic or wire use.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Byte length of the plaintext.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// True if the plaintext is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Drop for SecretPlaintext {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretPlaintext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretPlaintext([REDACTED])")
    }
}

/// 32-byte Cluster Key Encryption Key (KEK) used to wrap/unwrap per-secret DEKs.
///
/// Zeroizes key material on drop, redacts `Debug`, and omits `Serialize`.
#[derive(Clone)]
pub struct ClusterKek([u8; crate::envelope::CLUSTER_KEK_BYTES]);

impl ClusterKek {
    /// Construct from 32 raw bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; crate::envelope::CLUSTER_KEK_BYTES]) -> Self {
        Self(bytes)
    }

    /// Generate a fresh random 32-byte KEK using the OS CSPRNG.
    ///
    /// # Errors
    /// Returns [`SecretError::Crypto`] if OS randomness fails.
    pub fn generate() -> Result<Self, SecretError> {
        let mut bytes = [0_u8; crate::envelope::CLUSTER_KEK_BYTES];
        getrandom::fill(&mut bytes)
            .map_err(|_| SecretError::crypto("failed to generate random cluster KEK"))?;
        Ok(Self(bytes))
    }

    /// Decode a KEK from either 32 raw bytes or a 64-character lowercase hex string
    /// (with optional surrounding ASCII whitespace).
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] if the key material is malformed or all-zero.
    pub fn from_raw_or_hex(raw: &[u8]) -> Result<Self, SecretError> {
        let key_bytes = if raw.len() == crate::envelope::CLUSTER_KEK_BYTES {
            let mut buf = [0_u8; crate::envelope::CLUSTER_KEK_BYTES];
            buf.copy_from_slice(raw);
            buf
        } else {
            let text = core::str::from_utf8(raw)
                .map_err(|_| {
                    SecretError::validation(
                        "cluster KEK must be 32 raw bytes or 64 lowercase hex characters",
                    )
                })?
                .trim();
            decode_hex_32(text)?
        };
        if key_bytes.iter().all(|&b| b == 0) {
            return Err(SecretError::validation("cluster KEK must not be all-zero"));
        }
        Ok(Self(key_bytes))
    }

    /// Borrow the 32-byte KEK material.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; crate::envelope::CLUSTER_KEK_BYTES] {
        &self.0
    }

    /// Encode the KEK as a 64-character lowercase hexadecimal string.
    #[must_use]
    pub fn to_hex(&self) -> String {
        encode_lower_hex(&self.0)
    }
}

impl Drop for ClusterKek {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for ClusterKek {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClusterKek([REDACTED])")
    }
}

/// Envelope-encrypted secret version stored in `SecretCatalog` and Raft state.
///
/// Zero plaintext is ever held in this struct. Its `Debug` implementation redacts
/// raw cryptographic buffers (`nonce`, `wrapped_dek`, `dek_nonce`, `ciphertext`).
#[derive(Clone, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvelopeCiphertext {
    pub version: u64,
    pub algorithm: String,
    pub nonce: Vec<u8>,
    pub wrapped_dek: Vec<u8>,
    pub dek_nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
    pub aad_blake3: String,
    pub ciphertext_blake3: String,
    pub created_ms: u64,
}

impl EnvelopeCiphertext {
    /// Validate structural invariants, algorithm tag, and BLAKE3 commitments
    /// against `id` without requiring the cluster KEK.
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] or [`SecretError::Crypto`] if malformed or tampered.
    pub fn validate(&self, id: &SecretId) -> Result<(), SecretError> {
        id.validate()?;
        if self.version == 0 {
            return Err(SecretError::validation("envelope version must be >= 1"));
        }
        if self.algorithm != crate::envelope::ENVELOPE_ALGORITHM {
            return Err(SecretError::validation(format!(
                "unsupported envelope algorithm `{}`",
                self.algorithm
            )));
        }
        if self.nonce.len() != crate::envelope::AEAD_NONCE_BYTES {
            return Err(SecretError::validation("envelope nonce must be 12 bytes"));
        }
        if self.dek_nonce.len() != crate::envelope::AEAD_NONCE_BYTES {
            return Err(SecretError::validation(
                "envelope dek_nonce must be 12 bytes",
            ));
        }
        if self.wrapped_dek.len() != crate::envelope::WRAPPED_DEK_BYTES {
            return Err(SecretError::validation(
                "envelope wrapped_dek has invalid length",
            ));
        }
        if self.ciphertext.len() < crate::envelope::AEAD_TAG_BYTES
            || self.ciphertext.len()
                > MAX_PLAINTEXT_BYTES.saturating_add(crate::envelope::AEAD_TAG_BYTES)
        {
            return Err(SecretError::validation(
                "envelope ciphertext length is out of bounds",
            ));
        }
        let expected_aad = crate::envelope::compute_aad_blake3(id, self.version);
        if !ct_eq_str(&self.aad_blake3, &expected_aad) {
            return Err(SecretError::crypto(
                "envelope aad_blake3 does not match secret id and version",
            ));
        }
        let expected_ct = crate::envelope::compute_ciphertext_blake3(self);
        if !ct_eq_str(&self.ciphertext_blake3, &expected_ct) {
            return Err(SecretError::crypto(
                "envelope ciphertext_blake3 commitment mismatch",
            ));
        }
        Ok(())
    }
}

impl fmt::Debug for EnvelopeCiphertext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvelopeCiphertext")
            .field("version", &self.version)
            .field("algorithm", &self.algorithm)
            .field("nonce", &"[REDACTED]")
            .field("wrapped_dek", &"[REDACTED]")
            .field("dek_nonce", &"[REDACTED]")
            .field("ciphertext", &"[REDACTED]")
            .field("ciphertext_len", &self.ciphertext.len())
            .field("aad_blake3", &self.aad_blake3)
            .field("ciphertext_blake3", &self.ciphertext_blake3)
            .field("created_ms", &self.created_ms)
            .finish()
    }
}

/// Stored secret record inside `SecretCatalog` (ciphertext + metadata + ACL only).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretRecord {
    pub id: SecretId,
    pub envelope: EnvelopeCiphertext,
    pub acl: SecretAcl,
    pub created_ms: u64,
    pub updated_by: String,
    pub updated_ms: u64,
}

/// Public metadata summary returned by `list_metadata()` — never carries
/// ciphertexts or plaintext.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretMetadata {
    pub id: SecretId,
    pub version: u64,
    pub algorithm: String,
    pub aad_blake3: String,
    pub ciphertext_blake3: String,
    pub acl: SecretAcl,
    pub created_ms: u64,
    pub updated_by: String,
    pub updated_ms: u64,
}

/// Notification payload emitted on every successful `put_or_rotate`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationNotification {
    pub id: SecretId,
    pub version: u64,
    pub ciphertext_blake3: String,
    pub affected_machines: BTreeSet<String>,
    pub affected_units: BTreeSet<String>,
    pub updated_by: String,
    pub updated_ms: u64,
}

/// Persisted instant revocation record for a compromised or retired machine.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineRevocation {
    pub machine: String,
    pub actor: String,
    pub reason: String,
    pub revoked_ms: u64,
}

/// Auditable secret authority operation class.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretAuditAction {
    Put,
    Rotate,
    Fetch,
    RevokeMachine,
    RestoreMachine,
}

/// Decision outcome recorded on every audit event.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SecretAuditOutcome {
    Allowed,
    Denied { reason: String },
}

/// Append-only (ring-buffered) audit record. Never contains plaintext or ciphertext.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretAuditEvent {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub action: SecretAuditAction,
    pub outcome: SecretAuditOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_id: Option<SecretId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
}

/// Typed error returned by `kiln-secrets-core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SecretError {
    Validation(String),
    Crypto(String),
    VersionMismatch { expected: u64, provided: u64 },
    NotFound(String),
    Unauthorized(String),
    MachineRevoked(String),
    CapacityExceeded(String),
}

impl SecretError {
    #[must_use]
    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation(message.into())
    }

    #[must_use]
    pub fn crypto(message: impl Into<String>) -> Self {
        Self::Crypto(message.into())
    }

    /// Stable machine-readable error code suitable for wire JSON responses.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Validation(_) => "secret_validation",
            Self::Crypto(_) => "secret_crypto",
            Self::VersionMismatch { .. } => "secret_version_mismatch",
            Self::NotFound(_) => "secret_not_found",
            Self::Unauthorized(_) => "secret_unauthorized",
            Self::MachineRevoked(_) => "secret_machine_revoked",
            Self::CapacityExceeded(_) => "secret_capacity_exceeded",
        }
    }

    /// Suggested HTTP status code for API adapters.
    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::Validation(_) => 400,
            Self::Crypto(_) => 400,
            Self::VersionMismatch { .. } => 409,
            Self::NotFound(_) => 404,
            Self::Unauthorized(_) | Self::MachineRevoked(_) => 403,
            Self::CapacityExceeded(_) => 507,
        }
    }
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(msg)
            | Self::Crypto(msg)
            | Self::NotFound(msg)
            | Self::Unauthorized(msg)
            | Self::MachineRevoked(msg)
            | Self::CapacityExceeded(msg) => f.write_str(msg),
            Self::VersionMismatch { expected, provided } => write!(
                f,
                "secret version mismatch: expected version {expected}, got {provided}"
            ),
        }
    }
}

/// Validate a strict ASCII slug (`[a-zA-Z0-9._-]`, non-empty, `<= 128` bytes,
/// no leading `.`, no `..`, no `/` or `\`).
///
/// # Errors
/// Returns [`SecretError::Validation`] on any violation.
pub fn validate_slug(field: &str, value: &str) -> Result<(), SecretError> {
    if value.is_empty() || value.len() > MAX_SLUG_BYTES {
        return Err(SecretError::validation(format!(
            "{field} must be 1..={MAX_SLUG_BYTES} ASCII bytes"
        )));
    }
    if value.starts_with('.') || value.contains("..") {
        return Err(SecretError::validation(format!(
            "{field} must not start with `.` or contain `..`"
        )));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(SecretError::validation(format!(
            "{field} contains forbidden characters (allowed: ASCII alphanumeric, `.`, `_`, `-`)"
        )));
    }
    Ok(())
}

/// Validate a systemd/workload unit name (allows `@` for template units in
/// addition to slug characters, still rejecting slashes, `..`, whitespace, and controls).
///
/// # Errors
/// Returns [`SecretError::Validation`] on any violation.
pub fn validate_unit_name(value: &str) -> Result<(), SecretError> {
    if value.is_empty() || value.len() > MAX_SLUG_BYTES {
        return Err(SecretError::validation(format!(
            "unit must be 1..={MAX_SLUG_BYTES} ASCII bytes"
        )));
    }
    if value.starts_with('.') || value.contains("..") {
        return Err(SecretError::validation(
            "unit must not start with `.` or contain `..`",
        ));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'))
    {
        return Err(SecretError::validation(
            "unit contains forbidden characters",
        ));
    }
    Ok(())
}

/// Validate an operator/actor label.
///
/// # Errors
/// Returns [`SecretError::Validation`] if empty, oversized, or containing control characters.
pub fn validate_actor(actor: &str) -> Result<(), SecretError> {
    if actor.is_empty() || actor.len() > MAX_ACTOR_BYTES {
        return Err(SecretError::validation(format!(
            "actor must be 1..={MAX_ACTOR_BYTES} bytes"
        )));
    }
    if actor.chars().any(char::is_control) {
        return Err(SecretError::validation(
            "actor must not contain control characters",
        ));
    }
    Ok(())
}

/// Validate a free-text revocation or denial reason.
///
/// # Errors
/// Returns [`SecretError::Validation`] if empty, oversized, or containing control characters.
pub fn validate_reason(reason: &str) -> Result<(), SecretError> {
    if reason.is_empty() || reason.len() > MAX_REASON_BYTES {
        return Err(SecretError::validation(format!(
            "reason must be 1..={MAX_REASON_BYTES} bytes"
        )));
    }
    if reason.chars().any(char::is_control) {
        return Err(SecretError::validation(
            "reason must not contain control characters",
        ));
    }
    Ok(())
}

pub(crate) fn ct_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn encode_lower_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        if let Some(&hi) = HEX_LOWER.get(usize::from(byte >> 4)) {
            out.push(char::from(hi));
        }
        if let Some(&lo) = HEX_LOWER.get(usize::from(byte & 0x0f)) {
            out.push(char::from(lo));
        }
    }
    out
}

fn decode_hex_32(hex: &str) -> Result<[u8; 32], SecretError> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return Err(SecretError::validation(
            "hex cluster KEK must be exactly 64 lowercase hex characters",
        ));
    }
    let mut out = [0_u8; 32];
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi_idx = idx.saturating_mul(2);
        let lo_idx = hi_idx.saturating_add(1);
        let hi_b = bytes
            .get(hi_idx)
            .copied()
            .ok_or_else(|| SecretError::validation("truncated hex KEK"))?;
        let lo_b = bytes
            .get(lo_idx)
            .copied()
            .ok_or_else(|| SecretError::validation("truncated hex KEK"))?;
        let hi = decode_lower_nibble(hi_b)
            .ok_or_else(|| SecretError::validation("invalid lowercase hex character in KEK"))?;
        let lo = decode_lower_nibble(lo_b)
            .ok_or_else(|| SecretError::validation("invalid lowercase hex character in KEK"))?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

const fn decode_lower_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(byte.wrapping_sub(b'a').wrapping_add(10)),
        _ => None,
    }
}
