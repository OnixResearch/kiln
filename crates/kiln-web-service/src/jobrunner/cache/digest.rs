/// Build an exact local transfer key without transport or execution authority.
pub fn local_key(
    project_id: &str,
    node_id: &str,
    config: &crate::cache::WorkerCacheProfile,
    checkout: &std::path::Path,
) -> Result<crate::cache::CacheKey, String> {
    if has_overlapping_paths(config) {
        return Err("cache outputs overlap source inputs".into());
    }
    config.admit()?;
    let inputs = hash_inputs(config, checkout)?;
    let key = crate::cache::CacheKey {
        project_id: project_id.into(),
        node_id: node_id.into(),
        producer: config.producer.clone(),
        toolchain: config.toolchain.clone(),
        platform: config.platform.clone(),
        inputs,
        paths: config.paths.clone(),
    };
    key.admit()?;
    Ok(key)
}

fn has_overlapping_paths(config: &crate::cache::WorkerCacheProfile) -> bool {
    config.inputs.iter().any(|input| {
        config
            .paths
            .iter()
            .any(|output| input.starts_with(output) || output.starts_with(input))
    })
}

fn hash_inputs(
    config: &crate::cache::WorkerCacheProfile,
    checkout: &std::path::Path,
) -> Result<std::collections::BTreeMap<std::path::PathBuf, String>, String> {
    let mut inputs = std::collections::BTreeMap::new();
    let mut total = 0usize;
    for input in &config.inputs {
        let bytes = crate::worker::files::artifact(checkout, input, config.maximum_entry_bytes)?;
        total = total
            .checked_add(bytes.len())
            .ok_or("cache input byte overflow")?;
        if total > config.maximum_entry_bytes {
            return Err("cache input byte bound exceeded".into());
        }
        if inputs.len() >= config.inputs.len() && !inputs.contains_key(input) {
            return Err("cache input count exceeded".into());
        }
        inputs.insert(input.clone(), blake3::hash(&bytes).to_hex().to_string());
    }
    Ok(inputs)
}

fn collect_declared(
    root: &std::path::Path,
    key: &crate::cache::CacheKey,
    config: &crate::cache::WorkerCacheProfile,
) -> Result<crate::cache::CacheEnvelope, String> {
    let mut state = super::scan::CollectState::with_capacity(config.maximum_files);
    for path in &config.paths {
        super::scan::collect(root, path, config, &mut state)?;
    }
    let mut files = state.into_files();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let entry = crate::cache::CacheEntry {
        key: key.clone(),
        files,
    };
    entry.verify(config.maximum_entry_bytes, config.maximum_files)?;
    crate::cache::CacheEnvelope::new(entry)
}

/// Collect only declared bounded regular files through anchored descriptors.
pub fn collect_local(
    root: &std::path::Path,
    key: &crate::cache::CacheKey,
    config: &crate::cache::WorkerCacheProfile,
) -> Result<crate::cache::CacheEnvelope, String> {
    config.admit()?;
    if local_key(&key.project_id, &key.node_id, config, root)? != *key {
        return Err("cache source or policy changed before publication".into());
    }
    collect_declared(root, key, config)
}

/// Collect declared outputs for a key whose source binding was already
/// verified. Source inputs are not re-read, so callers MUST only use this when
/// the key was bound before the job and the source cannot change underneath it
/// (for example an immutable guest snapshot). The policy must still match the
/// exact key.
pub fn collect_outputs(
    root: &std::path::Path,
    key: &crate::cache::CacheKey,
    config: &crate::cache::WorkerCacheProfile,
) -> Result<crate::cache::CacheEnvelope, String> {
    config.admit()?;
    key.admit()?;
    if key.producer != config.producer
        || key.toolchain != config.toolchain
        || key.platform != config.platform
        || key.paths != config.paths
        || key.inputs.len() != config.inputs.len()
        || !config
            .inputs
            .iter()
            .all(|input| key.inputs.contains_key(input))
    {
        return Err("cache policy changed before publication".into());
    }
    collect_declared(root, key, config)
}

/// Fully verify source, policy and envelope before descriptor-relative writes.
pub fn restore_local(
    root: &std::path::Path,
    envelope: &crate::cache::CacheEnvelope,
    config: &crate::cache::WorkerCacheProfile,
) -> Result<(), String> {
    config.admit()?;
    if local_key(
        &envelope.entry.key.project_id,
        &envelope.entry.key.node_id,
        config,
        root,
    )? != envelope.entry.key
    {
        return Err("cache restore source or policy mismatch".into());
    }
    envelope.verify(config.maximum_entry_bytes, config.maximum_files)?;
    super::apply::restore_entry(root, &envelope.entry)
}

/// Require absent output roots without following even intermediate symlinks.
/// Hosted source snapshots use this before restore to exclude source files.
pub fn require_absent_outputs(
    root: &std::path::Path,
    config: &crate::cache::WorkerCacheProfile,
) -> Result<(), String> {
    config.admit()?;
    for output in &config.paths {
        ensure_absent_output(root, output)?;
    }
    Ok(())
}

fn ensure_absent_output(root: &std::path::Path, output: &std::path::Path) -> Result<(), String> {
    let mut directory = crate::worker::files::directory(root)?;
    let parts: Vec<std::path::Component<'_>> = output.components().collect();
    let last_index = parts.len().saturating_sub(1);
    for (index, part) in parts.into_iter().enumerate() {
        let std::path::Component::Normal(name) = part else {
            return Err("cache output path denied".into());
        };
        let metadata = match nix::sys::stat::fstatat(
            &directory,
            std::path::Path::new(name),
            nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW,
        ) {
            Err(nix::errno::Errno::ENOENT) => break,
            Err(_) => return Err("cache output root inspection denied".into()),
            Ok(metadata) => metadata,
        };
        if index == last_index {
            return Err("cache output root already exists in source workspace".into());
        }
        let kind = nix::sys::stat::SFlag::from_bits_truncate(metadata.st_mode)
            & nix::sys::stat::SFlag::S_IFMT;
        if kind != nix::sys::stat::SFlag::S_IFDIR {
            return Err("cache output parent is not a regular directory".into());
        }
        directory = nix::fcntl::openat(
            &directory,
            std::path::Path::new(name),
            nix::fcntl::OFlag::O_RDONLY
                | nix::fcntl::OFlag::O_DIRECTORY
                | nix::fcntl::OFlag::O_NOFOLLOW
                | nix::fcntl::OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::empty(),
        )
        .map_err(|_| "cache output traversal denied")?;
    }
    Ok(())
}
