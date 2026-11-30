//! Quota accounting, BLAKE3 hashing, safe file copying, and rollback-able
//! merge staging adapted from `multikernel/branchfs` with zero unsafe code
//! and zero panics.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use kiln_provider_api::workspace_branch::DEFAULT_DENIED_PREFIXES;

const HASH_BUFFER_BYTES: usize = 64 * 1024;

/// Per-branch byte quota enforced on every delta write/copy-up/create.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StorageQuota {
    limit_bytes: Option<u64>,
    used_bytes: u64,
}

impl StorageQuota {
    /// Create a quota tracker with an optional hard ceiling in bytes.
    #[must_use]
    pub const fn new(limit_bytes: Option<u64>) -> Self {
        Self {
            limit_bytes,
            used_bytes: 0,
        }
    }

    /// Return the configured ceiling, if any.
    #[must_use]
    pub const fn limit_bytes(&self) -> Option<u64> {
        self.limit_bytes
    }

    /// Return the currently accounted delta bytes.
    #[must_use]
    pub const fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    /// Reserve `additional` bytes against the quota.
    ///
    /// Returns `false` if adding `additional` would overflow or exceed
    /// `limit_bytes` (in which case the usage counter is left unchanged).
    pub fn try_reserve(&mut self, additional: u64) -> bool {
        let Some(next) = self.used_bytes.checked_add(additional) else {
            return false;
        };
        if let Some(limit) = self.limit_bytes
            && next > limit
        {
            return false;
        }
        self.used_bytes = next;
        true
    }

    /// Release `bytes` back to the quota (saturating at zero).
    pub const fn release(&mut self, bytes: u64) {
        self.used_bytes = self.used_bytes.saturating_sub(bytes);
    }

    /// Adjust quota when a delta file changes from `old_len` to `new_len`.
    pub fn try_adjust(&mut self, old_len: u64, new_len: u64) -> bool {
        if new_len >= old_len {
            self.try_reserve(new_len - old_len)
        } else {
            self.release(old_len - new_len);
            true
        }
    }
}

/// Compute the lowercase hex BLAKE3 digest of a regular file (or symlink target).
///
/// # Errors
/// Returns an I/O error if the path cannot be inspected or read.
pub fn blake3_entry(path: &Path) -> io::Result<String> {
    let meta = fs::symlink_metadata(path)?;
    let mut hasher = blake3::Hasher::new();
    if meta.file_type().is_symlink() {
        hasher.update(b"symlink\0");
        let target = fs::read_link(path)?;
        hasher.update(target.as_os_str().as_encoded_bytes());
        return Ok(hasher.finalize().to_hex().to_string());
    }
    hasher.update(b"file\0");
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; HASH_BUFFER_BYTES];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..read) {
            hasher.update(chunk);
        }
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Compute a deterministic BLAKE3 digest over a base snapshot directory tree,
/// skipping VCS metadata directories (`.git`, `.pijul`, `.kiln`).
///
/// # Errors
/// Returns an I/O error if the directory cannot be traversed.
pub fn blake3_tree(root: &Path) -> io::Result<String> {
    let mut entries: BTreeMap<String, PathBuf> = BTreeMap::new();
    collect_tree_entries(root, root, &mut entries)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln-branchfs-tree-v1\0");
    for (rel, abs) in entries {
        let meta = fs::symlink_metadata(&abs)?;
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        if meta.file_type().is_dir() {
            hasher.update(b"dir\0");
        } else {
            let entry_hash = blake3_entry(&abs)?;
            hasher.update(entry_hash.as_bytes());
            hasher.update(b"\0");
        }
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn collect_tree_entries(
    root: &Path,
    current: &Path,
    out: &mut BTreeMap<String, PathBuf>,
) -> io::Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .map_err(|_| io::Error::other("tree entry escaped root during hashing"))?;
        if let Some(first) = rel.components().next()
            && let Some(first_str) = first.as_os_str().to_str()
            && DEFAULT_DENIED_PREFIXES.contains(&first_str)
        {
            continue;
        }
        let rel_str = rel
            .to_str()
            .ok_or_else(|| io::Error::other("non-UTF-8 path in base snapshot"))?
            .to_string();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_dir() {
            out.insert(rel_str, path.clone());
            collect_tree_entries(root, &path, out)?;
        } else {
            out.insert(rel_str, path);
        }
    }
    Ok(())
}

/// Copy a regular file or symlink from `src` to `dst`, creating parent
/// directories and preserving Unix permissions. Returns copied byte size.
///
/// # Errors
/// Returns an I/O error if copying fails.
pub fn copy_entry_preserving_mode(src: &Path, dst: &Path) -> io::Result<u64> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(src)?;
        if fs::symlink_metadata(dst).is_ok() {
            fs::remove_file(dst)?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, dst)?;
        return Ok(u64::try_from(target.as_os_str().as_encoded_bytes().len()).unwrap_or(0));
    }
    let bytes = fs::copy(src, dst)?;
    #[cfg(unix)]
    {
        let mode = meta.permissions().mode() & 0o777;
        fs::set_permissions(dst, fs::Permissions::from_mode(mode))?;
    }
    Ok(bytes)
}

/// Return Unix permission mode bits (lower 12 bits) for a host path.
///
/// # Errors
/// Returns an I/O error if `symlink_metadata` fails.
pub fn entry_mode(path: &Path) -> io::Result<u32> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    {
        Ok(meta.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        Ok(0o644)
    }
}

/// Backup record used by [`StagedMerge`] to roll back a partially applied batch.
#[derive(Debug)]
enum BackupAction {
    RestoreFile { target: PathBuf, backup: PathBuf },
    RemoveCreated { target: PathBuf },
}

/// Rollback-able atomic staging helper for applying a set of file updates and
/// deletions to a target directory (e.g., scratch working copy during Pijul
/// recording). Any failure automatically restores prior state on drop unless
/// [`StagedMerge::commit`] is called.
#[derive(Debug)]
pub struct StagedMerge {
    backup_root: PathBuf,
    actions: Vec<BackupAction>,
    committed: bool,
    counter: u64,
}

impl StagedMerge {
    /// Start a staged merge using `backup_root` to hold temporary backups.
    ///
    /// # Errors
    /// Returns an I/O error if `backup_root` cannot be created.
    pub fn begin(backup_root: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&backup_root)?;
        Ok(Self {
            backup_root,
            actions: Vec::new(),
            committed: false,
            counter: 0,
        })
    }

    /// Stage copying `src` into `target`, backing up any existing file first.
    ///
    /// # Errors
    /// Returns an I/O error if backup or copy fails.
    pub fn stage_copy(&mut self, src: &Path, target: &Path) -> io::Result<()> {
        if fs::symlink_metadata(target).is_ok() {
            let backup = self.next_backup_path();
            copy_entry_preserving_mode(target, &backup)?;
            self.actions.push(BackupAction::RestoreFile {
                target: target.to_path_buf(),
                backup,
            });
        } else {
            self.actions.push(BackupAction::RemoveCreated {
                target: target.to_path_buf(),
            });
        }
        copy_entry_preserving_mode(src, target)?;
        Ok(())
    }

    /// Stage removing `target`, backing up its previous contents first.
    ///
    /// # Errors
    /// Returns an I/O error if backup or removal fails.
    pub fn stage_delete(&mut self, target: &Path) -> io::Result<()> {
        if let Ok(meta) = fs::symlink_metadata(target) {
            if meta.file_type().is_dir() {
                fs::remove_dir_all(target)?;
            } else {
                let backup = self.next_backup_path();
                copy_entry_preserving_mode(target, &backup)?;
                self.actions.push(BackupAction::RestoreFile {
                    target: target.to_path_buf(),
                    backup,
                });
                fs::remove_file(target)?;
            }
        }
        Ok(())
    }

    /// Finalize the merge and remove temporary backup files.
    ///
    /// # Errors
    /// Returns an I/O error if removing the backup directory fails.
    pub fn commit(mut self) -> io::Result<()> {
        self.committed = true;
        if self.backup_root.exists() {
            fs::remove_dir_all(&self.backup_root)?;
        }
        Ok(())
    }

    /// Explicitly roll back all staged mutations in reverse order.
    pub fn rollback(&mut self) {
        while let Some(action) = self.actions.pop() {
            match action {
                BackupAction::RestoreFile { target, backup } => {
                    let _ = copy_entry_preserving_mode(&backup, &target);
                }
                BackupAction::RemoveCreated { target } => {
                    let _ = fs::remove_file(&target);
                }
            }
        }
        let _ = fs::remove_dir_all(&self.backup_root);
        self.committed = true;
    }

    fn next_backup_path(&mut self) -> PathBuf {
        self.counter = self.counter.saturating_add(1);
        self.backup_root.join(format!("bak-{}", self.counter))
    }
}

impl Drop for StagedMerge {
    fn drop(&mut self) {
        if !self.committed {
            self.rollback();
        }
    }
}
