use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ReadArtifactError {
    UnsafePath,
    Oversized,
    Io,
}

fn open_regular_nofollow(
    path: &std::path::Path,
    max_bytes: u64,
) -> Result<Vec<u8>, ReadArtifactError> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) {
                ReadArtifactError::UnsafePath
            } else {
                ReadArtifactError::Io
            }
        })?;
    let meta = file.metadata().map_err(|_| ReadArtifactError::Io)?;
    if !meta.is_file() {
        return Err(ReadArtifactError::UnsafePath);
    }
    if meta.len() > max_bytes {
        return Err(ReadArtifactError::Oversized);
    }
    let canonical = std::fs::canonicalize(path).map_err(|_| ReadArtifactError::UnsafePath)?;
    if canonical != path {
        return Err(ReadArtifactError::UnsafePath);
    }
    let capacity = usize::try_from(meta.len()).map_err(|_| ReadArtifactError::Oversized)?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| ReadArtifactError::Io)?;
    if bytes.len() as u64 > max_bytes {
        return Err(ReadArtifactError::Oversized);
    }
    Ok(bytes)
}

fn ensure_canonical_dir(path: &std::path::Path) -> Result<(), String> {
    if !super::gate::clean_absolute_path(path) {
        return Err("execution artifacts directory must be clean and absolute".into());
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|_| "execution artifacts directory unavailable".to_owned())?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("execution artifacts directory must be a non-symlink directory".into());
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|_| "execution artifacts directory cannot be canonicalized".to_owned())?;
    if canonical != path {
        return Err("execution artifacts directory must be canonical".into());
    }
    Ok(())
}

impl super::ExecutionArtifactsProfile {
    /// Load and validate the startup-admitted execution artifacts profile.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        if !super::gate::clean_absolute_path(path) {
            return Err("execution artifacts profile path must be clean and absolute".into());
        }
        let bytes = open_regular_nofollow(path, super::MAX_PROFILE_BYTES)
            .map_err(|_| "execution artifacts profile unavailable or unsafe".to_owned())?;
        let profile: Self = serde_json::from_slice(&bytes)
            .map_err(|_| "execution artifacts profile malformed".to_owned())?;
        super::gate::admit_profile(&profile)?;
        for route in &profile.routes {
            ensure_canonical_dir(&route.artifact_directory)?;
        }
        Ok(profile)
    }
}

pub(super) fn read_bounded_artifact(
    directory: &std::path::Path,
    filename: &str,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, ReadArtifactError> {
    ensure_canonical_dir(directory).map_err(|_| ReadArtifactError::UnsafePath)?;
    let relative = std::path::Path::new(filename);
    let mut components = relative.components();
    if !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(ReadArtifactError::UnsafePath);
    }
    let path = directory.join(relative);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ReadArtifactError::Io),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ReadArtifactError::UnsafePath);
    }
    if meta.len() > max_bytes {
        return Err(ReadArtifactError::Oversized);
    }
    let bytes = open_regular_nofollow(&path, max_bytes)?;
    if path.parent() != Some(directory) {
        return Err(ReadArtifactError::UnsafePath);
    }
    Ok(Some(bytes))
}
