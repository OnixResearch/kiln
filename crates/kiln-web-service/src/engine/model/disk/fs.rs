use fs2::FileExt as _;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};

/// Release ownership when the shell closes, not when the last inherited file
/// description closes. CLOEXEC alone leaves a fork-to-exec retention window.
pub struct StateLock(std::fs::File);

impl StateLock {
    pub(crate) fn acquire(path: &std::path::Path) -> Result<Self, String> {
        let file = owned_file(path)?;
        file.try_lock_exclusive()
            .map_err(|_| "service state already has an owner")?;
        Ok(Self(file))
    }

    /// Release ownership without running `Drop`, as the kernel does when a
    /// process dies. Lets a test reopen the state while the leaked engine stays.
    #[cfg(test)]
    pub(crate) fn release_as_if_process_died(&self) -> Result<(), String> {
        fs2::FileExt::unlock(&self.0).map_err(|error| error.to_string())
    }
}

impl Drop for StateLock {
    fn drop(&mut self) {
        if let Err(error) = fs2::FileExt::unlock(&self.0) {
            eprintln!("kiln state lock unlock failed: {error}");
        }
    }
}

pub fn private_directory(path: &std::path::Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_dir()
                || meta.uid() != nix::unistd::geteuid().as_raw()
                || meta.mode() & 0o777 != 0o700
            {
                return Err("state root must be an owned private directory".into());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(path)
                .map_err(|_| "private state directory cannot be created")?;
        }
        Err(_) => return Err("private state metadata unavailable".into()),
    }
    // Sticky shared ancestors such as /tmp cannot rename another owner's entries.
    for ancestor in path.ancestors() {
        let metadata =
            std::fs::symlink_metadata(ancestor).map_err(|_| "state ancestor unavailable")?;
        if metadata.file_type().is_symlink()
            || (metadata.mode() & 0o022 != 0 && metadata.mode() & 0o1000 == 0)
        {
            return Err(
                "state ancestors may not permit untrusted replacement or symlink traversal".into(),
            );
        }
    }
    Ok(())
}

pub fn owned_file(path: &std::path::Path) -> Result<std::fs::File, String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "private state file cannot be opened")?;
    let meta = file
        .metadata()
        .map_err(|_| "state file metadata unavailable")?;
    if !meta.is_file()
        || meta.uid() != nix::unistd::geteuid().as_raw()
        || meta.mode() & 0o777 != 0o600
        || meta.nlink() != 1
    {
        return Err("state file must be owned private regular file".into());
    }
    Ok(file)
}

/// Publish one immutable owned blob without replacing an existing identity.
pub(crate) fn publish_retained(
    directory: &std::path::Path,
    id: &str,
    bytes: &[u8],
) -> Result<(), String> {
    if !hex_identity(id) {
        return Err("retained identity invalid".into());
    }
    private_directory(directory)?;
    let temporary = directory.join(format!("{id}.tmp"));
    let path = directory.join(id);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temporary)
        .map_err(|_| "retained publication reserved or unavailable")?;
    let result = (|| -> Result<(), std::io::Error> {
        file.write_all(bytes)?;
        file.sync_all()?;
        // Linking is atomic and, unlike rename, cannot replace an admitted blob.
        std::fs::hard_link(&temporary, &path)?;
        std::fs::remove_file(&temporary)?;
        std::fs::File::open(directory)?.sync_all()
    })();
    if result.is_err() {
        if let Err(cleanup_err) = std::fs::remove_file(&temporary) {
            eprintln!("kiln retained temp cleanup failed: {cleanup_err}");
        }
        return Err("retained publication failed; restart requires recovery".into());
    }
    Ok(())
}

/// Publish one immutable owned blob exactly like [`publish_retained`] but defer
/// durability: the blob is visible and complete for readers immediately, and
/// the caller owns issuing [`sync_retained_directory`] before any database row
/// that references the blob is committed (group commit).
pub(crate) fn publish_retained_unsynced(
    directory: &std::path::Path,
    id: &str,
    bytes: &[u8],
) -> Result<(), String> {
    if !hex_identity(id) {
        return Err("retained identity invalid".into());
    }
    private_directory(directory)?;
    let temporary = directory.join(format!("{id}.tmp"));
    let path = directory.join(id);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temporary)
        .map_err(|_| "retained publication reserved or unavailable")?;
    let result = (|| -> Result<(), std::io::Error> {
        file.write_all(bytes)?;
        // Linking is atomic and, unlike rename, cannot replace an admitted blob.
        std::fs::hard_link(&temporary, &path)?;
        std::fs::remove_file(&temporary)
    })();
    if result.is_err() {
        if let Err(cleanup_err) = std::fs::remove_file(&temporary) {
            eprintln!("kiln retained temp cleanup failed: {cleanup_err}");
        }
        return Err("retained publication failed; restart requires recovery".into());
    }
    Ok(())
}

/// Make every blob and directory entry published into `directory`'s filesystem
/// durable with a single `syncfs(2)` instead of two `fsync(2)` calls per blob.
pub(crate) fn sync_retained_directory(directory: &std::path::Path) -> Result<(), String> {
    let handle = std::fs::File::open(directory).map_err(|_| "retained directory unavailable")?;
    nix::unistd::syncfs(&handle).map_err(|_| "retained directory sync failed".to_owned())
}

/// Verify retained blob existence, ownership, permissions, link count, and exact
/// byte length without reading or BLAKE3-hashing the retained contents.
pub(crate) fn verify_retained_metadata(
    directory: &std::path::Path,
    id: &str,
    length: usize,
    digest: &str,
) -> Result<(), String> {
    if !hex_identity(id) || !hex_identity(digest) {
        return Err("retained metadata invalid".into());
    }
    let meta = std::fs::symlink_metadata(directory.join(id))
        .map_err(|_| "retained bytes unavailable")?;
    let expected_len = u64::try_from(length).map_err(|_| "retained size invalid")?;
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.uid() != nix::unistd::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o777 != 0o600
        || meta.len() != expected_len
    {
        return Err("retained ownership or size conflict".into());
    }
    Ok(())
}

pub(crate) fn read_retained(
    directory: &std::path::Path,
    id: &str,
    length: usize,
    digest: &str,
) -> Result<Vec<u8>, String> {
    if !hex_identity(id) || !hex_identity(digest) {
        return Err("retained metadata invalid".into());
    }
    private_directory(directory)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join(id))
        .map_err(|_| "retained bytes unavailable")?;
    let meta = file
        .metadata()
        .map_err(|_| "retained metadata unavailable")?;
    let expected_len = u64::try_from(length).map_err(|_| "retained size invalid")?;
    if !meta.is_file()
        || meta.uid() != nix::unistd::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o777 != 0o600
        || meta.len() != expected_len
    {
        return Err("retained ownership or size conflict".into());
    }
    let limit = expected_len
        .checked_add(1)
        .ok_or("retained size overflow")?;
    let mut bytes = Vec::with_capacity(length);
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| "retained read failed")?;
    if bytes.len() != length || blake3::hash(&bytes).to_hex().as_str() != digest {
        return Err("retained content conflict".into());
    }
    Ok(bytes)
}

pub(crate) fn hex_identity(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use fs2::FileExt as _;

    #[test]
    fn state_ownership_releases_before_inherited_description_closes() -> Result<(), String> {
        let root = tempfile::tempdir().map_err(|error| format!("fixture failed: {error}"))?;
        let path = root.path().join("service.lock");
        let owner = super::StateLock::acquire(&path)?;
        // dup and fork retain the same open file description. Keep that
        // description alive without racing an actual child process.
        let inherited = owner
            .0
            .try_clone()
            .map_err(|error| format!("fixture failed: {error}"))?;
        let contender = super::owned_file(&path)?;
        assert_eq!(
            contender
                .try_lock_exclusive()
                .err()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::WouldBlock)
        );
        drop(owner);
        contender
            .try_lock_exclusive()
            .map_err(|error| format!("ownership was not released: {error}"))?;
        drop(inherited);
        let third = super::owned_file(&path)?;
        assert_eq!(
            third.try_lock_exclusive().err().map(|error| error.kind()),
            Some(std::io::ErrorKind::WouldBlock)
        );
        Ok(())
    }
}
