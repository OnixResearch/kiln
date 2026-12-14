use std::ffi::OsString;
use std::fs::{self, File, Permissions};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use bounded_exec::ExecutionLimits;
use kiln_ci_core::build::BuildInputObservation;
use kiln_nix_store::derivation::ReferenceCandidate;
use kiln_nix_store::nar::{NarBounds, StoreObjectFacts};
use kiln_provider_api::{
    BoundedFileHashDiagnostics, InfrastructureFailure, PortFailure, PortResult,
    execute_bounded_clear_process, hash_bounded_file,
};
use kiln_types::{ContentId, Diagnostic};

const NIX_FILE_HASH_DIAGNOSTICS: BoundedFileHashDiagnostics = BoundedFileHashDiagnostics {
    code_prefix: "nix_file",
    field: "nix.file",
    subject: "Nix file",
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
pub enum NixBuildProcessOutput {
    Exited {
        process_status: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    TimedOut {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    Cancelled {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    OutputLimitExceeded {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    Unknown,
}

pub trait NixBuildRuntime {
    fn file_identity(&self, path: &Path, max_bytes: u64) -> PortResult<ContentId>;
    fn prepare_gc_root_directory(&mut self, path: &Path) -> PortResult<()>;
    fn cleanup_gc_root_directory(&mut self, path: &Path, max_roots: usize) -> PortResult<()>;
    fn read_link(&self, path: &Path) -> PortResult<PathBuf>;
    fn run(&mut self, invocation: &ProcessInvocation) -> PortResult<NixBuildProcessOutput>;
    fn run_with_cancellation(
        &mut self,
        invocation: &ProcessInvocation,
        cancellation: &AtomicBool,
    ) -> PortResult<NixBuildProcessOutput>;

    /// Read the exact derivation bytes under a named bound.
    fn read_derivation(&self, _path: &Path, _max_bytes: u64) -> PortResult<Vec<u8>> {
        Err(infrastructure(
            "nix_derivation_read",
            "Nix derivation bytes are unavailable in this runtime",
        ))
    }

    /// Observe NAR/reference facts for a realized output or input path. The
    /// default keeps runtimes that predate these facts working without claiming
    /// an observation.
    fn store_object_facts(
        &self,
        _path: &Path,
        _candidates: &[ReferenceCandidate],
        _candidates_complete: bool,
        _bounds: NarBounds,
    ) -> PortResult<Option<StoreObjectFacts>> {
        Ok(None)
    }

    /// Observe exact input NAR facts. The default keeps older runtimes working.
    fn input_facts(
        &self,
        _path: &Path,
        _bounds: NarBounds,
    ) -> PortResult<Option<BuildInputObservation>> {
        Ok(None)
    }

    /// Whether an exact path entry exists, without following it. The default
    /// reports absence so runtimes that cannot observe paths never claim a
    /// retained rebuild output.
    fn path_exists(&self, _path: &Path) -> PortResult<bool> {
        Ok(false)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BoundedNixBuildRuntime;

impl NixBuildRuntime for BoundedNixBuildRuntime {
    fn file_identity(&self, path: &Path, max_bytes: u64) -> PortResult<ContentId> {
        hash_bounded_file(path, max_bytes, NIX_FILE_HASH_DIAGNOSTICS)
    }

    fn prepare_gc_root_directory(&mut self, path: &Path) -> PortResult<()> {
        prepare_gc_root_directory(path)
    }

    fn cleanup_gc_root_directory(&mut self, path: &Path, max_roots: usize) -> PortResult<()> {
        cleanup_gc_root_directory(path, max_roots)
    }

    fn read_link(&self, path: &Path) -> PortResult<PathBuf> {
        read_gc_root_link(path)
    }

    fn run(&mut self, invocation: &ProcessInvocation) -> PortResult<NixBuildProcessOutput> {
        execute(invocation, None)
    }

    fn run_with_cancellation(
        &mut self,
        invocation: &ProcessInvocation,
        cancellation: &AtomicBool,
    ) -> PortResult<NixBuildProcessOutput> {
        execute(invocation, Some(cancellation))
    }

    fn read_derivation(&self, path: &Path, max_bytes: u64) -> PortResult<Vec<u8>> {
        read_bounded_bytes(path, max_bytes)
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

    fn input_facts(
        &self,
        path: &Path,
        bounds: NarBounds,
    ) -> PortResult<Option<BuildInputObservation>> {
        kiln_nix_store::nar::input_facts(path, bounds)
            .map(Some)
            .map_err(PortFailure::Domain)
    }

    fn path_exists(&self, path: &Path) -> PortResult<bool> {
        if !path.is_absolute() {
            return Err(domain(
                "nix_path_bound",
                "nix.path",
                "Nix path observation needs an absolute path",
            ));
        }
        match fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(infrastructure(
                "nix_path_observation",
                "Nix path existence could not be observed",
            )),
        }
    }
}

fn read_bounded_bytes(path: &Path, max_bytes: u64) -> PortResult<Vec<u8>> {
    if max_bytes == 0 || !path.is_absolute() {
        return Err(domain(
            "nix_file_bound",
            "nix.file",
            "Nix file reading needs an absolute path and a positive bound",
        ));
    }
    let file = File::open(path).map_err(|_| {
        infrastructure(
            "nix_file_open",
            "Nix file is unavailable at the admitted path",
        )
    })?;
    let metadata = file
        .metadata()
        .map_err(|_| infrastructure("nix_file_metadata", "Nix file metadata is unavailable"))?;
    if metadata.len() > max_bytes {
        return Err(domain(
            "nix_file_bound",
            "nix.file",
            "Nix file exceeds its named byte bound",
        ));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| infrastructure("nix_file_read", "Nix file could not be read"))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(domain(
            "nix_file_bound",
            "nix.file",
            "Nix file exceeds its named byte bound",
        ));
    }
    Ok(bytes)
}

fn execute(
    invocation: &ProcessInvocation,
    cancellation: Option<&AtomicBool>,
) -> PortResult<NixBuildProcessOutput> {
    execute_bounded_clear_process!(
        captured,
        output_type: NixBuildProcessOutput,
        invocation: invocation,
        cancellation: cancellation,
        policy_code: "nix_process_policy",
        policy_field: "nix.process",
        policy_message: "Nix process outcome policy is invalid",
        start_code: "nix_process_start",
        start_message: "Nix process could not start with the admitted invocation",
    )
}

fn prepare_gc_root_directory(path: &Path) -> PortResult<()> {
    if !path.is_absolute() {
        return Err(domain(
            "nix_gc_root_path",
            "nix.gc_root",
            "GC-root directory must be absolute",
        ));
    }
    if path.exists() {
        if !path.is_dir() {
            return Err(domain(
                "nix_gc_root_path",
                "nix.gc_root",
                "GC-root path exists but is not a directory",
            ));
        }
    } else {
        fs::create_dir_all(path).map_err(|_| {
            infrastructure(
                "nix_gc_root_create",
                "GC-root directory could not be created",
            )
        })?;
    }
    fs::set_permissions(path, Permissions::from_mode(0o700)).map_err(|_| {
        infrastructure(
            "nix_gc_root_permissions",
            "GC-root directory permissions could not be restricted",
        )
    })
}

fn cleanup_gc_root_directory(path: &Path, max_roots: usize) -> PortResult<()> {
    if !path.is_absolute() || max_roots == 0 {
        return Err(domain(
            "nix_gc_root_path",
            "nix.gc_root",
            "GC-root cleanup needs an absolute directory and a positive bound",
        ));
    }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {
            return Err(infrastructure(
                "nix_gc_root_read",
                "GC-root directory could not be read",
            ));
        }
    };
    let mut count = 0_usize;
    for entry in entries {
        let entry = entry
            .map_err(|_| infrastructure("nix_gc_root_read", "GC-root entry could not be read"))?;
        count = count.saturating_add(1);
        if count > max_roots {
            return Err(domain(
                "nix_gc_root_bound",
                "nix.gc_root",
                "GC-root directory exceeds its named entry bound",
            ));
        }
        let file_type = entry
            .file_type()
            .map_err(|_| infrastructure("nix_gc_root_type", "GC-root entry type is unavailable"))?;
        if file_type.is_dir() {
            return Err(domain(
                "nix_gc_root_entry",
                "nix.gc_root",
                "GC-root directory contains a nested directory",
            ));
        }
        fs::remove_file(entry.path()).map_err(|_| {
            infrastructure("nix_gc_root_remove", "GC-root entry could not be removed")
        })?;
    }
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(infrastructure(
            "nix_gc_root_remove",
            "GC-root directory could not be removed",
        )),
    }
}

fn read_gc_root_link(path: &Path) -> PortResult<PathBuf> {
    if !path.is_absolute() {
        return Err(domain(
            "nix_gc_root_path",
            "nix.gc_root",
            "GC-root link path must be absolute",
        ));
    }
    let target = fs::read_link(path)
        .map_err(|_| infrastructure("nix_gc_root_link", "GC-root link could not be read"))?;
    if !target.is_absolute() {
        return Err(domain(
            "nix_gc_root_target",
            "nix.gc_root",
            "GC-root target must be absolute",
        ));
    }
    Ok(target)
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
