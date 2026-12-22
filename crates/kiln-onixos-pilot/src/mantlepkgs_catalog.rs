//! Pure OnixOS logical-package resolution over verified Mantlepkgs catalogs.
//!
//! Implements the OnixOS ADR-026 boundary inside `kiln-onixos-pilot`:
//! - Service descriptors emit logical package refs rather than raw Nixpkgs
//!   revisions or `/nix/store` paths.
//! - Each binding ties a logical ref to an exact Mantlepkgs catalog BLAKE3
//!   identity, producer Nixpkgs revision, and `/mantle/store/...` output path.
//! - Unversioned logical refs resolve ONLY when policy declares one unique
//!   default; multiple defaults or missing defaults fail closed.
//! - Blocked packages and `/nix/store` paths are unconditionally rejected.

use std::fmt;
use std::path::{Component, Path};

use kiln_types::{is_lowercase_commit_hex, is_valid_lowercase_blake3_hex};
use serde::{Deserialize, Serialize};

use crate::service_bundle::{
    BundleSwapError, MANTLE_STORE_PREFIX, MantleServiceBundle, SERVICE_BUNDLE_SCHEMA,
};

/// Canonical schema for OnixOS Mantlepkgs package resolution policy.
pub const ONIXOS_MANTLEPKGS_POLICY_SCHEMA: &str = "kiln.onixos.mantlepkgs-policy.v1";

/// Canonical Mantle target store prefix (without trailing slash).
pub const ONIXOS_MANTLEPKGS_STORE_PREFIX: &str = "/mantle/store";

/// Legacy Nix store prefix forbidden in Mantlepkgs package bindings.
const FORBIDDEN_NIX_STORE_PREFIX: &str = "/nix/store";

/// Maximum number of bindings admitted in one OnixOS Mantlepkgs policy.
pub const MAX_ONIXOS_MANTLEPKGS_BINDINGS: usize = 512;

/// Maximum byte length of a logical ref, version tag, or system identifier.
pub const MAX_ONIXOS_IDENTIFIER_BYTES: usize = 128;

/// Exhaustive error taxonomy for OnixOS Mantlepkgs policy validation and resolution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MantlepkgsPolicyError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    ForbiddenNixStorePrefix {
        path: String,
    },
    InvalidTargetStorePrefix {
        prefix: String,
    },
    TooManyBindings {
        count: usize,
        max: usize,
    },
    InvalidIdentifier {
        field: &'static str,
        value: String,
    },
    InvalidDigest {
        field: &'static str,
        value: String,
    },
    InvalidRevision {
        revision: String,
    },
    InvalidMantleStorePath {
        path: String,
    },
    PathTraversalRejected {
        path: String,
    },
    LogicalRefNotFound {
        logical_ref: String,
        version_tag: Option<String>,
        system: String,
    },
    AmbiguousDefaultBinding {
        logical_ref: String,
        system: String,
        count: usize,
    },
    MissingDefaultBinding {
        logical_ref: String,
        system: String,
    },
    DuplicateVersionedBinding {
        logical_ref: String,
        version_tag: String,
        system: String,
    },
    PackageBlocked {
        logical_ref: String,
        package_name: String,
    },
    InvalidServiceBundle(BundleSwapError),
}

impl fmt::Display for MantlepkgsPolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(
                    f,
                    "invalid OnixOS Mantlepkgs policy schema: expected {expected}, got {actual}"
                )
            }
            Self::ForbiddenNixStorePrefix { path } => {
                write!(
                    f,
                    "legacy /nix/store path forbidden in Mantlepkgs policy: {path}"
                )
            }
            Self::InvalidTargetStorePrefix { prefix } => {
                write!(
                    f,
                    "target_store_prefix must be {ONIXOS_MANTLEPKGS_STORE_PREFIX}, got {prefix}"
                )
            }
            Self::TooManyBindings { count, max } => {
                write!(f, "binding count {count} exceeds limit {max}")
            }
            Self::InvalidIdentifier { field, value } => {
                write!(f, "invalid identifier in {field}: {value:?}")
            }
            Self::InvalidDigest { field, value } => {
                write!(f, "invalid 64-hex lowercase digest in {field}: {value}")
            }
            Self::InvalidRevision { revision } => {
                write!(f, "invalid producer nixpkgs revision: {revision}")
            }
            Self::InvalidMantleStorePath { path } => {
                write!(
                    f,
                    "mantle_store_path must start with {MANTLE_STORE_PREFIX}: {path}"
                )
            }
            Self::PathTraversalRejected { path } => {
                write!(f, "path traversal rejected in mantle_store_path: {path}")
            }
            Self::LogicalRefNotFound {
                logical_ref,
                version_tag,
                system,
            } => write!(
                f,
                "logical package ref '{logical_ref}' (version={version_tag:?}, system={system}) not found"
            ),
            Self::AmbiguousDefaultBinding {
                logical_ref,
                system,
                count,
            } => write!(
                f,
                "logical package ref '{logical_ref}' ({system}) declares {count} defaults; exactly 1 is required"
            ),
            Self::MissingDefaultBinding {
                logical_ref,
                system,
            } => write!(
                f,
                "unversioned logical ref '{logical_ref}' ({system}) has no unique default binding"
            ),
            Self::DuplicateVersionedBinding {
                logical_ref,
                version_tag,
                system,
            } => write!(
                f,
                "duplicate versioned binding for '{logical_ref}@{version_tag}' ({system})"
            ),
            Self::PackageBlocked {
                logical_ref,
                package_name,
            } => write!(
                f,
                "mantlepkgs binding '{logical_ref}' (package={package_name}) is marked blocked"
            ),
            Self::InvalidServiceBundle(err) => write!(f, "invalid service bundle: {err}"),
        }
    }
}

impl std::error::Error for MantlepkgsPolicyError {}

/// Single verified binding from an OnixOS logical package ref to a Mantlepkgs output.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantlepkgsPackageBinding {
    pub logical_ref: String,
    pub version_tag: Option<String>,
    pub is_default: bool,
    pub catalog_identity_blake3: String,
    pub nixpkgs_revision: String,
    pub package_name: String,
    pub system: String,
    pub mantle_store_path: String,
    pub binary_blake3: String,
    pub nar_sha256: String,
    pub buildable: bool,
}

/// Typed OnixOS machine package policy backed by verified Mantlepkgs catalogs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixosMantlepkgsPolicy {
    pub schema: String,
    pub target_store_prefix: String,
    pub bindings: Vec<MantlepkgsPackageBinding>,
}

fn validate_ident(field: &'static str, value: &str) -> Result<(), MantlepkgsPolicyError> {
    if value.is_empty()
        || value.len() > MAX_ONIXOS_IDENTIFIER_BYTES
        || value.starts_with('-')
        || value
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+')))
    {
        return Err(MantlepkgsPolicyError::InvalidIdentifier {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

fn validate_mantle_store_path(path: &str) -> Result<(), MantlepkgsPolicyError> {
    if path.starts_with(FORBIDDEN_NIX_STORE_PREFIX) {
        return Err(MantlepkgsPolicyError::ForbiddenNixStorePrefix {
            path: path.to_string(),
        });
    }
    if path.contains('\0')
        || path.contains("//")
        || Path::new(path)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(MantlepkgsPolicyError::PathTraversalRejected {
            path: path.to_string(),
        });
    }
    let valid = path
        .strip_prefix(MANTLE_STORE_PREFIX)
        .is_some_and(|rest| !rest.trim().is_empty());
    if !valid {
        return Err(MantlepkgsPolicyError::InvalidMantleStorePath {
            path: path.to_string(),
        });
    }
    Ok(())
}

/// Fail-closed validation of one [`MantlepkgsPackageBinding`].
pub fn validate_package_binding(
    binding: &MantlepkgsPackageBinding,
) -> Result<(), MantlepkgsPolicyError> {
    validate_ident("logical_ref", &binding.logical_ref)?;
    if let Some(tag) = &binding.version_tag {
        validate_ident("version_tag", tag)?;
    }
    validate_ident("package_name", &binding.package_name)?;
    validate_ident("system", &binding.system)?;
    if !is_valid_lowercase_blake3_hex(&binding.catalog_identity_blake3) {
        return Err(MantlepkgsPolicyError::InvalidDigest {
            field: "catalog_identity_blake3",
            value: binding.catalog_identity_blake3.clone(),
        });
    }
    if !is_lowercase_commit_hex(&binding.nixpkgs_revision) {
        return Err(MantlepkgsPolicyError::InvalidRevision {
            revision: binding.nixpkgs_revision.clone(),
        });
    }
    if !is_valid_lowercase_blake3_hex(&binding.binary_blake3) {
        return Err(MantlepkgsPolicyError::InvalidDigest {
            field: "binary_blake3",
            value: binding.binary_blake3.clone(),
        });
    }
    if !is_valid_lowercase_blake3_hex(&binding.nar_sha256) {
        return Err(MantlepkgsPolicyError::InvalidDigest {
            field: "nar_sha256",
            value: binding.nar_sha256.clone(),
        });
    }
    validate_mantle_store_path(&binding.mantle_store_path)?;
    Ok(())
}

/// Fail-closed validation of an [`OnixosMantlepkgsPolicy`].
pub fn validate_mantlepkgs_policy(
    policy: &OnixosMantlepkgsPolicy,
) -> Result<(), MantlepkgsPolicyError> {
    if policy.schema != ONIXOS_MANTLEPKGS_POLICY_SCHEMA {
        return Err(MantlepkgsPolicyError::InvalidSchema {
            expected: ONIXOS_MANTLEPKGS_POLICY_SCHEMA,
            actual: policy.schema.clone(),
        });
    }
    if policy.target_store_prefix == FORBIDDEN_NIX_STORE_PREFIX
        || policy.target_store_prefix.starts_with("/nix/store/")
    {
        return Err(MantlepkgsPolicyError::ForbiddenNixStorePrefix {
            path: policy.target_store_prefix.clone(),
        });
    }
    if policy.target_store_prefix != ONIXOS_MANTLEPKGS_STORE_PREFIX {
        return Err(MantlepkgsPolicyError::InvalidTargetStorePrefix {
            prefix: policy.target_store_prefix.clone(),
        });
    }
    if policy.bindings.len() > MAX_ONIXOS_MANTLEPKGS_BINDINGS {
        return Err(MantlepkgsPolicyError::TooManyBindings {
            count: policy.bindings.len(),
            max: MAX_ONIXOS_MANTLEPKGS_BINDINGS,
        });
    }
    for binding in &policy.bindings {
        validate_package_binding(binding)?;
    }
    Ok(())
}

/// Resolve an OnixOS logical package ref (versioned or unversioned unique default).
pub fn resolve_logical_package<'a>(
    policy: &'a OnixosMantlepkgsPolicy,
    logical_ref: &str,
    version_tag: Option<&str>,
    system: &str,
) -> Result<&'a MantlepkgsPackageBinding, MantlepkgsPolicyError> {
    validate_mantlepkgs_policy(policy)?;
    validate_ident("logical_ref", logical_ref)?;
    if let Some(tag) = version_tag {
        validate_ident("version_tag", tag)?;
    }
    validate_ident("system", system)?;

    let matching: Vec<&MantlepkgsPackageBinding> = policy
        .bindings
        .iter()
        .filter(|b| b.logical_ref == logical_ref && b.system == system)
        .collect();

    if matching.is_empty() {
        return Err(MantlepkgsPolicyError::LogicalRefNotFound {
            logical_ref: logical_ref.to_string(),
            version_tag: version_tag.map(str::to_string),
            system: system.to_string(),
        });
    }

    let selected = if let Some(requested_tag) = version_tag {
        let mut version_matches = Vec::new();
        for binding in matching {
            if binding.version_tag.as_deref() == Some(requested_tag) {
                version_matches.push(binding);
            }
        }
        match version_matches.as_slice() {
            [] => {
                return Err(MantlepkgsPolicyError::LogicalRefNotFound {
                    logical_ref: logical_ref.to_string(),
                    version_tag: Some(requested_tag.to_string()),
                    system: system.to_string(),
                });
            }
            [single] => *single,
            _ => {
                return Err(MantlepkgsPolicyError::DuplicateVersionedBinding {
                    logical_ref: logical_ref.to_string(),
                    version_tag: requested_tag.to_string(),
                    system: system.to_string(),
                });
            }
        }
    } else {
        let mut defaults = Vec::new();
        for binding in matching {
            if binding.is_default {
                defaults.push(binding);
            }
        }
        match defaults.as_slice() {
            [] => {
                return Err(MantlepkgsPolicyError::MissingDefaultBinding {
                    logical_ref: logical_ref.to_string(),
                    system: system.to_string(),
                });
            }
            [single] => *single,
            many => {
                return Err(MantlepkgsPolicyError::AmbiguousDefaultBinding {
                    logical_ref: logical_ref.to_string(),
                    system: system.to_string(),
                    count: many.len(),
                });
            }
        }
    };

    if !selected.buildable {
        return Err(MantlepkgsPolicyError::PackageBlocked {
            logical_ref: selected.logical_ref.clone(),
            package_name: selected.package_name.clone(),
        });
    }
    Ok(selected)
}

/// Construct and validate a [`MantleServiceBundle`] from a verified Mantlepkgs policy binding.
#[allow(clippy::too_many_arguments)]
pub fn build_service_bundle_from_mantlepkgs(
    policy: &OnixosMantlepkgsPolicy,
    logical_ref: &str,
    version_tag: Option<&str>,
    system: &str,
    service_name: impl Into<String>,
    health_probe_url: impl Into<String>,
    required_capabilities: Vec<String>,
    claim_fence: Option<u64>,
    rollback_generation: u64,
) -> Result<MantleServiceBundle, MantlepkgsPolicyError> {
    let binding = resolve_logical_package(policy, logical_ref, version_tag, system)?;
    let bundle = MantleServiceBundle {
        schema: SERVICE_BUNDLE_SCHEMA.to_string(),
        service_name: service_name.into(),
        binary_blake3: binding.binary_blake3.clone(),
        nar_sha256: binding.nar_sha256.clone(),
        mantle_store_path: binding.mantle_store_path.clone(),
        claim_fence,
        required_capabilities,
        health_probe_url: health_probe_url.into(),
        rollback_generation,
    };
    bundle
        .validate()
        .map_err(MantlepkgsPolicyError::InvalidServiceBundle)?;
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HEX_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const HEX_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    const REV: &str = "2fbfb1d73d239d2402a8fe03963e37aab15abe8b";

    fn sample_policy() -> OnixosMantlepkgsPolicy {
        OnixosMantlepkgsPolicy {
            schema: ONIXOS_MANTLEPKGS_POLICY_SCHEMA.to_string(),
            target_store_prefix: ONIXOS_MANTLEPKGS_STORE_PREFIX.to_string(),
            bindings: vec![
                MantlepkgsPackageBinding {
                    logical_ref: "kiln-jq".to_string(),
                    version_tag: Some("1.8.1".to_string()),
                    is_default: true,
                    catalog_identity_blake3: HEX_A.to_string(),
                    nixpkgs_revision: REV.to_string(),
                    package_name: "jq".to_string(),
                    system: "x86_64-linux".to_string(),
                    mantle_store_path: "/mantle/store/0123456789abcdef-jq-1.8.1".to_string(),
                    binary_blake3: HEX_B.to_string(),
                    nar_sha256: HEX_C.to_string(),
                    buildable: true,
                },
                MantlepkgsPackageBinding {
                    logical_ref: "kiln-bwrap".to_string(),
                    version_tag: Some("0.11.0".to_string()),
                    is_default: true,
                    catalog_identity_blake3: HEX_A.to_string(),
                    nixpkgs_revision: REV.to_string(),
                    package_name: "bubblewrap".to_string(),
                    system: "x86_64-linux".to_string(),
                    mantle_store_path: "/mantle/store/0123456789abcdef-bubblewrap-0.11.0"
                        .to_string(),
                    binary_blake3: HEX_B.to_string(),
                    nar_sha256: HEX_C.to_string(),
                    buildable: false,
                },
            ],
        }
    }

    #[test]
    fn resolves_unique_default_and_builds_valid_service_bundle() {
        let policy = sample_policy();
        let bundle = build_service_bundle_from_mantlepkgs(
            &policy,
            "kiln-jq",
            None,
            "x86_64-linux",
            "kiln-jq-helper",
            "http://127.0.0.1:9090/healthz",
            vec!["mantle-cas".to_string()],
            Some(7),
            1,
        )
        .expect("build service bundle from mantlepkgs");
        assert_eq!(
            bundle.mantle_store_path,
            "/mantle/store/0123456789abcdef-jq-1.8.1"
        );
        assert_eq!(bundle.binary_blake3, HEX_B);
    }

    #[test]
    fn rejects_blocked_package_and_ambiguous_defaults() {
        let mut policy = sample_policy();
        let blocked = resolve_logical_package(&policy, "kiln-bwrap", None, "x86_64-linux");
        assert!(matches!(
            blocked,
            Err(MantlepkgsPolicyError::PackageBlocked { .. })
        ));

        let mut dup = policy.bindings[0].clone();
        dup.version_tag = Some("1.8.2".to_string());
        policy.bindings.push(dup);
        let ambig = resolve_logical_package(&policy, "kiln-jq", None, "x86_64-linux");
        assert!(matches!(
            ambig,
            Err(MantlepkgsPolicyError::AmbiguousDefaultBinding { count: 2, .. })
        ));
        // Versioned lookup remains unambiguous.
        let exact = resolve_logical_package(&policy, "kiln-jq", Some("1.8.2"), "x86_64-linux")
            .expect("versioned lookup");
        assert_eq!(exact.version_tag.as_deref(), Some("1.8.2"));
    }

    #[test]
    fn rejects_legacy_nix_store_paths() {
        let mut policy = sample_policy();
        policy.bindings[0].mantle_store_path = "/nix/store/abcd-jq-1.8.1".to_string();
        assert!(matches!(
            validate_mantlepkgs_policy(&policy),
            Err(MantlepkgsPolicyError::ForbiddenNixStorePrefix { .. })
        ));
    }
}
