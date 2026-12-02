const KEY_FILE_MODE: u32 = 0o600;
const KEY_STAGE_ATTEMPTS: usize = 16;
const MAX_KEY_FILE_LIMIT: usize = 64 * 1_024;

struct StageNames {
    pid: u32,
    attempt: usize,
}

impl StageNames {
    const fn new(pid: u32) -> Self {
        Self { pid, attempt: 0 }
    }
}

impl durable_file_publication::shell::StageNameSource for StageNames {
    fn next_stage_leaf(&mut self) -> String {
        let index = self.attempt;
        self.attempt = self.attempt.saturating_add(1);
        format!(".kiln-workload-keys.stage.{}.{index}", self.pid)
    }
}

pub(super) fn publish_key_bytes(path: &std::path::Path, encoded: &[u8]) -> Result<(), String> {
    let destination_leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "workload_identity_key_persist: path {} has no valid UTF-8 file name",
                path.display()
            )
        })?
        .to_owned();
    if encoded.len() > MAX_KEY_FILE_LIMIT {
        return Err(format!(
            "workload_identity_key_persist: payload {} bytes exceeds {} bytes",
            encoded.len(),
            super::MAX_KEY_FILE_BYTES
        ));
    }
    let request = durable_file_publication::core::PublicationRequest {
        destination_leaf,
        payload_bytes: encoded.len(),
        maximum_payload_bytes: MAX_KEY_FILE_LIMIT,
        collision_attempt_limit: KEY_STAGE_ATTEMPTS,
        final_mode: KEY_FILE_MODE,
        replacement: durable_file_publication::core::ReplacementMode::Replace,
        durability: durable_file_publication::core::DurabilityMode::DurabilityRequired,
    };
    let parent_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => std::path::Path::new("."),
    };
    let mut names = StageNames::new(std::process::id());
    let classification = publish_with_parent(parent_path, &mut names, &request, encoded)?;
    match classification.disposition {
        durable_file_publication::core::PublicationDisposition::CommittedAndParentSynchronized
        | durable_file_publication::core::PublicationDisposition::CommittedVisibilityOnly => Ok(()),
        durable_file_publication::core::PublicationDisposition::CommittedDurabilityUnknown => {
            Err("workload_identity_key_persist: published rename but parent sync failed".to_owned())
        }
        durable_file_publication::core::PublicationDisposition::NotCommitted {
            failure,
            cleanup,
        } => Err(format!(
            "workload_identity_key_persist: {failure:?} (cleanup: {cleanup:?})"
        )),
        durable_file_publication::core::PublicationDisposition::DestinationExists { cleanup } => {
            Err(format!(
                "workload_identity_key_persist: destination exists (cleanup: {cleanup:?})"
            ))
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn publish_with_parent(
    parent_path: &std::path::Path,
    names: &mut StageNames,
    request: &durable_file_publication::core::PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    let parent_file = std::fs::File::open(parent_path).map_err(|error| {
        format!(
            "workload_identity_key_persist: cannot open directory {}: {error}",
            parent_path.display()
        )
    })?;
    let mut directory = durable_file_publication::shell::LinuxDirectory::from_open_directory(
        parent_file,
    )
    .map_err(|error| {
        format!(
            "workload_identity_key_persist: cannot prepare durable directory {}: {error}",
            parent_path.display()
        )
    })?;
    durable_file_publication::shell::publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("workload_identity_key_persist: {error:?}"))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn publish_with_parent(
    parent_path: &std::path::Path,
    names: &mut StageNames,
    request: &durable_file_publication::core::PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    use std::io::Write as _;

    struct PortableDirectory {
        parent: std::path::PathBuf,
        stage: Option<std::fs::File>,
    }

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
            self.stage
                .as_mut()
                .ok_or(durable_file_publication::shell::MechanicalIoFailure)?
                .write_all(bytes)
                .map_err(|_| durable_file_publication::shell::MechanicalIoFailure)
        }
        fn apply_permissions(
            &mut self,
            mode: u32,
        ) -> Result<(), durable_file_publication::shell::MechanicalIoFailure> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let file = self
                    .stage
                    .as_ref()
                    .ok_or(durable_file_publication::shell::MechanicalIoFailure)?;
                file.set_permissions(std::fs::Permissions::from_mode(mode))
                    .map_err(|_| durable_file_publication::shell::MechanicalIoFailure)?;
            }
            #[cfg(not(unix))]
            let _ = mode;
            Ok(())
        }
        fn sync_payload(
            &mut self,
        ) -> Result<(), durable_file_publication::shell::MechanicalIoFailure> {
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
        fn sync_parent(
            &mut self,
        ) -> Result<(), durable_file_publication::shell::MechanicalIoFailure> {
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

    let mut directory = PortableDirectory {
        parent: parent_path.to_path_buf(),
        stage: None,
    };
    durable_file_publication::shell::publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("workload_identity_key_persist: {error:?}"))
}
