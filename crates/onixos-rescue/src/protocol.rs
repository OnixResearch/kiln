//! Pure fail-closed wire protocol contract for `/onix/rescue/1`.

use std::fmt;

use onix_fleet_wire_core::{DiskHealthReport, is_canonical_blake3_hex, validate_nix_store_path};
use serde::{Deserialize, Serialize};

/// Canonical Iroh ALPN for OnixOS out-of-band rescue operations.
pub const RESCUE_ALPN: &[u8] = b"/onix/rescue/1";
/// Canonical UTF-8 Iroh ALPN string for OnixOS out-of-band rescue operations.
pub const RESCUE_ALPN_STR: &str = "/onix/rescue/1";
/// Canonical transport policy string enforcing strictly authenticated Iroh QUIC transport.
pub const RESCUE_TRANSPORT_POLICY_IROH_ONLY: &str = "iroh_only";
/// Canonical schema identifier for `onixos-rescue-sync.nu` allowlist documents.
pub const RESCUE_ALLOWLIST_V1_SCHEMA: &str = "onix.rescue-allowlist.v1";
/// Legacy/unauthenticated HTTP port explicitly forbidden on the rescue UDP endpoint.
pub const FORBIDDEN_RESCUE_HTTP_PORT: u16 = 7782;
/// Default UDP port for the Iroh QUIC rescue endpoint.
pub const DEFAULT_RESCUE_UDP_PORT: u16 = 9429;
/// Default Ed25519 peer allowlist JSON path.
pub const DEFAULT_ALLOWLIST_PATH: &str = "/var/lib/onixos-rescue/allowlist.json";
/// Default Iroh Ed25519 secret key path.
pub const DEFAULT_SECRET_KEY_PATH: &str = "/var/lib/onixos-rescue/iroh-secret.key";
/// Default exclusive GC lock path shared with `onixos-gc` and `onixos-converged`.
pub const DEFAULT_GC_LOCK_PATH: &str = "/nix/var/onixos/gc.lock";
/// Default active system symlink path.
pub const DEFAULT_CURRENT_SYSTEM_PATH: &str = "/run/current-system";
/// Default NixOS system profile directory.
pub const DEFAULT_SYSTEM_PROFILES_DIR: &str = "/nix/var/nix/profiles";
/// Default NixOS system profile name inside `DEFAULT_SYSTEM_PROFILES_DIR`.
pub const DEFAULT_SYSTEM_PROFILE_NAME: &str = "system";
/// Default blessed-generation JSON state file path.
pub const DEFAULT_BLESSED_GENERATION_PATH: &str = "/var/lib/onixos-boot/blessed-generation.json";
/// Default rollback-attempts guard state file path.
pub const DEFAULT_ROLLBACK_ATTEMPTS_PATH: &str = "/var/lib/onixos-boot/rollback-attempts";
/// Default systemd-boot loader entries directory.
pub const DEFAULT_BOOT_ENTRIES_DIR: &str = "/boot/loader/entries";
/// Default GRUB configuration file path.
pub const DEFAULT_GRUB_CFG_PATH: &str = "/boot/grub/grub.cfg";

/// Strict single-frame wire payload ceiling (64 KiB).
pub const MAX_RESCUE_FRAME_BYTES: u64 = 64 * 1024;
/// Maximum number of rollback attempts permitted by the rescue guard.
pub const MAX_ROLLBACK_ATTEMPTS: u32 = 1;
/// QUIC application close code returned immediately to unallowlisted peers.
pub const PEER_DENIED_CLOSE_CODE: u32 = 403;
/// Maximum allowlisted peer keys admitted in `allowlist.json`.
pub const MAX_ALLOWLIST_PEERS: u64 = 256;
/// Maximum byte size of `allowlist.json` (64 KiB).
pub const MAX_ALLOWLIST_FILE_BYTES: u64 = 64 * 1024;
/// Maximum byte size of small JSON state files (`blessed-generation.json`, `rollback-attempts`).
pub const MAX_STATE_FILE_BYTES: u64 = 64 * 1024;
/// Maximum byte size of `/boot/grub/grub.cfg` read for boot entry verification (2 MiB).
pub const MAX_BOOT_CFG_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum number of `.conf` files scanned under `/boot/loader/entries`.
pub const MAX_BOOT_ENTRY_FILES: u64 = 512;
/// Maximum number of entries scanned under `/nix/var/nix/profiles`.
pub const MAX_PROFILE_LINKS: u64 = 1_024;
/// Default maximum concurrent rescue RPC streams per server.
pub const DEFAULT_MAX_CONCURRENT_STREAMS: u64 = 4;
/// Default per-stream slowloris request-read deadline in seconds.
pub const DEFAULT_REQUEST_READ_TIMEOUT_SECS: u64 = 10;
/// Default idle connection close deadline in seconds.
pub const DEFAULT_IDLE_CONNECTION_TIMEOUT_SECS: u64 = 30;
/// Default end-to-end RPC execution timeout in seconds.
pub const DEFAULT_RPC_TIMEOUT_SECS: u64 = 120;

const BYTES_PER_MIB: u64 = 1024 * 1024;

/// Fail-closed error type for all `onixos-rescue` protocol, allowlist, host, and transport layers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RescueError {
    EmptyAllowlist,
    InvalidAllowlist { reason: String },
    InvalidSecretKey { reason: String },
    InvalidBounds { reason: String },
    InvalidRequest { reason: String },
    SymlinkRejected { path: String },
    InputTooLarge { path: String, max: u64 },
    StateCorrupt { path: String, detail: String },
    GcLockBusy { path: String },
    RollbackTargetNotAuthorized { target: String },
    RollbackAttemptsExceeded { used: u32, max: u32 },
    BootEntryNotFound { target: String },
    RebootGenerationMismatch { expected: String, provided: String },
    CommandFailed { program: String, detail: String },
    FrameTooLarge { len: u64, max: u64 },
    Deadline,
    Io { path: String, detail: String },
    Transport { detail: String },
}

impl RescueError {
    /// Stable machine-readable error code for structured [`RescueResponse::Error`] frames.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::EmptyAllowlist => "empty_allowlist",
            Self::InvalidAllowlist { .. } => "invalid_allowlist",
            Self::InvalidSecretKey { .. } => "invalid_secret_key",
            Self::InvalidBounds { .. } => "invalid_bounds",
            Self::InvalidRequest { .. } => "invalid_request",
            Self::SymlinkRejected { .. } => "symlink_rejected",
            Self::InputTooLarge { .. } => "input_too_large",
            Self::StateCorrupt { .. } => "state_corrupt",
            Self::GcLockBusy { .. } => "gc_lock_busy",
            Self::RollbackTargetNotAuthorized { .. } => "rollback_target_not_authorized",
            Self::RollbackAttemptsExceeded { .. } => "rollback_attempts_exceeded",
            Self::BootEntryNotFound { .. } => "boot_entry_not_found",
            Self::RebootGenerationMismatch { .. } => "reboot_generation_mismatch",
            Self::CommandFailed { .. } => "command_failed",
            Self::FrameTooLarge { .. } => "frame_too_large",
            Self::Deadline => "deadline",
            Self::Io { .. } => "io_error",
            Self::Transport { .. } => "transport_error",
        }
    }
}

impl fmt::Display for RescueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyAllowlist => write!(f, "rescue peer allowlist must not be empty"),
            Self::InvalidAllowlist { reason } => write!(f, "invalid rescue allowlist: {reason}"),
            Self::InvalidSecretKey { reason } => write!(f, "invalid rescue secret key: {reason}"),
            Self::InvalidBounds { reason } => write!(f, "invalid rescue bounds: {reason}"),
            Self::InvalidRequest { reason } => write!(f, "invalid rescue request: {reason}"),
            Self::SymlinkRejected { path } => {
                write!(f, "refusing symlink or non-regular path '{path}'")
            }
            Self::InputTooLarge { path, max } => {
                write!(f, "file '{path}' exceeds maximum {max} bytes")
            }
            Self::StateCorrupt { path, detail } => {
                write!(f, "corrupt state file '{path}': {detail}")
            }
            Self::GcLockBusy { path } => {
                write!(f, "GC exclusive lock '{path}' is already held")
            }
            Self::RollbackTargetNotAuthorized { target } => write!(
                f,
                "rollback target '{target}' does not match blessed generation or allowed system profile"
            ),
            Self::RollbackAttemptsExceeded { used, max } => write!(
                f,
                "rollback attempt cap exceeded ({used}/{max} attempts used)"
            ),
            Self::BootEntryNotFound { target } => write!(
                f,
                "no verified GRUB or bootctl boot entry found for '{target}'"
            ),
            Self::RebootGenerationMismatch { expected, provided } => write!(
                f,
                "reboot confirm_generation '{provided}' does not match active system '{expected}'"
            ),
            Self::CommandFailed { program, detail } => {
                write!(f, "command '{program}' failed: {detail}")
            }
            Self::FrameTooLarge { len, max } => {
                write!(f, "wire frame length {len} exceeds maximum {max} bytes")
            }
            Self::Deadline => write!(f, "rescue RPC deadline expired"),
            Self::Io { path, detail } => write!(f, "I/O error on '{path}': {detail}"),
            Self::Transport { detail } => write!(f, "rescue transport error: {detail}"),
        }
    }
}

impl std::error::Error for RescueError {}

/// Bounded rescue RPC requests accepted over `/onix/rescue/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum RescueRequest {
    Status,
    Gc {
        dry_run: bool,
        min_free_mb: Option<u64>,
    },
    Rollback {
        target_generation: String,
        dry_run: bool,
    },
    Reboot {
        confirm_generation: String,
    },
}

impl RescueRequest {
    /// Fail-closed validation of wire request parameters before touching host state.
    ///
    /// # Errors
    /// Returns [`RescueError::InvalidRequest`] on invalid store paths or overflowing bounds.
    pub fn validate(&self) -> Result<(), RescueError> {
        match self {
            Self::Status => Ok(()),
            Self::Gc { min_free_mb, .. } => {
                if let Some(mb) = min_free_mb {
                    if *mb == 0 {
                        return Err(RescueError::InvalidRequest {
                            reason: "min_free_mb must be >= 1 when specified".to_owned(),
                        });
                    }
                    if mb.checked_mul(BYTES_PER_MIB).is_none() {
                        return Err(RescueError::InvalidRequest {
                            reason: "min_free_mb overflows byte count".to_owned(),
                        });
                    }
                }
                Ok(())
            }
            Self::Rollback {
                target_generation, ..
            } => validate_nix_store_path(target_generation).map_err(|err| {
                RescueError::InvalidRequest {
                    reason: format!("invalid target_generation: {err}"),
                }
            }),
            Self::Reboot { confirm_generation } => validate_nix_store_path(confirm_generation)
                .map_err(|err| RescueError::InvalidRequest {
                    reason: format!("invalid confirm_generation: {err}"),
                }),
        }
    }
}

/// Persisted blessed-generation metadata from `/var/lib/onixos-boot/blessed-generation.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlessedGenerationState {
    #[serde(alias = "store_path", alias = "system_path")]
    pub generation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation_blake3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blessed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

impl BlessedGenerationState {
    /// Validate that the blessed generation is a canonical Nix store path and any
    /// optional BLAKE3 digest is canonical lowercase 64-hex.
    ///
    /// # Errors
    /// Returns [`RescueError::StateCorrupt`] on invalid fields.
    pub fn validate(&self, path: &str) -> Result<(), RescueError> {
        validate_nix_store_path(&self.generation).map_err(|err| RescueError::StateCorrupt {
            path: path.to_owned(),
            detail: format!("invalid blessed generation store path: {err}"),
        })?;
        if let Some(digest) = &self.generation_blake3
            && !is_canonical_blake3_hex(digest)
        {
            return Err(RescueError::StateCorrupt {
                path: path.to_owned(),
                detail: "generation_blake3 must be canonical lowercase 64-hex".to_owned(),
            });
        }
        Ok(())
    }
}

/// Persisted rollback-attempt guard state from `/var/lib/onixos-boot/rollback-attempts`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackAttemptsState {
    pub attempts: u32,
    pub max_attempts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_target_generation: Option<String>,
    pub exhausted: bool,
}

/// Status response payload returned by [`RescueRequest::Status`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RescueStatusPayload {
    pub disk_health: DiskHealthReport,
    pub current_system: String,
    pub blessed_generation: Option<BlessedGenerationState>,
    pub rollback_attempts: RollbackAttemptsState,
}

/// GC response payload returned by [`RescueRequest::Gc`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RescueGcPayload {
    pub dry_run: bool,
    pub min_free_mb: Option<u64>,
    pub lock_acquired: bool,
    pub exit_code: i32,
    pub summary: String,
    pub disk_health_after: DiskHealthReport,
}

/// Rollback response payload returned by [`RescueRequest::Rollback`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RescueRollbackPayload {
    pub target_generation: String,
    pub dry_run: bool,
    pub boot_entry_verified: bool,
    pub boot_entry_source: String,
    pub attempts_used: u32,
    pub max_attempts: u32,
    pub staged: bool,
}

/// Reboot response payload returned by [`RescueRequest::Reboot`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RescueRebootPayload {
    pub confirmed_generation: String,
    pub scheduled: bool,
}

/// Wire responses returned over `/onix/rescue/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum RescueResponse {
    Status(RescueStatusPayload),
    Gc(RescueGcPayload),
    Rollback(RescueRollbackPayload),
    Reboot(RescueRebootPayload),
    Error { code: String, message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD_GEN: &str = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";

    #[test]
    fn request_deserialization_denies_unknown_fields_and_validates_store_paths()
    -> Result<(), RescueError> {
        let valid_json =
            format!(r#"{{"op":"rollback","target_generation":"{GOOD_GEN}","dry_run":true}}"#);
        let parsed: RescueRequest =
            serde_json::from_str(&valid_json).map_err(|err| RescueError::InvalidRequest {
                reason: err.to_string(),
            })?;
        parsed.validate()?;

        let unknown_field = format!(
            r#"{{"op":"rollback","target_generation":"{GOOD_GEN}","dry_run":true,"extra":1}}"#
        );
        assert!(serde_json::from_str::<RescueRequest>(&unknown_field).is_err());

        let spoofed = RescueRequest::Rollback {
            target_generation: "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-../../etc/passwd"
                .to_owned(),
            dry_run: true,
        };
        assert!(matches!(
            spoofed.validate(),
            Err(RescueError::InvalidRequest { .. })
        ));

        let bad_gc = RescueRequest::Gc {
            dry_run: true,
            min_free_mb: Some(0),
        };
        assert!(matches!(
            bad_gc.validate(),
            Err(RescueError::InvalidRequest { .. })
        ));
        Ok(())
    }
}
