//! Mantlepkgs catalog verification, selection, planning, and Nix-free build adapter.
//!
//! Keeps Nix strictly at the explicit `mantle mantlepkgs generate` producer boundary.
//! All catalog validation, verification, package resolution, planning, and builds
//! operate against content-addressed BLAKE3 Mantlepkgs catalogs targeting
//! `/mantle/store` without invoking Nix.
//!
//! Security & fail-closed invariants:
//! - Target store prefix MUST be `/mantle/store` (legacy `/nix/store` is rejected).
//! - Path traversal (`..`), NUL/control bytes, and flag-injection leading `-`
//!   arguments are rejected before any process invocation.
//! - Package selection accepts an exact package name or one unambiguous alias;
//!   blocked packages and ambiguous aliases fail closed.
//! - Structured JSON payloads are size-bounded and parsed with
//!   `#[serde(deny_unknown_fields)]`.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use bounded_exec::ExecutionLimits;
use kiln_types::{
    is_lowercase_commit_hex, is_valid_lowercase_blake3_hex, is_valid_safe_relative_path,
};
use serde::{Deserialize, Serialize};

use crate::runtime::{MantleProcessOutput, MantleRuntime, ProcessInvocation};

/// Canonical Mantlepkgs manifest schema identifier.
pub const MANTLEPKGS_MANIFEST_SCHEMA: &str = "mantlepkgs-manifest-v1";
/// Canonical Mantlepkgs published catalog schema identifier.
pub const MANTLEPKGS_CATALOG_SCHEMA: &str = "mantlepkgs-catalog-v1";
/// Canonical Kiln-committed Mantlepkgs catalog lock schema identifier.
pub const MANTLEPKGS_CATALOG_LOCK_SCHEMA: &str = "kiln.mantlepkgs-catalog-lock.v1";
/// Canonical Mantlepkgs recompute conversion mode.
pub const MANTLEPKGS_CONVERSION_MODE: &str = "recompute-blake3-v1";
/// Canonical Mantlepkgs source policy mode.
pub const MANTLEPKGS_SOURCE_POLICY_MODE: &str = "source-bundle-required-v1";
/// Canonical Mantle target store prefix for Mantlepkgs catalogs.
pub const MANTLEPKGS_TARGET_STORE_PREFIX: &str = "/mantle/store";
/// Supported primary system for Mantlepkgs generation.
pub const MANTLEPKGS_SYSTEM_X86_64_LINUX: &str = "x86_64-linux";

/// Legacy Nix store prefix forbidden as a Mantlepkgs target prefix.
const FORBIDDEN_NIX_STORE_PREFIX: &str = "/nix/store";

/// Maximum structured JSON payload parsed from Mantlepkgs commands (16 MiB).
pub const MAX_MANTLEPKGS_JSON_BYTES: usize = 16 * 1024 * 1024;
/// Maximum byte length of a filesystem path argument.
pub const MAX_MANTLEPKGS_PATH_BYTES: usize = 4_096;
/// Maximum byte length of a package name, alias, or system identifier.
pub const MAX_MANTLEPKGS_IDENTIFIER_BYTES: usize = 256;
/// Maximum number of packages admitted from one catalog or catalog lock.
pub const MAX_MANTLEPKGS_PACKAGES: usize = 1_024;

/// Exhaustive error taxonomy for Mantlepkgs catalog validation and CLI execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MantlepkgsError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidDigest {
        field: &'static str,
        value: String,
    },
    InvalidSourceRevision {
        revision: String,
    },
    ForbiddenNixStorePrefix {
        prefix: String,
    },
    InvalidTargetStorePrefix {
        prefix: String,
    },
    InvalidPath {
        field: &'static str,
        path: String,
        reason: String,
    },
    PathTraversalRejected {
        field: &'static str,
        path: String,
    },
    InvalidIdentifier {
        field: &'static str,
        value: String,
        reason: String,
    },
    EmptyPackageSet,
    TooManyPackages {
        count: usize,
        max: usize,
    },
    DuplicatePackage {
        name: String,
        system: String,
    },
    PackageNotFound {
        selector: String,
        system: String,
    },
    AmbiguousAlias {
        alias: String,
        system: String,
        candidates: Vec<String>,
    },
    PackageBlocked {
        name: String,
        system: String,
        blocker_codes: Vec<String>,
    },
    DuplicateOutputPath {
        path: String,
    },
    ResponseTooLarge {
        bytes: usize,
        max: usize,
    },
    InvalidJson {
        context: &'static str,
        detail: String,
    },
    ProcessFailed {
        subcommand: &'static str,
        status: Option<i32>,
        stderr: String,
    },
    RuntimeError {
        detail: String,
    },
}

impl fmt::Display for MantlepkgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(
                    f,
                    "invalid mantlepkgs schema: expected {expected}, got {actual}"
                )
            }
            Self::InvalidDigest { field, value } => {
                write!(
                    f,
                    "invalid 64-hex lowercase BLAKE3 digest in {field}: {value}"
                )
            }
            Self::InvalidSourceRevision { revision } => {
                write!(
                    f,
                    "source revision must be 40-hex or 64-hex lowercase commit identity: {revision}"
                )
            }
            Self::ForbiddenNixStorePrefix { prefix } => {
                write!(
                    f,
                    "legacy /nix/store target prefix is forbidden for Mantlepkgs: {prefix}"
                )
            }
            Self::InvalidTargetStorePrefix { prefix } => {
                write!(
                    f,
                    "mantlepkgs target_store_prefix must be {MANTLEPKGS_TARGET_STORE_PREFIX}: {prefix}"
                )
            }
            Self::InvalidPath {
                field,
                path,
                reason,
            } => write!(f, "invalid path for {field} ({path}): {reason}"),
            Self::PathTraversalRejected { field, path } => {
                write!(f, "path traversal rejected for {field}: {path}")
            }
            Self::InvalidIdentifier {
                field,
                value,
                reason,
            } => write!(f, "invalid {field} ({value}): {reason}"),
            Self::EmptyPackageSet => write!(f, "mantlepkgs catalog contains zero packages"),
            Self::TooManyPackages { count, max } => {
                write!(f, "mantlepkgs package count {count} exceeds max {max}")
            }
            Self::DuplicatePackage { name, system } => {
                write!(
                    f,
                    "duplicate package entry in mantlepkgs catalog: {name} ({system})"
                )
            }
            Self::PackageNotFound { selector, system } => {
                write!(
                    f,
                    "package selector '{selector}' for system '{system}' not found in catalog"
                )
            }
            Self::AmbiguousAlias {
                alias,
                system,
                candidates,
            } => write!(
                f,
                "ambiguous mantlepkgs alias '{alias}' for system '{system}': matches {}",
                candidates.join(", ")
            ),
            Self::PackageBlocked {
                name,
                system,
                blocker_codes,
            } => write!(
                f,
                "mantlepkgs package '{name}' ({system}) is blocked: {}",
                blocker_codes.join(", ")
            ),
            Self::DuplicateOutputPath { path } => {
                write!(f, "mantlepkgs build output paths must be distinct: {path}")
            }
            Self::ResponseTooLarge { bytes, max } => {
                write!(
                    f,
                    "mantlepkgs JSON response size {bytes} exceeds limit {max}"
                )
            }
            Self::InvalidJson { context, detail } => {
                write!(f, "failed to parse mantlepkgs {context} JSON: {detail}")
            }
            Self::ProcessFailed {
                subcommand,
                status,
                stderr,
            } => write!(
                f,
                "mantle mantlepkgs {subcommand} failed (status={status:?}): {stderr}"
            ),
            Self::RuntimeError { detail } => {
                write!(f, "mantlepkgs runtime error: {detail}")
            }
        }
    }
}

impl std::error::Error for MantlepkgsError {}

/// Source lock binding a Mantlepkgs catalog to an exact Nixpkgs revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantlepkgsSourceLock {
    pub reference: String,
    pub revision: String,
    pub lock_digest_blake3: String,
}

/// Blocker preventing a catalog package from being planned or built.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantlepkgsCatalogBlocker {
    pub code: String,
    pub subject: String,
    pub message: String,
}

/// Disposition of a selected package in a verified Mantlepkgs catalog.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum MantlepkgsPackageDisposition {
    Buildable {
        root_node_id: String,
        graph_digest_blake3: String,
        index_digest_blake3: String,
    },
    Blocked {
        blockers: Vec<MantlepkgsCatalogBlocker>,
    },
}

/// Single package record inside a published `mantlepkgs-catalog-v1` document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantlepkgsPlannedPackage {
    pub name: String,
    pub attribute: String,
    pub system: String,
    pub aliases: Vec<String>,
    pub disposition: MantlepkgsPackageDisposition,
}

/// Bound artifact inside a published `mantlepkgs-catalog-v1` generation.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantlepkgsArtifactBinding {
    pub role: String,
    pub path: String,
    pub digest_blake3: String,
    pub bytes: u64,
}

/// Published `mantlepkgs-catalog-v1` catalog JSON emitted by `mantle mantlepkgs verify|generate --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantlepkgsCatalog {
    pub schema: String,
    pub catalog_identity_blake3: String,
    pub plan_identity_blake3: String,
    pub manifest_digest_blake3: String,
    pub source_lock: MantlepkgsSourceLock,
    pub systems: Vec<String>,
    pub target_store_prefix: String,
    pub packages: Vec<MantlepkgsPlannedPackage>,
    pub artifacts: Vec<MantlepkgsArtifactBinding>,
    pub producer_receipt_digest_blake3: String,
    pub shared_node_count: u32,
    pub source_requirement_count: u32,
    pub max_artifact_bytes: u64,
    pub non_claims: Vec<String>,
}

/// Resolved, buildable package identity extracted from a verified [`MantlepkgsCatalog`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedMantlepkgsPackage {
    pub catalog_identity_blake3: String,
    pub manifest_digest_blake3: String,
    pub nixpkgs_revision: String,
    pub target_store_prefix: String,
    pub name: String,
    pub attribute: String,
    pub system: String,
    pub root_node_id: String,
    pub graph_digest_blake3: String,
    pub index_digest_blake3: String,
}

/// Committed per-package summary inside Kiln's `mantlepkgs/kiln-catalog.lock.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantlepkgsLockPackageEntry {
    pub name: String,
    pub attribute: String,
    pub system: String,
    pub aliases: Vec<String>,
    pub status: String,
    pub root_node_id: Option<String>,
    pub graph_digest_blake3: Option<String>,
    pub index_digest_blake3: Option<String>,
    pub blocker_codes: Vec<String>,
}

/// Committed lockfile record for one Kiln Mantlepkgs catalog cohort.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantlepkgsCatalogLockCohort {
    pub cohort: String,
    pub manifest_path: String,
    pub manifest_digest_blake3: String,
    pub catalog_identity_blake3: Option<String>,
    pub plan_identity_blake3: Option<String>,
    pub producer_receipt_digest_blake3: Option<String>,
    pub generation_directory: String,
    pub shared_node_count: u32,
    pub source_requirement_count: u32,
    pub packages: Vec<MantlepkgsLockPackageEntry>,
}

/// Committed Kiln Mantlepkgs catalog lock (`mantlepkgs/kiln-catalog.lock.json`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantlepkgsCatalogLock {
    pub schema: String,
    pub nixpkgs_reference: String,
    pub nixpkgs_revision: String,
    pub nixpkgs_lock_digest_blake3: String,
    pub target_store_prefix: String,
    pub conversion_mode: String,
    pub source_policy_mode: String,
    pub translation_policy_path: String,
    pub translation_policy_blake3: String,
    pub execution_profile_path: String,
    pub execution_profile_blake3: String,
    pub cohorts: Vec<MantlepkgsCatalogLockCohort>,
    pub non_claims: Vec<String>,
}

/// Common CLI options shared across `mantle mantlepkgs` subcommands.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MantlepkgsCliOptions {
    pub store: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub store_prefix: Option<String>,
    pub json: bool,
}

/// Request to validate a Mantlepkgs Nickel manifest without running Nix.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantlepkgsValidateRequest {
    pub manifest: PathBuf,
    pub options: MantlepkgsCliOptions,
}

/// Request to run the explicit locked Nixpkgs producer (`mantle mantlepkgs generate`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantlepkgsGenerateRequest {
    pub manifest: PathBuf,
    pub nix_program: PathBuf,
    pub output_root: PathBuf,
    pub options: MantlepkgsCliOptions,
}

/// Request to verify a published Mantlepkgs catalog generation without Nix.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantlepkgsVerifyRequest {
    pub generation: PathBuf,
    pub options: MantlepkgsCliOptions,
}

/// Request to compile one verified catalog package into a foreign executable plan without Nix.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantlepkgsPlanRequest {
    pub generation: PathBuf,
    pub package: String,
    pub system: String,
    pub plan_out: PathBuf,
    pub import_receipt_out: PathBuf,
    pub options: MantlepkgsCliOptions,
}

/// Request to bind fixed-output sources for one verified catalog package.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantlepkgsPrepareSourcesRequest {
    pub generation: PathBuf,
    pub package: String,
    pub system: String,
    pub out: PathBuf,
    pub options: MantlepkgsCliOptions,
}

/// Request to rebuild one verified catalog package without Nix and without substitution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantlepkgsBuildRequest {
    pub generation: PathBuf,
    pub package: String,
    pub system: String,
    pub source_bundle: PathBuf,
    pub source_bundle_blake3: String,
    pub plan_out: PathBuf,
    pub import_receipt_out: PathBuf,
    pub receipt_out: PathBuf,
    pub signing_key: Option<PathBuf>,
    pub jobs: Option<u32>,
    pub offline: bool,
    pub options: MantlepkgsCliOptions,
}

/// Structured observation from executing a `mantle mantlepkgs` subcommand.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantlepkgsCommandObservation {
    pub subcommand: String,
    pub exit_status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Validate a 64-character lowercase hex BLAKE3 digest.
pub fn validate_blake3_hex(field: &'static str, value: &str) -> Result<(), MantlepkgsError> {
    if !is_valid_lowercase_blake3_hex(value) {
        return Err(MantlepkgsError::InvalidDigest {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

/// Validate an exact 40-hex or 64-hex lowercase source revision.
pub fn validate_source_revision(revision: &str) -> Result<(), MantlepkgsError> {
    if !is_lowercase_commit_hex(revision) {
        return Err(MantlepkgsError::InvalidSourceRevision {
            revision: revision.to_string(),
        });
    }
    Ok(())
}

/// Validate that the Mantlepkgs target store prefix is strictly `/mantle/store`.
pub fn validate_target_store_prefix(prefix: &str) -> Result<(), MantlepkgsError> {
    if prefix == FORBIDDEN_NIX_STORE_PREFIX || prefix.starts_with("/nix/store/") {
        return Err(MantlepkgsError::ForbiddenNixStorePrefix {
            prefix: prefix.to_string(),
        });
    }
    if prefix != MANTLEPKGS_TARGET_STORE_PREFIX {
        return Err(MantlepkgsError::InvalidTargetStorePrefix {
            prefix: prefix.to_string(),
        });
    }
    Ok(())
}

/// Validate a filesystem path argument for NUL/control bytes, traversal, and flag injection.
pub fn validate_cli_path(
    field: &'static str,
    path: &Path,
    require_absolute: bool,
) -> Result<(), MantlepkgsError> {
    let Some(raw) = path.to_str() else {
        return Err(MantlepkgsError::InvalidPath {
            field,
            path: path.display().to_string(),
            reason: "path must be valid UTF-8".to_string(),
        });
    };
    if raw.is_empty() || raw.len() > MAX_MANTLEPKGS_PATH_BYTES {
        return Err(MantlepkgsError::InvalidPath {
            field,
            path: raw.to_string(),
            reason: "path length out of bounds".to_string(),
        });
    }
    if raw.bytes().any(|b| b == 0 || b.is_ascii_control()) {
        return Err(MantlepkgsError::InvalidPath {
            field,
            path: raw.to_string(),
            reason: "path contains control or NUL characters".to_string(),
        });
    }
    if raw.starts_with('-') {
        return Err(MantlepkgsError::InvalidPath {
            field,
            path: raw.to_string(),
            reason: "path must not start with '-' (flag injection)".to_string(),
        });
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(MantlepkgsError::PathTraversalRejected {
            field,
            path: raw.to_string(),
        });
    }
    if require_absolute && !path.is_absolute() {
        return Err(MantlepkgsError::InvalidPath {
            field,
            path: raw.to_string(),
            reason: "path must be absolute".to_string(),
        });
    }
    Ok(())
}

/// Validate a package selector, alias, or system identifier.
pub fn validate_identifier(field: &'static str, value: &str) -> Result<(), MantlepkgsError> {
    if value.is_empty() || value.len() > MAX_MANTLEPKGS_IDENTIFIER_BYTES {
        return Err(MantlepkgsError::InvalidIdentifier {
            field,
            value: value.to_string(),
            reason: "identifier length out of bounds".to_string(),
        });
    }
    if value.starts_with('-') {
        return Err(MantlepkgsError::InvalidIdentifier {
            field,
            value: value.to_string(),
            reason: "identifier must not start with '-'".to_string(),
        });
    }
    if value
        .bytes()
        .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'/')))
    {
        return Err(MantlepkgsError::InvalidIdentifier {
            field,
            value: value.to_string(),
            reason: "identifier contains disallowed characters".to_string(),
        });
    }
    Ok(())
}

/// Fail-closed validation of a parsed [`MantlepkgsCatalog`].
pub fn validate_catalog(catalog: &MantlepkgsCatalog) -> Result<(), MantlepkgsError> {
    if catalog.schema != MANTLEPKGS_CATALOG_SCHEMA {
        return Err(MantlepkgsError::InvalidSchema {
            expected: MANTLEPKGS_CATALOG_SCHEMA,
            actual: catalog.schema.clone(),
        });
    }
    validate_blake3_hex("catalog_identity_blake3", &catalog.catalog_identity_blake3)?;
    validate_blake3_hex("plan_identity_blake3", &catalog.plan_identity_blake3)?;
    validate_blake3_hex("manifest_digest_blake3", &catalog.manifest_digest_blake3)?;
    validate_blake3_hex(
        "producer_receipt_digest_blake3",
        &catalog.producer_receipt_digest_blake3,
    )?;
    validate_source_revision(&catalog.source_lock.revision)?;
    validate_blake3_hex(
        "source_lock.lock_digest_blake3",
        &catalog.source_lock.lock_digest_blake3,
    )?;
    validate_target_store_prefix(&catalog.target_store_prefix)?;

    if catalog.packages.is_empty() {
        return Err(MantlepkgsError::EmptyPackageSet);
    }
    if catalog.packages.len() > MAX_MANTLEPKGS_PACKAGES {
        return Err(MantlepkgsError::TooManyPackages {
            count: catalog.packages.len(),
            max: MAX_MANTLEPKGS_PACKAGES,
        });
    }

    let mut seen = BTreeSet::new();
    for pkg in &catalog.packages {
        validate_identifier("package.name", &pkg.name)?;
        validate_identifier("package.attribute", &pkg.attribute)?;
        validate_identifier("package.system", &pkg.system)?;
        for alias in &pkg.aliases {
            validate_identifier("package.alias", alias)?;
        }
        if !seen.insert((pkg.name.as_str(), pkg.system.as_str())) {
            return Err(MantlepkgsError::DuplicatePackage {
                name: pkg.name.clone(),
                system: pkg.system.clone(),
            });
        }
        match &pkg.disposition {
            MantlepkgsPackageDisposition::Buildable {
                root_node_id,
                graph_digest_blake3,
                index_digest_blake3,
            } => {
                if root_node_id.is_empty() {
                    return Err(MantlepkgsError::InvalidIdentifier {
                        field: "disposition.root_node_id",
                        value: root_node_id.clone(),
                        reason: "root_node_id must not be empty".to_string(),
                    });
                }
                validate_blake3_hex("disposition.graph_digest_blake3", graph_digest_blake3)?;
                validate_blake3_hex("disposition.index_digest_blake3", index_digest_blake3)?;
            }
            MantlepkgsPackageDisposition::Blocked { blockers } => {
                if blockers.is_empty() {
                    return Err(MantlepkgsError::InvalidIdentifier {
                        field: "disposition.blockers",
                        value: pkg.name.clone(),
                        reason: "blocked package must record at least one blocker".to_string(),
                    });
                }
            }
        }
    }

    for artifact in &catalog.artifacts {
        if !is_valid_safe_relative_path(&artifact.path, MAX_MANTLEPKGS_PATH_BYTES) {
            return Err(MantlepkgsError::PathTraversalRejected {
                field: "artifact.path",
                path: artifact.path.clone(),
            });
        }
        validate_blake3_hex("artifact.digest_blake3", &artifact.digest_blake3)?;
    }

    Ok(())
}

/// Parse and validate a `mantlepkgs-catalog-v1` JSON document with explicit byte bounds.
pub fn parse_and_validate_catalog_json(bytes: &[u8]) -> Result<MantlepkgsCatalog, MantlepkgsError> {
    if bytes.len() > MAX_MANTLEPKGS_JSON_BYTES {
        return Err(MantlepkgsError::ResponseTooLarge {
            bytes: bytes.len(),
            max: MAX_MANTLEPKGS_JSON_BYTES,
        });
    }
    let catalog: MantlepkgsCatalog =
        serde_json::from_slice(bytes).map_err(|err| MantlepkgsError::InvalidJson {
            context: "catalog",
            detail: err.to_string(),
        })?;
    validate_catalog(&catalog)?;
    Ok(catalog)
}

/// Resolve one buildable package by exact name or unambiguous alias from a validated catalog.
pub fn resolve_buildable_package(
    catalog: &MantlepkgsCatalog,
    selector: &str,
    system: &str,
) -> Result<ResolvedMantlepkgsPackage, MantlepkgsError> {
    validate_catalog(catalog)?;
    validate_identifier("selector", selector)?;
    validate_identifier("system", system)?;

    let exact = catalog
        .packages
        .iter()
        .find(|pkg| pkg.system == system && pkg.name == selector);

    let chosen = if let Some(pkg) = exact {
        pkg
    } else {
        let mut matches = Vec::new();
        for pkg in &catalog.packages {
            if pkg.system == system && pkg.aliases.iter().any(|alias| alias == selector) {
                matches.push(pkg);
            }
        }
        match matches.as_slice() {
            [] => {
                return Err(MantlepkgsError::PackageNotFound {
                    selector: selector.to_string(),
                    system: system.to_string(),
                });
            }
            [single] => *single,
            many => {
                let candidates = many.iter().map(|pkg| pkg.name.clone()).collect();
                return Err(MantlepkgsError::AmbiguousAlias {
                    alias: selector.to_string(),
                    system: system.to_string(),
                    candidates,
                });
            }
        }
    };

    match &chosen.disposition {
        MantlepkgsPackageDisposition::Buildable {
            root_node_id,
            graph_digest_blake3,
            index_digest_blake3,
        } => Ok(ResolvedMantlepkgsPackage {
            catalog_identity_blake3: catalog.catalog_identity_blake3.clone(),
            manifest_digest_blake3: catalog.manifest_digest_blake3.clone(),
            nixpkgs_revision: catalog.source_lock.revision.clone(),
            target_store_prefix: catalog.target_store_prefix.clone(),
            name: chosen.name.clone(),
            attribute: chosen.attribute.clone(),
            system: chosen.system.clone(),
            root_node_id: root_node_id.clone(),
            graph_digest_blake3: graph_digest_blake3.clone(),
            index_digest_blake3: index_digest_blake3.clone(),
        }),
        MantlepkgsPackageDisposition::Blocked { blockers } => {
            let blocker_codes = blockers.iter().map(|b| b.code.clone()).collect();
            Err(MantlepkgsError::PackageBlocked {
                name: chosen.name.clone(),
                system: chosen.system.clone(),
                blocker_codes,
            })
        }
    }
}

/// Fail-closed validation of Kiln's committed `mantlepkgs/kiln-catalog.lock.json`.
pub fn validate_catalog_lock(lock: &MantlepkgsCatalogLock) -> Result<(), MantlepkgsError> {
    if lock.schema != MANTLEPKGS_CATALOG_LOCK_SCHEMA {
        return Err(MantlepkgsError::InvalidSchema {
            expected: MANTLEPKGS_CATALOG_LOCK_SCHEMA,
            actual: lock.schema.clone(),
        });
    }
    validate_source_revision(&lock.nixpkgs_revision)?;
    validate_blake3_hex(
        "nixpkgs_lock_digest_blake3",
        &lock.nixpkgs_lock_digest_blake3,
    )?;
    validate_target_store_prefix(&lock.target_store_prefix)?;
    if lock.conversion_mode != MANTLEPKGS_CONVERSION_MODE {
        return Err(MantlepkgsError::InvalidIdentifier {
            field: "conversion_mode",
            value: lock.conversion_mode.clone(),
            reason: format!("expected {MANTLEPKGS_CONVERSION_MODE}"),
        });
    }
    if lock.source_policy_mode != MANTLEPKGS_SOURCE_POLICY_MODE {
        return Err(MantlepkgsError::InvalidIdentifier {
            field: "source_policy_mode",
            value: lock.source_policy_mode.clone(),
            reason: format!("expected {MANTLEPKGS_SOURCE_POLICY_MODE}"),
        });
    }
    if !is_valid_safe_relative_path(&lock.translation_policy_path, MAX_MANTLEPKGS_PATH_BYTES) {
        return Err(MantlepkgsError::PathTraversalRejected {
            field: "translation_policy_path",
            path: lock.translation_policy_path.clone(),
        });
    }
    validate_blake3_hex("translation_policy_blake3", &lock.translation_policy_blake3)?;
    if !is_valid_safe_relative_path(&lock.execution_profile_path, MAX_MANTLEPKGS_PATH_BYTES) {
        return Err(MantlepkgsError::PathTraversalRejected {
            field: "execution_profile_path",
            path: lock.execution_profile_path.clone(),
        });
    }
    validate_blake3_hex("execution_profile_blake3", &lock.execution_profile_blake3)?;

    if lock.cohorts.is_empty() {
        return Err(MantlepkgsError::EmptyPackageSet);
    }
    let mut cohort_names = BTreeSet::new();
    for cohort in &lock.cohorts {
        validate_identifier("cohort.cohort", &cohort.cohort)?;
        if !cohort_names.insert(cohort.cohort.as_str()) {
            return Err(MantlepkgsError::DuplicatePackage {
                name: cohort.cohort.clone(),
                system: "cohort".to_string(),
            });
        }
        if !is_valid_safe_relative_path(&cohort.manifest_path, MAX_MANTLEPKGS_PATH_BYTES) {
            return Err(MantlepkgsError::PathTraversalRejected {
                field: "cohort.manifest_path",
                path: cohort.manifest_path.clone(),
            });
        }
        validate_blake3_hex(
            "cohort.manifest_digest_blake3",
            &cohort.manifest_digest_blake3,
        )?;
        if let Some(id) = &cohort.catalog_identity_blake3 {
            validate_blake3_hex("cohort.catalog_identity_blake3", id)?;
        }
        if let Some(id) = &cohort.plan_identity_blake3 {
            validate_blake3_hex("cohort.plan_identity_blake3", id)?;
        }
        if let Some(id) = &cohort.producer_receipt_digest_blake3 {
            validate_blake3_hex("cohort.producer_receipt_digest_blake3", id)?;
        }
        if !is_valid_safe_relative_path(&cohort.generation_directory, MAX_MANTLEPKGS_PATH_BYTES) {
            return Err(MantlepkgsError::PathTraversalRejected {
                field: "cohort.generation_directory",
                path: cohort.generation_directory.clone(),
            });
        }
        if cohort.packages.is_empty() {
            return Err(MantlepkgsError::EmptyPackageSet);
        }
        for pkg in &cohort.packages {
            validate_identifier("cohort.package.name", &pkg.name)?;
            validate_identifier("cohort.package.attribute", &pkg.attribute)?;
            validate_identifier("cohort.package.system", &pkg.system)?;
            if let Some(g) = &pkg.graph_digest_blake3 {
                validate_blake3_hex("cohort.package.graph_digest_blake3", g)?;
            }
            if let Some(i) = &pkg.index_digest_blake3 {
                validate_blake3_hex("cohort.package.index_digest_blake3", i)?;
            }
        }
    }
    Ok(())
}

/// Parse and validate Kiln's committed `mantlepkgs/kiln-catalog.lock.json`.
pub fn parse_and_validate_catalog_lock_json(
    bytes: &[u8],
) -> Result<MantlepkgsCatalogLock, MantlepkgsError> {
    if bytes.len() > MAX_MANTLEPKGS_JSON_BYTES {
        return Err(MantlepkgsError::ResponseTooLarge {
            bytes: bytes.len(),
            max: MAX_MANTLEPKGS_JSON_BYTES,
        });
    }
    let lock: MantlepkgsCatalogLock =
        serde_json::from_slice(bytes).map_err(|err| MantlepkgsError::InvalidJson {
            context: "catalog-lock",
            detail: err.to_string(),
        })?;
    validate_catalog_lock(&lock)?;
    Ok(lock)
}

fn push_common_options(
    args: &mut Vec<OsString>,
    options: &MantlepkgsCliOptions,
) -> Result<(), MantlepkgsError> {
    if let Some(store) = &options.store {
        validate_cli_path("options.store", store, false)?;
        args.push(OsString::from("--store"));
        args.push(store.as_os_str().to_os_string());
    }
    if let Some(state_dir) = &options.state_dir {
        validate_cli_path("options.state_dir", state_dir, false)?;
        args.push(OsString::from("--state-dir"));
        args.push(state_dir.as_os_str().to_os_string());
    }
    if let Some(prefix) = &options.store_prefix {
        validate_target_store_prefix(prefix)?;
        args.push(OsString::from("--store-prefix"));
        args.push(OsString::from(prefix));
    }
    if options.json {
        args.push(OsString::from("--json"));
    }
    Ok(())
}

fn make_invocation(
    mantle_executable: &Path,
    working_directory: &Path,
    args: Vec<OsString>,
    limits: ExecutionLimits,
) -> Result<ProcessInvocation, MantlepkgsError> {
    validate_cli_path("mantle_executable", mantle_executable, false)?;
    validate_cli_path("working_directory", working_directory, false)?;
    Ok(ProcessInvocation {
        program: mantle_executable.to_path_buf(),
        args,
        current_dir: working_directory.to_path_buf(),
        environment: Vec::new(),
        limits,
    })
}

/// Build a pure invocation for `mantle mantlepkgs validate` (Nix-free).
pub fn build_validate_invocation(
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsValidateRequest,
    limits: ExecutionLimits,
) -> Result<ProcessInvocation, MantlepkgsError> {
    validate_cli_path("manifest", &request.manifest, false)?;
    let mut args = vec![
        OsString::from("mantlepkgs"),
        OsString::from("validate"),
        OsString::from("--manifest"),
        request.manifest.as_os_str().to_os_string(),
    ];
    push_common_options(&mut args, &request.options)?;
    make_invocation(mantle_executable, working_directory, args, limits)
}

/// Build a pure invocation for `mantle mantlepkgs generate` (explicit Nix producer boundary).
pub fn build_generate_invocation(
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsGenerateRequest,
    limits: ExecutionLimits,
) -> Result<ProcessInvocation, MantlepkgsError> {
    validate_cli_path("manifest", &request.manifest, false)?;
    validate_cli_path("nix_program", &request.nix_program, true)?;
    validate_cli_path("output_root", &request.output_root, false)?;
    let mut args = vec![
        OsString::from("mantlepkgs"),
        OsString::from("generate"),
        OsString::from("--manifest"),
        request.manifest.as_os_str().to_os_string(),
        OsString::from("--nix-program"),
        request.nix_program.as_os_str().to_os_string(),
        OsString::from("--output-root"),
        request.output_root.as_os_str().to_os_string(),
    ];
    push_common_options(&mut args, &request.options)?;
    make_invocation(mantle_executable, working_directory, args, limits)
}

/// Build a pure invocation for `mantle mantlepkgs verify` (Nix-free).
pub fn build_verify_invocation(
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsVerifyRequest,
    limits: ExecutionLimits,
) -> Result<ProcessInvocation, MantlepkgsError> {
    validate_cli_path("generation", &request.generation, false)?;
    let mut args = vec![
        OsString::from("mantlepkgs"),
        OsString::from("verify"),
        OsString::from("--generation"),
        request.generation.as_os_str().to_os_string(),
    ];
    push_common_options(&mut args, &request.options)?;
    make_invocation(mantle_executable, working_directory, args, limits)
}

/// Build a pure invocation for `mantle mantlepkgs plan` (Nix-free).
pub fn build_plan_invocation(
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsPlanRequest,
    limits: ExecutionLimits,
) -> Result<ProcessInvocation, MantlepkgsError> {
    validate_cli_path("generation", &request.generation, false)?;
    validate_identifier("package", &request.package)?;
    validate_identifier("system", &request.system)?;
    validate_cli_path("plan_out", &request.plan_out, false)?;
    validate_cli_path("import_receipt_out", &request.import_receipt_out, false)?;
    if request.plan_out == request.import_receipt_out {
        return Err(MantlepkgsError::DuplicateOutputPath {
            path: request.plan_out.display().to_string(),
        });
    }
    let mut args = vec![
        OsString::from("mantlepkgs"),
        OsString::from("plan"),
        OsString::from("--generation"),
        request.generation.as_os_str().to_os_string(),
        OsString::from("--package"),
        OsString::from(&request.package),
        OsString::from("--system"),
        OsString::from(&request.system),
        OsString::from("--plan-out"),
        request.plan_out.as_os_str().to_os_string(),
        OsString::from("--import-receipt-out"),
        request.import_receipt_out.as_os_str().to_os_string(),
    ];
    push_common_options(&mut args, &request.options)?;
    make_invocation(mantle_executable, working_directory, args, limits)
}

/// Build a pure invocation for `mantle mantlepkgs prepare-sources`.
pub fn build_prepare_sources_invocation(
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsPrepareSourcesRequest,
    limits: ExecutionLimits,
) -> Result<ProcessInvocation, MantlepkgsError> {
    validate_cli_path("generation", &request.generation, false)?;
    validate_identifier("package", &request.package)?;
    validate_identifier("system", &request.system)?;
    validate_cli_path("out", &request.out, false)?;
    let mut args = vec![
        OsString::from("mantlepkgs"),
        OsString::from("prepare-sources"),
        OsString::from("--generation"),
        request.generation.as_os_str().to_os_string(),
        OsString::from("--package"),
        OsString::from(&request.package),
        OsString::from("--system"),
        OsString::from(&request.system),
        OsString::from("--out"),
        request.out.as_os_str().to_os_string(),
    ];
    push_common_options(&mut args, &request.options)?;
    make_invocation(mantle_executable, working_directory, args, limits)
}

/// Build a pure invocation for `mantle mantlepkgs build` (Nix-free, substitution disabled).
pub fn build_build_invocation(
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsBuildRequest,
    limits: ExecutionLimits,
) -> Result<ProcessInvocation, MantlepkgsError> {
    validate_cli_path("generation", &request.generation, false)?;
    validate_identifier("package", &request.package)?;
    validate_identifier("system", &request.system)?;
    validate_cli_path("source_bundle", &request.source_bundle, false)?;
    validate_blake3_hex("source_bundle_blake3", &request.source_bundle_blake3)?;
    validate_cli_path("plan_out", &request.plan_out, false)?;
    validate_cli_path("import_receipt_out", &request.import_receipt_out, false)?;
    validate_cli_path("receipt_out", &request.receipt_out, false)?;
    if let Some(signing_key) = &request.signing_key {
        validate_cli_path("signing_key", signing_key, false)?;
    }

    let mut outputs = BTreeSet::new();
    for out in [
        &request.plan_out,
        &request.import_receipt_out,
        &request.receipt_out,
    ] {
        if !outputs.insert(out) {
            return Err(MantlepkgsError::DuplicateOutputPath {
                path: out.display().to_string(),
            });
        }
    }

    let mut args = vec![
        OsString::from("mantlepkgs"),
        OsString::from("build"),
        OsString::from("--generation"),
        request.generation.as_os_str().to_os_string(),
        OsString::from("--package"),
        OsString::from(&request.package),
        OsString::from("--system"),
        OsString::from(&request.system),
        OsString::from("--source-bundle"),
        request.source_bundle.as_os_str().to_os_string(),
        OsString::from("--source-bundle-blake3"),
        OsString::from(&request.source_bundle_blake3),
        OsString::from("--plan-out"),
        request.plan_out.as_os_str().to_os_string(),
        OsString::from("--import-receipt-out"),
        request.import_receipt_out.as_os_str().to_os_string(),
        OsString::from("--receipt-out"),
        request.receipt_out.as_os_str().to_os_string(),
    ];
    if let Some(signing_key) = &request.signing_key {
        args.push(OsString::from("--signing-key"));
        args.push(signing_key.as_os_str().to_os_string());
    }
    if let Some(jobs) = request.jobs {
        if jobs == 0 {
            return Err(MantlepkgsError::InvalidIdentifier {
                field: "jobs",
                value: "0".to_string(),
                reason: "jobs must be >= 1".to_string(),
            });
        }
        args.push(OsString::from("--jobs"));
        args.push(OsString::from(jobs.to_string()));
    }
    if request.offline {
        args.push(OsString::from("--offline"));
    }
    push_common_options(&mut args, &request.options)?;
    make_invocation(mantle_executable, working_directory, args, limits)
}

fn run_mantlepkgs_subcommand<R: MantleRuntime>(
    runtime: &mut R,
    subcommand: &'static str,
    invocation: ProcessInvocation,
) -> Result<MantlepkgsCommandObservation, MantlepkgsError> {
    let output: MantleProcessOutput =
        runtime
            .run(&invocation)
            .map_err(|err| MantlepkgsError::RuntimeError {
                detail: format!("{err:?}"),
            })?;
    match output {
        MantleProcessOutput::Exited {
            process_status,
            stdout,
            stderr,
        } => {
            let stdout_text = String::from_utf8_lossy(&stdout).into_owned();
            let stderr_text = String::from_utf8_lossy(&stderr).into_owned();
            if process_status != Some(0) {
                return Err(MantlepkgsError::ProcessFailed {
                    subcommand,
                    status: process_status,
                    stderr: stderr_text,
                });
            }
            Ok(MantlepkgsCommandObservation {
                subcommand: subcommand.to_string(),
                exit_status: process_status,
                stdout: stdout_text,
                stderr: stderr_text,
            })
        }
        MantleProcessOutput::TimedOut => Err(MantlepkgsError::RuntimeError {
            detail: format!("mantle mantlepkgs {subcommand} timed out"),
        }),
        MantleProcessOutput::Cancelled => Err(MantlepkgsError::RuntimeError {
            detail: format!("mantle mantlepkgs {subcommand} cancelled"),
        }),
        MantleProcessOutput::OutputLimitExceeded => Err(MantlepkgsError::RuntimeError {
            detail: format!("mantle mantlepkgs {subcommand} output limit exceeded"),
        }),
        MantleProcessOutput::Unknown => Err(MantlepkgsError::RuntimeError {
            detail: format!("mantle mantlepkgs {subcommand} exited with unknown disposition"),
        }),
    }
}

/// Execute `mantle mantlepkgs validate` through a bounded [`MantleRuntime`].
pub fn mantlepkgs_validate<R: MantleRuntime>(
    runtime: &mut R,
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsValidateRequest,
    limits: ExecutionLimits,
) -> Result<MantlepkgsCommandObservation, MantlepkgsError> {
    let invocation =
        build_validate_invocation(mantle_executable, working_directory, request, limits)?;
    run_mantlepkgs_subcommand(runtime, "validate", invocation)
}

/// Execute `mantle mantlepkgs generate` (explicit Nix producer) through a bounded [`MantleRuntime`].
pub fn mantlepkgs_generate<R: MantleRuntime>(
    runtime: &mut R,
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsGenerateRequest,
    limits: ExecutionLimits,
) -> Result<MantlepkgsCommandObservation, MantlepkgsError> {
    let invocation =
        build_generate_invocation(mantle_executable, working_directory, request, limits)?;
    run_mantlepkgs_subcommand(runtime, "generate", invocation)
}

/// Execute `mantle mantlepkgs verify --json` and return the validated [`MantlepkgsCatalog`].
pub fn mantlepkgs_verify_catalog<R: MantleRuntime>(
    runtime: &mut R,
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsVerifyRequest,
    limits: ExecutionLimits,
) -> Result<MantlepkgsCatalog, MantlepkgsError> {
    let mut req = request.clone();
    req.options.json = true;
    let invocation = build_verify_invocation(mantle_executable, working_directory, &req, limits)?;
    let obs = run_mantlepkgs_subcommand(runtime, "verify", invocation)?;
    parse_and_validate_catalog_json(obs.stdout.as_bytes())
}

/// Execute `mantle mantlepkgs plan` (Nix-free) through a bounded [`MantleRuntime`].
pub fn mantlepkgs_plan<R: MantleRuntime>(
    runtime: &mut R,
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsPlanRequest,
    limits: ExecutionLimits,
) -> Result<MantlepkgsCommandObservation, MantlepkgsError> {
    let invocation = build_plan_invocation(mantle_executable, working_directory, request, limits)?;
    run_mantlepkgs_subcommand(runtime, "plan", invocation)
}

/// Execute `mantle mantlepkgs prepare-sources` through a bounded [`MantleRuntime`].
pub fn mantlepkgs_prepare_sources<R: MantleRuntime>(
    runtime: &mut R,
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsPrepareSourcesRequest,
    limits: ExecutionLimits,
) -> Result<MantlepkgsCommandObservation, MantlepkgsError> {
    let invocation =
        build_prepare_sources_invocation(mantle_executable, working_directory, request, limits)?;
    run_mantlepkgs_subcommand(runtime, "prepare-sources", invocation)
}

/// Execute `mantle mantlepkgs build` (Nix-free, substitution disabled) through a bounded [`MantleRuntime`].
pub fn mantlepkgs_build<R: MantleRuntime>(
    runtime: &mut R,
    mantle_executable: &Path,
    working_directory: &Path,
    request: &MantlepkgsBuildRequest,
    limits: ExecutionLimits,
) -> Result<MantlepkgsCommandObservation, MantlepkgsError> {
    let invocation = build_build_invocation(mantle_executable, working_directory, request, limits)?;
    run_mantlepkgs_subcommand(runtime, "build", invocation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const HEX_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HEX_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const HEX_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    const HEX_D: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
    const REV_40: &str = "2fbfb1d73d239d2402a8fe03963e37aab15abe8b";

    fn sample_catalog() -> MantlepkgsCatalog {
        MantlepkgsCatalog {
            schema: MANTLEPKGS_CATALOG_SCHEMA.to_string(),
            catalog_identity_blake3: HEX_A.to_string(),
            plan_identity_blake3: HEX_B.to_string(),
            manifest_digest_blake3: HEX_C.to_string(),
            source_lock: MantlepkgsSourceLock {
                reference: format!("github:NixOS/nixpkgs/{REV_40}"),
                revision: REV_40.to_string(),
                lock_digest_blake3: HEX_D.to_string(),
            },
            systems: vec![MANTLEPKGS_SYSTEM_X86_64_LINUX.to_string()],
            target_store_prefix: MANTLEPKGS_TARGET_STORE_PREFIX.to_string(),
            packages: vec![
                MantlepkgsPlannedPackage {
                    name: "zlib".to_string(),
                    attribute: "zlib".to_string(),
                    system: MANTLEPKGS_SYSTEM_X86_64_LINUX.to_string(),
                    aliases: vec!["kiln-zlib".to_string(), "shared-alias".to_string()],
                    disposition: MantlepkgsPackageDisposition::Buildable {
                        root_node_id: "node-zlib-1".to_string(),
                        graph_digest_blake3: HEX_A.to_string(),
                        index_digest_blake3: HEX_B.to_string(),
                    },
                },
                MantlepkgsPlannedPackage {
                    name: "jq".to_string(),
                    attribute: "jq".to_string(),
                    system: MANTLEPKGS_SYSTEM_X86_64_LINUX.to_string(),
                    aliases: vec!["kiln-jq".to_string(), "shared-alias".to_string()],
                    disposition: MantlepkgsPackageDisposition::Blocked {
                        blockers: vec![MantlepkgsCatalogBlocker {
                            code: "unsupported-builtin".to_string(),
                            subject: "jq".to_string(),
                            message: "test blocker".to_string(),
                        }],
                    },
                },
            ],
            artifacts: vec![MantlepkgsArtifactBinding {
                role: "shared-foreign-graph".to_string(),
                path: "artifacts/shared.graph.json".to_string(),
                digest_blake3: HEX_A.to_string(),
                bytes: 1024,
            }],
            producer_receipt_digest_blake3: HEX_D.to_string(),
            shared_node_count: 12,
            source_requirement_count: 4,
            max_artifact_bytes: 536_870_912,
            non_claims: vec!["no reproducibility claim".to_string()],
        }
    }

    fn test_limits() -> ExecutionLimits {
        ExecutionLimits {
            timeout_ms: 30_000,
            poll_interval_ms: 10,
            teardown_timeout_ms: 1_000,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_MANTLEPKGS_JSON_BYTES,
            stderr_max_bytes: 1_048_576,
        }
    }

    struct MockRuntime {
        captured: Mutex<Option<ProcessInvocation>>,
        response: MantleProcessOutput,
    }

    impl MantleRuntime for MockRuntime {
        fn file_identity(
            &self,
            _path: &Path,
            _max_bytes: u64,
        ) -> kiln_provider_api::PortResult<kiln_types::ContentId> {
            kiln_types::ContentId::from_blake3_hex(HEX_A.to_string()).map_err(|err| {
                kiln_provider_api::PortFailure::domain(
                    "invalid_digest",
                    "file_identity",
                    format!("{err:?}"),
                )
            })
        }

        fn run(
            &mut self,
            invocation: &ProcessInvocation,
        ) -> kiln_provider_api::PortResult<MantleProcessOutput> {
            *self.captured.lock().expect("lock") = Some(invocation.clone());
            Ok(self.response.clone())
        }

        fn run_with_cancellation(
            &mut self,
            invocation: &ProcessInvocation,
            _cancellation: &std::sync::atomic::AtomicBool,
        ) -> kiln_provider_api::PortResult<MantleProcessOutput> {
            self.run(invocation)
        }

        fn read_log(
            &self,
            _path: &Path,
            _offset: usize,
            _max_bytes: usize,
            _total_bound: usize,
        ) -> kiln_provider_api::PortResult<(Vec<u8>, bool)> {
            Ok((Vec::new(), true))
        }
    }

    #[test]
    fn resolve_buildable_package_accepts_name_and_unambiguous_alias() {
        let catalog = sample_catalog();
        let by_name = resolve_buildable_package(&catalog, "zlib", MANTLEPKGS_SYSTEM_X86_64_LINUX)
            .expect("resolve by name");
        assert_eq!(by_name.name, "zlib");
        assert_eq!(by_name.root_node_id, "node-zlib-1");

        let by_alias =
            resolve_buildable_package(&catalog, "kiln-zlib", MANTLEPKGS_SYSTEM_X86_64_LINUX)
                .expect("resolve by alias");
        assert_eq!(by_alias, by_name);
    }

    #[test]
    fn resolve_buildable_package_rejects_blocked_and_ambiguous_alias() {
        let catalog = sample_catalog();
        let blocked = resolve_buildable_package(&catalog, "jq", MANTLEPKGS_SYSTEM_X86_64_LINUX);
        assert!(matches!(
            blocked,
            Err(MantlepkgsError::PackageBlocked { .. })
        ));

        let ambiguous =
            resolve_buildable_package(&catalog, "shared-alias", MANTLEPKGS_SYSTEM_X86_64_LINUX);
        assert!(matches!(
            ambiguous,
            Err(MantlepkgsError::AmbiguousAlias { .. })
        ));
    }

    #[test]
    fn validate_catalog_rejects_nix_store_prefix_and_traversal() {
        let mut bad_prefix = sample_catalog();
        bad_prefix.target_store_prefix = "/nix/store".to_string();
        assert!(matches!(
            validate_catalog(&bad_prefix),
            Err(MantlepkgsError::ForbiddenNixStorePrefix { .. })
        ));

        let mut bad_artifact = sample_catalog();
        bad_artifact.artifacts[0].path = "../escape.json".to_string();
        assert!(matches!(
            validate_catalog(&bad_artifact),
            Err(MantlepkgsError::PathTraversalRejected { .. })
        ));
    }

    #[test]
    fn build_invocations_reject_traversal_flag_injection_and_duplicate_outputs() {
        let limits = test_limits();
        let bad_gen = MantlepkgsGenerateRequest {
            manifest: PathBuf::from("../evil.ncl"),
            nix_program: PathBuf::from("/run/current-system/sw/bin/nix"),
            output_root: PathBuf::from("/tmp/out"),
            options: MantlepkgsCliOptions::default(),
        };
        assert!(matches!(
            build_generate_invocation(
                Path::new("/bin/mantle"),
                Path::new("/tmp"),
                &bad_gen,
                limits
            ),
            Err(MantlepkgsError::PathTraversalRejected { .. })
        ));

        let bad_flag = MantlepkgsPlanRequest {
            generation: PathBuf::from("/tmp/gen"),
            package: "--evil".to_string(),
            system: MANTLEPKGS_SYSTEM_X86_64_LINUX.to_string(),
            plan_out: PathBuf::from("/tmp/plan.json"),
            import_receipt_out: PathBuf::from("/tmp/import.json"),
            options: MantlepkgsCliOptions::default(),
        };
        assert!(matches!(
            build_plan_invocation(
                Path::new("/bin/mantle"),
                Path::new("/tmp"),
                &bad_flag,
                limits
            ),
            Err(MantlepkgsError::InvalidIdentifier { .. })
        ));

        let dup_out = MantlepkgsBuildRequest {
            generation: PathBuf::from("/tmp/gen"),
            package: "zlib".to_string(),
            system: MANTLEPKGS_SYSTEM_X86_64_LINUX.to_string(),
            source_bundle: PathBuf::from("/tmp/src.json"),
            source_bundle_blake3: HEX_A.to_string(),
            plan_out: PathBuf::from("/tmp/same.json"),
            import_receipt_out: PathBuf::from("/tmp/same.json"),
            receipt_out: PathBuf::from("/tmp/receipt.json"),
            signing_key: None,
            jobs: Some(2),
            offline: true,
            options: MantlepkgsCliOptions::default(),
        };
        assert!(matches!(
            build_build_invocation(
                Path::new("/bin/mantle"),
                Path::new("/tmp"),
                &dup_out,
                limits
            ),
            Err(MantlepkgsError::DuplicateOutputPath { .. })
        ));
    }

    #[test]
    fn mantlepkgs_verify_catalog_roundtrips_mock_runtime() {
        let catalog = sample_catalog();
        let json = serde_json::to_vec(&catalog).expect("serialize");
        let mut runtime = MockRuntime {
            captured: Mutex::new(None),
            response: MantleProcessOutput::Exited {
                process_status: Some(0),
                stdout: json,
                stderr: Vec::new(),
            },
        };
        let req = MantlepkgsVerifyRequest {
            generation: PathBuf::from("/tmp/gen"),
            options: MantlepkgsCliOptions {
                store: None,
                state_dir: None,
                store_prefix: Some(MANTLEPKGS_TARGET_STORE_PREFIX.to_string()),
                json: false,
            },
        };
        let verified = mantlepkgs_verify_catalog(
            &mut runtime,
            Path::new("/run/current-system/sw/bin/mantle"),
            Path::new("/tmp"),
            &req,
            test_limits(),
        )
        .expect("verify catalog");
        assert_eq!(verified, catalog);
        let invoked = runtime
            .captured
            .lock()
            .expect("lock")
            .clone()
            .expect("captured");
        assert!(invoked.args.contains(&OsString::from("verify")));
        assert!(invoked.args.contains(&OsString::from("--json")));
    }

    #[test]
    fn validates_committed_kiln_catalog_lock() {
        let raw = include_bytes!("../../../mantlepkgs/kiln-catalog.lock.json");
        let lock = parse_and_validate_catalog_lock_json(raw).expect("valid kiln catalog lock");
        assert_eq!(lock.target_store_prefix, MANTLEPKGS_TARGET_STORE_PREFIX);
        assert!(lock.cohorts.iter().any(|c| c.cohort == "kiln-core"));
    }
}
