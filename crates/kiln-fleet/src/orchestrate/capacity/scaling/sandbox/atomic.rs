//! Atomic durable file publication for local microVM worker lease files.

use durable_file_publication::shell::StageNameSource;

/// File permissions for published worker lease JSON files.
const WORKER_LEASE_FILE_MODE: u32 = 0o600;
/// Maximum staging filename collision retries for durable lease publication.
const WORKER_LEASE_STAGE_ATTEMPTS: usize = 16;

static LEASE_STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct LeaseStageNames {
    pid: u32,
    seq: u64,
    attempt: usize,
}

impl LeaseStageNames {
    fn new(pid: u32) -> Self {
        Self {
            pid,
            seq: LEASE_STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            attempt: 0,
        }
    }
}

impl StageNameSource for LeaseStageNames {
    fn next_stage_leaf(&mut self) -> String {
        let index = self.attempt;
        self.attempt = self.attempt.saturating_add(1);
        format!(".kiln-worker-lease.stage.{}.{}.{index}", self.pid, self.seq)
    }
}

pub(super) fn publish_worker_lease_bytes(
    path: &std::path::Path,
    encoded: &[u8],
) -> Result<(), String> {
    let destination_leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "worker lease path {} has no valid UTF-8 file name",
                path.display()
            )
        })?
        .to_owned();
    let max_bytes = super::super::types::MAX_WORKER_LEASE_BYTES;
    let maximum_payload_bytes = usize::try_from(max_bytes)
        .map_err(|_| format!("worker lease payload cap {max_bytes} exceeds usize"))?;
    if encoded.len() > maximum_payload_bytes {
        return Err(format!(
            "cannot persist worker lease: payload {} bytes exceeds {max_bytes} bytes",
            encoded.len()
        ));
    }

    let request = durable_file_publication::core::PublicationRequest {
        destination_leaf,
        payload_bytes: encoded.len(),
        maximum_payload_bytes,
        collision_attempt_limit: WORKER_LEASE_STAGE_ATTEMPTS,
        final_mode: WORKER_LEASE_FILE_MODE,
        replacement: durable_file_publication::core::ReplacementMode::Replace,
        durability: durable_file_publication::core::DurabilityMode::DurabilityRequired,
    };

    let parent_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => std::path::Path::new("."),
    };
    let mut names = LeaseStageNames::new(std::process::id());
    let classification = publish_with_parent(parent_path, &mut names, &request, encoded)?;
    classify_lease_publication(classification.disposition)
}

fn classify_lease_publication(
    disposition: durable_file_publication::core::PublicationDisposition,
) -> Result<(), String> {
    match disposition {
        durable_file_publication::core::PublicationDisposition::CommittedAndParentSynchronized
        | durable_file_publication::core::PublicationDisposition::CommittedVisibilityOnly => Ok(()),
        durable_file_publication::core::PublicationDisposition::CommittedDurabilityUnknown => {
            Err("cannot persist worker lease: published rename but parent sync failed".to_owned())
        }
        durable_file_publication::core::PublicationDisposition::NotCommitted {
            failure,
            cleanup,
        } => Err(format!(
            "cannot persist worker lease: {failure:?} (cleanup: {cleanup:?})"
        )),
        durable_file_publication::core::PublicationDisposition::DestinationExists { cleanup } => {
            Err(format!(
                "cannot persist worker lease: destination exists (cleanup: {cleanup:?})"
            ))
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn publish_with_parent(
    parent_path: &std::path::Path,
    names: &mut LeaseStageNames,
    request: &durable_file_publication::core::PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    let parent_file = std::fs::File::open(parent_path).map_err(|error| {
        format!(
            "cannot open worker pool directory {}: {error}",
            parent_path.display()
        )
    })?;
    let mut directory = durable_file_publication::shell::LinuxDirectory::from_open_directory(
        parent_file,
    )
    .map_err(|error| {
        format!(
            "cannot prepare durable publication directory {}: {error}",
            parent_path.display()
        )
    })?;
    durable_file_publication::shell::publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("cannot persist worker lease: {error:?}"))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
struct PortableDirectory {
    parent: std::path::PathBuf,
    stage: Option<std::fs::File>,
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
impl durable_file_publication::shell::PublicationIo for PortableDirectory {
    fn supports_no_replace(&self) -> bool {
        false
    }
    fn supports_parent_sync(&self) -> bool {
        true
    }
    fn create_stage(
        &mut self,
        leaf: &str,
        _private_mode: u32,
    ) -> Result<
        durable_file_publication::shell::StageCreateDisposition,
        durable_file_publication::shell::MechanicalIoFailure,
    > {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.parent.join(leaf))
        {
            Ok(file) => {
                self.stage = Some(file);
                Ok(durable_file_publication::shell::StageCreateDisposition::Created)
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                Ok(durable_file_publication::shell::StageCreateDisposition::AlreadyExists)
            }
            Err(_) => Err(durable_file_publication::shell::MechanicalIoFailure),
        }
    }
    fn write_all(
        &mut self,
        bytes: &[u8],
    ) -> Result<(), durable_file_publication::shell::MechanicalIoFailure> {
        use std::io::Write;
        self.stage
            .as_mut()
            .ok_or(durable_file_publication::shell::MechanicalIoFailure)?
            .write_all(bytes)
            .map_err(|_| durable_file_publication::shell::MechanicalIoFailure)
    }
    fn apply_permissions(
        &mut self,
        _mode: u32,
    ) -> Result<(), durable_file_publication::shell::MechanicalIoFailure> {
        Ok(())
    }
    fn sync_payload(&mut self) -> Result<(), durable_file_publication::shell::MechanicalIoFailure> {
        self.stage
            .as_ref()
            .ok_or(durable_file_publication::shell::MechanicalIoFailure)?
            .sync_all()
            .map_err(|_| durable_file_publication::shell::MechanicalIoFailure)
    }
    fn rename_stage(
        &mut self,
        stage_leaf: &str,
        destination_leaf: &str,
        replacement: durable_file_publication::core::ReplacementMode,
    ) -> Result<
        durable_file_publication::shell::RenameDisposition,
        durable_file_publication::shell::MechanicalIoFailure,
    > {
        if replacement == durable_file_publication::core::ReplacementMode::NoReplace {
            return Err(durable_file_publication::shell::MechanicalIoFailure);
        }
        self.stage = None;
        std::fs::rename(
            self.parent.join(stage_leaf),
            self.parent.join(destination_leaf),
        )
        .map(|()| durable_file_publication::shell::RenameDisposition::Committed)
        .map_err(|_| durable_file_publication::shell::MechanicalIoFailure)
    }
    fn sync_parent(&mut self) -> Result<(), durable_file_publication::shell::MechanicalIoFailure> {
        Ok(())
    }
    fn cleanup_stage(
        &mut self,
        stage_leaf: &str,
    ) -> Result<(), durable_file_publication::shell::MechanicalIoFailure> {
        self.stage = None;
        std::fs::remove_file(self.parent.join(stage_leaf))
            .map_err(|_| durable_file_publication::shell::MechanicalIoFailure)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn publish_with_parent(
    parent_path: &std::path::Path,
    names: &mut LeaseStageNames,
    request: &durable_file_publication::core::PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    let mut directory = PortableDirectory {
        parent: parent_path.to_path_buf(),
        stage: None,
    };
    durable_file_publication::shell::publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("cannot persist worker lease: {error:?}"))
}
