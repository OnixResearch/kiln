//! Ed25519 OIDC JWT and UCAN Workload Identity issuer shell.
//!
//! Owns the Ed25519 signing key, bounded previous-key verification ring,
//! atomic durable key persistence (`0o600`), and CSPRNG key generation while
//! delegating all policy checks, claim validation, deterministic `jti`
//! derivation, discovery metadata, and JWKS encoding to the pure
//! `kiln_core::fleet::workload_identity` state machine.

use std::fmt;
use std::fs;
use std::path::Path;

use durable_file_publication::core::{
    DurabilityMode, PublicationDisposition, PublicationRequest, ReplacementMode,
};
#[cfg(any(target_os = "linux", target_os = "android"))]
use durable_file_publication::shell::LinuxDirectory;
use durable_file_publication::shell::{StageNameSource, publish_one_file};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use kiln_core::fleet::workload_identity::{
    DEFAULT_WORKLOAD_TOKEN_TTL_SECS, JwksDocument, MAX_WORKLOAD_TOKEN_TTL_SECS,
    OidcDiscoveryDocument, PreparedWorkloadToken, WorkloadIdentityPolicy, WorkloadTokenRequest,
    assemble_signed_jwt, build_ed25519_jwks, build_oidc_discovery, prepare_workload_token,
};
use kiln_core::types::Diagnostic;
use rcan::{
    Capability as _, CapabilityOrigin, DST as RCAN_DST, Expires as RcanExpires, Rcan,
    VERSION as RCAN_VERSION,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::config::read_bounded;

const KID_HEX_LEN: usize = 16;
const KEY_FILE_MODE: u32 = 0o600;
const KEY_STAGE_ATTEMPTS: usize = 16;

/// Schema version tag for persisted workload identity Ed25519 key material.
pub const WORKLOAD_KEY_SCHEMA: &str = "kiln.fleet-workload-identity-keys.v1";
/// Maximum number of rotated-out Ed25519 public keys kept in the JWKS ring.
pub const MAX_PREVIOUS_VERIFICATION_KEYS: usize = 3;
/// Maximum byte length accepted when reading a persisted workload key file.
pub const MAX_KEY_FILE_BYTES: u64 = 64 * 1_024;

/// Default allowed OIDC/UCAN audiences for a fleet service workload issuer.
pub const DEFAULT_WORKLOAD_AUDIENCES: &[&str] =
    &["kiln-deploy", "aws", "gcp", "vault", "nix-cache"];

fn default_key_schema() -> String {
    WORKLOAD_KEY_SCHEMA.to_owned()
}

fn format_diagnostic(diagnostic: Diagnostic) -> String {
    format!("{}: {}", diagnostic.code, diagnostic.message)
}

fn compute_kid(public_key_bytes: &[u8; 32]) -> String {
    blake3::hash(public_key_bytes)
        .to_hex()
        .as_str()
        .chars()
        .take(KID_HEX_LEN)
        .collect()
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_hex_32(hex: &str, field: &str) -> Result<[u8; 32], String> {
    if hex.len() != 64 {
        return Err(format!(
            "workload_identity_key_file: {field} must be 64 hex characters (32 bytes)"
        ));
    }
    let mut out = [0u8; 32];
    for (dst, chunk) in out.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        let Some(hi) = chunk.first().copied().and_then(decode_hex_nibble) else {
            return Err(format!(
                "workload_identity_key_file: {field} contains invalid hex"
            ));
        };
        let Some(lo) = chunk.get(1).copied().and_then(decode_hex_nibble) else {
            return Err(format!(
                "workload_identity_key_file: {field} contains invalid hex"
            ));
        };
        *dst = (hi << 4) | lo;
    }
    Ok(out)
}

fn generate_signing_key() -> Result<(SigningKey, String), String> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed)
        .map_err(|error| format!("workload_identity_entropy: getrandom failed: {error}"))?;
    let signing_key = SigningKey::from_bytes(&seed);
    let kid = compute_kid(signing_key.verifying_key().as_bytes());
    Ok((signing_key, kid))
}

#[derive(Clone, PartialEq, Eq)]
struct PreviousVerificationKey {
    kid: String,
    public_key_bytes: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedWorkloadKeys {
    #[serde(default = "default_key_schema")]
    schema: String,
    active_seed_hex: String,
    #[serde(default)]
    previous_public_keys_hex: Vec<String>,
}

struct WorkloadKeyStageNames {
    pid: u32,
    attempt: usize,
}

impl WorkloadKeyStageNames {
    const fn new(pid: u32) -> Self {
        Self { pid, attempt: 0 }
    }
}

impl StageNameSource for WorkloadKeyStageNames {
    fn next_stage_leaf(&mut self) -> String {
        let index = self.attempt;
        self.attempt = self.attempt.saturating_add(1);
        format!(".kiln-workload-keys.stage.{}.{index}", self.pid)
    }
}

fn persist_keys(
    path: &Path,
    signing_key: &SigningKey,
    previous_keys: &[PreviousVerificationKey],
) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "workload_identity_key_persist: cannot create directory {}: {error}",
                parent.display()
            )
        })?;
    }
    let document = PersistedWorkloadKeys {
        schema: WORKLOAD_KEY_SCHEMA.to_owned(),
        active_seed_hex: encode_hex(&signing_key.to_bytes()),
        previous_public_keys_hex: previous_keys
            .iter()
            .map(|entry| encode_hex(&entry.public_key_bytes))
            .collect(),
    };
    let encoded = serde_json::to_vec_pretty(&document)
        .map_err(|error| format!("workload_identity_key_persist: cannot encode keys: {error}"))?;
    publish_key_bytes(path, &encoded)
}

fn publish_key_bytes(path: &Path, encoded: &[u8]) -> Result<(), String> {
    let destination_leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "workload_identity_key_persist: path {} has no valid UTF-8 file name",
                path.display()
            )
        })?
        .to_owned();
    let maximum_payload_bytes = usize::try_from(MAX_KEY_FILE_BYTES).unwrap_or(usize::MAX);
    if encoded.len() > maximum_payload_bytes {
        return Err(format!(
            "workload_identity_key_persist: payload {} bytes exceeds {MAX_KEY_FILE_BYTES} bytes",
            encoded.len()
        ));
    }
    let request = PublicationRequest {
        destination_leaf,
        payload_bytes: encoded.len(),
        maximum_payload_bytes,
        collision_attempt_limit: KEY_STAGE_ATTEMPTS,
        final_mode: KEY_FILE_MODE,
        replacement: ReplacementMode::Replace,
        durability: DurabilityMode::DurabilityRequired,
    };
    let parent_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut names = WorkloadKeyStageNames::new(std::process::id());
    let classification = publish_with_parent(parent_path, &mut names, &request, encoded)?;
    match classification.disposition {
        PublicationDisposition::CommittedAndParentSynchronized
        | PublicationDisposition::CommittedVisibilityOnly => Ok(()),
        PublicationDisposition::CommittedDurabilityUnknown => {
            Err("workload_identity_key_persist: published rename but parent sync failed".to_owned())
        }
        PublicationDisposition::NotCommitted { failure, cleanup } => Err(format!(
            "workload_identity_key_persist: {failure:?} (cleanup: {cleanup:?})"
        )),
        PublicationDisposition::DestinationExists { cleanup } => Err(format!(
            "workload_identity_key_persist: destination exists (cleanup: {cleanup:?})"
        )),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn publish_with_parent(
    parent_path: &Path,
    names: &mut WorkloadKeyStageNames,
    request: &PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    let parent_file = fs::File::open(parent_path).map_err(|error| {
        format!(
            "workload_identity_key_persist: cannot open directory {}: {error}",
            parent_path.display()
        )
    })?;
    let mut directory = LinuxDirectory::from_open_directory(parent_file).map_err(|error| {
        format!(
            "workload_identity_key_persist: cannot prepare durable directory {}: {error}",
            parent_path.display()
        )
    })?;
    publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("workload_identity_key_persist: {error:?}"))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn publish_with_parent(
    parent_path: &Path,
    names: &mut WorkloadKeyStageNames,
    request: &PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    use durable_file_publication::shell::{
        MechanicalIoFailure, PublicationIo, RenameDisposition, StageCreateDisposition,
    };
    use std::io::Write as _;
    use std::path::PathBuf;

    struct PortableDirectory {
        parent: PathBuf,
        stage: Option<fs::File>,
    }

    impl PublicationIo for PortableDirectory {
        fn supports_no_replace(&self) -> bool {
            false
        }
        fn supports_parent_sync(&self) -> bool {
            true
        }
        fn create_stage(
            &mut self,
            leaf: &str,
            _private_mode: u32,
        ) -> Result<StageCreateDisposition, MechanicalIoFailure> {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.parent.join(leaf))
            {
                Ok(file) => {
                    self.stage = Some(file);
                    Ok(StageCreateDisposition::Created)
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    Ok(StageCreateDisposition::AlreadyExists)
                }
                Err(_) => Err(MechanicalIoFailure),
            }
        }
        fn write_all(&mut self, bytes: &[u8]) -> Result<(), MechanicalIoFailure> {
            self.stage
                .as_mut()
                .ok_or(MechanicalIoFailure)?
                .write_all(bytes)
                .map_err(|_| MechanicalIoFailure)
        }
        fn apply_permissions(&mut self, mode: u32) -> Result<(), MechanicalIoFailure> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let file = self.stage.as_ref().ok_or(MechanicalIoFailure)?;
                file.set_permissions(fs::Permissions::from_mode(mode))
                    .map_err(|_| MechanicalIoFailure)?;
            }
            #[cfg(not(unix))]
            let _ = mode;
            Ok(())
        }
        fn sync_payload(&mut self) -> Result<(), MechanicalIoFailure> {
            self.stage
                .as_ref()
                .ok_or(MechanicalIoFailure)?
                .sync_all()
                .map_err(|_| MechanicalIoFailure)
        }
        fn rename_stage(
            &mut self,
            stage_leaf: &str,
            destination_leaf: &str,
            replacement: ReplacementMode,
        ) -> Result<RenameDisposition, MechanicalIoFailure> {
            if replacement == ReplacementMode::NoReplace {
                return Err(MechanicalIoFailure);
            }
            self.stage = None;
            fs::rename(
                self.parent.join(stage_leaf),
                self.parent.join(destination_leaf),
            )
            .map(|()| RenameDisposition::Committed)
            .map_err(|_| MechanicalIoFailure)
        }
        fn sync_parent(&mut self) -> Result<(), MechanicalIoFailure> {
            Ok(())
        }
        fn cleanup_stage(&mut self, stage_leaf: &str) -> Result<(), MechanicalIoFailure> {
            self.stage = None;
            fs::remove_file(self.parent.join(stage_leaf)).map_err(|_| MechanicalIoFailure)
        }
    }

    let mut directory = PortableDirectory {
        parent: parent_path.to_path_buf(),
        stage: None,
    };
    publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("workload_identity_key_persist: {error:?}"))
}

/// Shell issuer holding an active Ed25519 signing key, bounded previous
/// verification keys for zero-downtime key rotation, and workload identity policy.
pub struct WorkloadIdentityIssuer {
    signing_key: SigningKey,
    kid: String,
    previous_keys: Vec<PreviousVerificationKey>,
    policy: WorkloadIdentityPolicy,
}

impl fmt::Debug for WorkloadIdentityIssuer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let previous_kids: Vec<&str> = self
            .previous_keys
            .iter()
            .map(|entry| entry.kid.as_str())
            .collect();
        formatter
            .debug_struct("WorkloadIdentityIssuer")
            .field("kid", &self.kid)
            .field("previous_kids", &previous_kids)
            .field("policy", &self.policy)
            .field("signing_key", &"<redacted>")
            .finish()
    }
}

impl WorkloadIdentityIssuer {
    /// Construct a new ephemeral Ed25519 workload identity issuer using OS
    /// randomness (`getrandom::fill`) and a deterministic BLAKE3 `kid`.
    ///
    /// # Errors
    /// Returns a diagnostic string when `issuer_url` is invalid or OS
    /// randomness is unavailable.
    pub fn new_ephemeral(
        issuer_url: String,
        allowed_audiences: Vec<String>,
    ) -> Result<Self, String> {
        // Validate the issuer URL up front so configuration errors fail early.
        let _ = build_oidc_discovery(&issuer_url).map_err(format_diagnostic)?;
        let (signing_key, kid) = generate_signing_key()?;

        let policy = WorkloadIdentityPolicy {
            issuer_url,
            allowed_audiences,
            default_ttl_secs: DEFAULT_WORKLOAD_TOKEN_TTL_SECS,
            max_ttl_secs: MAX_WORKLOAD_TOKEN_TTL_SECS,
            allow_pr_issuance: false,
        };

        Ok(Self {
            signing_key,
            kid,
            previous_keys: Vec::new(),
            policy,
        })
    }

    /// Load a persisted Ed25519 signing key and verification ring from
    /// `key_path`, or generate and atomically persist (`0o600`) a new key file
    /// when `key_path` does not yet exist.
    ///
    /// # Errors
    /// Returns a diagnostic string when `issuer_url` is invalid, an existing
    /// key file is oversized/malformed/corrupt, OS randomness fails, or
    /// atomic publication fails.
    pub fn load_or_create(
        key_path: &Path,
        issuer_url: String,
        allowed_audiences: Vec<String>,
    ) -> Result<Self, String> {
        let _ = build_oidc_discovery(&issuer_url).map_err(format_diagnostic)?;

        let policy = WorkloadIdentityPolicy {
            issuer_url,
            allowed_audiences,
            default_ttl_secs: DEFAULT_WORKLOAD_TOKEN_TTL_SECS,
            max_ttl_secs: MAX_WORKLOAD_TOKEN_TTL_SECS,
            allow_pr_issuance: false,
        };

        let exists = key_path.try_exists().map_err(|error| {
            format!(
                "workload_identity_key_file: cannot inspect {}: {error}",
                key_path.display()
            )
        })?;

        if exists {
            let bytes = read_bounded(key_path, MAX_KEY_FILE_BYTES)
                .map_err(|error| format!("workload_identity_key_file: {error}"))?;
            let parsed: PersistedWorkloadKeys =
                serde_json::from_slice(&bytes).map_err(|error| {
                    format!(
                        "workload_identity_key_file: {} is malformed: {error}",
                        key_path.display()
                    )
                })?;
            if parsed.schema != WORKLOAD_KEY_SCHEMA {
                return Err(format!(
                    "workload_identity_key_file: schema must be {WORKLOAD_KEY_SCHEMA}"
                ));
            }
            if parsed.previous_public_keys_hex.len() > MAX_PREVIOUS_VERIFICATION_KEYS {
                return Err(format!(
                    "workload_identity_key_file: previous_public_keys_hex exceeds {MAX_PREVIOUS_VERIFICATION_KEYS}"
                ));
            }
            let active_seed = decode_hex_32(&parsed.active_seed_hex, "active_seed_hex")?;
            let signing_key = SigningKey::from_bytes(&active_seed);
            let kid = compute_kid(signing_key.verifying_key().as_bytes());

            let mut previous_keys = Vec::with_capacity(parsed.previous_public_keys_hex.len());
            for hex in &parsed.previous_public_keys_hex {
                let public_key_bytes = decode_hex_32(hex, "previous_public_keys_hex")?;
                let _ = VerifyingKey::from_bytes(&public_key_bytes).map_err(|error| {
                    format!(
                        "workload_identity_key_file: invalid Ed25519 previous public key: {error}"
                    )
                })?;
                let prev_kid = compute_kid(&public_key_bytes);
                previous_keys.push(PreviousVerificationKey {
                    kid: prev_kid,
                    public_key_bytes,
                });
            }

            Ok(Self {
                signing_key,
                kid,
                previous_keys,
                policy,
            })
        } else {
            let (signing_key, kid) = generate_signing_key()?;
            let previous_keys = Vec::new();
            persist_keys(key_path, &signing_key, &previous_keys)?;
            Ok(Self {
                signing_key,
                kid,
                previous_keys,
                policy,
            })
        }
    }

    /// Rotate the active Ed25519 signing key while keeping the demoted public
    /// key (up to [`MAX_PREVIOUS_VERIFICATION_KEYS`]) in the published JWKS so
    /// previously signed tokens remain strictly verifiable.
    ///
    /// Persists atomically to `key_path` (when `Some`) before updating
    /// in-memory state so a failed write never diverges from disk.
    ///
    /// # Errors
    /// Returns a diagnostic string when OS randomness or atomic persistence fails.
    pub fn rotate_key(&mut self, key_path: Option<&Path>) -> Result<String, String> {
        let (new_signing_key, new_kid) = generate_signing_key()?;
        let mut next_previous = Vec::with_capacity(
            self.previous_keys
                .len()
                .saturating_add(1)
                .min(MAX_PREVIOUS_VERIFICATION_KEYS),
        );
        let current_pub = self.signing_key.verifying_key().to_bytes();
        if self.kid != new_kid {
            next_previous.push(PreviousVerificationKey {
                kid: self.kid.clone(),
                public_key_bytes: current_pub,
            });
        }
        for existing in &self.previous_keys {
            if next_previous.len() >= MAX_PREVIOUS_VERIFICATION_KEYS {
                break;
            }
            if existing.kid != new_kid && existing.kid != self.kid {
                next_previous.push(existing.clone());
            }
        }
        if let Some(path) = key_path {
            persist_keys(path, &new_signing_key, &next_previous)?;
        }
        self.signing_key = new_signing_key;
        self.kid = new_kid.clone();
        self.previous_keys = next_previous;
        Ok(new_kid)
    }

    /// Return the active JWS key identifier (`kid`).
    #[must_use]
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Return the active workload identity policy.
    #[must_use]
    pub const fn policy(&self) -> &WorkloadIdentityPolicy {
        &self.policy
    }

    /// Build the OpenID Connect Discovery 1.0 metadata document for this issuer.
    ///
    /// # Errors
    /// Returns a diagnostic string if the configured issuer URL fails validation.
    pub fn discovery_document(&self) -> Result<OidcDiscoveryDocument, String> {
        build_oidc_discovery(&self.policy.issuer_url).map_err(format_diagnostic)
    }

    /// Build the Ed25519 OKP JSON Web Key Set containing the active signing
    /// public key plus all retained rotated-out verification public keys.
    ///
    /// # Errors
    /// Returns a diagnostic string if any key identifier fails validation.
    pub fn jwks_document(&self) -> Result<JwksDocument, String> {
        let verifying_key = self.signing_key.verifying_key();
        let mut jwks =
            build_ed25519_jwks(&self.kid, verifying_key.as_bytes()).map_err(format_diagnostic)?;
        for previous in &self.previous_keys {
            if jwks.keys.iter().any(|entry| entry.kid == previous.kid) {
                continue;
            }
            let extra = build_ed25519_jwks(&previous.kid, &previous.public_key_bytes)
                .map_err(format_diagnostic)?;
            jwks.keys.extend(extra.keys);
        }
        Ok(jwks)
    }

    /// Validate `request` against policy and sign a compact EdDSA JWT or UCAN.
    ///
    /// # Errors
    /// Returns a `"code: message"` diagnostic string when policy or input
    /// validation refuses issuance.
    pub fn issue_token(
        &self,
        request: &WorkloadTokenRequest,
        now_ms: u64,
    ) -> Result<(String, PreparedWorkloadToken), String> {
        let prepared = prepare_workload_token(&self.policy, request, now_ms, &self.kid, None)
            .map_err(format_diagnostic)?;
        let signature = self.signing_key.sign(prepared.signing_input.as_bytes());
        let signed = assemble_signed_jwt(&prepared, &signature.to_bytes());
        Ok((signed, prepared))
    }

    /// Return the active Ed25519 verifying public key bytes (`[u8; 32]`).
    #[must_use]
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.signing_key.verifying_key().to_bytes()
    }

    /// Mint a short-lived root `rcan 0.4.1` capability delegation chain
    /// signed by this issuer's active Ed25519 key, bridging `ed25519-dalek`
    /// `2.2.0` -> `3.0.0` strictly via `Zeroizing<[u8; 32]>`.
    ///
    /// # Errors
    /// Returns a diagnostic string when `capability`, `audience_public_key`,
    /// `ttl_secs`, or policy audience allowlist validation fails.
    pub fn issue_rcan_root_delegation(
        &self,
        audience_public_key: &[u8; 32],
        capability: &RcanCapability,
        now_secs: u64,
        ttl_secs: u64,
    ) -> Result<Vec<Vec<u8>>, String> {
        if !self
            .policy
            .allowed_audiences
            .iter()
            .any(|allowed| allowed == &capability.audience)
        {
            return Err(format!(
                "workload_identity_audience: audience '{}' is not permitted by issuer policy",
                capability.audience
            ));
        }
        let seed = Zeroizing::new(self.signing_key.to_bytes());
        mint_rcan_delegation(
            &seed,
            audience_public_key,
            capability,
            &[],
            now_secs,
            ttl_secs,
        )
    }
}

/// Maximum number of links permitted in a `rcan 0.4.1` delegation proof chain.
pub const MAX_RCAN_DELEGATION_DEPTH: usize = 4;
/// Maximum lifetime permitted for one short-lived `rcan` delegation (seconds).
pub const MAX_RCAN_DELEGATION_TTL_SECS: u64 = MAX_WORKLOAD_TOKEN_TTL_SECS;
/// Maximum UTF-8 byte length for an `RcanCapability` audience identifier.
pub const MAX_RCAN_AUDIENCE_BYTES: usize = 128;
/// Maximum UTF-8 byte length for an `RcanCapability` hierarchical scope.
pub const MAX_RCAN_SCOPE_BYTES: usize = 256;
/// Maximum UTF-8 byte length for an `RcanCapability` action verb.
pub const MAX_RCAN_ACTION_BYTES: usize = 64;
/// Maximum number of action verbs permitted inside one `RcanCapability`.
pub const MAX_RCAN_ACTIONS: usize = 16;
/// Maximum serialized byte length permitted for one `rcan` wire token.
pub const MAX_RCAN_TOKEN_BYTES: usize = 16 * 1_024;

/// Short-lived fleet capability payload carried inside an `rcan 0.4.1` token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RcanCapability {
    /// Target audience identifier (e.g. `"kiln-deploy"`, `"nix-cache"`).
    pub audience: String,
    /// Hierarchical resource scope prefix (e.g. `"kiln://repo/OnixResearch/kiln"`).
    pub scope: String,
    /// Permitted action verbs (e.g. `["deploy", "read"]`).
    pub actions: Vec<String>,
}

impl RcanCapability {
    /// Validate capability audience, hierarchical scope, and action bounds.
    ///
    /// # Errors
    /// Returns a diagnostic string when any field is empty, oversized, or
    /// contains forbidden traversal/wildcard/control characters.
    pub fn validate(&self) -> Result<(), String> {
        if self.audience.is_empty()
            || self.audience.len() > MAX_RCAN_AUDIENCE_BYTES
            || !self
                .audience
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        {
            return Err("rcan_capability_invalid: audience must be a bounded ASCII token".into());
        }
        if self.scope.is_empty()
            || self.scope.len() > MAX_RCAN_SCOPE_BYTES
            || self
                .scope
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
            || self.scope.contains('*')
            || self.scope.split('/').any(|seg| seg == "..")
        {
            return Err(
                "rcan_capability_invalid: scope must be a bounded non-wildcard URI/path".into(),
            );
        }
        if self.actions.is_empty() || self.actions.len() > MAX_RCAN_ACTIONS {
            return Err(format!(
                "rcan_capability_invalid: actions count must lie within 1..={MAX_RCAN_ACTIONS}"
            ));
        }
        for action in &self.actions {
            if action.is_empty()
                || action.len() > MAX_RCAN_ACTION_BYTES
                || !action
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/' | b':'))
            {
                return Err(format!(
                    "rcan_capability_invalid: invalid action '{action}'"
                ));
            }
        }
        Ok(())
    }
}

fn scope_is_subset(parent: &str, child: &str) -> bool {
    if parent == child {
        return true;
    }
    let Some(rest) = child.strip_prefix(parent) else {
        return false;
    };
    parent.ends_with('/') || rest.starts_with('/')
}

impl rcan::Capability for RcanCapability {
    fn permits(&self, other: &Self) -> bool {
        if self.validate().is_err() || other.validate().is_err() {
            return false;
        }
        if self.audience != other.audience {
            return false;
        }
        if !scope_is_subset(&self.scope, &other.scope) {
            return false;
        }
        other
            .actions
            .iter()
            .all(|required| self.actions.iter().any(|held| held == required))
    }
}

/// Verified outcome returned by [`verify_rcan_delegation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedRcanDelegation {
    pub root_public_key: [u8; 32],
    pub invoker_public_key: [u8; 32],
    pub capability: RcanCapability,
    pub expires_at_secs: u64,
    pub depth: usize,
}

fn push_postcard_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let low = u8::try_from(value & 0x7f).unwrap_or(0);
        value >>= 7;
        if value == 0 {
            out.push(low);
            break;
        }
        out.push(low | 0x80);
    }
}

fn push_postcard_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    let len = u64::try_from(bytes.len())
        .map_err(|_| "rcan_encode: byte length overflows u64".to_owned())?;
    push_postcard_varint(out, len);
    out.extend_from_slice(bytes);
    Ok(())
}

fn encode_rcan_payload(
    issuer_pub: &[u8; 32],
    audience_pub: &[u8; 32],
    origin_root_pub: Option<&[u8; 32]>,
    capability: &RcanCapability,
    expires_at_secs: u64,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(256);
    // Field 1: issuer (verifying_key_serde -> binary byte slice of 32 bytes)
    push_postcard_bytes(&mut out, issuer_pub)?;
    // Field 2: audience
    push_postcard_bytes(&mut out, audience_pub)?;
    // Field 3: capability_origin (enum: 0 = Issuer, 1 = Delegation(VerifyingKey))
    match origin_root_pub {
        None => out.push(0),
        Some(root_pub) => {
            out.push(1);
            push_postcard_bytes(&mut out, root_pub)?;
        }
    }
    // Field 4: capability (audience, scope, actions)
    push_postcard_bytes(&mut out, capability.audience.as_bytes())?;
    push_postcard_bytes(&mut out, capability.scope.as_bytes())?;
    let actions_len = u64::try_from(capability.actions.len())
        .map_err(|_| "rcan_encode: action count overflows u64".to_owned())?;
    push_postcard_varint(&mut out, actions_len);
    for action in &capability.actions {
        push_postcard_bytes(&mut out, action.as_bytes())?;
    }
    // Field 5: valid_until (Expires::At(u64) => variant 1 + varint u64)
    out.push(1);
    push_postcard_varint(&mut out, expires_at_secs);
    Ok(out)
}

/// Bridge `ed25519-dalek` `2.2.0` signing via zeroized `[u8; 32]` seed bytes
/// so `2.2.0` and `rcan` (`3.0.0`) key types never cross crate boundaries.
fn sign_rcan_payload_with_zeroized_seed(
    seed: &Zeroizing<[u8; 32]>,
    payload_bytes: &[u8],
) -> ([u8; 32], [u8; 64]) {
    let signing_key = SigningKey::from_bytes(seed);
    let issuer_pub = signing_key.verifying_key().to_bytes();
    let mut to_sign = Vec::with_capacity(RCAN_DST.len().saturating_add(payload_bytes.len()));
    to_sign.extend_from_slice(RCAN_DST);
    to_sign.extend_from_slice(payload_bytes);
    let signature = signing_key.sign(&to_sign);
    (issuer_pub, signature.to_bytes())
}

fn decode_and_check_rcan_chain(
    chain: &[Vec<u8>],
    now_secs: u64,
) -> Result<([u8; 32], [u8; 32], RcanCapability, u64), String> {
    if chain.is_empty() {
        return Err("rcan_delegation_empty: delegation chain must not be empty".into());
    }
    if chain.len() > MAX_RCAN_DELEGATION_DEPTH {
        return Err(format!(
            "rcan_delegation_depth_exceeded: chain depth {} exceeds MAX_RCAN_DELEGATION_DEPTH ({MAX_RCAN_DELEGATION_DEPTH})",
            chain.len()
        ));
    }

    let mut root_pub: Option<[u8; 32]> = None;
    let mut expected_issuer_pub: Option<[u8; 32]> = None;
    let mut prev_cap: Option<RcanCapability> = None;
    let mut prev_exp: Option<u64> = None;
    let mut leaf_audience_pub = [0u8; 32];

    for (idx, token_bytes) in chain.iter().enumerate() {
        if token_bytes.len() > MAX_RCAN_TOKEN_BYTES {
            return Err(format!(
                "rcan_delegation_oversized: token at depth {idx} exceeds {MAX_RCAN_TOKEN_BYTES} bytes"
            ));
        }
        let token = Rcan::<RcanCapability>::decode(token_bytes).map_err(|err| {
            format!("rcan_delegation_signature: token at depth {idx} failed verification: {err}")
        })?;
        token.capability().validate()?;

        let expires_at = match token.expires() {
            RcanExpires::At(ts) => *ts,
            RcanExpires::Never => {
                return Err(format!(
                    "rcan_delegation_unbounded_expiry: token at depth {idx} must carry finite expiration"
                ));
            }
        };
        if expires_at < now_secs {
            return Err(format!(
                "rcan_delegation_expired: token at depth {idx} expired at {expires_at} (< {now_secs})"
            ));
        }

        let issuer_bytes = *token.issuer().as_bytes();
        let audience_bytes = *token.audience().as_bytes();

        if idx == 0 {
            if !matches!(token.capability_origin(), CapabilityOrigin::Issuer) {
                return Err(
                    "rcan_delegation_origin: root token must have CapabilityOrigin::Issuer".into(),
                );
            }
            root_pub = Some(issuer_bytes);
        } else {
            let expected_root = root_pub.ok_or_else(|| {
                "rcan_delegation_origin: missing root issuer public key".to_owned()
            })?;
            match token.capability_origin() {
                CapabilityOrigin::Delegation(origin) if *origin.as_bytes() == expected_root => {}
                _ => {
                    return Err(format!(
                        "rcan_delegation_origin: token at depth {idx} has mismatched capability origin"
                    ));
                }
            }
            if expected_issuer_pub != Some(issuer_bytes) {
                return Err(format!(
                    "rcan_delegation_linkage: token at depth {idx} issuer does not match parent audience"
                ));
            }
            if let Some(parent_cap) = &prev_cap
                && !parent_cap.permits(token.capability())
            {
                return Err(format!(
                    "rcan_delegation_scope_escalation: token at depth {idx} exceeds parent capability"
                ));
            }
            if let Some(parent_exp) = prev_exp
                && expires_at > parent_exp
            {
                return Err(format!(
                    "rcan_delegation_expiry_escalation: token at depth {idx} expiry {expires_at} exceeds parent {parent_exp}"
                ));
            }
        }

        expected_issuer_pub = Some(audience_bytes);
        leaf_audience_pub = audience_bytes;
        prev_cap = Some(token.capability().clone());
        prev_exp = Some(expires_at);
    }

    let root = root_pub.ok_or_else(|| "rcan_delegation_empty: missing root".to_owned())?;
    let leaf_cap = prev_cap.ok_or_else(|| "rcan_delegation_empty: missing leaf cap".to_owned())?;
    let leaf_exp = prev_exp.ok_or_else(|| "rcan_delegation_empty: missing leaf exp".to_owned())?;
    Ok((root, leaf_audience_pub, leaf_cap, leaf_exp))
}

/// Mint a root or strictly attenuated child `rcan 0.4.1` capability delegation,
/// bridging `ed25519-dalek` `2.2.0` -> `3.0.0` strictly via `Zeroizing<[u8; 32]>`.
///
/// When `parent_chain` is empty, mints a depth-1 root delegation. When
/// `parent_chain` is non-empty, verifies the entire parent chain at `now_secs`,
/// enforces `depth + 1 <= MAX_RCAN_DELEGATION_DEPTH`, enforces
/// `parent_leaf.capability().permits(capability)`, and enforces
/// `child_expiry <= parent_expiry`.
///
/// # Errors
/// Returns a diagnostic string on invalid capability, invalid key, out-of-range
/// TTL, depth overflow, scope/action escalation, or expiry escalation.
pub fn mint_rcan_delegation(
    issuer_seed: &Zeroizing<[u8; 32]>,
    audience_public_key: &[u8; 32],
    capability: &RcanCapability,
    parent_chain: &[Vec<u8>],
    now_secs: u64,
    ttl_secs: u64,
) -> Result<Vec<Vec<u8>>, String> {
    capability.validate()?;
    if ttl_secs == 0 || ttl_secs > MAX_RCAN_DELEGATION_TTL_SECS {
        return Err(format!(
            "rcan_delegation_ttl: ttl_secs {ttl_secs} must lie within 1..={MAX_RCAN_DELEGATION_TTL_SECS}"
        ));
    }
    if parent_chain.len() >= MAX_RCAN_DELEGATION_DEPTH {
        return Err(format!(
            "rcan_delegation_depth_exceeded: delegating beyond parent depth {} exceeds MAX_RCAN_DELEGATION_DEPTH ({MAX_RCAN_DELEGATION_DEPTH})",
            parent_chain.len()
        ));
    }
    let _ = VerifyingKey::from_bytes(audience_public_key).map_err(|err| {
        format!("rcan_delegation_key: invalid audience Ed25519 public key: {err}")
    })?;
    let expires_at_secs = now_secs
        .checked_add(ttl_secs)
        .ok_or_else(|| "rcan_delegation_ttl: expiry timestamp overflow".to_owned())?;

    let issuer_verifying_bytes = SigningKey::from_bytes(issuer_seed)
        .verifying_key()
        .to_bytes();

    let origin_root_pub = if parent_chain.is_empty() {
        None
    } else {
        let (root_pub, parent_aud, parent_cap, parent_exp) =
            decode_and_check_rcan_chain(parent_chain, now_secs)?;
        if issuer_verifying_bytes != parent_aud {
            return Err(
                "rcan_delegation_issuer_mismatch: delegating signer does not match parent audience"
                    .into(),
            );
        }
        if !parent_cap.permits(capability) {
            return Err(
                "rcan_delegation_scope_escalation: child capability exceeds parent capability"
                    .into(),
            );
        }
        if expires_at_secs > parent_exp {
            return Err(format!(
                "rcan_delegation_expiry_escalation: child expiry {expires_at_secs} exceeds parent {parent_exp}"
            ));
        }
        Some(root_pub)
    };

    let payload_bytes = encode_rcan_payload(
        &issuer_verifying_bytes,
        audience_public_key,
        origin_root_pub.as_ref(),
        capability,
        expires_at_secs,
    )?;
    let (signed_issuer_pub, signature_bytes) =
        sign_rcan_payload_with_zeroized_seed(issuer_seed, &payload_bytes);
    if signed_issuer_pub != issuer_verifying_bytes {
        return Err("rcan_delegation_key: derived issuer public key mismatch".into());
    }

    let mut wire = Vec::with_capacity(1 + payload_bytes.len() + signature_bytes.len());
    wire.push(RCAN_VERSION);
    wire.extend_from_slice(&payload_bytes);
    wire.extend_from_slice(&signature_bytes);

    // Roundtrip-verify through rcan 0.4.1 (ed25519-dalek 3.0.0) before returning.
    let decoded = Rcan::<RcanCapability>::decode(&wire)
        .map_err(|err| format!("rcan_delegation_encode: rcan self-verification failed: {err}"))?;
    let canonical = decoded.encode();

    let mut next_chain = Vec::with_capacity(parent_chain.len().saturating_add(1));
    next_chain.extend(parent_chain.iter().cloned());
    next_chain.push(canonical);
    Ok(next_chain)
}

/// Verify an `rcan 0.4.1` delegation proof chain against expected root
/// issuer key, expected invoker audience key, required capability, and `now_secs`.
///
/// # Errors
/// Fails closed on empty/oversized chain, depth overflow, invalid or tampered
/// Ed25519 signature, expired token, root/invoker/audience mismatch, or
/// scope/action escalation.
pub fn verify_rcan_delegation(
    chain: &[Vec<u8>],
    root_public_key: &[u8; 32],
    invoker_public_key: &[u8; 32],
    required_capability: &RcanCapability,
    now_secs: u64,
) -> Result<VerifiedRcanDelegation, String> {
    required_capability.validate()?;
    let (observed_root, leaf_audience, leaf_cap, leaf_exp) =
        decode_and_check_rcan_chain(chain, now_secs)?;

    if &observed_root != root_public_key {
        return Err("rcan_delegation_root_mismatch: chain root issuer mismatch".into());
    }
    if &leaf_audience != invoker_public_key {
        return Err(
            "rcan_delegation_invoker_mismatch: chain leaf audience does not match invoker".into(),
        );
    }
    if leaf_cap.audience != required_capability.audience {
        return Err(format!(
            "rcan_delegation_audience_mismatch: delegated audience '{}' does not match required '{}'",
            leaf_cap.audience, required_capability.audience
        ));
    }
    if !leaf_cap.permits(required_capability) {
        return Err(
            "rcan_delegation_scope_denied: delegated capability does not permit required scope/actions"
                .into(),
        );
    }

    Ok(VerifiedRcanDelegation {
        root_public_key: observed_root,
        invoker_public_key: leaf_audience,
        capability: leaf_cap,
        expires_at_secs: leaf_exp,
        depth: chain.len(),
    })
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signature, VerifyingKey};
    use kiln_core::fleet::workload_identity::{
        UcanCapability, WorkloadTokenFormat, WorkloadTokenRequest,
    };

    use super::*;

    fn decode_sextet(byte: u8) -> Result<u8, String> {
        match byte {
            b'A'..=b'Z' => Ok(byte - b'A'),
            b'a'..=b'z' => Ok(byte - b'a' + 26),
            b'0'..=b'9' => Ok(byte - b'0' + 52),
            b'-' => Ok(62),
            b'_' => Ok(63),
            _ => Err(format!("invalid base64url byte: {byte}")),
        }
    }

    fn base64url_decode_nopad(input: &str) -> Result<Vec<u8>, String> {
        let bytes = input.as_bytes();
        if bytes.len() % 4 == 1 {
            return Err("invalid base64url length".to_owned());
        }
        let mut out = Vec::with_capacity((bytes.len() / 4) * 3 + 3);
        for chunk in bytes.chunks(4) {
            match (
                chunk.first().copied(),
                chunk.get(1).copied(),
                chunk.get(2).copied(),
                chunk.get(3).copied(),
            ) {
                (Some(c0), Some(c1), Some(c2), Some(c3)) => {
                    let s0 = decode_sextet(c0)?;
                    let s1 = decode_sextet(c1)?;
                    let s2 = decode_sextet(c2)?;
                    let s3 = decode_sextet(c3)?;
                    out.push((s0 << 2) | (s1 >> 4));
                    out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
                    out.push(((s2 & 0x03) << 6) | s3);
                }
                (Some(c0), Some(c1), Some(c2), None) => {
                    let s0 = decode_sextet(c0)?;
                    let s1 = decode_sextet(c1)?;
                    let s2 = decode_sextet(c2)?;
                    out.push((s0 << 2) | (s1 >> 4));
                    out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
                }
                (Some(c0), Some(c1), None, None) => {
                    let s0 = decode_sextet(c0)?;
                    let s1 = decode_sextet(c1)?;
                    out.push((s0 << 2) | (s1 >> 4));
                }
                _ => return Err("invalid base64url chunk".to_owned()),
            }
        }
        Ok(out)
    }

    fn verify_jwt_with_jwks(jwt: &str, jwks: &JwksDocument) -> Result<serde_json::Value, String> {
        let mut parts = jwt.split('.');
        let header_b64 = parts.next().ok_or_else(|| "missing header".to_owned())?;
        let payload_b64 = parts.next().ok_or_else(|| "missing payload".to_owned())?;
        let sig_b64 = parts.next().ok_or_else(|| "missing signature".to_owned())?;
        if parts.next().is_some() {
            return Err("unexpected extra JWT segment".to_owned());
        }

        let header_bytes = base64url_decode_nopad(header_b64)?;
        let header: serde_json::Value = serde_json::from_slice(&header_bytes)
            .map_err(|error| format!("invalid header JSON: {error}"))?;
        let kid = header
            .get("kid")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "missing header kid".to_owned())?;

        let jwk = jwks
            .keys
            .iter()
            .find(|entry| entry.kid == kid)
            .ok_or_else(|| format!("unknown kid {kid}"))?;
        let pub_bytes: [u8; 32] = base64url_decode_nopad(&jwk.x)?
            .try_into()
            .map_err(|_| "JWK x must decode to 32 bytes".to_owned())?;
        let verifying_key = VerifyingKey::from_bytes(&pub_bytes)
            .map_err(|error| format!("invalid verifying key: {error}"))?;

        let sig_bytes: [u8; 64] = base64url_decode_nopad(sig_b64)?
            .try_into()
            .map_err(|_| "signature must decode to 64 bytes".to_owned())?;
        let signature = Signature::from_bytes(&sig_bytes);

        let signing_input = format!("{header_b64}.{payload_b64}");
        verifying_key
            .verify_strict(signing_input.as_bytes(), &signature)
            .map_err(|error| format!("verify_strict failed: {error}"))?;

        let payload_bytes = base64url_decode_nopad(payload_b64)?;
        serde_json::from_slice(&payload_bytes)
            .map_err(|error| format!("invalid payload JSON: {error}"))
    }

    fn jwt_header_kid(jwt: &str) -> Result<String, String> {
        let header_b64 = jwt
            .split('.')
            .next()
            .ok_or_else(|| "missing header".to_owned())?;
        let header_bytes = base64url_decode_nopad(header_b64)?;
        let header: serde_json::Value = serde_json::from_slice(&header_bytes)
            .map_err(|error| format!("invalid header JSON: {error}"))?;
        header
            .get("kid")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "missing header kid".to_owned())
    }

    fn sample_request(format: WorkloadTokenFormat) -> WorkloadTokenRequest {
        WorkloadTokenRequest {
            audience: "kiln-deploy".to_owned(),
            format,
            repository: "OnixResearch/kiln".to_owned(),
            revision: "deadbeef12345678".to_owned(),
            branch: "main".to_owned(),
            candidate_id: "cand-001".to_owned(),
            attempt_id: Some("attempt-001".to_owned()),
            fence: Some(42),
            is_pull_request: false,
            actor: "aspen1".to_owned(),
            requested_ttl_secs: Some(120),
            requested_capabilities: match format {
                WorkloadTokenFormat::OidcJwt => Vec::new(),
                WorkloadTokenFormat::Ucan => vec![UcanCapability {
                    with: "kiln://repo/OnixResearch/kiln".to_owned(),
                    can: "deploy/push".to_owned(),
                }],
            },
        }
    }

    #[test]
    fn oidc_jwt_and_ucan_tokens_verify_strict_against_exported_jwks() -> Result<(), String> {
        let issuer = WorkloadIdentityIssuer::new_ephemeral(
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned(), "nix-cache".to_owned()],
        )?;
        assert_eq!(issuer.kid().len(), KID_HEX_LEN);

        // Debug output must redact raw signing key bytes.
        let debug_text = format!("{issuer:?}");
        assert!(debug_text.contains("<redacted>"));
        assert!(debug_text.contains(issuer.kid()));

        let discovery = issuer.discovery_document()?;
        assert_eq!(discovery.issuer, "https://kiln.internal:8095");
        assert_eq!(discovery.jwks_uri, "https://kiln.internal:8095/jwks.json");
        assert_eq!(
            discovery.id_token_signing_alg_values_supported,
            vec!["EdDSA"]
        );

        let jwks = issuer.jwks_document()?;
        assert_eq!(jwks.keys.len(), 1);
        let jwk = jwks
            .keys
            .first()
            .ok_or_else(|| "missing jwk entry".to_owned())?;
        assert_eq!(jwk.kty, "OKP");
        assert_eq!(jwk.crv, "Ed25519");
        assert_eq!(jwk.alg, "EdDSA");
        assert_eq!(jwk.kid, issuer.kid());

        let now_ms = 1_750_000_000_000;
        let (oidc_jwt, prepared_oidc) =
            issuer.issue_token(&sample_request(WorkloadTokenFormat::OidcJwt), now_ms)?;
        let oidc_claims = verify_jwt_with_jwks(&oidc_jwt, &jwks)?;
        assert_eq!(
            oidc_claims.get("jti").and_then(serde_json::Value::as_str),
            Some(prepared_oidc.jti.as_str())
        );
        assert_eq!(
            oidc_claims.get("aud").and_then(serde_json::Value::as_str),
            Some("kiln-deploy")
        );
        assert_eq!(
            oidc_claims
                .get("candidate_id")
                .and_then(serde_json::Value::as_str),
            Some("cand-001")
        );

        let (ucan_jwt, prepared_ucan) =
            issuer.issue_token(&sample_request(WorkloadTokenFormat::Ucan), now_ms)?;
        let ucan_claims = verify_jwt_with_jwks(&ucan_jwt, &jwks)?;
        assert_eq!(
            ucan_claims.get("jti").and_then(serde_json::Value::as_str),
            Some(prepared_ucan.jti.as_str())
        );
        assert_eq!(
            ucan_claims
                .get("ucan_version")
                .and_then(serde_json::Value::as_str),
            Some("0.10.0")
        );
        let att_count = ucan_claims
            .get("att")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len);
        assert_eq!(att_count, Some(1));

        Ok(())
    }

    #[test]
    fn policy_refusals_and_tampered_tokens_fail_closed() -> Result<(), String> {
        let bad_issuer =
            WorkloadIdentityIssuer::new_ephemeral("not-a-url".to_owned(), vec!["aws".to_owned()]);
        assert!(bad_issuer.is_err());

        let issuer = WorkloadIdentityIssuer::new_ephemeral(
            "http://britton-desktop:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )?;
        let jwks = issuer.jwks_document()?;
        let now_ms = 1_750_000_000_000;

        // Disallowed audience is refused.
        let mut wrong_aud = sample_request(WorkloadTokenFormat::OidcJwt);
        wrong_aud.audience = "untrusted-cloud".to_owned();
        let err = issuer.issue_token(&wrong_aud, now_ms);
        assert!(
            err.as_ref()
                .is_err_and(|msg| msg.starts_with("workload_identity_audience:")),
            "expected audience refusal, got {err:?}"
        );

        // Pull-request issuance is refused by default policy.
        let mut pr_req = sample_request(WorkloadTokenFormat::OidcJwt);
        pr_req.is_pull_request = true;
        let pr_err = issuer.issue_token(&pr_req, now_ms);
        assert!(
            pr_err
                .as_ref()
                .is_err_and(|msg| msg.starts_with("workload_identity_pr_denied:")),
            "expected PR refusal, got {pr_err:?}"
        );

        // UCAN without capabilities is refused.
        let mut empty_ucan = sample_request(WorkloadTokenFormat::Ucan);
        empty_ucan.requested_capabilities.clear();
        let ucan_err = issuer.issue_token(&empty_ucan, now_ms);
        assert!(
            ucan_err
                .as_ref()
                .is_err_and(|msg| msg.starts_with("workload_identity_ucan_capabilities:")),
            "expected UCAN capability refusal, got {ucan_err:?}"
        );

        // Tampered payload fails Ed25519 verify_strict.
        let (jwt, _) = issuer.issue_token(&sample_request(WorkloadTokenFormat::OidcJwt), now_ms)?;
        let parts: Vec<&str> = jwt.split('.').collect();
        let header = parts.first().copied().ok_or_else(|| "header".to_owned())?;
        let payload = parts.get(1).copied().ok_or_else(|| "payload".to_owned())?;
        let sig = parts.get(2).copied().ok_or_else(|| "sig".to_owned())?;
        let flipped_first = if payload.starts_with('A') { 'B' } else { 'A' };
        let payload_rest = payload.get(1..).unwrap_or_default();
        let tampered = format!("{header}.{flipped_first}{payload_rest}.{sig}");
        assert!(verify_jwt_with_jwks(&tampered, &jwks).is_err());

        Ok(())
    }

    #[test]
    fn load_or_create_persists_keys_across_reloads_with_0600_mode() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let key_path = dir
            .path()
            .join("nested")
            .join("workload-identity-keys.json");
        let now_ms = 1_750_000_000_000;

        let first = WorkloadIdentityIssuer::load_or_create(
            &key_path,
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )?;
        assert!(key_path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&key_path)
                .map_err(|error| error.to_string())?
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "persisted key file must be mode 0o600");
        }

        let (token_before, _) =
            first.issue_token(&sample_request(WorkloadTokenFormat::OidcJwt), now_ms)?;

        let reloaded = WorkloadIdentityIssuer::load_or_create(
            &key_path,
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )?;
        assert_eq!(reloaded.kid(), first.kid());
        assert_eq!(reloaded.jwks_document()?, first.jwks_document()?);

        // Token minted before restart verifies strictly against reloaded JWKS.
        let claims = verify_jwt_with_jwks(&token_before, &reloaded.jwks_document()?)?;
        assert_eq!(
            claims.get("aud").and_then(serde_json::Value::as_str),
            Some("kiln-deploy")
        );

        Ok(())
    }

    #[test]
    fn rotate_key_preserves_old_token_verification_and_bounds_ring() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let key_path = dir.path().join("workload-identity-keys.json");
        let now_ms = 1_750_000_000_000;

        let mut issuer = WorkloadIdentityIssuer::load_or_create(
            &key_path,
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )?;
        let kid0 = issuer.kid().to_owned();
        let (tok0, _) =
            issuer.issue_token(&sample_request(WorkloadTokenFormat::OidcJwt), now_ms)?;
        assert_eq!(jwt_header_kid(&tok0)?, kid0);

        // Rotate once: old token verifies strictly under rotated JWKS, new token uses new kid.
        let kid1 = issuer.rotate_key(Some(&key_path))?;
        assert_ne!(kid1, kid0);
        assert_eq!(issuer.kid(), kid1);
        let jwks_after_1 = issuer.jwks_document()?;
        assert_eq!(jwks_after_1.keys.len(), 2);
        let (tok1, _) =
            issuer.issue_token(&sample_request(WorkloadTokenFormat::OidcJwt), now_ms + 1)?;
        assert_eq!(jwt_header_kid(&tok1)?, kid1);
        let _ = verify_jwt_with_jwks(&tok0, &jwks_after_1)?;
        let _ = verify_jwt_with_jwks(&tok1, &jwks_after_1)?;

        // Reloading from disk preserves both active and rotated-out verification keys.
        let reloaded = WorkloadIdentityIssuer::load_or_create(
            &key_path,
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )?;
        assert_eq!(reloaded.kid(), kid1);
        assert_eq!(reloaded.jwks_document()?, jwks_after_1);

        // Rotate 3 more times (4 rotations total): ring stays bounded to 1 active + 3 previous = 4.
        let mut kids = vec![kid0, kid1];
        for step in 2..=4 {
            let next_kid = issuer.rotate_key(Some(&key_path))?;
            kids.push(next_kid);
            let jwks = issuer.jwks_document()?;
            assert!(
                jwks.keys.len() <= 1 + MAX_PREVIOUS_VERIFICATION_KEYS,
                "step {step}: JWKS exceeded bound"
            );
        }
        let final_jwks = issuer.jwks_document()?;
        assert_eq!(final_jwks.keys.len(), 1 + MAX_PREVIOUS_VERIFICATION_KEYS);
        // The oldest key (kid0) was evicted after 4 rotations; tok0 no longer verifies.
        assert!(verify_jwt_with_jwks(&tok0, &final_jwks).is_err());
        // tok1 (3 rotations behind active) is still retained and verifies strictly.
        let _ = verify_jwt_with_jwks(&tok1, &final_jwks)?;

        Ok(())
    }

    #[test]
    fn load_or_create_rejects_corrupt_oversized_and_excess_previous_key_files() -> Result<(), String>
    {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;

        // 1. Corrupt JSON.
        let corrupt = dir.path().join("corrupt.json");
        fs::write(&corrupt, b"{not valid json").map_err(|error| error.to_string())?;
        assert!(
            WorkloadIdentityIssuer::load_or_create(
                &corrupt,
                "https://kiln.internal:8095".to_owned(),
                vec!["kiln-deploy".to_owned()],
            )
            .is_err()
        );

        // 2. Malformed hex seed (wrong length / non-hex).
        let bad_hex = dir.path().join("bad-hex.json");
        fs::write(&bad_hex, br#"{"active_seed_hex":"zzzz"}"#).map_err(|error| error.to_string())?;
        assert!(
            WorkloadIdentityIssuer::load_or_create(
                &bad_hex,
                "https://kiln.internal:8095".to_owned(),
                vec!["kiln-deploy".to_owned()],
            )
            .is_err()
        );

        // 3. Oversized file (> MAX_KEY_FILE_BYTES).
        let oversized = dir.path().join("oversized.json");
        let pad_len = usize::try_from(MAX_KEY_FILE_BYTES).unwrap_or(65_536) + 16;
        fs::write(&oversized, vec![b' '; pad_len]).map_err(|error| error.to_string())?;
        assert!(
            WorkloadIdentityIssuer::load_or_create(
                &oversized,
                "https://kiln.internal:8095".to_owned(),
                vec!["kiln-deploy".to_owned()],
            )
            .is_err()
        );

        // 4. Too many previous verification keys (> MAX_PREVIOUS_VERIFICATION_KEYS).
        let valid_seed_hex = encode_hex(&[7u8; 32]);
        let valid_pub_hex = encode_hex(
            SigningKey::from_bytes(&[9u8; 32])
                .verifying_key()
                .as_bytes(),
        );
        let too_many_prev = dir.path().join("too-many-prev.json");
        let payload = serde_json::json!({
            "schema": WORKLOAD_KEY_SCHEMA,
            "active_seed_hex": valid_seed_hex,
            "previous_public_keys_hex": [
                valid_pub_hex,
                valid_pub_hex,
                valid_pub_hex,
                valid_pub_hex
            ]
        });
        fs::write(
            &too_many_prev,
            serde_json::to_vec(&payload).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        assert!(
            WorkloadIdentityIssuer::load_or_create(
                &too_many_prev,
                "https://kiln.internal:8095".to_owned(),
                vec!["kiln-deploy".to_owned()],
            )
            .is_err()
        );

        Ok(())
    }

    #[test]
    fn rcan_root_to_attenuated_child_delegation_verifies_end_to_end() -> Result<(), String> {
        let issuer = WorkloadIdentityIssuer::new_ephemeral(
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned(), "nix-cache".to_owned()],
        )?;
        let root_pub = issuer.public_key_bytes();

        let worker_seed = Zeroizing::new([11u8; 32]);
        let worker_pub = SigningKey::from_bytes(&worker_seed)
            .verifying_key()
            .to_bytes();
        let runner_seed = Zeroizing::new([22u8; 32]);
        let runner_pub = SigningKey::from_bytes(&runner_seed)
            .verifying_key()
            .to_bytes();

        let now_secs = 1_750_000_000_u64;
        let root_cap = RcanCapability {
            audience: "kiln-deploy".to_owned(),
            scope: "kiln://repo/OnixResearch/kiln".to_owned(),
            actions: vec!["read".to_owned(), "deploy".to_owned()],
        };
        let root_chain =
            issuer.issue_rcan_root_delegation(&worker_pub, &root_cap, now_secs, 300)?;
        assert_eq!(root_chain.len(), 1);

        // Attenuate scope (`.../kiln/main`), actions (`["deploy"]`), and TTL (`120s <= 300s`).
        let child_cap = RcanCapability {
            audience: "kiln-deploy".to_owned(),
            scope: "kiln://repo/OnixResearch/kiln/main".to_owned(),
            actions: vec!["deploy".to_owned()],
        };
        let child_chain = mint_rcan_delegation(
            &worker_seed,
            &runner_pub,
            &child_cap,
            &root_chain,
            now_secs + 10,
            120,
        )?;
        assert_eq!(child_chain.len(), 2);

        let verified = verify_rcan_delegation(
            &child_chain,
            &root_pub,
            &runner_pub,
            &child_cap,
            now_secs + 20,
        )?;
        assert_eq!(verified.root_public_key, root_pub);
        assert_eq!(verified.invoker_public_key, runner_pub);
        assert_eq!(verified.capability, child_cap);
        assert_eq!(verified.expires_at_secs, now_secs + 130);
        assert_eq!(verified.depth, 2);

        Ok(())
    }

    #[test]
    fn rcan_delegation_rejects_escalation_expiry_audience_tamper_and_excess_depth()
    -> Result<(), String> {
        let root_seed = Zeroizing::new([31u8; 32]);
        let root_pub = SigningKey::from_bytes(&root_seed)
            .verifying_key()
            .to_bytes();
        let child_seed = Zeroizing::new([32u8; 32]);
        let child_pub = SigningKey::from_bytes(&child_seed)
            .verifying_key()
            .to_bytes();
        let leaf_seed = Zeroizing::new([33u8; 32]);
        let leaf_pub = SigningKey::from_bytes(&leaf_seed)
            .verifying_key()
            .to_bytes();

        let now_secs = 1_750_000_000_u64;
        let root_cap = RcanCapability {
            audience: "kiln-deploy".to_owned(),
            scope: "kiln://repo/OnixResearch/kiln".to_owned(),
            actions: vec!["read".to_owned()],
        };
        let root_chain =
            mint_rcan_delegation(&root_seed, &child_pub, &root_cap, &[], now_secs, 120)?;

        // 1. Scope escalation rejected (sibling prefix attack `kiln-evil` & parent escape).
        let sibling_cap = RcanCapability {
            audience: "kiln-deploy".to_owned(),
            scope: "kiln://repo/OnixResearch/kiln-evil".to_owned(),
            actions: vec!["read".to_owned()],
        };
        let scope_err = mint_rcan_delegation(
            &child_seed,
            &leaf_pub,
            &sibling_cap,
            &root_chain,
            now_secs,
            60,
        )
        .err()
        .ok_or_else(|| "expected scope escalation rejection".to_owned())?;
        assert!(
            scope_err.starts_with("rcan_delegation_scope_escalation:"),
            "{scope_err}"
        );

        // Action escalation (`"deploy"` not in `["read"]`) rejected.
        let action_esc_cap = RcanCapability {
            audience: "kiln-deploy".to_owned(),
            scope: "kiln://repo/OnixResearch/kiln/main".to_owned(),
            actions: vec!["read".to_owned(), "deploy".to_owned()],
        };
        let action_err = mint_rcan_delegation(
            &child_seed,
            &leaf_pub,
            &action_esc_cap,
            &root_chain,
            now_secs,
            60,
        )
        .err()
        .ok_or_else(|| "expected action escalation rejection".to_owned())?;
        assert!(
            action_err.starts_with("rcan_delegation_scope_escalation:"),
            "{action_err}"
        );

        // 2. Child expiry exceeding parent expiry rejected, and expired chain rejected.
        let valid_child_cap = RcanCapability {
            audience: "kiln-deploy".to_owned(),
            scope: "kiln://repo/OnixResearch/kiln/main".to_owned(),
            actions: vec!["read".to_owned()],
        };
        let exp_esc_err = mint_rcan_delegation(
            &child_seed,
            &leaf_pub,
            &valid_child_cap,
            &root_chain,
            now_secs + 10,
            200,
        )
        .err()
        .ok_or_else(|| "expected expiry escalation rejection".to_owned())?;
        assert!(
            exp_esc_err.starts_with("rcan_delegation_expiry_escalation:"),
            "{exp_esc_err}"
        );

        let valid_child_chain = mint_rcan_delegation(
            &child_seed,
            &leaf_pub,
            &valid_child_cap,
            &root_chain,
            now_secs,
            60,
        )?;
        let expired_err = verify_rcan_delegation(
            &valid_child_chain,
            &root_pub,
            &leaf_pub,
            &valid_child_cap,
            now_secs + 61,
        )
        .err()
        .ok_or_else(|| "expected expired delegation rejection".to_owned())?;
        assert!(
            expired_err.starts_with("rcan_delegation_expired:"),
            "{expired_err}"
        );

        // 3. Audience mismatch rejected.
        let wrong_aud_req = RcanCapability {
            audience: "nix-cache".to_owned(),
            scope: "kiln://repo/OnixResearch/kiln/main".to_owned(),
            actions: vec!["read".to_owned()],
        };
        let aud_err = verify_rcan_delegation(
            &valid_child_chain,
            &root_pub,
            &leaf_pub,
            &wrong_aud_req,
            now_secs + 10,
        )
        .err()
        .ok_or_else(|| "expected audience mismatch rejection".to_owned())?;
        assert!(
            aud_err.starts_with("rcan_delegation_audience_mismatch:"),
            "{aud_err}"
        );

        // 4. Tampered signature rejected.
        let mut tampered_chain = valid_child_chain.clone();
        if let Some(last_tok) = tampered_chain.last_mut()
            && let Some(last_byte) = last_tok.last_mut()
        {
            *last_byte ^= 0xFF;
        }
        let sig_err = verify_rcan_delegation(
            &tampered_chain,
            &root_pub,
            &leaf_pub,
            &valid_child_cap,
            now_secs + 10,
        )
        .err()
        .ok_or_else(|| "expected tampered signature rejection".to_owned())?;
        assert!(
            sig_err.starts_with("rcan_delegation_signature:"),
            "{sig_err}"
        );

        // 5. Chain depth > MAX_RCAN_DELEGATION_DEPTH rejected.
        let mut chain = root_chain;
        let mut current_seed = child_seed;
        for step in 2..=MAX_RCAN_DELEGATION_DEPTH {
            let next_seed = Zeroizing::new([u8::try_from(40 + step).unwrap_or(99); 32]);
            let next_pub = SigningKey::from_bytes(&next_seed)
                .verifying_key()
                .to_bytes();
            chain = mint_rcan_delegation(
                &current_seed,
                &next_pub,
                &valid_child_cap,
                &chain,
                now_secs,
                60,
            )?;
            current_seed = next_seed;
        }
        assert_eq!(chain.len(), MAX_RCAN_DELEGATION_DEPTH);

        let extra_pub = SigningKey::from_bytes(&[77u8; 32])
            .verifying_key()
            .to_bytes();
        let depth_err = mint_rcan_delegation(
            &current_seed,
            &extra_pub,
            &valid_child_cap,
            &chain,
            now_secs,
            60,
        )
        .err()
        .ok_or_else(|| "expected depth exceeded rejection".to_owned())?;
        assert!(
            depth_err.starts_with("rcan_delegation_depth_exceeded:"),
            "{depth_err}"
        );

        let mut overlong = chain;
        overlong.push(vec![0u8; 4]);
        let verify_depth_err =
            verify_rcan_delegation(&overlong, &root_pub, &extra_pub, &valid_child_cap, now_secs)
                .err()
                .ok_or_else(|| "expected verify depth exceeded rejection".to_owned())?;
        assert!(
            verify_depth_err.starts_with("rcan_delegation_depth_exceeded:"),
            "{verify_depth_err}"
        );

        Ok(())
    }
}
