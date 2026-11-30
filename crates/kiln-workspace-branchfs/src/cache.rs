//! Off-FUSE native copy-on-write build cache provisioning (`CARGO_TARGET_DIR`,
//! `.lake/`, etc.).
//!
//! Heavy compiler artifact directories perform tens of thousands of `flock`,
//! `rename`, and parallel small-file writes that belong on native kernel CoW
//! filesystems (ZFS clones, Btrfs/XFS reflinks, or isolated directories) rather
//! than routed through a userspace FUSE workspace.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use cap_root_core::{AdmissionMode, RootRelativePath};

/// Strategy used to provision an isolated per-branch build cache off FUSE.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BuildCacheDriver {
    /// Pure Rust directory isolation (with optional template copy). Always
    /// available inside pure sandboxes and CI.
    IsolatedDir,
    /// Copy-on-write reflink clone via `cp -a --reflink=auto` on XFS/Btrfs/APFS.
    Reflink,
    /// Instant ZFS dataset clone (`zfs clone <snapshot> <target_dataset>`).
    ZfsClone {
        base_snapshot: String,
        target_dataset_prefix: String,
    },
}

/// Request to allocate an isolated build cache outside the FUSE workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildCacheConfig {
    pub cache_root: PathBuf,
    pub seed_dir: Option<PathBuf>,
    pub driver: BuildCacheDriver,
}

/// Handle to a provisioned per-branch build cache directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildCacheHandle {
    pub branch_id: String,
    pub cache_kind: String,
    pub path: PathBuf,
    pub driver_used: BuildCacheDriver,
}

impl BuildCacheConfig {
    /// Provision an isolated build cache directory (for example
    /// `cache_kind = "cargo-target"` or `"lake"`) for `branch_id`.
    ///
    /// # Errors
    /// Fails if `branch_id` or `cache_kind` fails `cap-root-core` single-leaf
    /// admission or if directory provisioning fails.
    pub fn provision(&self, branch_id: &str, cache_kind: &str) -> io::Result<BuildCacheHandle> {
        let safe_branch = RootRelativePath::new_leaf(branch_id)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let safe_kind = RootRelativePath::new(cache_kind, AdmissionMode::NonEmptyRelative)
            .map_err(|error| io::Error::other(error.to_string()))?;
        fs::create_dir_all(&self.cache_root)?;
        let target = self
            .cache_root
            .join(safe_branch.as_path())
            .join(safe_kind.as_path());

        match &self.driver {
            BuildCacheDriver::IsolatedDir => {
                fs::create_dir_all(&target)?;
                if let Some(seed) = &self.seed_dir
                    && seed.is_dir()
                {
                    copy_dir_recursive(seed, &target)?;
                }
                Ok(BuildCacheHandle {
                    branch_id: branch_id.to_string(),
                    cache_kind: cache_kind.to_string(),
                    path: target,
                    driver_used: BuildCacheDriver::IsolatedDir,
                })
            }
            BuildCacheDriver::Reflink => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                if let Some(seed) = &self.seed_dir
                    && seed.is_dir()
                {
                    let status = Command::new("cp")
                        .arg("-a")
                        .arg("--reflink=auto")
                        .arg(seed)
                        .arg(&target)
                        .status()?;
                    if !status.success() {
                        return Err(io::Error::other(
                            "reflink cache seed copy exited with non-zero status",
                        ));
                    }
                } else {
                    fs::create_dir_all(&target)?;
                }
                Ok(BuildCacheHandle {
                    branch_id: branch_id.to_string(),
                    cache_kind: cache_kind.to_string(),
                    path: target,
                    driver_used: BuildCacheDriver::Reflink,
                })
            }
            BuildCacheDriver::ZfsClone {
                base_snapshot,
                target_dataset_prefix,
            } => {
                let dataset = format!(
                    "{target_dataset_prefix}/{}-{}",
                    safe_branch.as_path().display(),
                    safe_kind.as_path().display()
                );
                let mount_arg = format!("mountpoint={}", target.display());
                let status = Command::new("zfs")
                    .arg("clone")
                    .arg("-o")
                    .arg(&mount_arg)
                    .arg(base_snapshot)
                    .arg(&dataset)
                    .status()?;
                if !status.success() {
                    return Err(io::Error::other(
                        "zfs clone failed while provisioning branch build cache",
                    ));
                }
                Ok(BuildCacheHandle {
                    branch_id: branch_id.to_string(),
                    cache_kind: cache_kind.to_string(),
                    path: target,
                    driver_used: self.driver.clone(),
                })
            }
        }
    }
}

impl BuildCacheHandle {
    /// Return environment variable exports wiring Rust/Lean build caches to
    /// this off-FUSE directory.
    #[must_use]
    pub fn env_overrides(&self) -> Vec<(String, PathBuf)> {
        match self.cache_kind.as_str() {
            "cargo-target" => vec![("CARGO_TARGET_DIR".to_string(), self.path.clone())],
            "lake" => vec![("LAKE_BUILD_DIR".to_string(), self.path.clone())],
            _ => vec![("KILN_BUILD_CACHE_DIR".to_string(), self.path.clone())],
        }
    }

    /// Reclaim the provisioned build cache directory (or ZFS clone).
    ///
    /// # Errors
    /// Returns an I/O error if cleanup fails.
    pub fn cleanup(self) -> io::Result<()> {
        match self.driver_used {
            BuildCacheDriver::IsolatedDir | BuildCacheDriver::Reflink => {
                if self.path.exists() {
                    fs::remove_dir_all(&self.path)?;
                }
                Ok(())
            }
            BuildCacheDriver::ZfsClone {
                target_dataset_prefix,
                ..
            } => {
                let dataset = format!(
                    "{target_dataset_prefix}/{}-{}",
                    self.branch_id, self.cache_kind
                );
                let status = Command::new("zfs").arg("destroy").arg(&dataset).status()?;
                if !status.success() {
                    return Err(io::Error::other("zfs destroy failed for build cache"));
                }
                Ok(())
            }
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if meta.file_type().is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}
