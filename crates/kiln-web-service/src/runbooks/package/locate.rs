//! Symlink-refusing directory locator for workflow-template bundles.

pub(super) fn open_bundle_directory(
    runbooks_dir: &std::path::Path,
    bundle_id: &str,
) -> Result<(std::os::fd::OwnedFd, std::path::PathBuf), super::BundleVerifyError> {
    let root_fd = nix::fcntl::open(
        runbooks_dir,
        nix::fcntl::OFlag::O_RDONLY
            | nix::fcntl::OFlag::O_DIRECTORY
            | nix::fcntl::OFlag::O_NOFOLLOW
            | nix::fcntl::OFlag::O_CLOEXEC,
        nix::sys::stat::Mode::empty(),
    )
    .map_err(|err| {
        if err == nix::errno::Errno::ELOOP || err == nix::errno::Errno::ENOTDIR {
            super::BundleVerifyError::Drift(
                "runbooks_dir must be a regular directory (not a symlink)".into(),
            )
        } else if err == nix::errno::Errno::ENOENT {
            super::BundleVerifyError::Missing("runbooks_dir does not exist".into())
        } else {
            super::BundleVerifyError::Drift("runbooks_dir unavailable".into())
        }
    })?;

    let layouts: [&[&str]; 3] = [
        &[
            "packs",
            "kiln-seed-runbooks",
            "workflow-templates",
            bundle_id,
        ],
        &["workflow-templates", bundle_id],
        &[bundle_id],
    ];
    for components in layouts {
        match open_subpath_nofollow(&root_fd, components) {
            Ok(fd) => {
                let mut resolved = runbooks_dir.to_path_buf();
                resolved.extend(components);
                return Ok((fd, resolved));
            }
            Err(super::BundleVerifyError::Missing(_)) => continue,
            Err(drift) => return Err(drift),
        }
    }
    Err(super::BundleVerifyError::Missing(format!(
        "runbook bundle {bundle_id} not found under configured runbooks_dir"
    )))
}

fn open_subpath_nofollow(
    root: &std::os::fd::OwnedFd,
    components: &[&str],
) -> Result<std::os::fd::OwnedFd, super::BundleVerifyError> {
    let mut current: Option<std::os::fd::OwnedFd> = None;
    for comp in components {
        let parent = current.as_ref().unwrap_or(root);
        let fd = nix::fcntl::openat(
            parent,
            std::path::Path::new(comp),
            nix::fcntl::OFlag::O_RDONLY
                | nix::fcntl::OFlag::O_DIRECTORY
                | nix::fcntl::OFlag::O_NOFOLLOW
                | nix::fcntl::OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::empty(),
        )
        .map_err(|err| {
            if err == nix::errno::Errno::ELOOP || err == nix::errno::Errno::ENOTDIR {
                super::BundleVerifyError::Drift(format!(
                    "symlink or non-directory encountered at {comp}"
                ))
            } else if err == nix::errno::Errno::ENOENT {
                super::BundleVerifyError::Missing(format!("missing directory {comp}"))
            } else {
                super::BundleVerifyError::Drift(format!("cannot open bundle directory {comp}"))
            }
        })?;
        current = Some(fd);
    }
    current.ok_or_else(|| super::BundleVerifyError::Missing("empty bundle path".into()))
}
