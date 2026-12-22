use std::fmt;
use std::path::{Component, Path};

use kiln_types::is_valid_lowercase_blake3_hex;
use serde::{Deserialize, Serialize};

/// Canonical schema identifier for Nix-free OnixOS Mantle worker specs.
pub const MANTLE_WORKER_SPEC_SCHEMA: &str = "kiln.onixos-worker.mantle-spec.v1";

/// Canonical schema identifier for Nix-free OnixOS Mantle boot-audit reports.
pub const MANTLE_BOOT_AUDIT_REPORT_SCHEMA: &str = "kiln.onixos-worker.boot-audit-report.v1";

/// Canonical OnixOS Mantle CAS store root.
pub const DEFAULT_MANTLE_STORE_ROOT: &str = "/mantle/store";

/// Canonical Mantle Rust cache daemon Unix socket path.
pub const DEFAULT_MANTLE_RUST_CACHE_SOCKET: &str = "/run/mantle-rust-cache/daemon.sock";

/// Canonical Mantle CAS peers configuration path.
pub const DEFAULT_CAS_PEERS_FILE: &str = "/etc/kiln/mantle-cas-peers.json";

/// Legacy Nix store prefix explicitly forbidden in Nix-free worker specs.
const NIX_STORE_PREFIX: &str = "/nix/store";

/// Maximum permitted byte length for a Kiln claim identifier.
const MAX_CLAIM_ID_BYTES: usize = 128;

/// Bound Mantlepkgs catalog generation reference carried by a Nix-free OnixOS worker.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerMantlepkgsCatalogRef {
    pub catalog_identity_blake3: String,
    pub generation_dir: String,
    pub target_store_prefix: String,
}

/// Pure FCIS worker specification binding an active `kiln-fleet` claim fence
/// to the Nix-free OnixOS Mantle execution bridge.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixosMantleWorkerSpec {
    pub schema: String,
    pub claim_id: String,
    pub fence_epoch: u64,
    pub expires_ms: u64,
    pub mantle_store_root: String,
    pub mantle_rust_cache_socket: String,
    pub cas_peers_file: String,
    pub nix_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mantlepkgs_catalog: Option<WorkerMantlepkgsCatalogRef>,
}

impl OnixosMantleWorkerSpec {
    /// Construct a Nix-free worker spec with canonical OnixOS Mantle paths.
    #[must_use]
    pub fn nix_free(claim_id: impl Into<String>, fence_epoch: u64, expires_ms: u64) -> Self {
        Self {
            schema: MANTLE_WORKER_SPEC_SCHEMA.to_string(),
            claim_id: claim_id.into(),
            fence_epoch,
            expires_ms,
            mantle_store_root: DEFAULT_MANTLE_STORE_ROOT.to_string(),
            mantle_rust_cache_socket: DEFAULT_MANTLE_RUST_CACHE_SOCKET.to_string(),
            cas_peers_file: DEFAULT_CAS_PEERS_FILE.to_string(),
            nix_required: false,
            mantlepkgs_catalog: None,
        }
    }

    /// Attach a verified Mantlepkgs catalog generation to this Nix-free worker spec.
    #[must_use]
    pub fn with_mantlepkgs_catalog(
        mut self,
        catalog_identity_blake3: impl Into<String>,
        generation_dir: impl Into<String>,
    ) -> Self {
        self.mantlepkgs_catalog = Some(WorkerMantlepkgsCatalogRef {
            catalog_identity_blake3: catalog_identity_blake3.into(),
            generation_dir: generation_dir.into(),
            target_store_prefix: DEFAULT_MANTLE_STORE_ROOT.to_string(),
        });
        self
    }

    /// Validate this worker spec against an explicit clock timestamp (`now_ms`).
    pub fn validate(&self, now_ms: u64) -> Result<(), MantleWorkerSpecError> {
        validate_worker_spec(self, now_ms)
    }
}

/// Exhaustive error taxonomy for [`validate_worker_spec`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MantleWorkerSpecError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidClaimId {
        claim_id: String,
    },
    NonPositiveFenceEpoch,
    ExpiredClaimFence {
        expires_ms: u64,
        now_ms: u64,
    },
    NixRequiredForbidden,
    NixStoreRootRejected {
        path: String,
    },
    InvalidMantleStoreRoot {
        path: String,
    },
    PathTraversalRejected {
        field: &'static str,
        path: String,
    },
    InvalidCacheSocketPath {
        path: String,
    },
    InvalidCasPeersFile {
        path: String,
    },
    InvalidMantlepkgsCatalogDigest {
        digest: String,
    },
    InvalidMantlepkgsGenerationDir {
        path: String,
    },
}

impl fmt::Display for MantleWorkerSpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(
                    f,
                    "invalid mantle worker spec schema: expected {expected}, got {actual}"
                )
            }
            Self::InvalidClaimId { claim_id } => {
                write!(f, "invalid claim_id: {claim_id:?}")
            }
            Self::NonPositiveFenceEpoch => {
                write!(f, "fence_epoch must be greater than zero")
            }
            Self::ExpiredClaimFence { expires_ms, now_ms } => {
                write!(
                    f,
                    "claim fence expired: expires_ms={expires_ms} <= now_ms={now_ms}"
                )
            }
            Self::NixRequiredForbidden => {
                write!(f, "nix_required must be false for Nix-free Mantle workers")
            }
            Self::NixStoreRootRejected { path } => {
                write!(f, "legacy /nix/store root rejected: {path}")
            }
            Self::InvalidMantleStoreRoot { path } => {
                write!(
                    f,
                    "mantle_store_root must be {DEFAULT_MANTLE_STORE_ROOT} or a child under it: {path}"
                )
            }
            Self::PathTraversalRejected { field, path } => {
                write!(f, "path traversal rejected in {field}: {path}")
            }
            Self::InvalidCacheSocketPath { path } => {
                write!(f, "invalid mantle_rust_cache_socket path: {path}")
            }
            Self::InvalidCasPeersFile { path } => {
                write!(f, "invalid cas_peers_file path: {path}")
            }
            Self::InvalidMantlepkgsCatalogDigest { digest } => {
                write!(
                    f,
                    "invalid 64-hex lowercase BLAKE3 mantlepkgs catalog digest: {digest}"
                )
            }
            Self::InvalidMantlepkgsGenerationDir { path } => {
                write!(f, "invalid mantlepkgs generation_dir path: {path}")
            }
        }
    }
}

impl std::error::Error for MantleWorkerSpecError {}

/// Pure validation of [`OnixosMantleWorkerSpec`] with an explicit clock parameter `now_ms`.
pub fn validate_worker_spec(
    spec: &OnixosMantleWorkerSpec,
    now_ms: u64,
) -> Result<(), MantleWorkerSpecError> {
    if spec.schema != MANTLE_WORKER_SPEC_SCHEMA {
        return Err(MantleWorkerSpecError::InvalidSchema {
            expected: MANTLE_WORKER_SPEC_SCHEMA,
            actual: spec.schema.clone(),
        });
    }
    validate_claim_id(&spec.claim_id)?;
    if spec.fence_epoch == 0 {
        return Err(MantleWorkerSpecError::NonPositiveFenceEpoch);
    }
    if spec.expires_ms <= now_ms {
        return Err(MantleWorkerSpecError::ExpiredClaimFence {
            expires_ms: spec.expires_ms,
            now_ms,
        });
    }
    if spec.nix_required {
        return Err(MantleWorkerSpecError::NixRequiredForbidden);
    }
    validate_mantle_store_root(&spec.mantle_store_root)?;
    validate_cache_socket_path(&spec.mantle_rust_cache_socket)?;
    validate_cas_peers_file(&spec.cas_peers_file)?;
    if let Some(catalog) = &spec.mantlepkgs_catalog {
        validate_mantlepkgs_catalog_ref(catalog)?;
    }
    Ok(())
}

fn validate_mantlepkgs_catalog_ref(
    catalog: &WorkerMantlepkgsCatalogRef,
) -> Result<(), MantleWorkerSpecError> {
    if !is_valid_lowercase_blake3_hex(&catalog.catalog_identity_blake3) {
        return Err(MantleWorkerSpecError::InvalidMantlepkgsCatalogDigest {
            digest: catalog.catalog_identity_blake3.clone(),
        });
    }
    if catalog.target_store_prefix.starts_with(NIX_STORE_PREFIX) {
        return Err(MantleWorkerSpecError::NixStoreRootRejected {
            path: catalog.target_store_prefix.clone(),
        });
    }
    if catalog.target_store_prefix != DEFAULT_MANTLE_STORE_ROOT {
        return Err(MantleWorkerSpecError::InvalidMantleStoreRoot {
            path: catalog.target_store_prefix.clone(),
        });
    }
    if has_traversal_or_nul(&catalog.generation_dir) {
        return Err(MantleWorkerSpecError::PathTraversalRejected {
            field: "mantlepkgs_catalog.generation_dir",
            path: catalog.generation_dir.clone(),
        });
    }
    if catalog.generation_dir.starts_with(NIX_STORE_PREFIX)
        || !Path::new(&catalog.generation_dir).is_absolute()
    {
        return Err(MantleWorkerSpecError::InvalidMantlepkgsGenerationDir {
            path: catalog.generation_dir.clone(),
        });
    }
    Ok(())
}

fn validate_claim_id(claim_id: &str) -> Result<(), MantleWorkerSpecError> {
    if claim_id.is_empty()
        || claim_id.len() > MAX_CLAIM_ID_BYTES
        || claim_id
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(MantleWorkerSpecError::InvalidClaimId {
            claim_id: claim_id.to_string(),
        });
    }
    Ok(())
}

fn has_traversal_or_nul(path: &str) -> bool {
    path.contains('\0')
        || path.contains("//")
        || Path::new(path)
            .components()
            .any(|component| matches!(component, Component::ParentDir))
}

fn validate_mantle_store_root(path: &str) -> Result<(), MantleWorkerSpecError> {
    if path.starts_with(NIX_STORE_PREFIX) {
        return Err(MantleWorkerSpecError::NixStoreRootRejected {
            path: path.to_string(),
        });
    }
    if has_traversal_or_nul(path) {
        return Err(MantleWorkerSpecError::PathTraversalRejected {
            field: "mantle_store_root",
            path: path.to_string(),
        });
    }
    let valid_root = path == DEFAULT_MANTLE_STORE_ROOT
        || path
            .strip_prefix("/mantle/store/")
            .is_some_and(|suffix| !suffix.trim().is_empty());
    if !valid_root {
        return Err(MantleWorkerSpecError::InvalidMantleStoreRoot {
            path: path.to_string(),
        });
    }
    Ok(())
}

fn validate_cache_socket_path(path: &str) -> Result<(), MantleWorkerSpecError> {
    if has_traversal_or_nul(path) {
        return Err(MantleWorkerSpecError::PathTraversalRejected {
            field: "mantle_rust_cache_socket",
            path: path.to_string(),
        });
    }
    if path.starts_with(NIX_STORE_PREFIX) {
        return Err(MantleWorkerSpecError::InvalidCacheSocketPath {
            path: path.to_string(),
        });
    }
    let fs_path = Path::new(path);
    let has_sock_name = fs_path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".sock"))
        .is_some_and(|stem| !stem.is_empty());
    let allowed_dir = path.starts_with("/run/") || path.starts_with("/var/run/");
    if !fs_path.is_absolute() || !allowed_dir || !has_sock_name {
        return Err(MantleWorkerSpecError::InvalidCacheSocketPath {
            path: path.to_string(),
        });
    }
    Ok(())
}

fn validate_cas_peers_file(path: &str) -> Result<(), MantleWorkerSpecError> {
    if has_traversal_or_nul(path) {
        return Err(MantleWorkerSpecError::PathTraversalRejected {
            field: "cas_peers_file",
            path: path.to_string(),
        });
    }
    if path.starts_with(NIX_STORE_PREFIX) {
        return Err(MantleWorkerSpecError::InvalidCasPeersFile {
            path: path.to_string(),
        });
    }
    let fs_path = Path::new(path);
    let has_json_name = fs_path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".json"))
        .is_some_and(|stem| !stem.is_empty());
    if !fs_path.is_absolute() || !has_json_name {
        return Err(MantleWorkerSpecError::InvalidCasPeersFile {
            path: path.to_string(),
        });
    }
    Ok(())
}

/// Observed boot-time facts from a booted Nix-free OnixOS Mantle worker.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleWorkerBootAudit {
    pub mantle_store_mounted: bool,
    pub rust_cache_socket_ready: bool,
    pub herdr_active: bool,
    pub branchfs_fuse_ready: bool,
    pub nix_daemon_absent: bool,
    #[serde(default)]
    pub failed_services: Vec<String>,
}

/// Exhaustive boot-audit gate verdict for a Nix-free OnixOS Mantle worker.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum MantleWorkerBootVerdict {
    Ready,
    NixContaminationDetected,
    MantleStoreUnmounted,
    ServiceNotReady(Vec<String>),
    InvalidSpec(String),
}

impl MantleWorkerBootVerdict {
    /// Returns `true` only when every Nix-free boot gate passed.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        match self {
            Self::Ready => true,
            Self::NixContaminationDetected
            | Self::MantleStoreUnmounted
            | Self::ServiceNotReady(_)
            | Self::InvalidSpec(_) => false,
        }
    }
}

impl fmt::Display for MantleWorkerBootVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ready => write!(f, "ready"),
            Self::NixContaminationDetected => write!(f, "nix_contamination_detected"),
            Self::MantleStoreUnmounted => write!(f, "mantle_store_unmounted"),
            Self::ServiceNotReady(services) => {
                write!(f, "service_not_ready({})", services.join(", "))
            }
            Self::InvalidSpec(reason) => write!(f, "invalid_spec({reason})"),
        }
    }
}

/// Serializable report emitted by `kiln-onixos-worker boot-audit --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleWorkerBootAuditReport {
    pub schema: String,
    pub claim_id: String,
    pub fence_epoch: u64,
    pub now_ms: u64,
    pub ready: bool,
    pub verdict: MantleWorkerBootVerdict,
}

/// Parsed CLI options for `kiln-onixos-worker boot-audit`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BootAuditArgs {
    pub spec_json: String,
    pub audit_json: String,
    pub now_ms: Option<u64>,
    pub json: bool,
}

/// Parse `boot-audit` CLI arguments without side effects.
pub fn parse_boot_audit_args(args: &[String]) -> Result<BootAuditArgs, String> {
    let mut spec_json: Option<String> = None;
    let mut audit_json: Option<String> = None;
    let mut now_ms: Option<u64> = None;
    let mut json = false;
    let mut iter = args.iter();

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--spec-json" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "boot-audit: --spec-json requires a path".to_string())?;
                if spec_json.replace(value.clone()).is_some() {
                    return Err("boot-audit: duplicate --spec-json flag".to_string());
                }
            }
            "--audit-json" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "boot-audit: --audit-json requires a path".to_string())?;
                if audit_json.replace(value.clone()).is_some() {
                    return Err("boot-audit: duplicate --audit-json flag".to_string());
                }
            }
            "--now-ms" => {
                let raw = iter.next().ok_or_else(|| {
                    "boot-audit: --now-ms requires an integer timestamp".to_string()
                })?;
                let parsed = raw
                    .parse::<u64>()
                    .map_err(|_| format!("boot-audit: invalid --now-ms value: {raw}"))?;
                if now_ms.replace(parsed).is_some() {
                    return Err("boot-audit: duplicate --now-ms flag".to_string());
                }
            }
            "--json" => {
                json = true;
            }
            unknown => {
                return Err(format!("boot-audit: unknown argument: {unknown}"));
            }
        }
    }

    let spec_json =
        spec_json.ok_or_else(|| "boot-audit: missing required --spec-json <path>".to_string())?;
    let audit_json =
        audit_json.ok_or_else(|| "boot-audit: missing required --audit-json <path>".to_string())?;

    Ok(BootAuditArgs {
        spec_json,
        audit_json,
        now_ms,
        json,
    })
}

/// Evaluate observed boot facts against an [`OnixosMantleWorkerSpec`] at `now_ms`.
#[must_use]
pub fn evaluate_mantle_boot_audit(
    spec: &OnixosMantleWorkerSpec,
    audit: &MantleWorkerBootAudit,
    now_ms: u64,
) -> MantleWorkerBootVerdict {
    if let Err(error) = validate_worker_spec(spec, now_ms) {
        return MantleWorkerBootVerdict::InvalidSpec(error.to_string());
    }
    if !audit.nix_daemon_absent {
        return MantleWorkerBootVerdict::NixContaminationDetected;
    }
    if !audit.mantle_store_mounted {
        return MantleWorkerBootVerdict::MantleStoreUnmounted;
    }

    let mut not_ready = Vec::new();
    if !audit.rust_cache_socket_ready {
        not_ready.push("mantle-rust-cache".to_string());
    }
    if !audit.herdr_active {
        not_ready.push("herdr".to_string());
    }
    if !audit.branchfs_fuse_ready {
        not_ready.push("kiln-branchfs-fuse".to_string());
    }
    for service in &audit.failed_services {
        let trimmed = service.trim();
        if !trimmed.is_empty() && !not_ready.iter().any(|existing| existing == trimmed) {
            not_ready.push(trimmed.to_string());
        }
    }
    if !not_ready.is_empty() {
        return MantleWorkerBootVerdict::ServiceNotReady(not_ready);
    }

    MantleWorkerBootVerdict::Ready
}

/// Build a full serializable [`MantleWorkerBootAuditReport`].
#[must_use]
pub fn build_boot_audit_report(
    spec: &OnixosMantleWorkerSpec,
    audit: &MantleWorkerBootAudit,
    now_ms: u64,
) -> MantleWorkerBootAuditReport {
    let verdict = evaluate_mantle_boot_audit(spec, audit, now_ms);
    let ready = verdict.is_ready();
    MantleWorkerBootAuditReport {
        schema: MANTLE_BOOT_AUDIT_REPORT_SCHEMA.to_string(),
        claim_id: spec.claim_id.clone(),
        fence_epoch: spec.fence_epoch,
        now_ms,
        ready,
        verdict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_NOW_MS: u64 = 1_796_499_120_000;
    const SAMPLE_EXPIRES_MS: u64 = SAMPLE_NOW_MS + 3_600_000;

    #[test]
    fn valid_nix_free_worker_spec_passes_validation() {
        let spec = OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        assert!(!spec.nix_required);
        assert_eq!(spec.mantle_store_root, DEFAULT_MANTLE_STORE_ROOT);
        assert_eq!(
            spec.mantle_rust_cache_socket,
            DEFAULT_MANTLE_RUST_CACHE_SOCKET
        );
        assert_eq!(spec.cas_peers_file, DEFAULT_CAS_PEERS_FILE);
        assert_eq!(spec.validate(SAMPLE_NOW_MS), Ok(()));
    }

    #[test]
    fn expired_claim_fence_is_rejected() {
        let spec = OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_NOW_MS);
        assert_eq!(
            validate_worker_spec(&spec, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::ExpiredClaimFence {
                expires_ms: SAMPLE_NOW_MS,
                now_ms: SAMPLE_NOW_MS,
            })
        );

        let past_spec = OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_NOW_MS - 1);
        assert_eq!(
            validate_worker_spec(&past_spec, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::ExpiredClaimFence {
                expires_ms: SAMPLE_NOW_MS - 1,
                now_ms: SAMPLE_NOW_MS,
            })
        );
    }

    #[test]
    fn bad_store_root_and_nix_required_are_rejected() {
        let mut nix_root = OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        nix_root.mantle_store_root = "/nix/store".to_string();
        assert_eq!(
            validate_worker_spec(&nix_root, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::NixStoreRootRejected {
                path: "/nix/store".to_string(),
            })
        );

        let mut traversal_root =
            OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        traversal_root.mantle_store_root = "/mantle/store/../etc".to_string();
        assert_eq!(
            validate_worker_spec(&traversal_root, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::PathTraversalRejected {
                field: "mantle_store_root",
                path: "/mantle/store/../etc".to_string(),
            })
        );

        let mut wrong_root =
            OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        wrong_root.mantle_store_root = "/tmp/store".to_string();
        assert_eq!(
            validate_worker_spec(&wrong_root, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::InvalidMantleStoreRoot {
                path: "/tmp/store".to_string(),
            })
        );

        let mut nix_required =
            OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        nix_required.nix_required = true;
        assert_eq!(
            validate_worker_spec(&nix_required, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::NixRequiredForbidden)
        );
    }

    #[test]
    fn bad_cache_socket_and_peers_file_are_rejected() {
        let mut relative_sock =
            OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        relative_sock.mantle_rust_cache_socket = "daemon.sock".to_string();
        assert_eq!(
            validate_worker_spec(&relative_sock, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::InvalidCacheSocketPath {
                path: "daemon.sock".to_string(),
            })
        );

        let mut traversal_sock =
            OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        traversal_sock.mantle_rust_cache_socket = "/run/../tmp/daemon.sock".to_string();
        assert_eq!(
            validate_worker_spec(&traversal_sock, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::PathTraversalRejected {
                field: "mantle_rust_cache_socket",
                path: "/run/../tmp/daemon.sock".to_string(),
            })
        );

        let mut non_sock = OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        non_sock.mantle_rust_cache_socket = "/run/mantle-rust-cache/daemon.pid".to_string();
        assert_eq!(
            validate_worker_spec(&non_sock, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::InvalidCacheSocketPath {
                path: "/run/mantle-rust-cache/daemon.pid".to_string(),
            })
        );

        let mut bad_peers = OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        bad_peers.cas_peers_file = "/etc/kiln/../shadow.json".to_string();
        assert_eq!(
            validate_worker_spec(&bad_peers, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::PathTraversalRejected {
                field: "cas_peers_file",
                path: "/etc/kiln/../shadow.json".to_string(),
            })
        );
    }

    fn healthy_boot_audit() -> MantleWorkerBootAudit {
        MantleWorkerBootAudit {
            mantle_store_mounted: true,
            rust_cache_socket_ready: true,
            herdr_active: true,
            branchfs_fuse_ready: true,
            nix_daemon_absent: true,
            failed_services: Vec::new(),
        }
    }

    #[test]
    fn boot_audit_evaluator_covers_every_verdict_and_report_roundtrip()
    -> Result<(), Box<dyn std::error::Error>> {
        let spec = OnixosMantleWorkerSpec::nix_free("claim-4135", 4135, SAMPLE_EXPIRES_MS);
        let report = build_boot_audit_report(&spec, &healthy_boot_audit(), SAMPLE_NOW_MS);
        assert!(report.ready);
        assert_eq!(report.verdict, MantleWorkerBootVerdict::Ready);
        let report_json = serde_json::to_string(&report)?;
        let report_back: MantleWorkerBootAuditReport = serde_json::from_str(&report_json)?;
        assert_eq!(report, report_back);

        let mut nix_present = healthy_boot_audit();
        nix_present.nix_daemon_absent = false;
        assert_eq!(
            evaluate_mantle_boot_audit(&spec, &nix_present, SAMPLE_NOW_MS),
            MantleWorkerBootVerdict::NixContaminationDetected
        );

        let mut unmounted = healthy_boot_audit();
        unmounted.mantle_store_mounted = false;
        assert_eq!(
            evaluate_mantle_boot_audit(&spec, &unmounted, SAMPLE_NOW_MS),
            MantleWorkerBootVerdict::MantleStoreUnmounted
        );

        let mut degraded = healthy_boot_audit();
        degraded.rust_cache_socket_ready = false;
        degraded.herdr_active = false;
        degraded.branchfs_fuse_ready = false;
        degraded.failed_services = vec!["mantle-cas-sync".to_string(), "herdr".to_string()];
        assert_eq!(
            evaluate_mantle_boot_audit(&spec, &degraded, SAMPLE_NOW_MS),
            MantleWorkerBootVerdict::ServiceNotReady(vec![
                "mantle-rust-cache".to_string(),
                "herdr".to_string(),
                "kiln-branchfs-fuse".to_string(),
                "mantle-cas-sync".to_string(),
            ])
        );

        let expired_verdict =
            evaluate_mantle_boot_audit(&spec, &healthy_boot_audit(), SAMPLE_EXPIRES_MS);
        assert!(matches!(
            expired_verdict,
            MantleWorkerBootVerdict::InvalidSpec(_)
        ));
        assert!(!expired_verdict.is_ready());
        Ok(())
    }

    #[test]
    fn boot_audit_arg_parser_accepts_valid_and_rejects_malformed_flags() {
        let valid = vec![
            "--spec-json".to_string(),
            "/tmp/spec.json".to_string(),
            "--audit-json".to_string(),
            "/tmp/audit.json".to_string(),
            "--now-ms".to_string(),
            "1796499120000".to_string(),
            "--json".to_string(),
        ];
        assert_eq!(
            parse_boot_audit_args(&valid),
            Ok(BootAuditArgs {
                spec_json: "/tmp/spec.json".to_string(),
                audit_json: "/tmp/audit.json".to_string(),
                now_ms: Some(1_796_499_120_000),
                json: true,
            })
        );

        let missing_audit = vec!["--spec-json".to_string(), "/tmp/spec.json".to_string()];
        assert!(parse_boot_audit_args(&missing_audit).is_err());

        let bad_now = vec![
            "--spec-json".to_string(),
            "/tmp/spec.json".to_string(),
            "--audit-json".to_string(),
            "/tmp/audit.json".to_string(),
            "--now-ms".to_string(),
            "not-a-number".to_string(),
        ];
        assert!(parse_boot_audit_args(&bad_now).is_err());

        let unknown = vec![
            "--spec-json".to_string(),
            "/tmp/spec.json".to_string(),
            "--audit-json".to_string(),
            "/tmp/audit.json".to_string(),
            "--bogus".to_string(),
        ];
        assert!(parse_boot_audit_args(&unknown).is_err());
    }

    #[test]
    fn worker_spec_validates_mantlepkgs_catalog_binding_and_rejects_nix_paths() {
        let valid_digest = "6278071b597671dff9568a63588774eb6c588a16832eb0fef78c43b8c6f6d5f7";
        let spec = OnixosMantleWorkerSpec::nix_free("claim-mp-1", 4, SAMPLE_EXPIRES_MS)
            .with_mantlepkgs_catalog(
                valid_digest,
                "/var/lib/kiln-mantle/mantlepkgs/generations/kiln-core/6278071b597671dff9568a63588774eb6c588a16832eb0fef78c43b8c6f6d5f7",
            );
        assert_eq!(spec.validate(SAMPLE_NOW_MS), Ok(()));

        let mut bad_prefix = spec.clone();
        if let Some(cat) = &mut bad_prefix.mantlepkgs_catalog {
            cat.target_store_prefix = "/nix/store".to_string();
        }
        assert!(matches!(
            bad_prefix.validate(SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::NixStoreRootRejected { .. })
        ));

        let mut bad_digest = spec.clone();
        if let Some(cat) = &mut bad_digest.mantlepkgs_catalog {
            cat.catalog_identity_blake3 = "not-blake3".to_string();
        }
        assert!(matches!(
            bad_digest.validate(SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::InvalidMantlepkgsCatalogDigest { .. })
        ));

        let mut bad_gen = spec;
        if let Some(cat) = &mut bad_gen.mantlepkgs_catalog {
            cat.generation_dir = "/var/lib/kiln/../escape".to_string();
        }
        assert!(matches!(
            bad_gen.validate(SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::PathTraversalRejected { .. })
        ));
    }
}
