//! Filesystem persistence shell: exclusive GC lock, atomic watermark/pending-switch JSON files,
//! local Raft commit-index loading, and bounded UTF-8 file reads.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use fs2::FileExt;
use kiln_adapter_iroh::validate_nix_store_path;
use serde::{Deserialize, Serialize};

use super::config::{
    ConvergeDaemonError, MAX_RAFT_STATUS_FILE_BYTES, MAX_WATERMARK_FILE_BYTES, PendingSwitchMarker,
};
use super::validation::validate_canonical_blake3_hex;

static WATERMARK_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII guard holding an exclusive `flock` on the host's GC lock file (`/nix/var/onixos/gc.lock`)
/// across closure fetch and generation activation.
#[derive(Debug)]
pub struct ConvergenceLockGuard {
    file: File,
    path: PathBuf,
}

impl ConvergenceLockGuard {
    /// Acquire an exclusive non-blocking `flock` on `path`, rejecting symlinks fail-closed.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if `path` is a symlink, cannot be opened, or is already locked.
    pub fn acquire_exclusive(path: &Path) -> Result<Self, ConvergeDaemonError> {
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.file_type().is_symlink()
        {
            return Err(ConvergeDaemonError::HostPort {
                stage: "acquire_gc_lock".to_owned(),
                detail: format!("refusing symlink GC lock path '{}'", path.display()),
            });
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| ConvergeDaemonError::Io {
                path: parent.display().to_string(),
                detail: err.to_string(),
            })?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)
            .map_err(|err| ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            })?;
        file.try_lock_exclusive()
            .map_err(|err| ConvergeDaemonError::HostPort {
                stage: "acquire_gc_lock".to_owned(),
                detail: format!(
                    "could not acquire exclusive GC lock '{}': {err}",
                    path.display()
                ),
            })?;
        // Re-check symlink_metadata after open+lock to fail closed on symlink swap races.
        let post_meta = fs::symlink_metadata(path).map_err(|err| ConvergeDaemonError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
        if post_meta.file_type().is_symlink() || !post_meta.is_file() {
            return Err(ConvergeDaemonError::HostPort {
                stage: "acquire_gc_lock".to_owned(),
                detail: format!(
                    "GC lock path '{}' was swapped to a symlink or non-regular file",
                    path.display()
                ),
            });
        }
        Ok(Self {
            file,
            path: path.to_owned(),
        })
    }

    /// Return the locked file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ConvergenceLockGuard {
    fn drop(&mut self) {
        if let Err(err) = self.file.unlock() {
            eprintln!(
                "onixos-converged: warning: failed to unlock GC lock '{}': {err}",
                self.path.display()
            );
        }
    }
}

/// Persisted monotonic replay watermark payload stored atomically across restarts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedWatermark {
    min_issued_ms: u64,
}

/// Load a persisted monotonic replay watermark (`min_issued_ms`) fail-closed.
///
/// Returns `Ok(None)` if the watermark file does not yet exist; fails closed if
/// the path is a symlink, oversized, or contains malformed JSON.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on symlink, I/O, size, or JSON parse failure.
pub fn load_persisted_watermark(path: &Path) -> Result<Option<u64>, ConvergeDaemonError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ConvergeDaemonError::HostPort {
            stage: "load_persisted_watermark".to_owned(),
            detail: format!(
                "refusing symlink or non-regular watermark '{}'",
                path.display()
            ),
        });
    }
    let raw = read_bounded_utf8(path, MAX_WATERMARK_FILE_BYTES)?;
    let parsed: PersistedWatermark =
        serde_json::from_str(&raw).map_err(|err| ConvergeDaemonError::InvalidJson {
            context: path.display().to_string(),
            detail: err.to_string(),
        })?;
    if parsed.min_issued_ms == 0 {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "persisted watermark '{}' has invalid min_issued_ms=0",
                path.display()
            ),
        });
    }
    Ok(Some(parsed.min_issued_ms))
}

/// Atomically write JSON bytes to `path` using `create_new(true)` + `sync_all` + `rename`
/// + parent-directory `sync_all`, rejecting symlink targets fail-closed.
fn write_atomic_json_file(
    path: &Path,
    payload: &str,
    stage: &str,
) -> Result<(), ConvergeDaemonError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(ConvergeDaemonError::HostPort {
            stage: stage.to_owned(),
            detail: format!("refusing symlink path '{}'", path.display()),
        });
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| ConvergeDaemonError::Io {
        path: parent.display().to_string(),
        detail: err.to_string(),
    })?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state.json".to_owned());
    let nonce = WATERMARK_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{nonce}", std::process::id()));
    let mut tmp = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp_path)
        .map_err(|err| ConvergeDaemonError::Io {
            path: tmp_path.display().to_string(),
            detail: err.to_string(),
        })?;
    if let Err(err) = tmp
        .write_all(payload.as_bytes())
        .and_then(|()| tmp.sync_all())
    {
        drop(tmp);
        if let Err(rm_err) = fs::remove_file(&tmp_path) {
            eprintln!(
                "onixos-converged: warning: failed to remove temp '{}': {rm_err}",
                tmp_path.display()
            );
        }
        return Err(ConvergeDaemonError::Io {
            path: tmp_path.display().to_string(),
            detail: err.to_string(),
        });
    }
    drop(tmp);
    fs::rename(&tmp_path, path).map_err(|err| {
        if let Err(rm_err) = fs::remove_file(&tmp_path) {
            eprintln!(
                "onixos-converged: warning: failed to remove temp '{}': {rm_err}",
                tmp_path.display()
            );
        }
        ConvergeDaemonError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        }
    })?;
    if let Ok(parent_dir) = File::open(parent)
        && let Err(err) = parent_dir.sync_all()
    {
        return Err(ConvergeDaemonError::Io {
            path: parent.display().to_string(),
            detail: format!("failed to fsync parent directory: {err}"),
        });
    }
    Ok(())
}

/// Atomically persist the monotonic replay watermark `min_issued_ms` (temp file in same
/// directory + `sync_all` + `rename` + parent fsync), rejecting symlink targets fail-closed.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid value, symlink target, or I/O failure.
pub fn save_persisted_watermark(
    path: &Path,
    min_issued_ms: u64,
) -> Result<(), ConvergeDaemonError> {
    if min_issued_ms == 0 {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "watermark min_issued_ms must be > 0".to_owned(),
        });
    }
    let payload = serde_json::to_string(&PersistedWatermark { min_issued_ms }).map_err(|err| {
        ConvergeDaemonError::InvalidJson {
            context: "watermark".to_owned(),
            detail: err.to_string(),
        }
    })?;
    write_atomic_json_file(path, &payload, "save_persisted_watermark")
}

/// Atomically persist a [`PendingSwitchMarker`] before arming the dead-man rollback timer.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid fields, symlink target, or I/O failure.
pub fn save_pending_switch_marker(
    path: &Path,
    marker: &PendingSwitchMarker,
) -> Result<(), ConvergeDaemonError> {
    validate_nix_store_path(&marker.target_gen_store_path, "target_gen_store_path")?;
    validate_nix_store_path(&marker.prev_gen_store_path, "prev_gen_store_path")?;
    validate_canonical_blake3_hex(&marker.generation_blake3, "generation_blake3")?;
    if marker.issued_ms == 0 || marker.switch_unit.is_empty() {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "pending switch marker must have non-zero issued_ms and non-empty switch_unit"
                .to_owned(),
        });
    }
    let payload =
        serde_json::to_string(marker).map_err(|err| ConvergeDaemonError::InvalidJson {
            context: "pending_switch_marker".to_owned(),
            detail: err.to_string(),
        })?;
    write_atomic_json_file(path, &payload, "save_pending_switch_marker")
}

/// Load a persisted [`PendingSwitchMarker`] fail-closed (`Ok(None)` if absent).
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on symlink, non-regular file, oversized, or corrupt JSON.
pub fn load_pending_switch_marker(
    path: &Path,
) -> Result<Option<PendingSwitchMarker>, ConvergeDaemonError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ConvergeDaemonError::HostPort {
            stage: "load_pending_switch_marker".to_owned(),
            detail: format!(
                "refusing symlink or non-regular pending switch marker '{}'",
                path.display()
            ),
        });
    }
    let raw = read_bounded_utf8(path, MAX_WATERMARK_FILE_BYTES)?;
    let marker: PendingSwitchMarker =
        serde_json::from_str(&raw).map_err(|err| ConvergeDaemonError::InvalidJson {
            context: path.display().to_string(),
            detail: err.to_string(),
        })?;
    validate_nix_store_path(&marker.target_gen_store_path, "target_gen_store_path")?;
    validate_nix_store_path(&marker.prev_gen_store_path, "prev_gen_store_path")?;
    validate_canonical_blake3_hex(&marker.generation_blake3, "generation_blake3")?;
    if marker.issued_ms == 0 || marker.switch_unit.is_empty() {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "pending switch marker '{}' has invalid issued_ms or switch_unit",
                path.display()
            ),
        });
    }
    Ok(Some(marker))
}

/// Remove a persisted [`PendingSwitchMarker`] if present (rejecting symlinks fail-closed).
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on symlink target or removal failure.
pub fn clear_pending_switch_marker(path: &Path) -> Result<(), ConvergeDaemonError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() {
        return Err(ConvergeDaemonError::HostPort {
            stage: "clear_pending_switch_marker".to_owned(),
            detail: format!(
                "refusing symlink pending switch marker '{}'",
                path.display()
            ),
        });
    }
    fs::remove_file(path).map_err(|err| ConvergeDaemonError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    Ok(())
}

/// Read an optional local Raft status JSON file containing `{"raft_commit_index": u64}`
/// (or `{"commit_index": u64}`), rejecting symlinks and malformed JSON fail-closed.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on symlink, I/O, size, or JSON validation failure.
pub fn load_local_raft_commit_index(path: &Path) -> Result<Option<u64>, ConvergeDaemonError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ConvergeDaemonError::HostPort {
            stage: "load_local_raft_commit_index".to_owned(),
            detail: format!(
                "refusing symlink or non-regular raft status file '{}'",
                path.display()
            ),
        });
    }
    let raw = read_bounded_utf8(path, MAX_RAFT_STATUS_FILE_BYTES)?;
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|err| ConvergeDaemonError::InvalidJson {
            context: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let Some(obj) = parsed.as_object() else {
        return Err(ConvergeDaemonError::InvalidJson {
            context: path.display().to_string(),
            detail: "expected a JSON object".to_owned(),
        });
    };
    if let Some(val) = obj
        .get("raft_commit_index")
        .or_else(|| obj.get("commit_index"))
    {
        if val.is_null() {
            return Ok(None);
        }
        let idx = val
            .as_u64()
            .ok_or_else(|| ConvergeDaemonError::InvalidJson {
                context: path.display().to_string(),
                detail: "raft_commit_index must be an unsigned integer".to_owned(),
            })?;
        return Ok(Some(idx));
    }
    Ok(None)
}

pub(super) fn read_bounded_utf8(
    path: &Path,
    max_bytes: u64,
) -> Result<String, ConvergeDaemonError> {
    let file = File::open(path).map_err(|err| ConvergeDaemonError::Io {
        path: path.display().to_string(),
        detail: err.to_string(),
    })?;
    let limit = max_bytes.saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| ConvergeDaemonError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
    let len = u64::try_from(bytes.len()).map_err(|_| ConvergeDaemonError::InputTooLarge {
        len: u64::MAX,
        max: max_bytes,
    })?;
    if len > max_bytes {
        return Err(ConvergeDaemonError::InputTooLarge {
            len,
            max: max_bytes,
        });
    }
    String::from_utf8(bytes).map_err(|err| ConvergeDaemonError::InvalidJson {
        context: path.display().to_string(),
        detail: format!("non-UTF-8 content: {err}"),
    })
}
