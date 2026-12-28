//! Pure claim-fence binding and fail-closed fence policy enforcement for
//! speculative copy-on-write workspaces.
//!
//! Every check in this module is pure and deterministic: wall-clock time
//! (`now_ms: u64`) and the monotonic active fence floor (`min_active_fence: u64`)
//! are passed explicitly so no ambient clock or host I/O enters the policy core.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use cap_root_core::{InternalSymlinkTarget, RootRelativePath};
use kiln_provider_api::workspace_branch::WriteScopePolicySpec;
use serde::{Deserialize, Serialize};

use crate::policy::{PolicyError, WriteScopePolicy};

/// Exact ASCII hexadecimal length of a BLAKE3 claim identity.
pub const CLAIM_ID_HEX_LEN: usize = 64;
/// Linux `sockaddr_un.sun_path` usable byte limit (108 bytes minus NUL).
pub const MAX_UNIX_SOCKET_PATH_BYTES: usize = 107;

/// Typed fail-closed refusal returned by claim-fence enforcement before any
/// workspace state is mutated.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FencePolicyError {
    /// Current deterministic clock `now_ms` has reached or passed `expires_ms`.
    FenceExpired {
        claim_id: String,
        now_ms: u64,
        expires_ms: u64,
    },
    /// Sandbox `fence_epoch` is strictly older than the active monotonic fence floor.
    FenceSuperseded {
        claim_id: String,
        fence_epoch: u64,
        min_active_fence: u64,
    },
    /// Path or symlink target is outside the claim's allowed scope or violates confinement.
    ScopeDenied {
        path: String,
        policy_error: PolicyError,
    },
    /// Claim identity is not a valid 64-character hexadecimal digest.
    InvalidClaimIdentity { claim_id: String },
    /// `mantle_rust_cache_socket` is relative, contains `..`, contains NUL, or lacks a file name.
    CacheSocketTraversal { path: String },
}

impl FencePolicyError {
    /// Stable machine-readable error code for audit logs and UDS control responses.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::FenceExpired { .. } => "branchfs_fence_expired",
            Self::FenceSuperseded { .. } => "branchfs_fence_superseded",
            Self::ScopeDenied { .. } => "branchfs_fence_scope_denied",
            Self::InvalidClaimIdentity { .. } => "branchfs_invalid_claim_identity",
            Self::CacheSocketTraversal { .. } => "branchfs_cache_socket_traversal",
        }
    }
}

impl fmt::Display for FencePolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FenceExpired {
                claim_id,
                now_ms,
                expires_ms,
            } => write!(
                formatter,
                "claim fence '{claim_id}' expired (now_ms={now_ms} >= expires_ms={expires_ms})"
            ),
            Self::FenceSuperseded {
                claim_id,
                fence_epoch,
                min_active_fence,
            } => write!(
                formatter,
                "claim fence '{claim_id}' superseded (fence_epoch={fence_epoch} < min_active_fence={min_active_fence})"
            ),
            Self::ScopeDenied { path, policy_error } => write!(
                formatter,
                "fenced write scope denied for '{path}': {policy_error}"
            ),
            Self::InvalidClaimIdentity { claim_id } => write!(
                formatter,
                "claim identity '{claim_id}' must be exactly {CLAIM_ID_HEX_LEN} ASCII hex characters"
            ),
            Self::CacheSocketTraversal { path } => write!(
                formatter,
                "mantle_rust_cache_socket '{path}' must be an absolute path without '..' or NUL"
            ),
        }
    }
}

impl std::error::Error for FencePolicyError {}

/// Pure claim-fence binding attached to a fenced speculative sandbox.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClaimFenceBinding {
    /// Validated 64-hex Kiln claim identity.
    pub claim_id: String,
    /// Monotonic claim fence epoch granted by Kiln.
    pub fence_epoch: u64,
    /// Exclusive lease expiration timestamp in milliseconds since epoch (`now_ms < expires_ms`).
    pub expires_ms: u64,
    /// Allowed relative repository scopes granted by the claim fence.
    pub allowed_scopes: Vec<String>,
    /// Optional absolute host Unix socket path for a pre-warmed `mantle-rust-cache` daemon.
    #[serde(default)]
    pub mantle_rust_cache_socket: Option<PathBuf>,
}

impl ClaimFenceBinding {
    /// Construct and validate a [`ClaimFenceBinding`].
    ///
    /// # Errors
    /// Returns [`FencePolicyError::InvalidClaimIdentity`] if `claim_id` is not
    /// 64 ASCII hex characters, or [`FencePolicyError::CacheSocketTraversal`] if
    /// `mantle_rust_cache_socket` is relative, contains `..`, contains NUL, or
    /// has no terminal socket filename.
    pub fn new(
        claim_id: impl Into<String>,
        fence_epoch: u64,
        expires_ms: u64,
        allowed_scopes: Vec<String>,
        mantle_rust_cache_socket: Option<PathBuf>,
    ) -> Result<Self, FencePolicyError> {
        let binding = Self {
            claim_id: claim_id.into(),
            fence_epoch,
            expires_ms,
            allowed_scopes,
            mantle_rust_cache_socket,
        };
        binding.validate()?;
        Ok(binding)
    }

    /// Validate static structural invariants of this binding.
    ///
    /// # Errors
    /// Returns [`FencePolicyError::InvalidClaimIdentity`] or
    /// [`FencePolicyError::CacheSocketTraversal`].
    pub fn validate(&self) -> Result<(), FencePolicyError> {
        validate_claim_identity(&self.claim_id)?;
        if let Some(socket) = &self.mantle_rust_cache_socket {
            validate_cache_socket_path(socket)?;
        }
        Ok(())
    }

    /// Verify that this binding is structurally valid, unexpired at `now_ms`,
    /// and not superseded by `min_active_fence`.
    ///
    /// # Errors
    /// Returns [`FencePolicyError`] on invalid identity, invalid cache socket,
    /// expiry (`now_ms >= expires_ms`), or supersession
    /// (`fence_epoch < min_active_fence`).
    pub fn check_liveness(
        &self,
        now_ms: u64,
        min_active_fence: u64,
    ) -> Result<(), FencePolicyError> {
        self.validate()?;
        if now_ms >= self.expires_ms {
            return Err(FencePolicyError::FenceExpired {
                claim_id: self.claim_id.clone(),
                now_ms,
                expires_ms: self.expires_ms,
            });
        }
        if self.fence_epoch < min_active_fence {
            return Err(FencePolicyError::FenceSuperseded {
                claim_id: self.claim_id.clone(),
                fence_epoch: self.fence_epoch,
                min_active_fence,
            });
        }
        Ok(())
    }

    /// Verify only monotonic fence supersession (used when no explicit wall
    /// clock is supplied on legacy POSIX surfaces).
    ///
    /// # Errors
    /// Returns [`FencePolicyError::FenceSuperseded`] if `fence_epoch < min_active_fence`,
    /// or static validation errors.
    pub fn check_epoch(&self, min_active_fence: u64) -> Result<(), FencePolicyError> {
        self.validate()?;
        if self.fence_epoch < min_active_fence {
            return Err(FencePolicyError::FenceSuperseded {
                claim_id: self.claim_id.clone(),
                fence_epoch: self.fence_epoch,
                min_active_fence,
            });
        }
        Ok(())
    }

    /// Compile a [`WriteScopePolicy`] from this binding's `allowed_scopes` plus
    /// optional additional `denied_prefixes` and symlink policy.
    ///
    /// # Errors
    /// Returns [`FencePolicyError`] if static binding validation fails or any
    /// scope prefix fails `cap-root-core` lexical admission.
    pub fn compile_write_scope_policy(
        &self,
        denied_prefixes: Vec<String>,
        allow_internal_symlinks: bool,
    ) -> Result<WriteScopePolicy, FencePolicyError> {
        self.validate()?;
        let spec = WriteScopePolicySpec {
            allowed_prefixes: self.allowed_scopes.clone(),
            denied_prefixes,
            allow_internal_symlinks,
        };
        WriteScopePolicy::compile(&spec).map_err(|policy_error| FencePolicyError::ScopeDenied {
            path: "<policy>".to_string(),
            policy_error,
        })
    }

    /// Authorize a mutating path operation against liveness, monotonic fence
    /// epoch, and scope containment before any state is mutated.
    ///
    /// Fail-closed invariant: an empty `allowed_scopes` denies all writes
    /// (only an explicit `"."` scope grants whole-repository write access).
    ///
    /// # Errors
    /// Returns [`FencePolicyError`] on expiry, supersession, empty scope, or
    /// `cap-root-core` scope violation.
    pub fn authorize_write(
        &self,
        policy: &WriteScopePolicy,
        raw_path: impl AsRef<Path>,
        now_ms: u64,
        min_active_fence: u64,
    ) -> Result<RootRelativePath, FencePolicyError> {
        self.check_liveness(now_ms, min_active_fence)?;
        let raw_ref = raw_path.as_ref();
        if self.allowed_scopes.is_empty() {
            let rendered = raw_ref.to_string_lossy().into_owned();
            return Err(FencePolicyError::ScopeDenied {
                path: rendered.clone(),
                policy_error: PolicyError::OutsideAllowedScope { path: rendered },
            });
        }
        policy
            .admit_write(raw_ref)
            .map_err(|policy_error| FencePolicyError::ScopeDenied {
                path: raw_ref.to_string_lossy().into_owned(),
                policy_error,
            })
    }

    /// Authorize a symlink creation against liveness, monotonic fence epoch,
    /// write scope, and symlink target confinement before any state is mutated.
    ///
    /// # Errors
    /// Returns [`FencePolicyError`] on expiry, supersession, empty scope, or
    /// symlink confinement violation.
    pub fn authorize_symlink(
        &self,
        policy: &WriteScopePolicy,
        link_path: impl AsRef<Path>,
        raw_target: impl AsRef<Path>,
        now_ms: u64,
        min_active_fence: u64,
    ) -> Result<(RootRelativePath, InternalSymlinkTarget), FencePolicyError> {
        self.check_liveness(now_ms, min_active_fence)?;
        let link_ref = link_path.as_ref();
        if self.allowed_scopes.is_empty() {
            let rendered = link_ref.to_string_lossy().into_owned();
            return Err(FencePolicyError::ScopeDenied {
                path: rendered.clone(),
                policy_error: PolicyError::OutsideAllowedScope { path: rendered },
            });
        }
        policy
            .admit_symlink(link_ref, raw_target)
            .map_err(|policy_error| FencePolicyError::ScopeDenied {
                path: link_ref.to_string_lossy().into_owned(),
                policy_error,
            })
    }
}

/// Validate that `claim_id` is a canonical lowercase 64-character BLAKE3 hex digest.
///
/// # Errors
/// Returns [`FencePolicyError::InvalidClaimIdentity`] if invalid.
pub fn validate_claim_identity(claim_id: &str) -> Result<(), FencePolicyError> {
    kiln_types::Blake3Hex::new(claim_id).map(|_| ()).map_err(|_| {
        FencePolicyError::InvalidClaimIdentity {
            claim_id: claim_id.to_string(),
        }
    })
}

/// Validate that a `mantle-rust-cache` Unix socket path is absolute, has a
/// terminal file name, and contains neither `..` (`ParentDir`), backslashes,
/// NUL/control bytes, nor Unicode whitespace/format characters.
///
/// # Errors
/// Returns [`FencePolicyError::CacheSocketTraversal`] if validation fails.
pub fn validate_cache_socket_path(path: &Path) -> Result<(), FencePolicyError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.is_empty()
        || bytes.len() > MAX_UNIX_SOCKET_PATH_BYTES
        || bytes
            .iter()
            .any(|byte| *byte == 0 || *byte < 0x20 || *byte == 0x7f || *byte == b'\\')
    {
        return Err(FencePolicyError::CacheSocketTraversal {
            path: path.to_string_lossy().into_owned(),
        });
    }
    if let Some(as_str) = path.to_str()
        && as_str
            .chars()
            .any(crate::bounded_tree_cap::is_forbidden_unicode_format_or_ws)
    {
        return Err(FencePolicyError::CacheSocketTraversal {
            path: as_str.to_owned(),
        });
    }
    if !path.is_absolute() {
        return Err(FencePolicyError::CacheSocketTraversal {
            path: path.to_string_lossy().into_owned(),
        });
    }
    if path.file_name().is_none() {
        return Err(FencePolicyError::CacheSocketTraversal {
            path: path.to_string_lossy().into_owned(),
        });
    }
    if bytes
        .split(|byte| *byte == b'/')
        .any(|segment| segment == b"." || segment == b"..")
    {
        return Err(FencePolicyError::CacheSocketTraversal {
            path: path.to_string_lossy().into_owned(),
        });
    }
    for component in path.components() {
        match component {
            Component::ParentDir | Component::CurDir => {
                return Err(FencePolicyError::CacheSocketTraversal {
                    path: path.to_string_lossy().into_owned(),
                });
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_claim_id() -> String {
        "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90".to_string()
    }

    #[test]
    fn valid_claim_fence_binding_accepts_absolute_cache_socket() {
        let binding = ClaimFenceBinding::new(
            sample_claim_id(),
            5,
            10_000,
            vec!["crates/alpha".to_string()],
            Some(PathBuf::from("/run/mantle/rust-cache.sock")),
        )
        .unwrap_or_else(|_| unreachable!());

        assert!(binding.check_liveness(9_999, 5).is_ok());
        assert!(binding.check_liveness(0, 1).is_ok());
    }

    #[test]
    fn invalid_claim_identity_is_rejected() {
        for bad in [
            "",
            "short",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            "A1B2C3D4E5F60718293A4B5C6D7E8F90A1B2C3D4E5F60718293A4B5C6D7E8F90",
            "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90ff",
        ] {
            assert!(matches!(
                ClaimFenceBinding::new(bad, 1, 1000, vec!["crates/a".to_string()], None),
                Err(FencePolicyError::InvalidClaimIdentity { .. })
            ));
        }
    }

    #[test]
    fn relative_and_parent_traversal_cache_sockets_are_rejected() {
        for bad in [
            "relative/cache.sock",
            "./cache.sock",
            "/run/mantle/../etc/shadow",
            "/run/mantle/sub/../../escape.sock",
            "/run/./mantle/cache.sock",
            "/run/mantle/bad\ncache.sock",
            "/run/mantle/bad\u{00A0}cache.sock",
            "/run/mantle/bad\u{200B}cache.sock",
            "/run/mantle\\cache.sock",
            "/",
            "",
        ] {
            assert!(
                matches!(
                    ClaimFenceBinding::new(
                        sample_claim_id(),
                        1,
                        1000,
                        vec!["crates/a".to_string()],
                        Some(PathBuf::from(bad)),
                    ),
                    Err(FencePolicyError::CacheSocketTraversal { .. })
                ),
                "expected CacheSocketTraversal for '{bad}'"
            );
        }
        let oversized = format!("/{}", "s".repeat(MAX_UNIX_SOCKET_PATH_BYTES + 1));
        assert!(matches!(
            ClaimFenceBinding::new(
                sample_claim_id(),
                1,
                1000,
                vec!["crates/a".to_string()],
                Some(PathBuf::from(oversized)),
            ),
            Err(FencePolicyError::CacheSocketTraversal { .. })
        ));
    }

    #[test]
    fn expired_and_superseded_fences_fail_closed() {
        let binding = ClaimFenceBinding::new(
            sample_claim_id(),
            10,
            5_000,
            vec!["crates/alpha".to_string()],
            None,
        )
        .unwrap_or_else(|_| unreachable!());

        assert!(matches!(
            binding.check_liveness(5_000, 10),
            Err(FencePolicyError::FenceExpired {
                now_ms: 5_000,
                expires_ms: 5_000,
                ..
            })
        ));
        assert!(matches!(
            binding.check_liveness(4_999, 11),
            Err(FencePolicyError::FenceSuperseded {
                fence_epoch: 10,
                min_active_fence: 11,
                ..
            })
        ));
    }

    #[test]
    fn empty_allowed_scopes_fails_closed_even_though_write_policy_treats_empty_as_whole_repo() {
        let binding = ClaimFenceBinding::new(sample_claim_id(), 1, 1_000, Vec::new(), None)
            .unwrap_or_else(|_| unreachable!());
        let policy = binding
            .compile_write_scope_policy(Vec::new(), false)
            .unwrap_or_else(|_| unreachable!());
        assert!(matches!(
            binding.authorize_write(&policy, "crates/alpha/src/lib.rs", 100, 1),
            Err(FencePolicyError::ScopeDenied { .. })
        ));
    }
}
