use base64::Engine;
use std::io::Read;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;

fn open_existing_parent(
    root: &std::path::Path,
    parent: &std::path::Path,
) -> Result<Option<std::os::fd::OwnedFd>, String> {
    let mut fd = crate::worker::files::directory(root)?;
    for part in parent.components() {
        let std::path::Component::Normal(name) = part else {
            return Err("cache restore path denied".into());
        };
        match nix::fcntl::openat(
            &fd,
            std::path::Path::new(name),
            nix::fcntl::OFlag::O_RDONLY
                | nix::fcntl::OFlag::O_DIRECTORY
                | nix::fcntl::OFlag::O_NOFOLLOW
                | nix::fcntl::OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::empty(),
        ) {
            Ok(next) => fd = next,
            Err(nix::errno::Errno::ENOENT) => return Ok(None),
            Err(_) => return Err("cache restore parent denied".into()),
        }
    }
    Ok(Some(fd))
}

fn preflight_file(root: &std::path::Path, file: &crate::cache::CacheFile) -> Result<(), String> {
    let parent_path = match file.path.parent() {
        Some(path) => path,
        None => std::path::Path::new(""),
    };
    let Some(fd) = open_existing_parent(root, parent_path)? else {
        return Ok(());
    };
    let name = file.path.file_name().ok_or("cache restore name missing")?;
    let metadata = match nix::sys::stat::fstatat(
        &fd,
        std::path::Path::new(name),
        nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW,
    ) {
        Ok(metadata) => metadata,
        Err(nix::errno::Errno::ENOENT) => return Ok(()),
        Err(_) => return Err("cache restore target unavailable".into()),
    };
    let kind =
        nix::sys::stat::SFlag::from_bits_truncate(metadata.st_mode) & nix::sys::stat::SFlag::S_IFMT;
    if kind != nix::sys::stat::SFlag::S_IFREG || metadata.st_nlink != 1 {
        return Err("cache restore target denied".into());
    }
    let bytes = crate::worker::files::artifact(root, &file.path, file.body_base64.len())?;
    if blake3::hash(&bytes).to_hex().as_str() != file.blake3 {
        return Err("cache restore existing content conflict".into());
    }
    Ok(())
}

fn preflight_entry(
    root: &std::path::Path,
    files: &[crate::cache::CacheFile],
) -> Result<(), String> {
    for file in files {
        preflight_file(root, file)?;
    }
    Ok(())
}

fn verify_existing(existing: std::os::fd::OwnedFd, bytes: &[u8]) -> Result<(), String> {
    let existing = std::fs::File::from(existing);
    let metadata = existing
        .metadata()
        .map_err(|_| "cache restore target unavailable")?;
    let expected_len = u64::try_from(bytes.len()).map_err(|_| "cache restore size overflow")?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() != expected_len {
        return Err("cache restore target conflict".into());
    }
    let mut previous = Vec::with_capacity(bytes.len());
    existing
        .take(expected_len.saturating_add(1))
        .read_to_end(&mut previous)
        .map_err(|_| "cache restore target read failed")?;
    if previous != bytes {
        return Err("cache restore target conflict".into());
    }
    Ok(())
}

fn stage_new_file(
    parent: &std::os::fd::OwnedFd,
    name: &std::ffi::OsStr,
    bytes: &[u8],
) -> Result<(), String> {
    let directory = std::path::PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()));
    let mut staged =
        tempfile::NamedTempFile::new_in(&directory).map_err(|_| "cache restore staging failed")?;
    staged
        .write_all(bytes)
        .map_err(|_| "cache restore write failed")?;
    staged
        .as_file()
        .sync_all()
        .map_err(|_| "cache restore sync failed")?;
    staged
        .persist_noclobber(directory.join(name))
        .map_err(|_| "cache restore atomic target conflict")?;
    Ok(())
}

fn restore_file(root: &std::path::Path, file: &crate::cache::CacheFile) -> Result<(), String> {
    let parent_path = match file.path.parent() {
        Some(path) => path,
        None => std::path::Path::new(""),
    };
    let parent = super::scan::directory_at(root, parent_path, true)?;
    let name = file.path.file_name().ok_or("cache restore name missing")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&file.body_base64)
        .map_err(|_| "cache restore encoding invalid")?;
    match nix::fcntl::openat(
        &parent,
        std::path::Path::new(name),
        nix::fcntl::OFlag::O_RDONLY
            | nix::fcntl::OFlag::O_NOFOLLOW
            | nix::fcntl::OFlag::O_NONBLOCK
            | nix::fcntl::OFlag::O_CLOEXEC,
        nix::sys::stat::Mode::empty(),
    ) {
        Ok(existing) => verify_existing(existing, &bytes),
        Err(nix::errno::Errno::ENOENT) => stage_new_file(&parent, name, &bytes),
        Err(_) => Err("cache restore symlink or target denied".into()),
    }
}

pub(super) fn restore_entry(
    root: &std::path::Path,
    entry: &crate::cache::CacheEntry,
) -> Result<(), String> {
    // verify() is always called first; no manifest path can bypass declaration.
    preflight_entry(root, &entry.files)?;
    for file in &entry.files {
        restore_file(root, file)?;
    }
    Ok(())
}
