use std::io::Read as _;
use std::io::Write as _;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::fs::OpenOptionsExt as _;

const CATALOG_FILENAME: &str = "repositories.json";
const MAX_STORE_BYTES: usize = 4 * 1024 * 1024;
const MAX_STORE_BYTES_U64: u64 = 4 * 1024 * 1024;

impl super::CatalogService {
    pub(super) fn load_store(&self) -> Result<super::model::CatalogStore, String> {
        let dir_fd = match crate::worker::files::directory(&self.state_directory) {
            Ok(fd) => fd,
            Err(_) if !self.state_directory.exists() => {
                return Ok(super::model::CatalogStore::default());
            }
            Err(_) => return Err("state directory unavailable or unsafe".to_owned()),
        };
        let file = match nix::fcntl::openat(
            &dir_fd,
            std::path::Path::new(CATALOG_FILENAME),
            nix::fcntl::OFlag::O_RDONLY
                | nix::fcntl::OFlag::O_NOFOLLOW
                | nix::fcntl::OFlag::O_NONBLOCK
                | nix::fcntl::OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::empty(),
        ) {
            Ok(fd) => std::fs::File::from(fd),
            Err(nix::errno::Errno::ENOENT) => return Ok(super::model::CatalogStore::default()),
            Err(_) => return Err("catalog store file unavailable or unsafe".to_owned()),
        };
        let meta = file
            .metadata()
            .map_err(|_| "catalog store metadata unavailable".to_owned())?;
        if !meta.is_file()
            || meta.uid() != nix::unistd::geteuid().as_raw()
            || meta.nlink() != 1
            || (meta.mode() & 0o7777) != 0o600
            || meta.len() > MAX_STORE_BYTES_U64
        {
            return Err("catalog store file ownership, permissions, or bound denied".to_owned());
        }
        let capacity = usize::try_from(meta.len())
            .map_err(|_| "catalog store exceeds address space".to_owned())?;
        let mut bytes = Vec::with_capacity(capacity);
        (&file)
            .take(MAX_STORE_BYTES_U64.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|_| "catalog store read failed".to_owned())?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err("catalog store exceeds size bound".to_owned());
        }
        let store: super::model::CatalogStore = serde_json::from_slice(&bytes)
            .map_err(|_| "catalog store JSON is malformed".to_owned())?;
        if store.schema != super::model::STORE_SCHEMA
            || store.records.len() > kiln_ci_core::repository_catalog::MAX_CATALOG_REPOS
        {
            return Err("catalog store schema or bound rejected".to_owned());
        }
        Ok(store)
    }

    pub(super) fn save_store(&self, store: &super::model::CatalogStore) -> Result<(), String> {
        ensure_private_state_dir(&self.state_directory)?;
        let dir_fd = crate::worker::files::directory(&self.state_directory)
            .map_err(|_| "state directory unavailable or unsafe".to_owned())?;
        let dir_file = std::fs::File::from(dir_fd);
        let dir_meta = dir_file
            .metadata()
            .map_err(|_| "state directory metadata unavailable".to_owned())?;
        if !dir_meta.is_dir()
            || dir_meta.uid() != nix::unistd::geteuid().as_raw()
            || (dir_meta.mode() & 0o7777) != 0o700
        {
            return Err("state directory must be owned and mode 0700".to_owned());
        }
        drop(dir_file);

        let bytes = serde_json::to_vec_pretty(store)
            .map_err(|_| "catalog store serialization failed".to_owned())?;
        if bytes.len() > MAX_STORE_BYTES {
            return Err("catalog store exceeds MAX_STORE_BYTES".to_owned());
        }
        let seq = self
            .save_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let digest = blake3::hash(&bytes).to_hex();
        let digest_prefix = digest.as_str().get(..12).unwrap_or(digest.as_str());
        let tmp_name = format!(
            "{CATALOG_FILENAME}.tmp.{}-{seq}-{digest_prefix}",
            std::process::id()
        );
        let tmp_path = self.state_directory.join(&tmp_name);
        let final_path = self.state_directory.join(CATALOG_FILENAME);

        let mut tmp_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|_| "could not create temporary catalog file".to_owned())?;
        if tmp_file.write_all(&bytes).is_err() || tmp_file.sync_all().is_err() {
            cleanup_temp_file(&tmp_path);
            return Err("failed writing temporary catalog store".to_owned());
        }
        drop(tmp_file);

        if std::fs::rename(&tmp_path, &final_path).is_err() {
            cleanup_temp_file(&tmp_path);
            return Err("atomic rename of catalog store failed".to_owned());
        }
        if let Ok(parent_fd) = crate::worker::files::directory(&self.state_directory)
            && std::fs::File::from(parent_fd).sync_all().is_err()
        {
            return Err("parent directory sync failed".to_owned());
        }
        Ok(())
    }
}

fn cleanup_temp_file(path: &std::path::Path) {
    if std::fs::remove_file(path).is_err() {
        // Best-effort cleanup after write/rename failure; caller returns the primary error.
    }
}

fn ensure_private_state_dir(path: &std::path::Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err("state directory is not a plain directory".to_owned());
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            crate::worker::files::create_private(path)
        }
        Err(_) => Err("state directory metadata unavailable".to_owned()),
    }
}

pub(super) fn resolve_coordinator_machine() -> String {
    let raw = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .ok()
        .or_else(|| crate::host::env_var("HOSTNAME"))
        .unwrap_or_else(|| "coordinator".to_owned());
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(kiln_ci_core::repository_catalog::MAX_MACHINE_BYTES)
        .collect();
    if cleaned.is_empty() {
        "coordinator".to_owned()
    } else {
        cleaned
    }
}
