//! `#![forbid(unsafe_code)]` POSIX/FUSE-3-aligned virtual filesystem surface
//! backed by [`BranchManager`].
//!
//! Enforces:
//! - lazy `tombstones -> files_dir -> immutable base_root` read resolution,
//! - `cap-root-core` write fencing on every mutation (`write`, `create`,
//!   `mkdir`, `unlink`, `rmdir`, `rename`, `symlink`, `link`),
//! - `O_RDONLY`-only passthrough admission,
//! - `StorageQuota` enforcement returning `ENOSPC`,
//! - genuine `flush`/`fsync`/`fsyncdir` durability on delta backing files, and
//! - zero `/.branchfs_ctl` magic control path inside the workspace.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use cap_root_core::RootRelativePath;

use crate::branch::BranchManager;
use crate::fence::FencePolicyError;
use crate::policy::{OpenMode, PassthroughDecision, PolicyError};
use crate::storage::{copy_entry_preserving_mode, entry_mode};

/// Error returned by claim-fenced VFS mutations, distinguishing fail-closed
/// [`FencePolicyError`] refusals from host POSIX errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FencedVfsError {
    /// Refused by claim-fence policy before any workspace state was mutated.
    Fence(FencePolicyError),
    /// Standard POSIX filesystem error.
    Posix(PosixError),
}

impl FencedVfsError {
    /// Collapse into the corresponding POSIX errno (`EACCES` for any fence denial).
    #[must_use]
    pub const fn posix_error(&self) -> PosixError {
        match self {
            Self::Fence(_) => PosixError::PermissionDenied,
            Self::Posix(error) => *error,
        }
    }
}

impl fmt::Display for FencedVfsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fence(error) => write!(formatter, "{error}"),
            Self::Posix(error) => write!(formatter, "POSIX error {error:?} (errno={})", error.errno()),
        }
    }
}

impl std::error::Error for FencedVfsError {}

impl From<FencePolicyError> for FencedVfsError {
    fn from(error: FencePolicyError) -> Self {
        Self::Fence(error)
    }
}

impl From<PosixError> for FencedVfsError {
    fn from(error: PosixError) -> Self {
        Self::Posix(error)
    }
}

/// Standard POSIX errno codes surfaced by [`BranchVfs`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PosixError {
    /// `EIO` (5)
    Io,
    /// `ENOENT` (2)
    NotFound,
    /// `EACCES` (13) — capability write-scope or symlink confinement refusal.
    PermissionDenied,
    /// `EEXIST` (17)
    AlreadyExists,
    /// `ENOTDIR` (20)
    NotADirectory,
    /// `EISDIR` (21)
    IsADirectory,
    /// `EINVAL` (22)
    InvalidArgument,
    /// `ENOSPC` (28) — branch storage quota exceeded.
    NoSpace,
    /// `ENOTEMPTY` (39)
    DirectoryNotEmpty,
}

impl PosixError {
    /// Return the corresponding Linux errno integer.
    #[must_use]
    pub const fn errno(self) -> i32 {
        match self {
            Self::NotFound => 2,
            Self::Io => 5,
            Self::PermissionDenied => 13,
            Self::AlreadyExists => 17,
            Self::NotADirectory => 20,
            Self::IsADirectory => 21,
            Self::InvalidArgument => 22,
            Self::NoSpace => 28,
            Self::DirectoryNotEmpty => 39,
        }
    }
}

/// Kind of filesystem node observed through [`BranchVfs`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VfsEntryKind {
    File,
    Directory,
    Symlink,
}

/// Attributes returned by `lookup` / `getattr`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileAttr {
    pub kind: VfsEntryKind,
    pub size: u64,
    pub mode: u32,
    pub readonly_passthrough_eligible: bool,
}

/// Entry returned by `readdir`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirEntry {
    pub name: String,
    pub kind: VfsEntryKind,
}

/// Open handle returned by [`BranchVfs::open`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenHandle {
    pub branch_id: String,
    pub path: PathBuf,
    pub mode: OpenMode,
    /// Populated ONLY when `mode == OpenMode::ReadOnly` and the backing file
    /// is a clean, non-tombstoned regular file in the immutable base snapshot.
    pub passthrough_backing: Option<PathBuf>,
}

/// Shared capability-fenced VFS facade over [`BranchManager`].
#[derive(Clone, Debug)]
pub struct BranchVfs {
    manager: Arc<Mutex<BranchManager>>,
}

impl BranchVfs {
    /// Wrap a [`BranchManager`] in a shared [`BranchVfs`].
    #[must_use]
    pub fn new(manager: BranchManager) -> Self {
        Self {
            manager: Arc::new(Mutex::new(manager)),
        }
    }

    /// Create a [`BranchVfs`] from an existing shared manager handle (for
    /// sharing with [`crate::control::ControlServer`]).
    #[must_use]
    pub const fn from_shared(manager: Arc<Mutex<BranchManager>>) -> Self {
        Self { manager }
    }

    /// Return the underlying shared [`BranchManager`] handle.
    #[must_use]
    pub fn shared_manager(&self) -> Arc<Mutex<BranchManager>> {
        Arc::clone(&self.manager)
    }

    fn lock(&self) -> Result<MutexGuard<'_, BranchManager>, PosixError> {
        self.manager.lock().map_err(|_| PosixError::Io)
    }

    /// Look up attributes for `path` (or `.`) inside `branch_id`.
    ///
    /// # Errors
    /// Returns [`PosixError::NotFound`] if the branch or entry does not exist
    /// (or is tombstoned), or [`PosixError::PermissionDenied`] for lexical escapes.
    pub fn getattr(&self, branch_id: &str, raw_path: &str) -> Result<FileAttr, PosixError> {
        let manager = self.lock()?;
        let branch = manager.branch(branch_id).ok_or(PosixError::NotFound)?;
        let relative = branch
            .policy
            .admit_read_or_root(raw_path)
            .map_err(|_| PosixError::PermissionDenied)?;
        if relative.is_root() {
            let mode = entry_mode(manager.base_root()).map_err(|_| PosixError::Io)?;
            return Ok(FileAttr {
                kind: VfsEntryKind::Directory,
                size: 0,
                mode,
                readonly_passthrough_eligible: false,
            });
        }
        let delta_path = branch.delta_path(&relative);
        if let Ok(meta) = fs::symlink_metadata(&delta_path) {
            return Ok(FileAttr {
                kind: entry_kind_from_meta(&meta),
                size: meta.len(),
                mode: mode_from_meta(&meta),
                readonly_passthrough_eligible: false,
            });
        }
        if branch.is_tombstoned(relative.as_path()) {
            return Err(PosixError::NotFound);
        }
        let base_path = manager.base_path(&relative);
        let meta = fs::symlink_metadata(&base_path).map_err(|_| PosixError::NotFound)?;
        let kind = entry_kind_from_meta(&meta);
        Ok(FileAttr {
            kind,
            size: meta.len(),
            mode: mode_from_meta(&meta),
            readonly_passthrough_eligible: kind == VfsEntryKind::File,
        })
    }

    /// Alias for [`Self::getattr`] matching FUSE `lookup`.
    ///
    /// # Errors
    /// Returns the same [`PosixError`] values as [`Self::getattr`].
    pub fn lookup(&self, branch_id: &str, raw_path: &str) -> Result<FileAttr, PosixError> {
        self.getattr(branch_id, raw_path)
    }

    /// List visible entries inside directory `raw_path` (use `"."` for root).
    ///
    /// Merges the delta layer over the immutable base directory, suppressing
    /// tombstones. Never injects a synthetic `/.branchfs_ctl` entry.
    ///
    /// # Errors
    /// Returns [`PosixError::NotFound`], [`PosixError::NotADirectory`], or
    /// [`PosixError::PermissionDenied`].
    pub fn readdir(&self, branch_id: &str, raw_path: &str) -> Result<Vec<DirEntry>, PosixError> {
        let manager = self.lock()?;
        let branch = manager.branch(branch_id).ok_or(PosixError::NotFound)?;
        let relative = branch
            .policy
            .admit_read_or_root(raw_path)
            .map_err(|_| PosixError::PermissionDenied)?;

        let mut merged: BTreeMap<String, VfsEntryKind> = BTreeMap::new();
        let mut saw_dir = relative.is_root();

        if !relative.is_root() && branch.is_tombstoned(relative.as_path()) {
            let delta_dir = branch.delta_path(&relative);
            if !delta_dir.is_dir() {
                return Err(PosixError::NotFound);
            }
        }

        // 1. Read immutable base directory if not tombstoned.
        if relative.is_root() || !branch.is_tombstoned(relative.as_path()) {
            let base_dir = manager.base_path(&relative);
            if let Ok(meta) = fs::symlink_metadata(&base_dir) {
                if !meta.file_type().is_dir() {
                    return Err(PosixError::NotADirectory);
                }
                saw_dir = true;
                for entry in fs::read_dir(&base_dir).map_err(|_| PosixError::Io)? {
                    let entry = entry.map_err(|_| PosixError::Io)?;
                    let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
                        continue;
                    };
                    let child_rel = if relative.is_root() {
                        PathBuf::from(&name)
                    } else {
                        relative.as_path().join(&name)
                    };
                    if branch.is_tombstoned(&child_rel) {
                        continue;
                    }
                    let meta = fs::symlink_metadata(entry.path()).map_err(|_| PosixError::Io)?;
                    merged.insert(name, entry_kind_from_meta(&meta));
                }
            }
        }

        // 2. Overlay delta directory entries.
        let delta_dir = branch.delta_path(&relative);
        if let Ok(meta) = fs::symlink_metadata(&delta_dir) {
            if !meta.file_type().is_dir() {
                return Err(PosixError::NotADirectory);
            }
            saw_dir = true;
            for entry in fs::read_dir(&delta_dir).map_err(|_| PosixError::Io)? {
                let entry = entry.map_err(|_| PosixError::Io)?;
                let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
                    continue;
                };
                let meta = fs::symlink_metadata(entry.path()).map_err(|_| PosixError::Io)?;
                merged.insert(name, entry_kind_from_meta(&meta));
            }
        }

        if !saw_dir {
            return Err(PosixError::NotFound);
        }

        Ok(merged
            .into_iter()
            .map(|(name, kind)| DirEntry { name, kind })
            .collect())
    }

    /// Admit an open operation and decide whether FUSE `O_RDONLY` passthrough
    /// may be granted.
    ///
    /// Writable opens NEVER receive `passthrough_backing = Some(...)` and are
    /// denied with `EACCES` (and logged in `scope_violations`) if outside the
    /// branch's `cap-root` write policy.
    ///
    /// # Errors
    /// Returns [`PosixError::PermissionDenied`] or [`PosixError::NotFound`].
    pub fn open(
        &self,
        branch_id: &str,
        raw_path: &str,
        mode: OpenMode,
    ) -> Result<OpenHandle, PosixError> {
        let mut manager = self.lock()?;
        let base_root = manager.base_root().to_path_buf();
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;

        if mode == OpenMode::Write {
            check_fence_epoch_or_log(branch, min_active_fence, "open_write", raw_path)?;
        }

        let admitted_for_probe = branch.policy.admit_read(raw_path).ok();
        let (is_clean_base_regular, base_backing) = match &admitted_for_probe {
            Some(rel) => {
                let delta_exists = fs::symlink_metadata(branch.delta_path(rel)).is_ok();
                let tombstoned = branch.is_tombstoned(rel.as_path());
                let base_path = base_root.join(rel.as_path());
                let base_is_regular =
                    fs::symlink_metadata(&base_path).is_ok_and(|meta| meta.file_type().is_file());
                (
                    !delta_exists && !tombstoned && base_is_regular,
                    Some(base_path),
                )
            }
            None => (false, None),
        };

        match branch
            .policy
            .admit_open(raw_path, mode, is_clean_base_regular)
        {
            PassthroughDecision::AllowReadOnlyPassthrough => {
                let rel = admitted_for_probe.ok_or(PosixError::PermissionDenied)?;
                Ok(OpenHandle {
                    branch_id: branch_id.to_string(),
                    path: rel.into_path_buf(),
                    mode,
                    passthrough_backing: base_backing,
                })
            }
            PassthroughDecision::RequireCoWBuffered => {
                let rel = match mode {
                    OpenMode::ReadOnly => branch
                        .policy
                        .admit_read(raw_path)
                        .map_err(|_| PosixError::PermissionDenied)?,
                    OpenMode::Write => branch
                        .policy
                        .admit_write(raw_path)
                        .map_err(|_| PosixError::PermissionDenied)?,
                };
                if mode == OpenMode::ReadOnly {
                    let delta_exists = fs::symlink_metadata(branch.delta_path(&rel)).is_ok();
                    let base_exists = !branch.is_tombstoned(rel.as_path())
                        && fs::symlink_metadata(base_root.join(rel.as_path())).is_ok();
                    if !delta_exists && !base_exists {
                        return Err(PosixError::NotFound);
                    }
                }
                Ok(OpenHandle {
                    branch_id: branch_id.to_string(),
                    path: rel.into_path_buf(),
                    mode,
                    passthrough_backing: None,
                })
            }
            PassthroughDecision::Deny(error) => {
                let op = match mode {
                    OpenMode::ReadOnly => "open_read",
                    OpenMode::Write => "open_write",
                };
                branch.record_violation(op, raw_path, error.code());
                Err(PosixError::PermissionDenied)
            }
        }
    }

    /// Read bytes from `raw_path` inside `branch_id` via lazy base fallback.
    ///
    /// # Errors
    /// Returns [`PosixError::NotFound`], [`PosixError::IsADirectory`],
    /// [`PosixError::PermissionDenied`], or [`PosixError::Io`].
    pub fn read(&self, branch_id: &str, raw_path: &str) -> Result<Vec<u8>, PosixError> {
        let manager = self.lock()?;
        let branch = manager.branch(branch_id).ok_or(PosixError::NotFound)?;
        let relative = branch
            .policy
            .admit_read(raw_path)
            .map_err(|_| PosixError::PermissionDenied)?;
        let delta_path = branch.delta_path(&relative);
        if let Ok(meta) = fs::symlink_metadata(&delta_path) {
            if meta.file_type().is_dir() {
                return Err(PosixError::IsADirectory);
            }
            return read_regular_or_link(&delta_path, &branch.files_dir, manager.base_root());
        }
        if branch.is_tombstoned(relative.as_path()) {
            return Err(PosixError::NotFound);
        }
        let base_path = manager.base_path(&relative);
        let meta = fs::symlink_metadata(&base_path).map_err(|_| PosixError::NotFound)?;
        if meta.file_type().is_dir() {
            return Err(PosixError::IsADirectory);
        }
        read_regular_or_link(&base_path, &branch.files_dir, manager.base_root())
    }

    /// Read the raw target of a symlink at `raw_path`.
    ///
    /// # Errors
    /// Returns [`PosixError::NotFound`], [`PosixError::InvalidArgument`], or
    /// [`PosixError::PermissionDenied`].
    pub fn readlink(&self, branch_id: &str, raw_path: &str) -> Result<PathBuf, PosixError> {
        let manager = self.lock()?;
        let branch = manager.branch(branch_id).ok_or(PosixError::NotFound)?;
        let relative = branch
            .policy
            .admit_read(raw_path)
            .map_err(|_| PosixError::PermissionDenied)?;
        let delta_path = branch.delta_path(&relative);
        if let Ok(meta) = fs::symlink_metadata(&delta_path) {
            if !meta.file_type().is_symlink() {
                return Err(PosixError::InvalidArgument);
            }
            return fs::read_link(&delta_path).map_err(|_| PosixError::Io);
        }
        if branch.is_tombstoned(relative.as_path()) {
            return Err(PosixError::NotFound);
        }
        let base_path = manager.base_path(&relative);
        let meta = fs::symlink_metadata(&base_path).map_err(|_| PosixError::NotFound)?;
        if !meta.file_type().is_symlink() {
            return Err(PosixError::InvalidArgument);
        }
        fs::read_link(&base_path).map_err(|_| PosixError::Io)
    }

    /// Create a new empty regular file at `raw_path` with Unix `mode`.
    ///
    /// # Errors
    /// Returns `EACCES` on scope violation, `EEXIST` if it already exists, or
    /// `EIO` on backing error.
    pub fn create(&self, branch_id: &str, raw_path: &str, mode: u32) -> Result<(), PosixError> {
        let mut manager = self.lock()?;
        let base_root = manager.base_root().to_path_buf();
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;
        let relative = admit_write_or_log(branch, min_active_fence, "create", raw_path)?;
        let delta_path = branch.delta_path(&relative);
        let already_exists = fs::symlink_metadata(&delta_path).is_ok()
            || (!branch.is_tombstoned(relative.as_path())
                && fs::symlink_metadata(base_root.join(relative.as_path())).is_ok());
        if already_exists {
            return Err(PosixError::AlreadyExists);
        }
        if let Some(parent) = delta_path.parent() {
            fs::create_dir_all(parent).map_err(|_| PosixError::Io)?;
        }
        File::create(&delta_path).map_err(|_| PosixError::Io)?;
        #[cfg(unix)]
        fs::set_permissions(&delta_path, fs::Permissions::from_mode(mode & 0o777))
            .map_err(|_| PosixError::Io)?;
        branch.clear_tombstone_for(relative.as_path());
        branch.delta_files.insert(relative.into_path_buf());
        Ok(())
    }

    /// Write `data` at `offset` in `raw_path` (creating or copying-up lazily).
    ///
    /// Enforces `cap-root` write scope and `StorageQuota` (`ENOSPC`). Note that
    /// writing to `/.branchfs_ctl` has NO special control semantics; it is
    /// treated as a regular path and rejected if outside write scope.
    ///
    /// # Errors
    /// Returns `EACCES` on scope violation, `ENOSPC` on quota exhaustion, or
    /// `EIO` on backing error.
    pub fn write(
        &self,
        branch_id: &str,
        raw_path: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<usize, PosixError> {
        let mut manager = self.lock()?;
        let base_root = manager.base_root().to_path_buf();
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;
        let relative = admit_write_or_log(branch, min_active_fence, "write", raw_path)?;
        let delta_path = branch.delta_path(&relative);
        let already_in_delta = fs::symlink_metadata(&delta_path).is_ok();

        // Lazy copy-up from immutable base on first write when overwriting or
        // writing at a non-zero offset.
        if !already_in_delta {
            let base_path = base_root.join(relative.as_path());
            let base_exists = !branch.is_tombstoned(relative.as_path())
                && fs::symlink_metadata(&base_path).is_ok_and(|meta| meta.file_type().is_file());
            if base_exists {
                let base_len = fs::symlink_metadata(&base_path)
                    .map_err(|_| PosixError::Io)?
                    .len();
                let write_end = offset
                    .checked_add(u64::try_from(data.len()).unwrap_or(u64::MAX))
                    .ok_or(PosixError::NoSpace)?;
                let final_len = base_len.max(write_end);
                if !branch.quota.try_reserve(final_len) {
                    return Err(PosixError::NoSpace);
                }
                if copy_entry_preserving_mode(&base_path, &delta_path).is_err() {
                    branch.quota.release(final_len);
                    return Err(PosixError::Io);
                }
                let mut file = OpenOptions::new()
                    .write(true)
                    .open(&delta_path)
                    .map_err(|_| PosixError::Io)?;
                file.seek(SeekFrom::Start(offset))
                    .map_err(|_| PosixError::Io)?;
                file.write_all(data).map_err(|_| PosixError::Io)?;
                branch.clear_tombstone_for(relative.as_path());
                branch.delta_files.insert(relative.into_path_buf());
                return Ok(data.len());
            }
        }

        let old_len = if already_in_delta {
            fs::symlink_metadata(&delta_path)
                .map_err(|_| PosixError::Io)?
                .len()
        } else {
            0
        };
        let write_end = offset
            .checked_add(u64::try_from(data.len()).unwrap_or(u64::MAX))
            .ok_or(PosixError::NoSpace)?;
        let new_len = old_len.max(write_end);
        if !branch.quota.try_adjust(old_len, new_len) {
            return Err(PosixError::NoSpace);
        }

        if let Some(parent) = delta_path.parent() {
            fs::create_dir_all(parent).map_err(|_| PosixError::Io)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&delta_path)
            .map_err(|_| PosixError::Io)?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| PosixError::Io)?;
        file.write_all(data).map_err(|_| PosixError::Io)?;

        branch.clear_tombstone_for(relative.as_path());
        branch.delta_files.insert(relative.into_path_buf());
        Ok(data.len())
    }

    /// Replace the full contents of `raw_path` with `data` (truncating any
    /// previous content).
    ///
    /// # Errors
    /// Returns `EACCES` on scope violation or `ENOSPC` on quota exhaustion.
    pub fn write_full(
        &self,
        branch_id: &str,
        raw_path: &str,
        data: &[u8],
    ) -> Result<(), PosixError> {
        let mut manager = self.lock()?;
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;
        let relative = admit_write_or_log(branch, min_active_fence, "write", raw_path)?;
        let delta_path = branch.delta_path(&relative);
        let old_len = fs::symlink_metadata(&delta_path).map_or(0, |meta| meta.len());
        let new_len = u64::try_from(data.len()).unwrap_or(u64::MAX);
        if !branch.quota.try_adjust(old_len, new_len) {
            return Err(PosixError::NoSpace);
        }
        if let Some(parent) = delta_path.parent() {
            fs::create_dir_all(parent).map_err(|_| PosixError::Io)?;
        }
        fs::write(&delta_path, data).map_err(|_| PosixError::Io)?;
        branch.clear_tombstone_for(relative.as_path());
        branch.delta_files.insert(relative.into_path_buf());
        Ok(())
    }

    /// Create a directory at `raw_path`.
    ///
    /// # Errors
    /// Returns `EACCES` on scope violation or `EEXIST` if it already exists.
    pub fn mkdir(&self, branch_id: &str, raw_path: &str) -> Result<(), PosixError> {
        let mut manager = self.lock()?;
        let base_root = manager.base_root().to_path_buf();
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;
        let relative = admit_write_or_log(branch, min_active_fence, "mkdir", raw_path)?;
        let delta_path = branch.delta_path(&relative);
        let exists = fs::symlink_metadata(&delta_path).is_ok()
            || (!branch.is_tombstoned(relative.as_path())
                && fs::symlink_metadata(base_root.join(relative.as_path())).is_ok());
        if exists {
            return Err(PosixError::AlreadyExists);
        }
        fs::create_dir_all(&delta_path).map_err(|_| PosixError::Io)?;
        branch.clear_tombstone_for(relative.as_path());
        branch.delta_dirs.insert(relative.into_path_buf());
        Ok(())
    }

    /// Remove a regular file or symlink at `raw_path` (recording a tombstone
    /// when the path exists in the immutable base tree).
    ///
    /// # Errors
    /// Returns `EACCES`, `ENOENT`, or `EISDIR`.
    pub fn unlink(&self, branch_id: &str, raw_path: &str) -> Result<(), PosixError> {
        let mut manager = self.lock()?;
        let base_root = manager.base_root().to_path_buf();
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;
        let relative = admit_write_or_log(branch, min_active_fence, "unlink", raw_path)?;
        let delta_path = branch.delta_path(&relative);
        let mut removed_any = false;
        if let Ok(meta) = fs::symlink_metadata(&delta_path) {
            if meta.file_type().is_dir() {
                return Err(PosixError::IsADirectory);
            }
            let len = meta.len();
            fs::remove_file(&delta_path).map_err(|_| PosixError::Io)?;
            branch.quota.release(len);
            branch.delta_files.remove(relative.as_path());
            removed_any = true;
        }
        let base_path = base_root.join(relative.as_path());
        if !branch.is_tombstoned(relative.as_path())
            && let Ok(meta) = fs::symlink_metadata(&base_path)
        {
            if meta.file_type().is_dir() {
                return Err(PosixError::IsADirectory);
            }
            branch.tombstones.insert(relative.into_path_buf());
            removed_any = true;
        }
        if !removed_any {
            return Err(PosixError::NotFound);
        }
        Ok(())
    }

    /// Remove an empty directory at `raw_path`.
    ///
    /// # Errors
    /// Returns `EACCES`, `ENOENT`, `ENOTDIR`, or `ENOTEMPTY`.
    pub fn rmdir(&self, branch_id: &str, raw_path: &str) -> Result<(), PosixError> {
        // Verify visible directory is empty first.
        let entries = self.readdir(branch_id, raw_path)?;
        if !entries.is_empty() {
            return Err(PosixError::DirectoryNotEmpty);
        }
        let mut manager = self.lock()?;
        let base_root = manager.base_root().to_path_buf();
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;
        let relative = admit_write_or_log(branch, min_active_fence, "rmdir", raw_path)?;
        let delta_path = branch.delta_path(&relative);
        if let Ok(meta) = fs::symlink_metadata(&delta_path) {
            if !meta.file_type().is_dir() {
                return Err(PosixError::NotADirectory);
            }
            fs::remove_dir(&delta_path).map_err(|_| PosixError::DirectoryNotEmpty)?;
            branch.delta_dirs.remove(relative.as_path());
        }
        let base_path = base_root.join(relative.as_path());
        if fs::symlink_metadata(&base_path).is_ok() {
            branch.tombstones.insert(relative.into_path_buf());
        }
        Ok(())
    }

    /// Rename `raw_src` to `raw_dst`. BOTH endpoints must satisfy the branch's
    /// `cap-root` write policy.
    ///
    /// # Errors
    /// Returns `EACCES` if either endpoint is outside scope, `ENOENT` if source
    /// does not exist, or `ENOSPC` if copying up exceeds quota.
    pub fn rename(&self, branch_id: &str, raw_src: &str, raw_dst: &str) -> Result<(), PosixError> {
        let mut manager = self.lock()?;
        let base_root = manager.base_root().to_path_buf();
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;
        let src = admit_write_or_log(branch, min_active_fence, "rename_src", raw_src)?;
        let dst = admit_write_or_log(branch, min_active_fence, "rename_dst", raw_dst)?;

        let src_delta = branch.delta_path(&src);
        let dst_delta = branch.delta_path(&dst);

        if let Some(parent) = dst_delta.parent() {
            fs::create_dir_all(parent).map_err(|_| PosixError::Io)?;
        }

        if let Ok(meta) = fs::symlink_metadata(&src_delta) {
            if meta.file_type().is_dir() {
                return Err(PosixError::IsADirectory);
            }
            if let Ok(existing_dst) = fs::symlink_metadata(&dst_delta) {
                branch.quota.release(existing_dst.len());
                let _ = fs::remove_file(&dst_delta);
            }
            fs::rename(&src_delta, &dst_delta).map_err(|_| PosixError::Io)?;
            branch.delta_files.remove(src.as_path());
            if fs::symlink_metadata(base_root.join(src.as_path())).is_ok() {
                branch.tombstones.insert(src.into_path_buf());
            }
            branch.clear_tombstone_for(dst.as_path());
            branch.delta_files.insert(dst.into_path_buf());
            return Ok(());
        }

        if branch.is_tombstoned(src.as_path()) {
            return Err(PosixError::NotFound);
        }
        let src_base = base_root.join(src.as_path());
        let src_meta = fs::symlink_metadata(&src_base).map_err(|_| PosixError::NotFound)?;
        if src_meta.file_type().is_dir() {
            return Err(PosixError::IsADirectory);
        }
        let old_dst_len = fs::symlink_metadata(&dst_delta).map_or(0, |meta| meta.len());
        if !branch.quota.try_adjust(old_dst_len, src_meta.len()) {
            return Err(PosixError::NoSpace);
        }
        copy_entry_preserving_mode(&src_base, &dst_delta).map_err(|_| PosixError::Io)?;
        branch.tombstones.insert(src.into_path_buf());
        branch.clear_tombstone_for(dst.as_path());
        branch.delta_files.insert(dst.into_path_buf());
        Ok(())
    }

    /// Create an internal symlink at `raw_link` pointing to `raw_target`.
    ///
    /// Both `raw_link` and `raw_target` are confined via `cap-root-core`.
    /// Absolute targets, `..` escapes beyond the repository root, and targets
    /// inside `.git`/`.pijul`/`.kiln` are rejected with `EACCES`.
    ///
    /// # Errors
    /// Returns `EACCES` on policy violation or `EEXIST` if `raw_link` exists.
    pub fn symlink(
        &self,
        branch_id: &str,
        raw_link: &str,
        raw_target: &str,
    ) -> Result<(), PosixError> {
        let mut manager = self.lock()?;
        let base_root = manager.base_root().to_path_buf();
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;
        check_fence_epoch_or_log(branch, min_active_fence, "symlink", raw_link)?;
        let (admitted_link, resolved) = match branch.policy.admit_symlink(raw_link, raw_target) {
            Ok(pair) => pair,
            Err(error) => {
                branch.record_violation("symlink", raw_link, error.code());
                return Err(PosixError::PermissionDenied);
            }
        };
        let delta_path = branch.delta_path(&admitted_link);
        let exists = fs::symlink_metadata(&delta_path).is_ok()
            || (!branch.is_tombstoned(admitted_link.as_path())
                && fs::symlink_metadata(base_root.join(admitted_link.as_path())).is_ok());
        if exists {
            return Err(PosixError::AlreadyExists);
        }
        let target_len =
            u64::try_from(resolved.raw_target().as_os_str().as_encoded_bytes().len()).unwrap_or(0);
        if !branch.quota.try_reserve(target_len) {
            return Err(PosixError::NoSpace);
        }
        if let Some(parent) = delta_path.parent() {
            fs::create_dir_all(parent).map_err(|_| PosixError::Io)?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(resolved.raw_target(), &delta_path)
            .map_err(|_| PosixError::Io)?;
        branch.clear_tombstone_for(admitted_link.as_path());
        branch.delta_files.insert(admitted_link.into_path_buf());
        Ok(())
    }

    /// Create an intra-scope hardlink from `raw_src` to `raw_dst`.
    ///
    /// Both `raw_src` and `raw_dst` must satisfy the branch's write scope so a
    /// hardlink can never alias or allow mutating a file outside scope.
    ///
    /// # Errors
    /// Returns `EACCES`, `ENOENT`, `EEXIST`, `EISDIR`, or `ENOSPC`.
    pub fn link(&self, branch_id: &str, raw_src: &str, raw_dst: &str) -> Result<(), PosixError> {
        let mut manager = self.lock()?;
        let base_root = manager.base_root().to_path_buf();
        let min_active_fence = manager.min_active_fence();
        let branch = manager.branch_mut(branch_id).ok_or(PosixError::NotFound)?;
        let src = admit_write_or_log(branch, min_active_fence, "link_src", raw_src)?;
        let dst = admit_write_or_log(branch, min_active_fence, "link_dst", raw_dst)?;

        let src_delta = branch.delta_path(&src);
        let dst_delta = branch.delta_path(&dst);
        let dst_exists = fs::symlink_metadata(&dst_delta).is_ok()
            || (!branch.is_tombstoned(dst.as_path())
                && fs::symlink_metadata(base_root.join(dst.as_path())).is_ok());
        if dst_exists {
            return Err(PosixError::AlreadyExists);
        }

        // Ensure source exists in delta (copy-up from base so we never hardlink
        // directly to the immutable base snapshot!).
        if fs::symlink_metadata(&src_delta).is_err() {
            if branch.is_tombstoned(src.as_path()) {
                return Err(PosixError::NotFound);
            }
            let src_base = base_root.join(src.as_path());
            let meta = fs::symlink_metadata(&src_base).map_err(|_| PosixError::NotFound)?;
            if meta.file_type().is_dir() {
                return Err(PosixError::IsADirectory);
            }
            if !branch.quota.try_reserve(meta.len()) {
                return Err(PosixError::NoSpace);
            }
            copy_entry_preserving_mode(&src_base, &src_delta).map_err(|_| PosixError::Io)?;
            branch.delta_files.insert(src.into_path_buf());
        } else {
            let meta = fs::symlink_metadata(&src_delta).map_err(|_| PosixError::Io)?;
            if meta.file_type().is_dir() {
                return Err(PosixError::IsADirectory);
            }
        }

        if let Some(parent) = dst_delta.parent() {
            fs::create_dir_all(parent).map_err(|_| PosixError::Io)?;
        }
        fs::hard_link(&src_delta, &dst_delta).map_err(|_| PosixError::Io)?;
        branch.clear_tombstone_for(dst.as_path());
        branch.delta_files.insert(dst.into_path_buf());
        Ok(())
    }

    /// Flush buffered writes for `raw_path` (genuine durability sync if backed
    /// in delta; no-op for clean immutable base files).
    ///
    /// # Errors
    /// Returns `ENOENT`, `EACCES`, or `EIO`.
    pub fn flush(&self, branch_id: &str, raw_path: &str) -> Result<(), PosixError> {
        self.fsync(branch_id, raw_path, false)
    }

    /// Synchronize a file's delta backing storage to disk (`sync_data` when
    /// `datasync` is true, else `sync_all`).
    ///
    /// # Errors
    /// Returns `ENOENT`, `EACCES`, or `EIO`.
    pub fn fsync(&self, branch_id: &str, raw_path: &str, datasync: bool) -> Result<(), PosixError> {
        let manager = self.lock()?;
        let branch = manager.branch(branch_id).ok_or(PosixError::NotFound)?;
        let relative = branch
            .policy
            .admit_read(raw_path)
            .map_err(|_| PosixError::PermissionDenied)?;
        let delta_path = branch.delta_path(&relative);
        if let Ok(meta) = fs::symlink_metadata(&delta_path) {
            if meta.file_type().is_file() {
                let file = File::open(&delta_path).map_err(|_| PosixError::Io)?;
                if datasync {
                    file.sync_data().map_err(|_| PosixError::Io)?;
                } else {
                    file.sync_all().map_err(|_| PosixError::Io)?;
                }
            }
            return Ok(());
        }
        if branch.is_tombstoned(relative.as_path())
            || fs::symlink_metadata(manager.base_path(&relative)).is_err()
        {
            return Err(PosixError::NotFound);
        }
        Ok(())
    }

    /// Synchronize a directory's delta backing directory handle to disk.
    ///
    /// # Errors
    /// Returns `ENOENT`, `EACCES`, or `EIO`.
    pub fn fsyncdir(&self, branch_id: &str, raw_path: &str) -> Result<(), PosixError> {
        let manager = self.lock()?;
        let branch = manager.branch(branch_id).ok_or(PosixError::NotFound)?;
        let relative = branch
            .policy
            .admit_read_or_root(raw_path)
            .map_err(|_| PosixError::PermissionDenied)?;
        let delta_dir = branch.delta_path(&relative);
        if delta_dir.is_dir() {
            let dir = File::open(&delta_dir).map_err(|_| PosixError::Io)?;
            dir.sync_all().map_err(|_| PosixError::Io)?;
            return Ok(());
        }
        if !relative.is_root()
            && (branch.is_tombstoned(relative.as_path()) || !manager.base_path(&relative).is_dir())
        {
            return Err(PosixError::NotFound);
        }
        Ok(())
    }

    /// Claim-fenced `open` with explicit deterministic `now_ms` clock.
    ///
    /// For `OpenMode::Write`, enforces `(now_ms < expires_ms)`,
    /// `(fence_epoch >= min_active_fence)`, and scope containment BEFORE
    /// granting a handle.
    ///
    /// # Errors
    /// Returns [`FencedVfsError::Fence`] on claim-fence refusal or
    /// [`FencedVfsError::Posix`] on host filesystem errors.
    pub fn fenced_open(
        &self,
        branch_id: &str,
        raw_path: &str,
        mode: OpenMode,
        now_ms: u64,
    ) -> Result<OpenHandle, FencedVfsError> {
        if mode == OpenMode::Write {
            self.preflight_fenced_write(branch_id, "open_write", raw_path, now_ms)?;
        }
        self.open(branch_id, raw_path, mode)
            .map_err(FencedVfsError::Posix)
    }

    /// Claim-fenced `create` with explicit deterministic `now_ms` clock.
    ///
    /// # Errors
    /// Returns [`FencedVfsError::Fence`] before mutating state on fence denial.
    pub fn fenced_create(
        &self,
        branch_id: &str,
        raw_path: &str,
        mode: u32,
        now_ms: u64,
    ) -> Result<(), FencedVfsError> {
        self.preflight_fenced_write(branch_id, "create", raw_path, now_ms)?;
        self.create(branch_id, raw_path, mode)
            .map_err(FencedVfsError::Posix)
    }

    /// Claim-fenced `write` with explicit deterministic `now_ms` clock.
    ///
    /// # Errors
    /// Returns [`FencedVfsError::Fence`] before mutating state on fence denial.
    pub fn fenced_write(
        &self,
        branch_id: &str,
        raw_path: &str,
        offset: u64,
        data: &[u8],
        now_ms: u64,
    ) -> Result<usize, FencedVfsError> {
        self.preflight_fenced_write(branch_id, "write", raw_path, now_ms)?;
        self.write(branch_id, raw_path, offset, data)
            .map_err(FencedVfsError::Posix)
    }

    /// Claim-fenced `write_full` with explicit deterministic `now_ms` clock.
    ///
    /// # Errors
    /// Returns [`FencedVfsError::Fence`] before mutating state on fence denial.
    pub fn fenced_write_full(
        &self,
        branch_id: &str,
        raw_path: &str,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), FencedVfsError> {
        self.preflight_fenced_write(branch_id, "write", raw_path, now_ms)?;
        self.write_full(branch_id, raw_path, data)
            .map_err(FencedVfsError::Posix)
    }

    /// Claim-fenced `mkdir` with explicit deterministic `now_ms` clock.
    ///
    /// # Errors
    /// Returns [`FencedVfsError::Fence`] before mutating state on fence denial.
    pub fn fenced_mkdir(
        &self,
        branch_id: &str,
        raw_path: &str,
        now_ms: u64,
    ) -> Result<(), FencedVfsError> {
        self.preflight_fenced_write(branch_id, "mkdir", raw_path, now_ms)?;
        self.mkdir(branch_id, raw_path)
            .map_err(FencedVfsError::Posix)
    }

    /// Claim-fenced `unlink` with explicit deterministic `now_ms` clock.
    ///
    /// # Errors
    /// Returns [`FencedVfsError::Fence`] before mutating state on fence denial.
    pub fn fenced_unlink(
        &self,
        branch_id: &str,
        raw_path: &str,
        now_ms: u64,
    ) -> Result<(), FencedVfsError> {
        self.preflight_fenced_write(branch_id, "unlink", raw_path, now_ms)?;
        self.unlink(branch_id, raw_path)
            .map_err(FencedVfsError::Posix)
    }

    /// Claim-fenced `rename` with explicit deterministic `now_ms` clock.
    ///
    /// Both source and destination paths are checked against the claim fence
    /// before any mutation occurs.
    ///
    /// # Errors
    /// Returns [`FencedVfsError::Fence`] before mutating state on fence denial.
    pub fn fenced_rename(
        &self,
        branch_id: &str,
        raw_src: &str,
        raw_dst: &str,
        now_ms: u64,
    ) -> Result<(), FencedVfsError> {
        self.preflight_fenced_write(branch_id, "rename_src", raw_src, now_ms)?;
        self.preflight_fenced_write(branch_id, "rename_dst", raw_dst, now_ms)?;
        self.rename(branch_id, raw_src, raw_dst)
            .map_err(FencedVfsError::Posix)
    }

    /// Claim-fenced `symlink` with explicit deterministic `now_ms` clock.
    ///
    /// Enforces liveness, monotonic fence epoch, link write scope, and symlink
    /// target confinement before creating the symlink.
    ///
    /// # Errors
    /// Returns [`FencedVfsError::Fence`] before mutating state on fence denial.
    pub fn fenced_symlink(
        &self,
        branch_id: &str,
        raw_link: &str,
        raw_target: &str,
        now_ms: u64,
    ) -> Result<(), FencedVfsError> {
        {
            let mut manager = self.lock().map_err(FencedVfsError::Posix)?;
            let min_active_fence = manager.min_active_fence();
            let branch = manager
                .branch_mut(branch_id)
                .ok_or(FencedVfsError::Posix(PosixError::NotFound))?;
            if let Some(binding) = branch.fence_binding.clone()
                && let Err(error) = binding.authorize_symlink(
                    &branch.policy,
                    raw_link,
                    raw_target,
                    now_ms,
                    min_active_fence,
                )
            {
                branch.record_violation("symlink", raw_link, error.code());
                return Err(FencedVfsError::Fence(error));
            }
        }
        self.symlink(branch_id, raw_link, raw_target)
            .map_err(FencedVfsError::Posix)
    }

    fn preflight_fenced_write(
        &self,
        branch_id: &str,
        operation: &str,
        raw_path: &str,
        now_ms: u64,
    ) -> Result<(), FencedVfsError> {
        let mut manager = self.lock().map_err(FencedVfsError::Posix)?;
        let min_active_fence = manager.min_active_fence();
        let branch = manager
            .branch_mut(branch_id)
            .ok_or(FencedVfsError::Posix(PosixError::NotFound))?;
        if let Some(binding) = branch.fence_binding.clone()
            && let Err(error) =
                binding.authorize_write(&branch.policy, raw_path, now_ms, min_active_fence)
        {
            branch.record_violation(operation, raw_path, error.code());
            return Err(FencedVfsError::Fence(error));
        }
        Ok(())
    }
}

fn check_fence_epoch_or_log(
    branch: &mut crate::branch::BranchState,
    min_active_fence: u64,
    operation: &str,
    raw_path: &str,
) -> Result<(), PosixError> {
    if let Some(binding) = branch.fence_binding.clone() {
        if let Err(error) = binding.check_epoch(min_active_fence) {
            branch.record_violation(operation, raw_path, error.code());
            return Err(PosixError::PermissionDenied);
        }
        if binding.allowed_scopes.is_empty() {
            branch.record_violation(operation, raw_path, "branchfs_fence_scope_denied");
            return Err(PosixError::PermissionDenied);
        }
    }
    Ok(())
}

fn admit_write_or_log(
    branch: &mut crate::branch::BranchState,
    min_active_fence: u64,
    operation: &str,
    raw_path: &str,
) -> Result<RootRelativePath, PosixError> {
    check_fence_epoch_or_log(branch, min_active_fence, operation, raw_path)?;
    match branch.policy.admit_write(raw_path) {
        Ok(admitted) => Ok(admitted),
        Err(error) => {
            branch.record_violation(operation, raw_path, error.code());
            Err(PosixError::PermissionDenied)
        }
    }
}

fn read_regular_or_link(
    backing: &Path,
    delta_root: &Path,
    base_root: &Path,
) -> Result<Vec<u8>, PosixError> {
    let meta = fs::symlink_metadata(backing).map_err(|_| PosixError::NotFound)?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(backing).map_err(|_| PosixError::Io)?;
        let parent_rel = backing
            .strip_prefix(delta_root)
            .or_else(|_| backing.strip_prefix(base_root))
            .ok()
            .and_then(Path::parent)
            .unwrap_or_else(|| Path::new(""));
        let candidate = parent_rel.join(&target);
        let admitted = cap_root_core::InternalSymlinkTarget::resolve(
            &RootRelativePath::new(
                backing
                    .strip_prefix(delta_root)
                    .or_else(|_| backing.strip_prefix(base_root))
                    .map_err(|_| PosixError::PermissionDenied)?,
                cap_root_core::AdmissionMode::NonEmptyRelative,
            )
            .map_err(|_| PosixError::PermissionDenied)?,
            &target,
        )
        .map_err(|_| PosixError::PermissionDenied)?;
        let _ = candidate;
        let resolved_delta = delta_root.join(admitted.resolved_target().as_path());
        if resolved_delta.is_file() {
            return read_file_bytes(&resolved_delta);
        }
        let resolved_base = base_root.join(admitted.resolved_target().as_path());
        if resolved_base.is_file() {
            return read_file_bytes(&resolved_base);
        }
        return Err(PosixError::NotFound);
    }
    read_file_bytes(backing)
}

fn read_file_bytes(path: &Path) -> Result<Vec<u8>, PosixError> {
    let mut file = File::open(path).map_err(|_| PosixError::Io)?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).map_err(|_| PosixError::Io)?;
    Ok(buf)
}

fn entry_kind_from_meta(meta: &fs::Metadata) -> VfsEntryKind {
    let ft = meta.file_type();
    if ft.is_dir() {
        VfsEntryKind::Directory
    } else if ft.is_symlink() {
        VfsEntryKind::Symlink
    } else {
        VfsEntryKind::File
    }
}

fn mode_from_meta(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        meta.permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0o644
    }
}

#[allow(dead_code)]
fn _assert_policy_error_debug(_: &PolicyError) {}
