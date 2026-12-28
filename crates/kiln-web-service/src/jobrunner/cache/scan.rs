use base64::Engine;
use std::os::fd::AsRawFd;

const MAX_INITIAL_CAPACITY: usize = 64;

pub(super) struct CollectState {
    files: Vec<crate::cache::CacheFile>,
    total_bytes: usize,
    visited: usize,
}

impl CollectState {
    pub(super) fn with_capacity(maximum_files: usize) -> Self {
        Self {
            files: Vec::with_capacity(maximum_files.min(MAX_INITIAL_CAPACITY)),
            total_bytes: 0,
            visited: 0,
        }
    }

    pub(super) fn into_files(self) -> Vec<crate::cache::CacheFile> {
        self.files
    }
}

pub(super) fn directory_at(
    root: &std::path::Path,
    relative: &std::path::Path,
    should_create: bool,
) -> Result<std::os::fd::OwnedFd, String> {
    let mut fd = crate::worker::files::directory(root)?;
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err("cache directory traversal denied".into());
        };
        let path = std::path::Path::new(name);
        if should_create {
            create_directory_component(&fd, path)?;
        }
        fd = nix::fcntl::openat(
            &fd,
            path,
            nix::fcntl::OFlag::O_RDONLY
                | nix::fcntl::OFlag::O_DIRECTORY
                | nix::fcntl::OFlag::O_NOFOLLOW
                | nix::fcntl::OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::empty(),
        )
        .map_err(|_| "cache directory traversal denied")?;
    }
    Ok(fd)
}

fn create_directory_component(
    parent: &std::os::fd::OwnedFd,
    path: &std::path::Path,
) -> Result<(), String> {
    match nix::sys::stat::mkdirat(
        parent,
        path,
        nix::sys::stat::Mode::from_bits_truncate(0o700),
    ) {
        Ok(()) | Err(nix::errno::Errno::EEXIST) => Ok(()),
        Err(_) => Err("cache directory creation failed".into()),
    }
}

struct WalkStack(Vec<std::path::PathBuf>);

pub(super) fn collect(
    root: &std::path::Path,
    relative: &std::path::Path,
    config: &crate::cache::WorkerCacheProfile,
    state: &mut CollectState,
) -> Result<(), String> {
    let mut stack = WalkStack(Vec::with_capacity(
        config.maximum_files.min(MAX_INITIAL_CAPACITY),
    ));
    stack.0.push(relative.to_path_buf());
    for _ in 0..=config.maximum_files {
        let Some(current) = stack.0.pop() else {
            return Ok(());
        };
        state.visited = state
            .visited
            .checked_add(1)
            .ok_or("cache traversal overflow")?;
        if state.visited > config.maximum_files {
            return Err("cache traversal count exceeded".into());
        }
        visit_path(root, &current, config, state, &mut stack)?;
    }
    Err("cache traversal count exceeded".into())
}

fn visit_path(
    root: &std::path::Path,
    relative: &std::path::Path,
    config: &crate::cache::WorkerCacheProfile,
    state: &mut CollectState,
    stack: &mut WalkStack,
) -> Result<(), String> {
    if !crate::cache::safe_path(relative) {
        return Err("cache output path denied".into());
    }
    let parent_path = match relative.parent() {
        Some(path) => path,
        None => std::path::Path::new(""),
    };
    let parent = directory_at(root, parent_path, false)?;
    let name = relative.file_name().ok_or("cache file name missing")?;
    let metadata = match nix::sys::stat::fstatat(
        &parent,
        std::path::Path::new(name),
        nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW,
    ) {
        Ok(value) => value,
        // A declared output absent after success is not a valid publication.
        Err(_) => return Err("cache declared output unavailable".into()),
    };
    let kind =
        nix::sys::stat::SFlag::from_bits_truncate(metadata.st_mode) & nix::sys::stat::SFlag::S_IFMT;
    if kind == nix::sys::stat::SFlag::S_IFDIR {
        push_directory_children(&parent, name, relative, config, stack)?;
    } else if kind == nix::sys::stat::SFlag::S_IFREG {
        read_regular_file(root, relative, config, state)?;
    } else {
        return Err("cache special file or symlink denied".into());
    }
    Ok(())
}

fn push_directory_children(
    parent: &std::os::fd::OwnedFd,
    name: &std::ffi::OsStr,
    relative: &std::path::Path,
    config: &crate::cache::WorkerCacheProfile,
    stack: &mut WalkStack,
) -> Result<(), String> {
    let fd = nix::fcntl::openat(
        parent,
        std::path::Path::new(name),
        nix::fcntl::OFlag::O_RDONLY
            | nix::fcntl::OFlag::O_DIRECTORY
            | nix::fcntl::OFlag::O_NOFOLLOW
            | nix::fcntl::OFlag::O_CLOEXEC,
        nix::sys::stat::Mode::empty(),
    )
    .map_err(|_| "cache directory unavailable")?;
    let directory = std::path::PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
    for (index, child) in std::fs::read_dir(directory)
        .map_err(|_| "cache directory listing failed")?
        .enumerate()
    {
        if index >= config.maximum_files || stack.0.len() >= config.maximum_files {
            return Err("cache file count exceeded".into());
        }
        let child = child.map_err(|_| "cache directory listing failed")?;
        stack.0.push(relative.join(child.file_name()));
    }
    Ok(())
}

fn read_regular_file(
    root: &std::path::Path,
    relative: &std::path::Path,
    config: &crate::cache::WorkerCacheProfile,
    state: &mut CollectState,
) -> Result<(), String> {
    if state.files.len() >= config.maximum_files {
        return Err("cache file count exceeded".into());
    }
    let bytes = crate::worker::files::artifact(root, relative, config.maximum_entry_bytes)?;
    state.total_bytes = state
        .total_bytes
        .checked_add(bytes.len())
        .ok_or("cache output byte overflow")?;
    if state.total_bytes > config.maximum_entry_bytes {
        return Err("cache output byte bound exceeded".into());
    }
    state.files.push(crate::cache::CacheFile {
        path: relative.into(),
        blake3: crate::reports::Blake3Hex::of_bytes(&bytes),
        body_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    });
    Ok(())
}
