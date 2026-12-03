use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::types::{Alias, CoreResult, Diagnostic, ExternalRef, ProviderProfileId};

use super::stream::{AttributeRowOutcome, RealizationKey, is_valid_nix_store_path, is_valid_sha256_hex, is_valid_system_token};

/// Canonical Nix store prefix used for logical store endpoints.
pub const CANONICAL_NIX_STORE_DIR: &str = "/nix/store";
/// Maximum trusted substituters permitted on a single build profile.
pub const MAX_TRUSTED_SUBSTITUTERS: usize = 16;
/// Maximum trusted binary-cache public keys permitted on a single build profile.
pub const MAX_TRUSTED_PUBLIC_KEYS: usize = 32;
/// Maximum target architectures declared on a single build profile.
pub const MAX_SUPPORTED_SYSTEMS: usize = 16;
/// Maximum references recorded on one realized output fact.
pub const MAX_REALIZED_REFERENCES: usize = 4_096;
/// Maximum signatures recorded on one realized output fact.
pub const MAX_REALIZED_SIGNATURES: usize = 32;
/// Maximum byte length for store and binary-cache URIs.
pub const MAX_STORE_URI_BYTES: usize = 512;
/// Maximum byte length for a public key or signature entry.
pub const MAX_SIGNATURE_ENTRY_BYTES: usize = 512;

/// Target architectures qualified for distributed multi-arch Nix realization.
pub const QUALIFIED_MULTIARCH_SYSTEMS: [&str; 4] = [
    "x86_64-linux",
    "aarch64-linux",
    "aarch64-darwin",
    "x86_64-darwin",
];

/// How closures move between Kiln workers and the authorized logical Nix store.
///
/// Shared writable filesystems are intentionally absent: closures transfer only
/// through the Nix daemon protocol or an explicitly isolated private local store.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosureTransferMode {
    DaemonClosureTransfer,
    PrivateLocalStore,
}

/// One authorized logical Nix store endpoint bound to a build profile.
// r[impl kiln.ci.realize.store_boundary]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LogicalStoreEndpoint {
    pub store_uri: String,
    pub store_dir: String,
    pub transfer_mode: ClosureTransferMode,
}

impl LogicalStoreEndpoint {
    /// Validate that the endpoint targets one authorized store using daemon
    /// closure transfer or a private local store, never a shared writable FS.
    pub fn validate(&self) -> CoreResult<()> {
        if self.store_uri.is_empty()
            || self.store_uri.len() > MAX_STORE_URI_BYTES
            || self
                .store_uri
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        {
            return Err(Diagnostic::new(
                "realize_store_uri_invalid",
                "realize.logical_store.store_uri",
                "logical store URI must be non-empty, bounded, and contain no whitespace or control bytes",
            ));
        }
        if self.store_dir != CANONICAL_NIX_STORE_DIR {
            return Err(Diagnostic::new(
                "realize_store_dir_invalid",
                "realize.logical_store.store_dir",
                "logical store directory must be canonical /nix/store",
            ));
        }
        // Reject shared writable filesystem transports explicitly.
        if self.store_uri.starts_with("file://")
            || self.store_uri.starts_with("nfs://")
            || self.store_uri.starts_with("smb://")
            || self.store_uri.starts_with("shared-fs://")
        {
            return Err(Diagnostic::new(
                "realize_shared_fs_forbidden",
                "realize.logical_store.store_uri",
                "shared writable filesystem stores are forbidden; use daemon closure transfer or a private local store",
            ));
        }
        match self.transfer_mode {
            ClosureTransferMode::DaemonClosureTransfer => {
                let valid_daemon_uri = self.store_uri == "daemon"
                    || self.store_uri.starts_with("unix://")
                    || self.store_uri.starts_with("ssh-ng://");
                if !valid_daemon_uri {
                    return Err(Diagnostic::new(
                        "realize_daemon_uri_invalid",
                        "realize.logical_store.store_uri",
                        "daemon closure transfer requires a daemon, unix://, or ssh-ng:// store URI",
                    ));
                }
            }
            ClosureTransferMode::PrivateLocalStore => {
                if !self.store_uri.starts_with("local?root=/") {
                    return Err(Diagnostic::new(
                        "realize_private_store_uri_invalid",
                        "realize.logical_store.store_uri",
                        "private local store mode requires a local?root=/... URI",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Binary cache read-verification trust policy.
///
/// Strictly separated from [`CachePublishAuthority`]: holding read trust and
/// public keys never grants signing or upload capability.
// r[impl kiln.ci.realize.store_boundary]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CacheReadPolicy {
    pub trusted_substituters: Vec<String>,
    pub trusted_public_keys: Vec<String>,
    pub require_signatures: bool,
}

impl CacheReadPolicy {
    /// Validate substituter URIs and public-key format (`NAME:BASE64`).
    pub fn validate(&self) -> CoreResult<()> {
        if self.trusted_substituters.len() > MAX_TRUSTED_SUBSTITUTERS {
            return Err(Diagnostic::new(
                "realize_substituter_bound",
                "realize.cache_read.trusted_substituters",
                "trusted substituter count exceeds its named bound",
            ));
        }
        if self.trusted_public_keys.len() > MAX_TRUSTED_PUBLIC_KEYS {
            return Err(Diagnostic::new(
                "realize_public_key_bound",
                "realize.cache_read.trusted_public_keys",
                "trusted public key count exceeds its named bound",
            ));
        }
        if self.require_signatures
            && !self.trusted_substituters.is_empty()
            && self.trusted_public_keys.is_empty()
        {
            return Err(Diagnostic::new(
                "realize_missing_public_keys",
                "realize.cache_read.trusted_public_keys",
                "signature verification requires at least one trusted public key when substituters are configured",
            ));
        }
        let mut seen_substituters = BTreeSet::new();
        for uri in &self.trusted_substituters {
            if !is_valid_cache_uri(uri) || !seen_substituters.insert(uri.as_str()) {
                return Err(Diagnostic::new(
                    "realize_substituter_invalid",
                    "realize.cache_read.trusted_substituters",
                    "trusted substituter URI is malformed or duplicated",
                ));
            }
        }
        let mut seen_keys = BTreeSet::new();
        for key in &self.trusted_public_keys {
            if !is_valid_key_or_signature(key) || !seen_keys.insert(key.as_str()) {
                return Err(Diagnostic::new(
                    "realize_public_key_invalid",
                    "realize.cache_read.trusted_public_keys",
                    "trusted public key must use unique NAME:BASE64 format",
                ));
            }
        }
        Ok(())
    }

    /// Return the set of trusted key names extracted from `NAME:BASE64` entries.
    #[must_use]
    pub fn trusted_key_names(&self) -> BTreeSet<&str> {
        self.trusted_public_keys
            .iter()
            .filter_map(|entry| entry.split_once(':').map(|(name, _)| name))
            .collect()
    }

    /// Verify a list of output signatures against this read-only trust policy.
    ///
    /// Fails closed when `require_signatures` is enabled and no signature matches
    /// a configured trusted public key name.
    pub fn verify_signatures(&self, signatures: &[String]) -> CoreResult<Vec<String>> {
        self.validate()?;
        if signatures.len() > MAX_REALIZED_SIGNATURES {
            return Err(Diagnostic::new(
                "realize_signature_bound",
                "realize.output.signatures",
                "output signature count exceeds its named bound",
            ));
        }
        let trusted_names = self.trusted_key_names();
        let mut verified = Vec::new();
        for signature in signatures {
            if !is_valid_key_or_signature(signature) {
                return Err(Diagnostic::new(
                    "realize_signature_malformed",
                    "realize.output.signatures",
                    "output signature is not valid NAME:BASE64 format",
                ));
            }
            if let Some((key_name, _)) = signature.split_once(':')
                && trusted_names.contains(key_name)
            {
                verified.push(signature.clone());
            }
        }
        if self.require_signatures && verified.is_empty() {
            return Err(Diagnostic::new(
                "realize_untrusted_substitution",
                "realize.output.signatures",
                "substituted output lacks a signature from any trusted binary cache key",
            ));
        }
        Ok(verified)
    }

    /// Check whether a substituter URI is admitted by this read policy.
    #[must_use]
    pub fn allows_substituter(&self, uri: &str) -> bool {
        self.trusted_substituters
            .iter()
            .any(|allowed| allowed == uri)
    }
}

/// Binary cache signing and upload authority, strictly separate from read trust.
// r[impl kiln.ci.realize.store_boundary]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum CachePublishAuthority {
    /// Read-only build profile: cache signing and upload are strictly forbidden.
    ReadOnly,
    /// Explicitly authorized publisher referencing an external signing key handle
    /// (never raw key material in core state) and bounded target architectures.
    AuthorizedPublisher {
        cache_uri: String,
        signing_key_ref: ExternalRef,
        allowed_systems: BTreeSet<String>,
    },
}

impl CachePublishAuthority {
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        matches!(self, Self::ReadOnly)
    }

    pub fn validate(&self) -> CoreResult<()> {
        match self {
            Self::ReadOnly => Ok(()),
            Self::AuthorizedPublisher {
                cache_uri,
                signing_key_ref,
                allowed_systems,
            } => {
                if !is_valid_publish_cache_uri(cache_uri) {
                    return Err(Diagnostic::new(
                        "realize_publish_uri_invalid",
                        "realize.cache_publish.cache_uri",
                        "publish cache URI is invalid",
                    ));
                }
                signing_key_ref.validate()?;
                if allowed_systems.is_empty() || allowed_systems.len() > MAX_SUPPORTED_SYSTEMS {
                    return Err(Diagnostic::new(
                        "realize_publish_systems_bound",
                        "realize.cache_publish.allowed_systems",
                        "publish authority must declare a bounded non-empty set of allowed systems",
                    ));
                }
                for system in allowed_systems {
                    if !is_valid_system_token(system) {
                        return Err(Diagnostic::new(
                            "realize_publish_system_invalid",
                            "realize.cache_publish.allowed_systems",
                            "publish authority contains an invalid Nix system identifier",
                        ));
                    }
                }
                Ok(())
            }
        }
    }
}

/// Sealed capability witness permitting binary-cache signing and upload for one
/// admitted target system.
///
/// Private fields prevent external construction and `Deserialize` is intentionally
/// omitted so read-only profiles can never forge upload authority.
// r[impl kiln.ci.realize.store_boundary]
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PublishAuthorization {
    cache_uri: String,
    signing_key_ref: ExternalRef,
    system: String,
    #[serde(skip)]
    _sealed: (),
}

impl PublishAuthorization {
    #[must_use]
    pub fn cache_uri(&self) -> &str {
        &self.cache_uri
    }

    #[must_use]
    pub const fn signing_key_ref(&self) -> &ExternalRef {
        &self.signing_key_ref
    }

    #[must_use]
    pub fn system(&self) -> &str {
        &self.system
    }
}

/// Distributed Nix build profile binding one logical store endpoint, read-only
/// cache trust, separate publish authority, and admitted target architectures.
// r[impl kiln.ci.realize.store_boundary]
// r[impl kiln.ci.realize.multiarch]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BuildProfile {
    pub profile_id: ProviderProfileId,
    pub logical_store: LogicalStoreEndpoint,
    pub cache_read: CacheReadPolicy,
    pub cache_publish: CachePublishAuthority,
    pub supported_systems: BTreeSet<String>,
    pub delegate_remote_builders_to_daemon: bool,
}

impl BuildProfile {
    /// Validate all store, cache-read, cache-publish, and system invariants.
    pub fn validate(&self) -> CoreResult<()> {
        self.logical_store.validate()?;
        self.cache_read.validate()?;
        self.cache_publish.validate()?;
        if self.supported_systems.is_empty() || self.supported_systems.len() > MAX_SUPPORTED_SYSTEMS
        {
            return Err(Diagnostic::new(
                "realize_supported_systems_bound",
                "realize.supported_systems",
                "build profile must declare a bounded non-empty set of supported systems",
            ));
        }
        for system in &self.supported_systems {
            if !is_valid_system_token(system) {
                return Err(Diagnostic::new(
                    "realize_supported_system_invalid",
                    "realize.supported_systems",
                    "build profile contains an invalid Nix system identifier",
                ));
            }
        }
        if let CachePublishAuthority::AuthorizedPublisher {
            allowed_systems, ..
        } = &self.cache_publish
            && !allowed_systems.is_subset(&self.supported_systems)
        {
            return Err(Diagnostic::new(
                "realize_publish_system_outside_profile",
                "realize.cache_publish.allowed_systems",
                "publish authority cannot allow a system outside the build profile's supported systems",
            ));
        }
        Ok(())
    }

    /// Check whether required architecture capacity is available before realizing.
    ///
    /// Returns an explicit fail-closed [`RealizationOutcome::CapacityUnavailable`]
    /// when the required architecture is unsupported by the profile or absent
    /// from the store daemon's currently available builder systems.
    // r[impl kiln.ci.realize.multiarch]
    pub fn check_system_capacity(
        &self,
        key: &RealizationKey,
        required_system: &str,
        available_systems: &BTreeSet<String>,
    ) -> Result<(), Box<RealizationOutcome>> {
        if !is_valid_system_token(required_system) {
            return Err(Box::new(RealizationOutcome::CapacityUnavailable {
                key: key.clone(),
                required_system: required_system.to_string(),
                available_systems: available_systems.clone(),
                reason: "required target system identifier is invalid".to_string(),
            }));
        }
        if !self.supported_systems.contains(required_system) {
            return Err(Box::new(RealizationOutcome::CapacityUnavailable {
                key: key.clone(),
                required_system: required_system.to_string(),
                available_systems: available_systems.clone(),
                reason: format!(
                    "target system '{required_system}' is not enabled on build profile '{}'",
                    self.profile_id.as_str()
                ),
            }));
        }
        if !available_systems.contains(required_system) {
            return Err(Box::new(RealizationOutcome::CapacityUnavailable {
                key: key.clone(),
                required_system: required_system.to_string(),
                available_systems: available_systems.clone(),
                reason: format!(
                    "no builder capacity available for required target system '{required_system}'"
                ),
            }));
        }
        Ok(())
    }

    /// Mint a [`PublishAuthorization`] witness if and only if this build profile
    /// holds explicit signing/upload authority for `system`.
    ///
    /// Read-only build profiles always fail closed with
    /// `cache_publish_denied_read_only` before any external upload can be attempted.
    // r[impl kiln.ci.realize.store_boundary]
    pub fn authorize_cache_publication(&self, system: &str) -> CoreResult<PublishAuthorization> {
        self.validate()?;
        match &self.cache_publish {
            CachePublishAuthority::ReadOnly => Err(Diagnostic::new(
                "cache_publish_denied_read_only",
                "realize.cache_publish",
                "read-only build profile lacks binary cache signing and upload authority",
            )),
            CachePublishAuthority::AuthorizedPublisher {
                cache_uri,
                signing_key_ref,
                allowed_systems,
            } => {
                if !allowed_systems.contains(system) {
                    return Err(Diagnostic::new(
                        "cache_publish_denied_system",
                        "realize.cache_publish.allowed_systems",
                        "binary cache publish authority does not cover the requested target system",
                    ));
                }
                Ok(PublishAuthorization {
                    cache_uri: cache_uri.clone(),
                    signing_key_ref: signing_key_ref.clone(),
                    system: system.to_string(),
                    _sealed: (),
                })
            }
        }
    }
}

/// Exact provenance of a realized Nix derivation output.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RealizationProvenance {
    /// Output was fetched from a trusted binary cache substituter and verified.
    Substituted {
        substituter_uri: String,
        verified_signatures: Vec<String>,
    },
    /// Output was built locally by the logical store's Nix daemon.
    BuiltLocal { store_uri: String },
    /// Output was built on a remote Nix builder delegated through the Nix daemon.
    BuiltRemote {
        store_uri: String,
        builder_id: String,
        target_system: String,
    },
}

/// Observed Nix store facts for one realized output path.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RealizedOutputFact {
    pub output_name: Alias,
    pub store_path: String,
    pub nar_sha256: String,
    pub nar_size: u64,
    pub references: Vec<String>,
    pub signatures: Vec<String>,
}

impl RealizedOutputFact {
    /// Validate store path, NAR SHA-256, non-zero NAR size, references, and signatures.
    pub fn validate(&self, store_dir: &str) -> CoreResult<()> {
        if store_dir != CANONICAL_NIX_STORE_DIR || !is_valid_nix_store_path(&self.store_path) {
            return Err(Diagnostic::new(
                "realize_output_path_invalid",
                "realize.output.store_path",
                "realized output path is not a canonical Nix store path",
            ));
        }
        if !is_valid_sha256_hex(&self.nar_sha256) || self.nar_size == 0 {
            return Err(Diagnostic::new(
                "realize_output_nar_invalid",
                "realize.output.nar",
                "realized output requires a 64-hex NAR SHA-256 and positive NAR size",
            ));
        }
        if self.references.len() > MAX_REALIZED_REFERENCES {
            return Err(Diagnostic::new(
                "realize_output_references_bound",
                "realize.output.references",
                "realized output references exceed the named bound",
            ));
        }
        for reference in &self.references {
            if !is_valid_nix_store_path(reference) {
                return Err(Diagnostic::new(
                    "realize_output_reference_invalid",
                    "realize.output.references",
                    "realized output reference is not a canonical Nix store path",
                ));
            }
        }
        if self.signatures.len() > MAX_REALIZED_SIGNATURES {
            return Err(Diagnostic::new(
                "realize_output_signatures_bound",
                "realize.output.signatures",
                "realized output signatures exceed the named bound",
            ));
        }
        for signature in &self.signatures {
            if !is_valid_key_or_signature(signature) {
                return Err(Diagnostic::new(
                    "realize_output_signature_invalid",
                    "realize.output.signatures",
                    "realized output signature is not valid NAME:BASE64 format",
                ));
            }
        }
        Ok(())
    }
}

/// Terminal realization outcome for one deduplicated `(drv_path, output_name)` key.
// r[impl kiln.ci.realize.multiarch]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RealizationOutcome {
    Realized {
        key: RealizationKey,
        system: String,
        provenance: RealizationProvenance,
        output: RealizedOutputFact,
    },
    /// Explicit fail-closed terminal outcome when required architecture capacity
    /// is unavailable. Must never be treated as a green/skipped row.
    CapacityUnavailable {
        key: RealizationKey,
        required_system: String,
        available_systems: BTreeSet<String>,
        reason: String,
    },
    BuildFailed {
        key: RealizationKey,
        system: String,
        diagnostic: Diagnostic,
    },
    SubstitutionVerificationFailed {
        key: RealizationKey,
        system: String,
        diagnostic: Diagnostic,
    },
    CachePublishDenied {
        key: RealizationKey,
        system: String,
        diagnostic: Diagnostic,
    },
}

impl RealizationOutcome {
    #[must_use]
    pub const fn is_realized(&self) -> bool {
        matches!(self, Self::Realized { .. })
    }

    #[must_use]
    pub const fn key(&self) -> &RealizationKey {
        match self {
            Self::Realized { key, .. }
            | Self::CapacityUnavailable { key, .. }
            | Self::BuildFailed { key, .. }
            | Self::SubstitutionVerificationFailed { key, .. }
            | Self::CachePublishDenied { key, .. } => key,
        }
    }

    /// Convert this realization outcome into terminal gate evidence for
    /// [`super::stream::reduce_sealed_gate`].
    #[must_use]
    pub fn to_attribute_row_outcome(&self) -> AttributeRowOutcome {
        match self {
            Self::Realized {
                provenance, output, ..
            } => AttributeRowOutcome::Realized {
                provenance: provenance.clone(),
                nar_sha256: output.nar_sha256.clone(),
                nar_size: output.nar_size,
            },
            Self::CapacityUnavailable {
                required_system,
                reason,
                ..
            } => AttributeRowOutcome::CapacityUnavailable {
                system: required_system.clone(),
                reason: reason.clone(),
            },
            Self::BuildFailed { diagnostic, .. }
            | Self::SubstitutionVerificationFailed { diagnostic, .. }
            | Self::CachePublishDenied { diagnostic, .. } => AttributeRowOutcome::Failed {
                reason: format!("{}: {}", diagnostic.code, diagnostic.message),
            },
        }
    }
}

fn is_valid_cache_uri(uri: &str) -> bool {
    !uri.is_empty()
        && uri.len() <= MAX_STORE_URI_BYTES
        && !uri
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        && (uri.starts_with("https://")
            || uri.starts_with("http://")
            || uri.starts_with("s3://")
            || uri.starts_with("file:///"))
}

fn is_valid_publish_cache_uri(uri: &str) -> bool {
    !uri.is_empty()
        && uri.len() <= MAX_STORE_URI_BYTES
        && !uri
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        && (uri.starts_with("https://")
            || uri.starts_with("s3://")
            || uri.starts_with("ssh-ng://")
            || uri.starts_with("file:///"))
}

fn is_valid_key_or_signature(value: &str) -> bool {
    if value.is_empty()
        || value.len() > MAX_SIGNATURE_ENTRY_BYTES
        || value
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return false;
    }
    let Some((name, encoded)) = value.split_once(':') else {
        return false;
    };
    !name.is_empty()
        && !encoded.is_empty()
        && encoded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
}
