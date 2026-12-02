//! Cache storage read, restore, atomic publication, and bounded pruning operations.

use std::io::{Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;

type CollectedEntries = (Vec<(u64, String, u64)>, u64);

enum PruneError {
    InventoryBound,
    Storage(String),
}

impl From<&str> for PruneError {
    fn from(message: &str) -> Self {
        Self::Storage(message.into())
    }
}

impl PruneError {
    fn message(self) -> String {
        match self {
            Self::InventoryBound => "cache inventory bound exceeded".into(),
            Self::Storage(message) => message,
        }
    }
}

impl super::CacheStore {
    fn read(&self, key: &str) -> Result<super::CacheEnvelope, String> {
        let fd = nix::fcntl::openat(
            &self.directory_handle,
            std::path::Path::new(key),
            nix::fcntl::OFlag::O_RDONLY
                | nix::fcntl::OFlag::O_NOFOLLOW
                | nix::fcntl::OFlag::O_NONBLOCK
                | nix::fcntl::OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::empty(),
        )
        .map_err(|_| "cache retained file unavailable")?;
        let mut file = std::fs::File::from(fd);
        let before = file
            .metadata()
            .map_err(|_| "cache retained metadata unavailable")?;
        let maximum = u64::try_from(self.profile.maximum_wire_bytes())
            .map_err(|_| "cache retained file denied")?;
        if !before.is_file()
            || before.nlink() != 1
            || before.uid() != nix::unistd::geteuid().as_raw()
            || before.mode() & 0o077 != 0
            || before.len() > maximum
        {
            return Err("cache retained file denied".into());
        }
        let capacity = usize::try_from(before.len()).map_err(|_| "cache retained file denied")?;
        let mut bytes = Vec::with_capacity(capacity);
        std::io::Read::by_ref(&mut file)
            .take(maximum.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|_| "cache retained read failed")?;
        let after = file
            .metadata()
            .map_err(|_| "cache retained metadata unavailable")?;
        let read_len = u64::try_from(bytes.len()).map_err(|_| "cache retained file changed")?;
        if read_len != before.len()
            || before.len() != after.len()
            || before.mtime() != after.mtime()
            || before.mtime_nsec() != after.mtime_nsec()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
        {
            return Err("cache retained file changed".into());
        }
        let envelope: super::CacheEnvelope =
            serde_json::from_slice(&bytes).map_err(|_| "cache retained entry malformed")?;
        envelope.verify(self.profile.maximum_entry_bytes, self.profile.maximum_files)?;
        if envelope.entry.key.identity()? != key || !self.profile.admits_key(&envelope.entry.key) {
            return Err("cache retained key conflict".into());
        }
        Ok(envelope)
    }

    pub fn restore(
        &mut self,
        key: &super::CacheKey,
        now_seconds: u64,
    ) -> Result<super::CacheRestore, String> {
        if !self.profile.admits_key(key) {
            return Err("cache key policy denied".into());
        }
        match self.prune(now_seconds, 0, false) {
            Ok(()) => (),
            Err(PruneError::InventoryBound) => {
                return Ok(super::CacheRestore {
                    entry: None,
                    outcome: super::RestoreOutcome::DisabledInventoryBound,
                });
            }
            Err(error) => return Err(error.message()),
        }
        let id = key.identity()?;
        let result = match std::fs::symlink_metadata(self.directory.join(&id)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => super::CacheRestore {
                entry: None,
                outcome: super::RestoreOutcome::Miss,
            },
            Ok(_) => match self.read(&id) {
                Ok(entry) => super::CacheRestore {
                    entry: Some(entry),
                    outcome: super::RestoreOutcome::Hit,
                },
                Err(_) => super::CacheRestore {
                    entry: None,
                    outcome: super::RestoreOutcome::CorruptMiss,
                },
            },
            Err(_) => super::CacheRestore {
                entry: None,
                outcome: super::RestoreOutcome::CorruptMiss,
            },
        };
        Ok(result)
    }

    pub fn publish(
        &mut self,
        envelope: &super::CacheEnvelope,
        now_seconds: u64,
    ) -> Result<bool, String> {
        self.publish_with_hook(envelope, now_seconds, |_| {})
    }

    fn stage_and_verify(
        &self,
        envelope: &super::CacheEnvelope,
        bytes: &[u8],
        phase: &mut impl FnMut(super::PublishPhase),
    ) -> Result<tempfile::NamedTempFile, String> {
        let mut temporary = tempfile::NamedTempFile::new_in(self.directory.join("staging"))
            .map_err(|_| "cache staging unavailable")?;
        let split = bytes.len() / 2;
        temporary
            .write_all(bytes.get(..split).ok_or("cache staging split failed")?)
            .map_err(|_| "cache staging write failed")?;
        phase(super::PublishPhase::Receiving);
        temporary
            .write_all(bytes.get(split..).ok_or("cache staging split failed")?)
            .map_err(|_| "cache staging write failed")?;
        phase(super::PublishPhase::Verifying);
        let staged: super::CacheEnvelope = serde_json::from_slice(
            &std::fs::read(temporary.path()).map_err(|_| "cache staging read failed")?,
        )
        .map_err(|_| "cache staging malformed")?;
        staged.verify(self.profile.maximum_entry_bytes, self.profile.maximum_files)?;
        if staged.blake3 != envelope.blake3 {
            return Err("cache staging changed".into());
        }
        temporary
            .as_file()
            .sync_all()
            .map_err(|_| "cache staging sync failed")?;
        Ok(temporary)
    }

    pub fn publish_with_hook(
        &mut self,
        envelope: &super::CacheEnvelope,
        now_seconds: u64,
        mut phase: impl FnMut(super::PublishPhase),
    ) -> Result<bool, String> {
        if !self.profile.admits_key(&envelope.entry.key) {
            return Err("cache key policy denied".into());
        }
        envelope.verify(self.profile.maximum_entry_bytes, self.profile.maximum_files)?;
        let id = envelope.entry.key.identity()?;
        if std::fs::symlink_metadata(self.directory.join(&id)).is_ok() {
            let previous = self.read(&id)?;
            return if previous.blake3 == envelope.blake3 {
                Ok(false)
            } else {
                Err("cache immutable key conflict".into())
            };
        }
        let bytes = serde_json::to_vec(envelope).map_err(|_| "cache encoding failed")?;
        let byte_len = u64::try_from(bytes.len()).map_err(|_| "cache retained byte bound")?;
        if bytes.len() > self.profile.maximum_wire_bytes()
            || byte_len > self.profile.maximum_total_bytes
        {
            return Err("cache retained byte bound".into());
        }
        self.prune(now_seconds, byte_len, true)
            .map_err(PruneError::message)?;
        let temporary = self.stage_and_verify(envelope, &bytes, &mut phase)?;
        phase(super::PublishPhase::BeforeRename);
        nix::fcntl::renameat2(
            nix::fcntl::AT_FDCWD,
            temporary.path(),
            &self.directory_handle,
            std::path::Path::new(&id),
            nix::fcntl::RenameFlags::RENAME_NOREPLACE,
        )
        .map_err(|_| "cache atomic publication conflict")?;
        phase(super::PublishPhase::AfterRename);
        self.directory_handle
            .sync_all()
            .map_err(|_| "cache directory sync failed")?;
        std::fs::File::open(self.directory.join("staging"))
            .and_then(|file| file.sync_all())
            .map_err(|_| "cache staging rename sync failed")?;
        Ok(true)
    }

    fn collect_entries(&self) -> Result<CollectedEntries, PruneError> {
        let scan_bound = self.profile.maximum_entries.saturating_add(16);
        let mut entries = Vec::with_capacity(scan_bound.min(super::MAX_ENTRIES));
        let mut total = 0_u64;
        for (index, entry) in std::fs::read_dir(&self.directory)
            .map_err(|_| "cache inventory unavailable")?
            .enumerate()
        {
            if index > scan_bound {
                return Err(PruneError::InventoryBound);
            }
            let entry = entry.map_err(|_| "cache inventory unavailable")?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                return Err("cache unknown retained name".into());
            };
            if matches!(name.as_str(), "owner.lock" | "owner.marker" | "staging") {
                continue;
            }
            // Unknown historical data is never pruned.
            if !super::hex(&name) {
                return Err("cache unknown retained data".into());
            }
            let metadata = std::fs::symlink_metadata(entry.path())
                .map_err(|_| "cache metadata unavailable")?;
            if !metadata.is_file() || metadata.nlink() != 1 || self.read(&name).is_err() {
                continue;
            }
            let modified = metadata
                .modified()
                .map_err(|_| "cache age unavailable")?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| "cache age invalid")?
                .as_secs();
            total = total
                .checked_add(metadata.len())
                .ok_or("cache retained byte overflow")?;
            if entries.len() >= scan_bound {
                return Err(PruneError::InventoryBound);
            }
            entries.push((modified, name, metadata.len()));
        }
        entries.sort();
        Ok((entries, total))
    }

    fn prune(&mut self, now: u64, incoming: u64, is_adding: bool) -> Result<(), PruneError> {
        let (entries, mut total) = self.collect_entries()?;
        let mut count = entries.len();
        for (modified, name, bytes) in entries {
            let is_expired = now.saturating_sub(modified) >= self.profile.maximum_age_seconds;
            let is_over_capacity = is_adding
                && (count >= self.profile.maximum_entries
                    || total.saturating_add(incoming) > self.profile.maximum_total_bytes);
            if !is_expired && !is_over_capacity {
                continue;
            }
            std::fs::remove_file(self.directory.join(name)).map_err(|_| "cache eviction failed")?;
            total = total.saturating_sub(bytes);
            count = count.saturating_sub(1);
        }
        Ok(())
    }
}
