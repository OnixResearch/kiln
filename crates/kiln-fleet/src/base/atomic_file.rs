//! Shared atomic durable file publication helpers backed by `durable-file-publication`.

use std::path::Path;

use durable_file_publication::core::{
    Classification, DurabilityMode, PublicationDisposition, PublicationRequest, ReplacementMode,
};
use durable_file_publication::shell::StageNameSource;

/// Default private file permissions (`0o600`) for published fleet state files.
pub(crate) const PRIVATE_FILE_MODE: u32 = 0o600;
/// Default maximum staging filename collision retries.
pub(crate) const DEFAULT_STAGE_ATTEMPTS: usize = 16;

/// Parameterization for one atomic durable file publication call.
pub(crate) struct AtomicPublishSpec {
    pub stage_prefix: &'static str,
    pub stage_seq: Option<u64>,
    pub file_mode: u32,
    pub stage_attempts: usize,
    pub max_payload_bytes: usize,
    pub max_payload_label: u64,
    pub invalid_leaf_prefix: &'static str,
    pub open_dir_prefix: &'static str,
    pub prepare_dir_prefix: &'static str,
    pub persist_prefix: &'static str,
}

struct StageNames {
    prefix: &'static str,
    pid: u32,
    seq: Option<u64>,
    attempt: usize,
}

impl StageNames {
    const fn new(prefix: &'static str, pid: u32, seq: Option<u64>) -> Self {
        Self {
            prefix,
            pid,
            seq,
            attempt: 0,
        }
    }
}

impl StageNameSource for StageNames {
    fn next_stage_leaf(&mut self) -> String {
        let index = self.attempt;
        self.attempt = self.attempt.saturating_add(1);
        match self.seq {
            Some(seq) => format!("{}.{}.{}.{index}", self.prefix, self.pid, seq),
            None => format!("{}.{}.{index}", self.prefix, self.pid),
        }
    }
}

/// Atomically publish `encoded` to `path` beneath its parent directory using
/// `durable-file-publication`, preserving the caller's diagnostic prefixes.
pub(crate) fn publish_atomic_bytes(
    path: &Path,
    encoded: &[u8],
    spec: &AtomicPublishSpec,
) -> Result<(), String> {
    let destination_leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "{} {} has no valid UTF-8 file name",
                spec.invalid_leaf_prefix,
                path.display()
            )
        })?
        .to_owned();
    if encoded.len() > spec.max_payload_bytes {
        return Err(format!(
            "{}: payload {} bytes exceeds {} bytes",
            spec.persist_prefix,
            encoded.len(),
            spec.max_payload_label
        ));
    }
    let request = PublicationRequest {
        destination_leaf,
        payload_bytes: encoded.len(),
        maximum_payload_bytes: spec.max_payload_bytes,
        collision_attempt_limit: spec.stage_attempts,
        final_mode: spec.file_mode,
        replacement: ReplacementMode::Replace,
        durability: DurabilityMode::DurabilityRequired,
    };
    let parent_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut names = StageNames::new(spec.stage_prefix, std::process::id(), spec.stage_seq);
    let classification = publish_with_parent(parent_path, &mut names, &request, encoded, spec)?;
    classify_publication_disposition(classification.disposition, spec.persist_prefix)
}

fn classify_publication_disposition(
    disposition: PublicationDisposition,
    persist_prefix: &str,
) -> Result<(), String> {
    match disposition {
        PublicationDisposition::CommittedAndParentSynchronized
        | PublicationDisposition::CommittedVisibilityOnly => Ok(()),
        PublicationDisposition::CommittedDurabilityUnknown => Err(format!(
            "{persist_prefix}: published rename but parent sync failed"
        )),
        PublicationDisposition::NotCommitted { failure, cleanup } => Err(format!(
            "{persist_prefix}: {failure:?} (cleanup: {cleanup:?})"
        )),
        PublicationDisposition::DestinationExists { cleanup } => Err(format!(
            "{persist_prefix}: destination exists (cleanup: {cleanup:?})"
        )),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn publish_with_parent(
    parent_path: &Path,
    names: &mut StageNames,
    request: &PublicationRequest,
    encoded: &[u8],
    spec: &AtomicPublishSpec,
) -> Result<Classification, String> {
    let parent_file = std::fs::File::open(parent_path).map_err(|error| {
        format!(
            "{} {}: {error}",
            spec.open_dir_prefix,
            parent_path.display()
        )
    })?;
    let mut directory = durable_file_publication::shell::LinuxDirectory::from_open_directory(
        parent_file,
    )
    .map_err(|error| {
        format!(
            "{} {}: {error}",
            spec.prepare_dir_prefix,
            parent_path.display()
        )
    })?;
    durable_file_publication::shell::publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("{}: {error:?}", spec.persist_prefix))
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
        use std::io::Write as _;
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
        replacement: ReplacementMode,
    ) -> Result<
        durable_file_publication::shell::RenameDisposition,
        durable_file_publication::shell::MechanicalIoFailure,
    > {
        if replacement == ReplacementMode::NoReplace {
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
    parent_path: &Path,
    names: &mut StageNames,
    request: &PublicationRequest,
    encoded: &[u8],
    spec: &AtomicPublishSpec,
) -> Result<Classification, String> {
    let mut directory = PortableDirectory {
        parent: parent_path.to_path_buf(),
        stage: None,
    };
    durable_file_publication::shell::publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("{}: {error:?}", spec.persist_prefix))
}
