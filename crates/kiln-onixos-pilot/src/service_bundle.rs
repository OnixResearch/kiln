use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs as unix_fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Canonical schema version for OnixOS atomic Mantle service bundles.
pub const SERVICE_BUNDLE_SCHEMA: &str = "kiln.onixos-service-bundle.v1";

/// Required canonical prefix for all Mantle store paths.
pub const MANTLE_STORE_PREFIX: &str = "/mantle/store/";

/// Legacy Nix store prefix explicitly forbidden in Nix-free Mantle bundles.
const NIX_STORE_PREFIX: &str = "/nix/store";

/// Expected lowercase hexadecimal length for BLAKE3 and SHA-256 digests.
const HEX_DIGEST_LEN: usize = 64;

/// Maximum permitted byte length for a service name.
const MAX_SERVICE_NAME_BYTES: usize = 128;

/// Maximum permitted number of declared capabilities in a bundle.
const MAX_REQUIRED_CAPABILITIES: usize = 64;

/// Maximum permitted byte length for a health probe URL.
const MAX_HEALTH_PROBE_URL_BYTES: usize = 512;

/// Fixed chunk size used when streaming a binary to compute its BLAKE3 digest.
const HASH_READ_BUFFER_BYTES: usize = 8192;

/// Pure declarative descriptor for an atomic Mantle service bundle on OnixOS.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleServiceBundle {
    pub schema: String,
    pub service_name: String,
    pub binary_blake3: String,
    pub nar_sha256: String,
    pub mantle_store_path: String,
    pub claim_fence: Option<u64>,
    pub required_capabilities: Vec<String>,
    pub health_probe_url: String,
    pub rollback_generation: u64,
}

/// Lifecycle state of an atomic service bundle hot-swap.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum BundleSwapState {
    Staged,
    Verified,
    SocketDraining,
    Swapped,
    Healthy,
    RolledBack,
}

/// Exhaustive input events driving [`BundleSwapStateMachine`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BundleSwapEvent {
    BinaryVerified { actual_blake3: String },
    VerificationFailed { reason: String },
    SocketDrainCompleted,
    SocketDrainFailed { reason: String },
    SymlinkSwapped,
    SymlinkSwapFailed { reason: String },
    HealthProbePassed,
    HealthProbeFailed { reason: String },
    RollbackCompleted,
}

/// Exhaustive effects requested by [`BundleSwapStateMachine`] for the shell to execute.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BundleSwapEffect {
    VerifyBinaryDigest {
        expected_blake3: String,
        mantle_store_path: String,
    },
    DrainServiceSocket {
        service_name: String,
    },
    AtomicSwapSymlink {
        service_name: String,
        target_store_path: String,
    },
    ProbeHealth {
        service_name: String,
        probe_url: String,
    },
    AtomicRollbackSymlink {
        service_name: String,
        rollback_generation: u64,
        reason: String,
    },
    EmitHealthy {
        service_name: String,
        binary_blake3: String,
    },
    None,
}

/// Exhaustive error taxonomy for bundle validation, state transitions, and atomic swap I/O.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BundleSwapError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidServiceName {
        name: String,
    },
    InvalidDigest {
        field: &'static str,
        value: String,
    },
    NixStorePathRejected {
        path: String,
    },
    InvalidMantleStorePath {
        path: String,
    },
    PathTraversalRejected {
        path: String,
    },
    NonPositiveClaimFence,
    TooManyCapabilities {
        count: usize,
        max: usize,
    },
    EmptyCapability,
    InvalidHealthProbeUrl {
        url: String,
    },
    InvalidTransition {
        state: BundleSwapState,
        event: &'static str,
    },
    DigestMismatch {
        expected: String,
        actual: String,
    },
    IoFailure {
        operation: &'static str,
        detail: String,
    },
    RollbackFailed {
        primary_error: String,
        rollback_error: String,
    },
}

impl fmt::Display for BundleSwapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid bundle schema: expected {expected}, got {actual}")
            }
            Self::InvalidServiceName { name } => {
                write!(f, "invalid service name: {name:?}")
            }
            Self::InvalidDigest { field, value } => {
                write!(
                    f,
                    "invalid 64-char lowercase hex digest for {field}: {value:?}"
                )
            }
            Self::NixStorePathRejected { path } => {
                write!(f, "legacy /nix/store path rejected: {path}")
            }
            Self::InvalidMantleStorePath { path } => {
                write!(f, "mantle_store_path must start with {MANTLE_STORE_PREFIX}: {path}")
            }
            Self::PathTraversalRejected { path } => {
                write!(f, "path traversal rejected in mantle_store_path: {path}")
            }
            Self::NonPositiveClaimFence => {
                write!(f, "claim_fence must be positive when fence-bound")
            }
            Self::TooManyCapabilities { count, max } => {
                write!(f, "required_capabilities count {count} exceeds maximum {max}")
            }
            Self::EmptyCapability => write!(f, "required_capabilities contains an empty entry"),
            Self::InvalidHealthProbeUrl { url } => {
                write!(f, "invalid health_probe_url: {url:?}")
            }
            Self::InvalidTransition { state, event } => {
                write!(f, "invalid bundle swap transition from {state:?} on {event}")
            }
            Self::DigestMismatch { expected, actual } => {
                write!(f, "binary blake3 mismatch: expected {expected}, got {actual}")
            }
            Self::IoFailure { operation, detail } => {
                write!(f, "atomic bundle swap I/O failure during {operation}: {detail}")
            }
            Self::RollbackFailed {
                primary_error,
                rollback_error,
            } => write!(
                f,
                "bundle swap failed ({primary_error}) and automatic rollback failed ({rollback_error})"
            ),
        }
    }
}

impl std::error::Error for BundleSwapError {}

impl MantleServiceBundle {
    /// Validate all structural, cryptographic-format, and Nix-free path invariants.
    pub fn validate(&self) -> Result<(), BundleSwapError> {
        if self.schema != SERVICE_BUNDLE_SCHEMA {
            return Err(BundleSwapError::InvalidSchema {
                expected: SERVICE_BUNDLE_SCHEMA,
                actual: self.schema.clone(),
            });
        }
        validate_service_name(&self.service_name)?;
        validate_lowercase_hex_64("binary_blake3", &self.binary_blake3)?;
        validate_lowercase_hex_64("nar_sha256", &self.nar_sha256)?;
        validate_mantle_store_path(&self.mantle_store_path)?;
        if let Some(fence) = self.claim_fence
            && fence == 0
        {
            return Err(BundleSwapError::NonPositiveClaimFence);
        }
        if self.required_capabilities.len() > MAX_REQUIRED_CAPABILITIES {
            return Err(BundleSwapError::TooManyCapabilities {
                count: self.required_capabilities.len(),
                max: MAX_REQUIRED_CAPABILITIES,
            });
        }
        for capability in &self.required_capabilities {
            if capability.trim().is_empty() {
                return Err(BundleSwapError::EmptyCapability);
            }
        }
        validate_health_probe_url(&self.health_probe_url)?;
        Ok(())
    }
}

/// Pure FCIS state machine governing atomic Mantle service bundle hot-swaps.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BundleSwapStateMachine {
    bundle: MantleServiceBundle,
    state: BundleSwapState,
    rollback_reason: Option<String>,
}

impl BundleSwapStateMachine {
    /// Validate and stage a service bundle, emitting the initial digest verification effect.
    pub fn stage(bundle: MantleServiceBundle) -> Result<(Self, BundleSwapEffect), BundleSwapError> {
        bundle.validate()?;
        let effect = BundleSwapEffect::VerifyBinaryDigest {
            expected_blake3: bundle.binary_blake3.clone(),
            mantle_store_path: bundle.mantle_store_path.clone(),
        };
        Ok((
            Self {
                bundle,
                state: BundleSwapState::Staged,
                rollback_reason: None,
            },
            effect,
        ))
    }

    #[must_use]
    pub const fn state(&self) -> BundleSwapState {
        self.state
    }

    #[must_use]
    pub const fn bundle(&self) -> &MantleServiceBundle {
        &self.bundle
    }

    #[must_use]
    pub fn rollback_reason(&self) -> Option<&str> {
        self.rollback_reason.as_deref()
    }

    /// Advance the state machine on an exhaustive [`BundleSwapEvent`].
    pub fn apply(&mut self, event: BundleSwapEvent) -> Result<BundleSwapEffect, BundleSwapError> {
        match self.state {
            BundleSwapState::Staged => match event {
                BundleSwapEvent::BinaryVerified { actual_blake3 } => {
                    if actual_blake3 != self.bundle.binary_blake3 {
                        let reason = format!(
                            "binary digest mismatch: expected {}, got {actual_blake3}",
                            self.bundle.binary_blake3
                        );
                        self.state = BundleSwapState::RolledBack;
                        self.rollback_reason = Some(reason);
                        return Err(BundleSwapError::DigestMismatch {
                            expected: self.bundle.binary_blake3.clone(),
                            actual: actual_blake3,
                        });
                    }
                    self.state = BundleSwapState::Verified;
                    Ok(BundleSwapEffect::DrainServiceSocket {
                        service_name: self.bundle.service_name.clone(),
                    })
                }
                BundleSwapEvent::VerificationFailed { reason } => {
                    self.state = BundleSwapState::RolledBack;
                    self.rollback_reason = Some(reason);
                    Ok(BundleSwapEffect::None)
                }
                BundleSwapEvent::SocketDrainCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SocketDrainCompleted",
                }),
                BundleSwapEvent::SocketDrainFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SocketDrainFailed",
                    })
                }
                BundleSwapEvent::SymlinkSwapped => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SymlinkSwapped",
                }),
                BundleSwapEvent::SymlinkSwapFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SymlinkSwapFailed",
                    })
                }
                BundleSwapEvent::HealthProbePassed => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "HealthProbePassed",
                }),
                BundleSwapEvent::HealthProbeFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "HealthProbeFailed",
                    })
                }
                BundleSwapEvent::RollbackCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "RollbackCompleted",
                }),
            },
            BundleSwapState::Verified => match event {
                BundleSwapEvent::SocketDrainCompleted => {
                    self.state = BundleSwapState::SocketDraining;
                    Ok(BundleSwapEffect::AtomicSwapSymlink {
                        service_name: self.bundle.service_name.clone(),
                        target_store_path: self.bundle.mantle_store_path.clone(),
                    })
                }
                BundleSwapEvent::SocketDrainFailed { reason } => {
                    self.state = BundleSwapState::RolledBack;
                    self.rollback_reason = Some(reason);
                    Ok(BundleSwapEffect::None)
                }
                BundleSwapEvent::BinaryVerified { .. } => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "BinaryVerified",
                }),
                BundleSwapEvent::VerificationFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "VerificationFailed",
                    })
                }
                BundleSwapEvent::SymlinkSwapped => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SymlinkSwapped",
                }),
                BundleSwapEvent::SymlinkSwapFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SymlinkSwapFailed",
                    })
                }
                BundleSwapEvent::HealthProbePassed => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "HealthProbePassed",
                }),
                BundleSwapEvent::HealthProbeFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "HealthProbeFailed",
                    })
                }
                BundleSwapEvent::RollbackCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "RollbackCompleted",
                }),
            },
            BundleSwapState::SocketDraining => match event {
                BundleSwapEvent::SymlinkSwapped => {
                    self.state = BundleSwapState::Swapped;
                    Ok(BundleSwapEffect::ProbeHealth {
                        service_name: self.bundle.service_name.clone(),
                        probe_url: self.bundle.health_probe_url.clone(),
                    })
                }
                BundleSwapEvent::SymlinkSwapFailed { reason } => {
                    self.state = BundleSwapState::RolledBack;
                    self.rollback_reason = Some(reason.clone());
                    Ok(BundleSwapEffect::AtomicRollbackSymlink {
                        service_name: self.bundle.service_name.clone(),
                        rollback_generation: self.bundle.rollback_generation,
                        reason,
                    })
                }
                BundleSwapEvent::BinaryVerified { .. } => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "BinaryVerified",
                }),
                BundleSwapEvent::VerificationFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "VerificationFailed",
                    })
                }
                BundleSwapEvent::SocketDrainCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SocketDrainCompleted",
                }),
                BundleSwapEvent::SocketDrainFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SocketDrainFailed",
                    })
                }
                BundleSwapEvent::HealthProbePassed => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "HealthProbePassed",
                }),
                BundleSwapEvent::HealthProbeFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "HealthProbeFailed",
                    })
                }
                BundleSwapEvent::RollbackCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "RollbackCompleted",
                }),
            },
            BundleSwapState::Swapped => match event {
                BundleSwapEvent::HealthProbePassed => {
                    self.state = BundleSwapState::Healthy;
                    Ok(BundleSwapEffect::EmitHealthy {
                        service_name: self.bundle.service_name.clone(),
                        binary_blake3: self.bundle.binary_blake3.clone(),
                    })
                }
                BundleSwapEvent::HealthProbeFailed { reason } => {
                    self.state = BundleSwapState::RolledBack;
                    self.rollback_reason = Some(reason.clone());
                    Ok(BundleSwapEffect::AtomicRollbackSymlink {
                        service_name: self.bundle.service_name.clone(),
                        rollback_generation: self.bundle.rollback_generation,
                        reason,
                    })
                }
                BundleSwapEvent::BinaryVerified { .. } => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "BinaryVerified",
                }),
                BundleSwapEvent::VerificationFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "VerificationFailed",
                    })
                }
                BundleSwapEvent::SocketDrainCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SocketDrainCompleted",
                }),
                BundleSwapEvent::SocketDrainFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SocketDrainFailed",
                    })
                }
                BundleSwapEvent::SymlinkSwapped => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SymlinkSwapped",
                }),
                BundleSwapEvent::SymlinkSwapFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SymlinkSwapFailed",
                    })
                }
                BundleSwapEvent::RollbackCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "RollbackCompleted",
                }),
            },
            BundleSwapState::Healthy => match event {
                BundleSwapEvent::BinaryVerified { .. } => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "BinaryVerified",
                }),
                BundleSwapEvent::VerificationFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "VerificationFailed",
                    })
                }
                BundleSwapEvent::SocketDrainCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SocketDrainCompleted",
                }),
                BundleSwapEvent::SocketDrainFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SocketDrainFailed",
                    })
                }
                BundleSwapEvent::SymlinkSwapped => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SymlinkSwapped",
                }),
                BundleSwapEvent::SymlinkSwapFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SymlinkSwapFailed",
                    })
                }
                BundleSwapEvent::HealthProbePassed => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "HealthProbePassed",
                }),
                BundleSwapEvent::HealthProbeFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "HealthProbeFailed",
                    })
                }
                BundleSwapEvent::RollbackCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "RollbackCompleted",
                }),
            },
            BundleSwapState::RolledBack => match event {
                BundleSwapEvent::RollbackCompleted => Ok(BundleSwapEffect::None),
                BundleSwapEvent::BinaryVerified { .. } => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "BinaryVerified",
                }),
                BundleSwapEvent::VerificationFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "VerificationFailed",
                    })
                }
                BundleSwapEvent::SocketDrainCompleted => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SocketDrainCompleted",
                }),
                BundleSwapEvent::SocketDrainFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SocketDrainFailed",
                    })
                }
                BundleSwapEvent::SymlinkSwapped => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "SymlinkSwapped",
                }),
                BundleSwapEvent::SymlinkSwapFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "SymlinkSwapFailed",
                    })
                }
                BundleSwapEvent::HealthProbePassed => Err(BundleSwapError::InvalidTransition {
                    state: self.state,
                    event: "HealthProbePassed",
                }),
                BundleSwapEvent::HealthProbeFailed { .. } => {
                    Err(BundleSwapError::InvalidTransition {
                        state: self.state,
                        event: "HealthProbeFailed",
                    })
                }
            },
        }
    }
}

/// Outcome report returned by [`apply_atomic_bundle_swap`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AtomicSwapReport {
    pub final_state: BundleSwapState,
    pub previous_target: Option<PathBuf>,
    pub active_target: Option<PathBuf>,
    pub rolled_back: bool,
    pub rollback_reason: Option<String>,
}

/// Thin imperative shell executing an atomic symlink hot-swap with automatic rollback.
///
/// 1. Validates `bundle` and stages [`BundleSwapStateMachine`] (no filesystem mutation on error).
/// 2. Streams `staged_binary_path` to verify its BLAKE3 digest against `bundle.binary_blake3`
///    before touching `active_link`.
/// 3. Writes a sibling temporary symlink and atomically renames it over `active_link`.
/// 4. Runs `health_check(bundle, active_link)`; if it fails, atomically restores the previous
///    symlink target (or removes `active_link` if none existed prior to the swap).
pub fn apply_atomic_bundle_swap<F>(
    bundle: &MantleServiceBundle,
    staged_binary_path: &Path,
    active_link: &Path,
    health_check: F,
) -> Result<AtomicSwapReport, BundleSwapError>
where
    F: FnOnce(&MantleServiceBundle, &Path) -> Result<(), String>,
{
    let (mut machine, _initial_effect) = BundleSwapStateMachine::stage(bundle.clone())?;

    let actual_blake3 = hash_file_blake3(staged_binary_path)?;
    let _drain_effect = machine.apply(BundleSwapEvent::BinaryVerified { actual_blake3 })?;
    let _swap_effect = machine.apply(BundleSwapEvent::SocketDrainCompleted)?;

    let previous_target = read_existing_symlink(active_link)?;
    if let Err(swap_err) = atomic_replace_symlink(staged_binary_path, active_link, "stage") {
        let _ = machine.apply(BundleSwapEvent::SymlinkSwapFailed {
            reason: swap_err.to_string(),
        });
        return Err(swap_err);
    }

    let _probe_effect = machine.apply(BundleSwapEvent::SymlinkSwapped)?;

    match health_check(bundle, active_link) {
        Ok(()) => {
            let _healthy_effect = machine.apply(BundleSwapEvent::HealthProbePassed)?;
            Ok(AtomicSwapReport {
                final_state: machine.state(),
                previous_target,
                active_target: Some(staged_binary_path.to_path_buf()),
                rolled_back: false,
                rollback_reason: None,
            })
        }
        Err(reason) => {
            let _rollback_effect = machine.apply(BundleSwapEvent::HealthProbeFailed {
                reason: reason.clone(),
            })?;
            restore_previous_symlink(active_link, previous_target.as_deref()).map_err(
                |rollback_err| BundleSwapError::RollbackFailed {
                    primary_error: reason.clone(),
                    rollback_error: rollback_err.to_string(),
                },
            )?;
            let _ = machine.apply(BundleSwapEvent::RollbackCompleted)?;
            Ok(AtomicSwapReport {
                final_state: machine.state(),
                active_target: previous_target.clone(),
                previous_target,
                rolled_back: true,
                rollback_reason: Some(reason),
            })
        }
    }
}

fn validate_service_name(name: &str) -> Result<(), BundleSwapError> {
    if name.is_empty()
        || name.len() > MAX_SERVICE_NAME_BYTES
        || name.contains("..")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(BundleSwapError::InvalidServiceName {
            name: name.to_string(),
        });
    }
    Ok(())
}

fn validate_lowercase_hex_64(field: &'static str, value: &str) -> Result<(), BundleSwapError> {
    if value.len() != HEX_DIGEST_LEN
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(BundleSwapError::InvalidDigest {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

fn validate_mantle_store_path(path: &str) -> Result<(), BundleSwapError> {
    if path.starts_with(NIX_STORE_PREFIX) {
        return Err(BundleSwapError::NixStorePathRejected {
            path: path.to_string(),
        });
    }
    if path.contains('\0')
        || path.contains("//")
        || Path::new(path)
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(BundleSwapError::PathTraversalRejected {
            path: path.to_string(),
        });
    }
    let Some(suffix) = path.strip_prefix(MANTLE_STORE_PREFIX) else {
        return Err(BundleSwapError::InvalidMantleStorePath {
            path: path.to_string(),
        });
    };
    if suffix.is_empty() || suffix.trim().is_empty() {
        return Err(BundleSwapError::InvalidMantleStorePath {
            path: path.to_string(),
        });
    }
    Ok(())
}

fn validate_health_probe_url(url: &str) -> Result<(), BundleSwapError> {
    let valid_scheme =
        url.starts_with("http://") || url.starts_with("https://") || url.starts_with("unix://");
    if !valid_scheme
        || url.len() > MAX_HEALTH_PROBE_URL_BYTES
        || url.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(BundleSwapError::InvalidHealthProbeUrl {
            url: url.to_string(),
        });
    }
    let after_scheme = url
        .split_once("://")
        .map_or("", |(_, remainder)| remainder);
    if after_scheme.is_empty() {
        return Err(BundleSwapError::InvalidHealthProbeUrl {
            url: url.to_string(),
        });
    }
    Ok(())
}

fn hash_file_blake3(path: &Path) -> Result<String, BundleSwapError> {
    let mut file = File::open(path).map_err(|error| BundleSwapError::IoFailure {
        operation: "open_staged_binary",
        detail: error.to_string(),
    })?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; HASH_READ_BUFFER_BYTES];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| BundleSwapError::IoFailure {
                operation: "read_staged_binary",
                detail: error.to_string(),
            })?;
        if read == 0 {
            break;
        }
        let Some(chunk) = buffer.get(..read) else {
            return Err(BundleSwapError::IoFailure {
                operation: "slice_staged_binary",
                detail: format!("read count {read} exceeded buffer size"),
            });
        };
        hasher.update(chunk);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn read_existing_symlink(active_link: &Path) -> Result<Option<PathBuf>, BundleSwapError> {
    match fs::read_link(active_link) {
        Ok(target) => Ok(Some(target)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(BundleSwapError::IoFailure {
            operation: "read_active_symlink",
            detail: error.to_string(),
        }),
    }
}

fn temp_symlink_path(active_link: &Path, phase: &str) -> Result<PathBuf, BundleSwapError> {
    let parent = active_link
        .parent()
        .ok_or_else(|| BundleSwapError::IoFailure {
            operation: "resolve_symlink_parent",
            detail: format!("active_link has no parent directory: {}", active_link.display()),
        })?;
    let file_name = active_link
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| BundleSwapError::IoFailure {
            operation: "resolve_symlink_name",
            detail: format!("active_link has invalid filename: {}", active_link.display()),
        })?;
    Ok(parent.join(format!(
        ".{file_name}.kiln-{phase}-{}",
        std::process::id()
    )))
}

fn atomic_replace_symlink(
    target: &Path,
    active_link: &Path,
    phase: &str,
) -> Result<(), BundleSwapError> {
    let temp_link = temp_symlink_path(active_link, phase)?;
    match fs::remove_file(&temp_link) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(BundleSwapError::IoFailure {
                operation: "cleanup_temp_symlink",
                detail: error.to_string(),
            });
        }
    }
    unix_fs::symlink(target, &temp_link).map_err(|error| BundleSwapError::IoFailure {
        operation: "create_temp_symlink",
        detail: error.to_string(),
    })?;
    if let Err(error) = fs::rename(&temp_link, active_link) {
        let _ = fs::remove_file(&temp_link);
        return Err(BundleSwapError::IoFailure {
            operation: "rename_active_symlink",
            detail: error.to_string(),
        });
    }
    Ok(())
}

fn restore_previous_symlink(
    active_link: &Path,
    previous_target: Option<&Path>,
) -> Result<(), BundleSwapError> {
    match previous_target {
        Some(prev) => atomic_replace_symlink(prev, active_link, "rollback"),
        None => match fs::remove_file(active_link) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BundleSwapError::IoFailure {
                operation: "remove_unhealthy_symlink",
                detail: error.to_string(),
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    fn sample_nar_sha256() -> String {
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string()
    }

    fn sample_bundle(binary_blake3: String) -> MantleServiceBundle {
        MantleServiceBundle {
            schema: SERVICE_BUNDLE_SCHEMA.to_string(),
            service_name: "kiln-control-plane".to_string(),
            binary_blake3,
            nar_sha256: sample_nar_sha256(),
            mantle_store_path: "/mantle/store/abc123-kiln-control-plane/bin/kiln".to_string(),
            claim_fence: Some(4125),
            required_capabilities: vec!["net.bind".to_string(), "mantle.cas.read".to_string()],
            health_probe_url: "http://127.0.0.1:8080/healthz".to_string(),
            rollback_generation: 7,
        }
    }

    fn write_binary(dir: &Path, name: &str, bytes: &[u8]) -> Result<(PathBuf, String), String> {
        let path = dir.join(name);
        let mut file = File::create(&path).map_err(|err| err.to_string())?;
        file.write_all(bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
        let digest = blake3::hash(bytes).to_hex().to_string();
        Ok((path, digest))
    }

    #[test]
    fn valid_atomic_bundle_swap_promotes_to_healthy() -> Result<(), String> {
        let dir = TempDir::new().map_err(|err| err.to_string())?;
        let (old_bin, _) = write_binary(dir.path(), "kiln-v1", b"old-binary-v1")?;
        let (new_bin, new_digest) = write_binary(dir.path(), "kiln-v2", b"new-binary-v2")?;
        let active_link = dir.path().join("active-service");
        unix_fs::symlink(&old_bin, &active_link).map_err(|err| err.to_string())?;

        let bundle = sample_bundle(new_digest);
        let report = apply_atomic_bundle_swap(&bundle, &new_bin, &active_link, |b, link| {
            let target = fs::read_link(link).map_err(|err| err.to_string())?;
            if target == new_bin && b.service_name == "kiln-control-plane" {
                Ok(())
            } else {
                Err("unexpected active link target during probe".to_string())
            }
        })
        .map_err(|err| err.to_string())?;

        assert_eq!(report.final_state, BundleSwapState::Healthy);
        assert!(!report.rolled_back);
        assert_eq!(report.previous_target, Some(old_bin));
        assert_eq!(report.active_target, Some(new_bin.clone()));
        assert_eq!(
            fs::read_link(&active_link).map_err(|err| err.to_string())?,
            new_bin
        );
        Ok(())
    }

    #[test]
    fn tampered_binary_is_rejected_before_symlink_mutation() -> Result<(), String> {
        let dir = TempDir::new().map_err(|err| err.to_string())?;
        let (old_bin, _) = write_binary(dir.path(), "kiln-v1", b"old-binary-v1")?;
        let (tampered_bin, actual_digest) =
            write_binary(dir.path(), "kiln-v2-tampered", b"tampered-bytes")?;
        let expected_digest = blake3::hash(b"expected-clean-bytes").to_hex().to_string();
        let active_link = dir.path().join("active-service");
        unix_fs::symlink(&old_bin, &active_link).map_err(|err| err.to_string())?;

        let bundle = sample_bundle(expected_digest.clone());
        let mut probe_called = false;
        let result = apply_atomic_bundle_swap(&bundle, &tampered_bin, &active_link, |_, _| {
            probe_called = true;
            Ok(())
        });

        assert_eq!(
            result,
            Err(BundleSwapError::DigestMismatch {
                expected: expected_digest,
                actual: actual_digest,
            })
        );
        assert!(!probe_called);
        assert_eq!(
            fs::read_link(&active_link).map_err(|err| err.to_string())?,
            old_bin
        );
        Ok(())
    }

    #[test]
    fn failed_health_probe_triggers_automatic_atomic_rollback() -> Result<(), String> {
        let dir = TempDir::new().map_err(|err| err.to_string())?;
        let (old_bin, _) = write_binary(dir.path(), "kiln-v1", b"old-binary-v1")?;
        let (new_bin, new_digest) = write_binary(dir.path(), "kiln-v2", b"new-binary-v2")?;
        let active_link = dir.path().join("active-service");
        unix_fs::symlink(&old_bin, &active_link).map_err(|err| err.to_string())?;

        let bundle = sample_bundle(new_digest);
        let report = apply_atomic_bundle_swap(&bundle, &new_bin, &active_link, |_, link| {
            let current = fs::read_link(link).map_err(|err| err.to_string())?;
            assert_eq!(current, new_bin);
            Err("HTTP 503 from /healthz".to_string())
        })
        .map_err(|err| err.to_string())?;

        assert_eq!(report.final_state, BundleSwapState::RolledBack);
        assert!(report.rolled_back);
        assert_eq!(
            report.rollback_reason.as_deref(),
            Some("HTTP 503 from /healthz")
        );
        assert_eq!(report.previous_target, Some(old_bin.clone()));
        assert_eq!(report.active_target, Some(old_bin.clone()));
        assert_eq!(
            fs::read_link(&active_link).map_err(|err| err.to_string())?,
            old_bin
        );
        Ok(())
    }

    #[test]
    fn nix_store_path_and_traversal_and_invalid_fields_are_rejected() {
        let digest = blake3::hash(b"binary").to_hex().to_string();

        let mut nix_bundle = sample_bundle(digest.clone());
        nix_bundle.mantle_store_path = "/nix/store/aaaa-kiln/bin/kiln".to_string();
        assert_eq!(
            nix_bundle.validate(),
            Err(BundleSwapError::NixStorePathRejected {
                path: "/nix/store/aaaa-kiln/bin/kiln".to_string(),
            })
        );

        let mut traversal_bundle = sample_bundle(digest.clone());
        traversal_bundle.mantle_store_path = "/mantle/store/../etc/passwd".to_string();
        assert_eq!(
            traversal_bundle.validate(),
            Err(BundleSwapError::PathTraversalRejected {
                path: "/mantle/store/../etc/passwd".to_string(),
            })
        );

        let mut zero_fence_bundle = sample_bundle(digest.clone());
        zero_fence_bundle.claim_fence = Some(0);
        assert_eq!(
            zero_fence_bundle.validate(),
            Err(BundleSwapError::NonPositiveClaimFence)
        );

        let mut uppercase_digest_bundle = sample_bundle(digest.to_uppercase());
        assert!(matches!(
            uppercase_digest_bundle.validate(),
            Err(BundleSwapError::InvalidDigest {
                field: "binary_blake3",
                ..
            })
        ));
        uppercase_digest_bundle.binary_blake3 = digest;
        uppercase_digest_bundle.service_name.clear();
        assert!(matches!(
            uppercase_digest_bundle.validate(),
            Err(BundleSwapError::InvalidServiceName { .. })
        ));
    }

    #[test]
    fn pure_state_machine_rejects_out_of_order_events() -> Result<(), String> {
        let digest = blake3::hash(b"ok").to_hex().to_string();
        let (mut machine, effect) =
            BundleSwapStateMachine::stage(sample_bundle(digest)).map_err(|err| err.to_string())?;
        assert!(matches!(effect, BundleSwapEffect::VerifyBinaryDigest { .. }));
        assert_eq!(
            machine.apply(BundleSwapEvent::SymlinkSwapped),
            Err(BundleSwapError::InvalidTransition {
                state: BundleSwapState::Staged,
                event: "SymlinkSwapped",
            })
        );
        Ok(())
    }
}
