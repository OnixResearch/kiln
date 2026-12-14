use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use bounded_exec::ExecutionLimits;
use kiln_nix_store::derivation::ReferenceCandidate;
use kiln_nix_store::nar::{NarBounds, StoreObjectFacts};
use kiln_provider_api::{
    BoundedFileHashDiagnostics, InfrastructureFailure, PortFailure, PortResult,
    execute_bounded_clear_process, hash_bounded_file,
};
use kiln_types::{ContentId, Diagnostic};

const MANTLE_FILE_HASH_DIAGNOSTICS: BoundedFileHashDiagnostics = BoundedFileHashDiagnostics {
    code_prefix: "mantle_file",
    field: "mantle.file",
    subject: "Mantle file",
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessInvocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub current_dir: PathBuf,
    pub environment: Vec<(OsString, OsString)>,
    pub limits: ExecutionLimits,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MantleProcessOutput {
    Exited {
        process_status: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    TimedOut,
    Cancelled,
    OutputLimitExceeded,
    Unknown,
}

pub trait MantleRuntime {
    fn file_identity(&self, path: &Path, max_bytes: u64) -> PortResult<ContentId>;
    fn run(&mut self, invocation: &ProcessInvocation) -> PortResult<MantleProcessOutput>;
    fn run_with_cancellation(
        &mut self,
        invocation: &ProcessInvocation,
        cancellation: &AtomicBool,
    ) -> PortResult<MantleProcessOutput>;
    fn read_log(
        &self,
        path: &Path,
        offset: usize,
        max_bytes: usize,
        total_bound: usize,
    ) -> PortResult<(Vec<u8>, bool)>;

    /// Read one bounded regular file whole. Used for provider receipts.
    fn read_bounded_file(&self, path: &Path, max_bytes: usize) -> PortResult<Vec<u8>> {
        let _ = (path, max_bytes);
        Err(infrastructure(
            "mantle_file_read_unsupported",
            "Mantle runtime does not implement bounded file reads",
        ))
    }

    /// Prepare the exact directory that will hold a provider receipt.
    fn prepare_directory(&self, path: &Path) -> PortResult<()> {
        let _ = path;
        Ok(())
    }

    /// Observe bounded NAR facts for one exported product path.
    fn store_object_facts(
        &self,
        _path: &Path,
        _candidates: &[ReferenceCandidate],
        _candidates_complete: bool,
        _bounds: NarBounds,
    ) -> PortResult<Option<StoreObjectFacts>> {
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BoundedMantleRuntime;

impl MantleRuntime for BoundedMantleRuntime {
    fn file_identity(&self, path: &Path, max_bytes: u64) -> PortResult<ContentId> {
        hash_bounded_file(path, max_bytes, MANTLE_FILE_HASH_DIAGNOSTICS)
    }

    fn run(&mut self, invocation: &ProcessInvocation) -> PortResult<MantleProcessOutput> {
        execute(invocation, None)
    }

    fn run_with_cancellation(
        &mut self,
        invocation: &ProcessInvocation,
        cancellation: &AtomicBool,
    ) -> PortResult<MantleProcessOutput> {
        execute(invocation, Some(cancellation))
    }

    fn read_log(
        &self,
        path: &Path,
        offset: usize,
        max_bytes: usize,
        total_bound: usize,
    ) -> PortResult<(Vec<u8>, bool)> {
        read_bounded_file(path, offset, max_bytes, total_bound)
    }

    fn store_object_facts(
        &self,
        path: &Path,
        candidates: &[ReferenceCandidate],
        candidates_complete: bool,
        bounds: NarBounds,
    ) -> PortResult<Option<StoreObjectFacts>> {
        kiln_nix_store::nar::observe_path(path, candidates, candidates_complete, bounds)
            .map(Some)
            .map_err(PortFailure::Domain)
    }

    fn read_bounded_file(&self, path: &Path, max_bytes: usize) -> PortResult<Vec<u8>> {
        if !path.is_absolute() || max_bytes == 0 {
            return Err(domain(
                "mantle_file_bound",
                "mantle.file",
                "Mantle bounded file read requires an absolute path and a positive bound",
            ));
        }
        let metadata = std::fs::metadata(path).map_err(|_| {
            infrastructure(
                "mantle_file_metadata",
                "Mantle receipt file metadata is unavailable",
            )
        })?;
        let max_bytes_u64 = u64::try_from(max_bytes).map_err(|_| {
            domain(
                "mantle_file_bound",
                "mantle.file",
                "Mantle file bound is not representable",
            )
        })?;
        if !metadata.is_file() || metadata.len() > max_bytes_u64 {
            return Err(domain(
                "mantle_file_bound",
                "mantle.file",
                "Mantle receipt file is not a bounded regular file",
            ));
        }
        std::fs::read(path).map_err(|_| {
            infrastructure("mantle_file_read", "Mantle receipt file could not be read")
        })
    }

    fn prepare_directory(&self, path: &Path) -> PortResult<()> {
        if !path.is_absolute() {
            return Err(domain(
                "mantle_directory",
                "mantle.directory",
                "Mantle receipt directory must be absolute",
            ));
        }
        std::fs::create_dir_all(path).map_err(|_| {
            infrastructure(
                "mantle_directory",
                "Mantle receipt directory could not be created",
            )
        })?;
        if !path.is_dir() {
            return Err(domain(
                "mantle_directory",
                "mantle.directory",
                "Mantle receipt directory is not a directory",
            ));
        }
        Ok(())
    }
}

fn execute(
    invocation: &ProcessInvocation,
    cancellation: Option<&AtomicBool>,
) -> PortResult<MantleProcessOutput> {
    execute_bounded_clear_process!(
        simple,
        output_type: MantleProcessOutput,
        invocation: invocation,
        cancellation: cancellation,
        policy_code: "mantle_process_policy",
        policy_field: "mantle.process",
        policy_message: "Mantle process outcome policy is invalid",
        start_code: "mantle_process_start",
        start_message: "Mantle process could not start with the admitted invocation",
    )
}

fn read_bounded_file(
    path: &Path,
    offset: usize,
    max_bytes: usize,
    total_bound: usize,
) -> PortResult<(Vec<u8>, bool)> {
    if !path.is_absolute() || max_bytes == 0 || max_bytes > total_bound || offset > total_bound {
        return Err(domain(
            "mantle_log_bound",
            "mantle.log",
            "Mantle log request exceeds its admitted path or byte bounds",
        ));
    }
    let mut file = File::open(path).map_err(|_| {
        infrastructure(
            "mantle_log_open",
            "Mantle log is unavailable at its admitted path",
        )
    })?;
    let metadata = file
        .metadata()
        .map_err(|_| infrastructure("mantle_log_metadata", "Mantle log metadata is unavailable"))?;
    let total_bound_u64 = u64::try_from(total_bound).map_err(|_| {
        domain(
            "mantle_log_bound",
            "mantle.log",
            "Mantle log total bound is not representable",
        )
    })?;
    if !metadata.is_file() || metadata.len() > total_bound_u64 {
        return Err(domain(
            "mantle_log_bound",
            "mantle.log",
            "Mantle log is not a bounded regular file",
        ));
    }
    let offset_u64 = u64::try_from(offset).map_err(|_| {
        domain(
            "mantle_log_offset",
            "mantle.log.offset",
            "Mantle log offset is not representable",
        )
    })?;
    file.seek(SeekFrom::Start(offset_u64)).map_err(|_| {
        infrastructure(
            "mantle_log_seek",
            "Mantle log could not seek to the admitted offset",
        )
    })?;
    let mut bytes = vec![0_u8; max_bytes];
    let count = file.read(&mut bytes).map_err(|_| {
        infrastructure(
            "mantle_log_read",
            "Mantle log could not be read under its byte bound",
        )
    })?;
    bytes.truncate(count);
    let end = offset
        .checked_add(count)
        .and_then(|value| u64::try_from(value).ok())
        .is_some_and(|value| value >= metadata.len());
    Ok((bytes, end))
}

fn domain(code: &str, field: &str, message: &str) -> PortFailure {
    PortFailure::Domain(Diagnostic::new(code, field, message))
}

fn infrastructure(code: &str, message: &str) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_string(),
        message: message.to_string(),
    })
}
