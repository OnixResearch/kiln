//! Exclusive cache-directory ownership, marker verification, and staging recovery.

use std::io::{Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};

use fs2::FileExt as _;

const MARKER: &[u8] = b"kiln.shared-cache.storage.v1\n";

/// Exclusive cache-directory ownership. Closing our descriptor alone leaves the
/// flock held while a concurrently forked child still has its inherited copy.
#[derive(Debug)]
struct OwnerLock(std::fs::File);

impl Drop for OwnerLock {
    fn drop(&mut self) {
        if fs2::FileExt::unlock(&self.0).is_err() {
            // Best-effort unlock on drop; closing the descriptor releases non-inherited locks.
        }
    }
}

/// A dedicated private directory, separately locked from canonical state. Only
/// verified cache entries created in its marked child are eligible for eviction.
#[derive(Debug)]
pub struct CacheStore {
    pub profile: super::CacheProfile,
    pub(super) directory: std::path::PathBuf,
    _lock: OwnerLock,
    pub(super) directory_handle: std::fs::File,
}

fn open_directory(
    root: &std::path::Path,
) -> Result<(bool, std::path::PathBuf, std::fs::File), String> {
    crate::worker::files::owned_directory(root)?;
    let directory = root.join("kiln-cache-v1");
    let is_created = match std::fs::DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(_) => return Err("cache directory creation failed".into()),
    };
    crate::worker::files::owned_directory(&directory)?;
    // Anchor subsequent paths to the opened directory, not a mutable ancestor.
    let fd = crate::worker::files::directory(&directory)?;
    let directory_handle = std::fs::File::from(fd);
    let anchored =
        std::path::PathBuf::from(format!("/proc/self/fd/{}", directory_handle.as_raw_fd()));
    Ok((is_created, anchored, directory_handle))
}

fn verify_or_write_marker(
    directory_handle: &std::fs::File,
    is_created: bool,
) -> Result<(), String> {
    let flags = if is_created {
        nix::fcntl::OFlag::O_WRONLY
            | nix::fcntl::OFlag::O_CREAT
            | nix::fcntl::OFlag::O_EXCL
            | nix::fcntl::OFlag::O_NOFOLLOW
            | nix::fcntl::OFlag::O_CLOEXEC
    } else {
        nix::fcntl::OFlag::O_RDONLY
            | nix::fcntl::OFlag::O_NOFOLLOW
            | nix::fcntl::OFlag::O_NONBLOCK
            | nix::fcntl::OFlag::O_CLOEXEC
    };
    let marker_fd = nix::fcntl::openat(
        directory_handle,
        std::path::Path::new("owner.marker"),
        flags,
        nix::sys::stat::Mode::from_bits_truncate(0o600),
    )
    .map_err(|_| "cache ownership marker unavailable; historical data preserved")?;
    let mut marker = std::fs::File::from(marker_fd);
    if is_created {
        marker
            .write_all(MARKER)
            .map_err(|_| "cache ownership marker write failed")?;
        marker
            .sync_all()
            .map_err(|_| "cache ownership marker sync failed")?;
        return Ok(());
    }
    let metadata = marker
        .metadata()
        .map_err(|_| "cache ownership marker unavailable")?;
    let marker_len = u64::try_from(MARKER.len()).map_err(|_| "cache ownership marker denied")?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != nix::unistd::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
        || metadata.len() != marker_len
    {
        return Err("cache ownership marker denied".into());
    }
    let mut bytes = Vec::with_capacity(MARKER.len());
    marker
        .take(marker_len.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "cache ownership marker read failed")?;
    if bytes != MARKER {
        return Err("cache ownership marker conflict".into());
    }
    Ok(())
}

fn acquire_owner_lock(directory: &std::path::Path) -> Result<OwnerLock, String> {
    let lock_path = directory.join("owner.lock");
    let lock_fd = nix::fcntl::open(
        &lock_path,
        nix::fcntl::OFlag::O_RDWR
            | nix::fcntl::OFlag::O_CREAT
            | nix::fcntl::OFlag::O_NOFOLLOW
            | nix::fcntl::OFlag::O_CLOEXEC,
        nix::sys::stat::Mode::from_bits_truncate(0o600),
    )
    .map_err(|_| "cache lock unavailable")?;
    let lock = std::fs::File::from(lock_fd);
    let lock_metadata = lock
        .metadata()
        .map_err(|_| "cache lock metadata unavailable")?;
    if !lock_metadata.is_file()
        || lock_metadata.nlink() != 1
        || lock_metadata.uid() != nix::unistd::geteuid().as_raw()
        || lock_metadata.mode() & 0o077 != 0
    {
        return Err("cache lock file denied".into());
    }
    lock.try_lock_exclusive()
        .map_err(|_| "cache directory already owned")?;
    Ok(OwnerLock(lock))
}

fn recover_staging(
    directory: &std::path::Path,
    directory_handle: &std::fs::File,
) -> Result<(), String> {
    let staging = directory.join("staging");
    match nix::sys::stat::mkdirat(
        directory_handle,
        std::path::Path::new("staging"),
        nix::sys::stat::Mode::from_bits_truncate(0o700),
    ) {
        Ok(()) | Err(nix::errno::Errno::EEXIST) => (),
        Err(_) => return Err("cache staging creation failed".into()),
    }
    // The /proc/self/fd anchor intentionally contains a symlink. Do not
    // pass it through the absolute no-symlink traversal guard; open the
    // child relative to our already validated directory descriptor.
    let staging_handle = std::fs::File::from(
        nix::fcntl::openat(
            directory_handle,
            std::path::Path::new("staging"),
            nix::fcntl::OFlag::O_RDONLY
                | nix::fcntl::OFlag::O_DIRECTORY
                | nix::fcntl::OFlag::O_NOFOLLOW
                | nix::fcntl::OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::empty(),
        )
        .map_err(|_| "cache staging directory denied")?,
    );
    let metadata = staging_handle
        .metadata()
        .map_err(|_| "cache staging metadata unavailable")?;
    if !metadata.is_dir()
        || metadata.uid() != nix::unistd::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        return Err("cache staging directory must be private and owned".into());
    }
    // Only this marked directory is ours to recover, under exclusive lock.
    for (index, entry) in std::fs::read_dir(&staging)
        .map_err(|_| "cache staging inventory failed")?
        .enumerate()
    {
        if index >= super::MAX_ENTRIES {
            return Err("cache staging inventory bound exceeded".into());
        }
        let entry = entry.map_err(|_| "cache staging inventory failed")?;
        std::fs::remove_file(entry.path()).map_err(|_| "cache orphan removal failed")?;
    }
    staging_handle
        .sync_all()
        .map_err(|_| "cache staging recovery sync failed".into())
}

impl CacheStore {
    pub fn open(profile: super::CacheProfile) -> Result<Self, String> {
        profile.admit()?;
        let (is_created, directory, directory_handle) = open_directory(&profile.directory)?;
        verify_or_write_marker(&directory_handle, is_created)?;
        let lock = acquire_owner_lock(&directory)?;
        recover_staging(&directory, &directory_handle)?;
        directory_handle
            .sync_all()
            .map_err(|_| "cache initialization sync failed")?;
        if is_created {
            std::fs::File::open(&profile.directory)
                .and_then(|file| file.sync_all())
                .map_err(|_| "cache root sync failed")?;
        }
        Ok(Self {
            profile,
            directory,
            _lock: lock,
            directory_handle,
        })
    }
}
