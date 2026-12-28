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
        validate_argv_safe_token(branch_id, "branch_id")?;
        validate_argv_safe_token(cache_kind, "cache_kind")?;
        validate_cache_dir_path(&self.cache_root, "cache_root")?;
        if let Some(seed) = &self.seed_dir {
            validate_cache_dir_path(seed, "seed_dir")?;
        }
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
                        .arg("--")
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
                validate_argv_safe_token(base_snapshot, "base_snapshot")?;
                validate_argv_safe_token(target_dataset_prefix, "target_dataset_prefix")?;
                let dataset = format!(
                    "{target_dataset_prefix}/{}-{}",
                    safe_branch.as_path().display(),
                    safe_kind.as_path().display()
                );
                validate_argv_safe_token(&dataset, "zfs_dataset")?;
                let mount_arg = format!("mountpoint={}", target.display());
                let status = Command::new("zfs")
                    .arg("clone")
                    .arg("-o")
                    .arg(&mount_arg)
                    .arg("--")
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
                validate_argv_safe_token(&target_dataset_prefix, "target_dataset_prefix")?;
                validate_argv_safe_token(&self.branch_id, "branch_id")?;
                validate_argv_safe_token(&self.cache_kind, "cache_kind")?;
                let dataset = format!(
                    "{target_dataset_prefix}/{}-{}",
                    self.branch_id, self.cache_kind
                );
                validate_argv_safe_token(&dataset, "zfs_dataset")?;
                let status = Command::new("zfs")
                    .arg("destroy")
                    .arg("--")
                    .arg(&dataset)
                    .status()?;
                if !status.success() {
                    return Err(io::Error::other("zfs destroy failed for build cache"));
                }
                Ok(())
            }
        }
    }
}

fn validate_argv_safe_token(raw: &str, field: &str) -> io::Result<()> {
    if raw.is_empty() || raw.len() > 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{field} must be 1..=1024 bytes"),
        ));
    }
    if raw.starts_with('-') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{field} must not start with '-' (flag smuggling denied)"),
        ));
    }
    if raw.chars().any(|ch| {
        ch == '\0'
            || ch.is_control()
            || crate::bounded_tree_cap::is_forbidden_unicode_format_or_ws(ch)
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{field} must not contain NUL, control, or whitespace/format characters"),
        ));
    }
    Ok(())
}

fn validate_cache_dir_path(path: &Path, field: &str) -> io::Result<()> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{field} must not be empty or contain NUL bytes"),
        ));
    }
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{field} must not contain '..' traversal segments"),
        ));
    }
    if let Some(s) = path.to_str() {
        if s.starts_with('-') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{field} must not start with '-'"),
            ));
        }
        if s.chars().any(|ch| {
            ch == '\0'
                || ch.is_control()
                || crate::bounded_tree_cap::is_forbidden_unicode_format_or_ws(ch)
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{field} contains disallowed control or whitespace/format characters"),
            ));
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provision_rejects_flag_smuggling_unicode_ws_and_parent_dir() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let cfg = BuildCacheConfig {
            cache_root: dir.path().to_path_buf(),
            seed_dir: None,
            driver: BuildCacheDriver::IsolatedDir,
        };
        assert!(cfg.provision("--exec=evil", "cargo-target").is_err());
        assert!(cfg.provision("-branch", "cargo-target").is_err());
        assert!(cfg.provision("branch\u{200B}1", "cargo-target").is_err());
        assert!(cfg.provision("branch1", "--flag").is_err());
        assert!(cfg.provision("branch1", "../escape").is_err());

        let zfs_cfg = BuildCacheConfig {
            cache_root: dir.path().to_path_buf(),
            seed_dir: None,
            driver: BuildCacheDriver::ZfsClone {
                base_snapshot: "-o evil=1".to_string(),
                target_dataset_prefix: "pool/cache".to_string(),
            },
        };
        assert!(zfs_cfg.provision("branch1", "cargo-target").is_err());
        Ok(())
    }
}
