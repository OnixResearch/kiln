use std::fmt;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

/// Canonical schema identifier for Nix-free OnixOS Mantle worker specs.
pub const MANTLE_WORKER_SPEC_SCHEMA: &str = "kiln.onixos-worker.mantle-spec.v1";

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
        }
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
}

impl fmt::Display for MantleWorkerSpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid mantle worker spec schema: expected {expected}, got {actual}")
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
    Ok(())
}

fn validate_claim_id(claim_id: &str) -> Result<(), MantleWorkerSpecError> {
    if claim_id.is_empty()
        || claim_id.len() > MAX_CLAIM_ID_BYTES
        || claim_id.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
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
        assert_eq!(spec.mantle_rust_cache_socket, DEFAULT_MANTLE_RUST_CACHE_SOCKET);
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

        let mut non_sock =
            OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        non_sock.mantle_rust_cache_socket = "/run/mantle-rust-cache/daemon.pid".to_string();
        assert_eq!(
            validate_worker_spec(&non_sock, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::InvalidCacheSocketPath {
                path: "/run/mantle-rust-cache/daemon.pid".to_string(),
            })
        );

        let mut bad_peers =
            OnixosMantleWorkerSpec::nix_free("claim-4125", 4125, SAMPLE_EXPIRES_MS);
        bad_peers.cas_peers_file = "/etc/kiln/../shadow.json".to_string();
        assert_eq!(
            validate_worker_spec(&bad_peers, SAMPLE_NOW_MS),
            Err(MantleWorkerSpecError::PathTraversalRejected {
                field: "cas_peers_file",
                path: "/etc/kiln/../shadow.json".to_string(),
            })
        );
    }
}
