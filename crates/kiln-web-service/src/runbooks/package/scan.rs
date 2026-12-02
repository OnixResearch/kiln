//! Symlink-refusing, bounded, iterative filesystem reader for workflow-template bundles.

use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;

const MAX_BUNDLE_FILE_BYTES_U64: u64 = 1_048_576;
const MAX_DIR_ENTRIES: usize = 256;
const MAX_WALK_DIRS: usize = 64;

struct WalkFrame {
    dir_fd: std::os::fd::OwnedFd,
    dir_path: std::path::PathBuf,
    prefix: String,
    depth: usize,
}

struct WalkState {
    total_bytes: usize,
    captured: std::collections::BTreeMap<String, Vec<u8>>,
    stack: Vec<WalkFrame>,
}

pub(super) fn walk_bundle_dir(
    root_fd: std::os::fd::OwnedFd,
    root_path: std::path::PathBuf,
) -> Result<std::collections::BTreeMap<String, Vec<u8>>, super::BundleVerifyError> {
    let mut state = WalkState {
        total_bytes: 0,
        captured: std::collections::BTreeMap::new(),
        stack: Vec::with_capacity(MAX_WALK_DIRS),
    };
    state.stack.push(WalkFrame {
        dir_fd: root_fd,
        dir_path: root_path,
        prefix: String::new(),
        depth: 0,
    });
    for _ in 0..MAX_WALK_DIRS {
        let Some(frame) = state.stack.pop() else {
            return Ok(state.captured);
        };
        verify_dir_identity(&frame.dir_fd, &frame.dir_path)?;
        let names = read_dir_names(&frame.dir_path)?;
        for name in names {
            process_dir_entry(&frame, &name, &mut state)?;
        }
    }
    Err(super::BundleVerifyError::Drift(
        "bundle directory count exceeded".into(),
    ))
}

fn verify_dir_identity(
    dir_fd: &std::os::fd::OwnedFd,
    dir_path: &std::path::Path,
) -> Result<(), super::BundleVerifyError> {
    let dir_stat = nix::sys::stat::fstat(dir_fd)
        .map_err(|_| super::BundleVerifyError::Drift("bundle directory stat failed".into()))?;
    let dir_meta = std::fs::symlink_metadata(dir_path)
        .map_err(|_| super::BundleVerifyError::Drift("bundle directory metadata failed".into()))?;
    if !dir_meta.is_dir() || dir_meta.dev() != dir_stat.st_dev || dir_meta.ino() != dir_stat.st_ino
    {
        return Err(super::BundleVerifyError::Drift(
            "bundle directory swapped or symlinked during walk".into(),
        ));
    }
    Ok(())
}

fn read_dir_names(
    dir_path: &std::path::Path,
) -> Result<std::collections::BTreeSet<String>, super::BundleVerifyError> {
    let read_dir = std::fs::read_dir(dir_path)
        .map_err(|_| super::BundleVerifyError::Drift("bundle directory read failed".into()))?;
    let mut names = std::collections::BTreeSet::new();
    for entry in read_dir {
        let entry = entry
            .map_err(|_| super::BundleVerifyError::Drift("bundle entry read failed".into()))?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            return Err(super::BundleVerifyError::Drift(
                "non-UTF-8 file name in bundle".into(),
            ));
        };
        if name == "." || name == ".." {
            continue;
        }
        if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains('\0') {
            return Err(super::BundleVerifyError::Drift(
                "unsafe file name in bundle".into(),
            ));
        }
        if names.len() >= MAX_DIR_ENTRIES {
            return Err(super::BundleVerifyError::Drift(
                "bundle directory entry count exceeded".into(),
            ));
        }
        names.insert(name.to_owned());
    }
    Ok(names)
}

fn process_dir_entry(
    frame: &WalkFrame,
    name: &str,
    state: &mut WalkState,
) -> Result<(), super::BundleVerifyError> {
    let rel = if frame.prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{}/{name}", frame.prefix)
    };
    let entry_fd = nix::fcntl::openat(
        &frame.dir_fd,
        std::path::Path::new(name),
        nix::fcntl::OFlag::O_RDONLY
            | nix::fcntl::OFlag::O_NOFOLLOW
            | nix::fcntl::OFlag::O_NONBLOCK
            | nix::fcntl::OFlag::O_CLOEXEC,
        nix::sys::stat::Mode::empty(),
    )
    .map_err(|err| {
        if err == nix::errno::Errno::ELOOP {
            super::BundleVerifyError::Drift(format!("symlink rejected in bundle: {rel}"))
        } else {
            super::BundleVerifyError::Drift(format!("cannot open bundle entry: {rel}"))
        }
    })?;
    let before = nix::sys::stat::fstat(&entry_fd)
        .map_err(|_| super::BundleVerifyError::Drift("bundle stat failed".into()))?;
    let mode = before.st_mode & libc::S_IFMT;
    if mode == libc::S_IFDIR {
        enqueue_subdir(frame, name, rel, state)
    } else if mode == libc::S_IFREG {
        read_regular_file(entry_fd, rel, state)
    } else {
        Err(super::BundleVerifyError::Drift(format!(
            "non-regular file rejected in bundle: {rel}"
        )))
    }
}

fn enqueue_subdir(
    frame: &WalkFrame,
    name: &str,
    rel: String,
    state: &mut WalkState,
) -> Result<(), super::BundleVerifyError> {
    let next_depth = frame.depth.saturating_add(1);
    if next_depth > super::MAX_WALK_DEPTH {
        return Err(super::BundleVerifyError::Drift(
            "bundle directory depth exceeded".into(),
        ));
    }
    if state.stack.len() >= MAX_WALK_DIRS {
        return Err(super::BundleVerifyError::Drift(
            "bundle directory count exceeded".into(),
        ));
    }
    let subdir_fd = nix::fcntl::openat(
        &frame.dir_fd,
        std::path::Path::new(name),
        nix::fcntl::OFlag::O_RDONLY
            | nix::fcntl::OFlag::O_DIRECTORY
            | nix::fcntl::OFlag::O_NOFOLLOW
            | nix::fcntl::OFlag::O_CLOEXEC,
        nix::sys::stat::Mode::empty(),
    )
    .map_err(|_| super::BundleVerifyError::Drift(format!("symlink or unsafe subdir: {rel}")))?;
    state.stack.push(WalkFrame {
        dir_fd: subdir_fd,
        dir_path: frame.dir_path.join(name),
        prefix: rel,
        depth: next_depth,
    });
    Ok(())
}

fn read_regular_file(
    entry_fd: std::os::fd::OwnedFd,
    rel: String,
    state: &mut WalkState,
) -> Result<(), super::BundleVerifyError> {
    if state.captured.len() >= super::MAX_BUNDLE_FILES {
        return Err(super::BundleVerifyError::Drift(
            "bundle exceeds MAX_BUNDLE_FILES".into(),
        ));
    }
    let file = std::fs::File::from(entry_fd);
    let meta_before = file
        .metadata()
        .map_err(|_| super::BundleVerifyError::Drift("bundle file metadata failed".into()))?;
    if !meta_before.is_file()
        || meta_before.nlink() != 1
        || meta_before.len() > MAX_BUNDLE_FILE_BYTES_U64
    {
        return Err(super::BundleVerifyError::Drift(format!(
            "bundle file type, nlink, or size rejected: {rel}"
        )));
    }
    let expected_len = usize::try_from(meta_before.len()).map_err(|_| {
        super::BundleVerifyError::Drift(format!("bundle file size overflow: {rel}"))
    })?;
    let mut bytes = Vec::with_capacity(expected_len);
    std::io::Read::by_ref(&mut &file)
        .take(MAX_BUNDLE_FILE_BYTES_U64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| super::BundleVerifyError::Drift(format!("bundle file read failed: {rel}")))?;
    let meta_after = file
        .metadata()
        .map_err(|_| super::BundleVerifyError::Drift("bundle file metadata failed".into()))?;
    if bytes.len() > super::MAX_BUNDLE_FILE_BYTES
        || u64::try_from(bytes.len()).ok() != Some(meta_before.len())
        || meta_after.len() != meta_before.len()
        || meta_before.mtime() != meta_after.mtime()
        || meta_before.mtime_nsec() != meta_after.mtime_nsec()
        || meta_before.ctime() != meta_after.ctime()
        || meta_before.ctime_nsec() != meta_after.ctime_nsec()
    {
        return Err(super::BundleVerifyError::Drift(format!(
            "bundle file changed during read or exceeded bound: {rel}"
        )));
    }
    state.total_bytes = state
        .total_bytes
        .checked_add(bytes.len())
        .ok_or_else(|| super::BundleVerifyError::Drift("bundle size overflow".into()))?;
    if state.total_bytes > super::MAX_BUNDLE_BYTES {
        return Err(super::BundleVerifyError::Drift(
            "bundle exceeds MAX_BUNDLE_BYTES".into(),
        ));
    }
    state.captured.insert(rel, bytes);
    Ok(())
}
