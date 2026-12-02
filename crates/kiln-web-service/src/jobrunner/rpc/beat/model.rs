use fs2::FileExt;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::OpenOptionsExt;

const TARGET_HEX_BYTES: usize = 32;
const MIN_INTERVAL_MS: u64 = 100;
const MAX_INTERVAL_MS: u64 = 30_000;
const MIN_TTL_INTERVAL_MULTIPLIER: u64 = 3;
const MAX_TTL_MS: u64 = 120_000;
const MAX_SLOTS: usize = 256;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeartbeatProfile {
    pub worker_id: String,
    pub target_id: String,
    pub interval_ms: u64,
    pub ttl_ms: u64,
    pub slots: usize,
}

impl HeartbeatProfile {
    pub fn admit(&self) -> Result<(), String> {
        if !crate::jobrunner::exec::cfg::component(&self.worker_id)
            || !crate::jobrunner::exec::cfg::hex(&self.target_id, TARGET_HEX_BYTES)
            || self.interval_ms < MIN_INTERVAL_MS
            || self.interval_ms > MAX_INTERVAL_MS
            || self.ttl_ms < self.interval_ms.saturating_mul(MIN_TTL_INTERVAL_MULTIPLIER)
            || self.ttl_ms > MAX_TTL_MS
            || self.slots == 0
            || self.slots > MAX_SLOTS
        {
            return Err("worker heartbeat profile invalid".into());
        }
        Ok(())
    }
}

pub struct SlotGuard {
    _file: std::fs::File,
}

fn private_directory(path: &std::path::Path) -> Result<(), String> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err("worker ledger directory unavailable".into()),
    }
    crate::worker::files::owned_directory(path)
}

pub(super) fn private_file(path: &std::path::Path) -> Result<std::fs::File, String> {
    let parent = path.parent().ok_or("worker ledger parent missing")?;
    crate::worker::files::owned_directory(parent)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "worker ledger file unavailable")?;
    let metadata = file
        .metadata()
        .map_err(|_| "worker ledger metadata unavailable")?;
    if !metadata.is_file()
        || metadata.uid() != nix::unistd::geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
    {
        return Err("worker ledger file must be private owned regular file".into());
    }
    Ok(file)
}

pub(super) fn ledger(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
) -> Result<Option<(std::path::PathBuf, usize)>, String> {
    let Some(heartbeat) = &profile.heartbeat else {
        return Ok(None);
    };
    heartbeat.admit()?;
    private_directory(&profile.work_root)?;
    let root = profile.work_root.join("worker-slots");
    private_directory(&root)?;
    let root = root.join(&heartbeat.worker_id);
    private_directory(&root)?;
    let cpus = std::thread::available_parallelism()
        .map_err(|_| "observed worker CPU availability unavailable")?
        .get();
    Ok(Some((root, heartbeat.slots.min(cpus))))
}

/// One lock is held for the entire job. Process death releases it in the kernel,
/// so cancellation/restart cannot leave durable invented active capacity.
pub(super) fn acquire_slot(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
) -> Result<Option<SlotGuard>, String> {
    let Some((root, slots)) = ledger(profile)? else {
        return Ok(None);
    };
    for slot in 0..slots {
        let file = private_file(&root.join(slot.to_string()))?;
        match file.try_lock_exclusive() {
            Ok(()) => return Ok(Some(SlotGuard { _file: file })),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => (),
            Err(_) => return Err("worker capacity ledger lock failed".into()),
        }
    }
    Err("worker observed capacity exhausted".into())
}

pub(super) fn capacity(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
) -> Result<(usize, usize), String> {
    let (root, slots) = ledger(profile)?.ok_or("worker heartbeat not configured")?;
    let mut active = 0usize;
    for slot in 0..slots {
        let file = private_file(&root.join(slot.to_string()))?;
        match file.try_lock_exclusive() {
            Ok(()) => FileExt::unlock(&file).map_err(|_| "worker capacity ledger unlock failed")?,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                active = active.saturating_add(1);
            }
            Err(_) => return Err("worker capacity observation failed".into()),
        }
    }
    Ok((slots, active))
}
