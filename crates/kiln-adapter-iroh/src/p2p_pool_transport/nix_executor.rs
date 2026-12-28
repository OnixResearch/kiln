use std::fmt;
use std::fs;
use std::future::Future;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::protocol::P2pPoolError;
use super::{
    DEFAULT_BUILD_SUBPROCESS_TIMEOUT, DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
    MAX_BUILD_CONTROL_STDOUT_BYTES, MAX_BUILD_STDERR_BYTES,
};

/// Output produced by a [`NarBuildExecutor`] before wrapping into [`BuildArtifact`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutedNarBuild {
    pub output_path: String,
    pub nar_bytes: Vec<u8>,
}

/// Pluggable executor backend for realizing a derivation and exporting its NAR payload.
pub trait NarBuildExecutor: Send + Sync + fmt::Debug + 'static {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>>;
}

/// Real Nix store shell adapter invoking `nix-store --import`, `--realise`, and `--export`.
#[derive(Clone, Debug)]
pub struct NixStoreBuildExecutor {
    nix_store_bin: PathBuf,
    max_export_bytes: usize,
    build_timeout: Duration,
}

impl Default for NixStoreBuildExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl NixStoreBuildExecutor {
    pub fn new() -> Self {
        Self {
            nix_store_bin: PathBuf::from("nix-store"),
            max_export_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
            build_timeout: DEFAULT_BUILD_SUBPROCESS_TIMEOUT,
        }
    }

    pub fn with_binary(mut self, nix_store_bin: impl Into<PathBuf>) -> Self {
        self.nix_store_bin = nix_store_bin.into();
        self
    }

    pub fn with_max_export_bytes(mut self, max_export_bytes: usize) -> Self {
        self.max_export_bytes = max_export_bytes;
        self
    }

    pub fn with_build_timeout(mut self, build_timeout: Duration) -> Self {
        self.build_timeout = build_timeout.max(Duration::from_millis(50));
        self
    }

    /// Import a verified NAR export stream into the local Nix store via `nix-store --import`.
    pub async fn import_nar(&self, nar_bytes: &[u8]) -> Result<Vec<String>, P2pPoolError> {
        let bin = self.nix_store_bin.clone();
        let bytes = nar_bytes.to_vec();
        let build_timeout = self.build_timeout;
        tokio::task::spawn_blocking(move || run_nix_store_import(&bin, &bytes, build_timeout))
            .await
            .map_err(|err| P2pPoolError::ExecutorFailed(format!("import task join error: {err}")))?
    }
}

impl NarBuildExecutor for NixStoreBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        let bin = self.nix_store_bin.clone();
        let max_export_bytes = self.max_export_bytes;
        let build_timeout = self.build_timeout;
        let drv_hash = drv_hash.to_owned();
        let drv_path = drv_path.to_owned();
        let nar_input_bytes = nar_input_bytes.to_vec();
        Box::pin(async move {
            if drv_hash.is_empty() || drv_path.is_empty() {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_hash and drv_path must be non-empty".to_owned(),
                ));
            }
            if drv_path.starts_with('-') || drv_path.contains('\0') {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_path must not start with '-' or contain NUL".to_owned(),
                ));
            }
            crate::fleet_state_sync::validate_nix_store_path(&drv_path, "drv_path").map_err(
                |err| P2pPoolError::InvalidRequest(format!("invalid Nix store drv_path: {err}")),
            )?;
            tokio::task::spawn_blocking(move || {
                if !nar_input_bytes.is_empty() {
                    let _imported = run_nix_store_import(&bin, &nar_input_bytes, build_timeout)?;
                }
                let output_path = run_nix_store_realise(&bin, &drv_path, build_timeout)?;
                let nar_bytes =
                    run_nix_store_export(&bin, &output_path, max_export_bytes, build_timeout)?;
                Ok(ExecutedNarBuild {
                    output_path,
                    nar_bytes,
                })
            })
            .await
            .map_err(|err| P2pPoolError::ExecutorFailed(format!("build task join error: {err}")))?
        })
    }
}

fn spawn_retry_etxtbsy(cmd: &mut Command) -> std::io::Result<Child> {
    for attempt in 0..8u32 {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(err) if err.raw_os_error() == Some(libc::ETXTBSY) && attempt < 7 => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
    cmd.spawn()
}

struct ChildKillOnDropGuard {
    child: Option<Child>,
}

impl ChildKillOnDropGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn as_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    fn disarm(&mut self) {
        self.child = None;
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildKillOnDropGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

pub(super) struct BoundedCommandOutput {
    pub(super) status: ExitStatus,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

fn read_stream_incrementally(
    mut reader: impl Read,
    max_bytes: usize,
    exceeded: &Arc<AtomicBool>,
) -> std::io::Result<Vec<u8>> {
    const CHUNK_BYTES: usize = 16 * 1024;
    let mut out = Vec::with_capacity(max_bytes.min(CHUNK_BYTES));
    let mut buf = [0u8; CHUNK_BYTES];
    loop {
        let read = reader.read(&mut buf)?;
        if read == 0 {
            break;
        }
        let remaining = max_bytes.saturating_sub(out.len());
        if read > remaining {
            exceeded.store(true, Ordering::Release);
            break;
        }
        if let Some(slice) = buf.get(..read) {
            out.extend_from_slice(slice);
        }
    }
    Ok(out)
}

pub(super) fn run_command_bounded_io(
    cmd: &mut Command,
    label: &str,
    stdin_bytes: Option<Vec<u8>>,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
    build_timeout: Duration,
) -> Result<BoundedCommandOutput, P2pPoolError> {
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = spawn_retry_etxtbsy(cmd)
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("spawn {label}: {err}")))?;
    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| P2pPoolError::ExecutorFailed(format!("{label} missing stdout pipe")))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| P2pPoolError::ExecutorFailed(format!("{label} missing stderr pipe")))?;

    let mut guard = ChildKillOnDropGuard::new(child);
    let stdout_exceeded = Arc::new(AtomicBool::new(false));
    let stderr_exceeded = Arc::new(AtomicBool::new(false));

    let stdin_handle = if let (Some(mut pipe), Some(bytes)) = (stdin_pipe, stdin_bytes) {
        Some(std::thread::spawn(move || pipe.write_all(&bytes)))
    } else {
        None
    };
    let stdout_flag = Arc::clone(&stdout_exceeded);
    let stdout_handle = std::thread::spawn(move || {
        read_stream_incrementally(stdout_pipe, max_stdout_bytes, &stdout_flag)
    });
    let stderr_flag = Arc::clone(&stderr_exceeded);
    let stderr_handle = std::thread::spawn(move || {
        read_stream_incrementally(stderr_pipe, max_stderr_bytes, &stderr_flag)
    });

    let deadline = Instant::now() + build_timeout;
    let status = loop {
        if stdout_exceeded.load(Ordering::Acquire) {
            guard.kill_and_reap();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            if let Some(handle) = stdin_handle {
                let _ = handle.join();
            }
            return Err(P2pPoolError::FrameTooLarge {
                len: max_stdout_bytes.saturating_add(1),
                max: max_stdout_bytes,
            });
        }
        let Some(child_ref) = guard.as_mut() else {
            return Err(P2pPoolError::ExecutorFailed(format!(
                "{label} child missing during wait"
            )));
        };
        match child_ref.try_wait() {
            Ok(Some(status)) => {
                guard.disarm();
                break status;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    guard.kill_and_reap();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    if let Some(handle) = stdin_handle {
                        let _ = handle.join();
                    }
                    return Err(P2pPoolError::Deadline);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                guard.kill_and_reap();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                if let Some(handle) = stdin_handle {
                    let _ = handle.join();
                }
                return Err(P2pPoolError::ExecutorFailed(format!("wait {label}: {err}")));
            }
        }
    };

    if let Some(handle) = stdin_handle {
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(P2pPoolError::ExecutorFailed(format!(
                    "write {label} stdin: {err}"
                )));
            }
            Err(_) => {
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(P2pPoolError::ExecutorFailed(format!(
                    "{label} stdin writer thread panicked"
                )));
            }
        }
    }

    let stdout = stdout_handle
        .join()
        .map_err(|_| P2pPoolError::ExecutorFailed(format!("{label} stdout reader panicked")))?
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("read {label} stdout: {err}")))?;
    let stderr = stderr_handle
        .join()
        .map_err(|_| P2pPoolError::ExecutorFailed(format!("{label} stderr reader panicked")))?
        .map_err(|err| P2pPoolError::ExecutorFailed(format!("read {label} stderr: {err}")))?;

    if stdout_exceeded.load(Ordering::Acquire) {
        return Err(P2pPoolError::FrameTooLarge {
            len: max_stdout_bytes.saturating_add(1),
            max: max_stdout_bytes,
        });
    }

    Ok(BoundedCommandOutput {
        status,
        stdout,
        stderr,
    })
}

fn run_nix_store_import(
    bin: &PathBuf,
    nar_bytes: &[u8],
    build_timeout: Duration,
) -> Result<Vec<String>, P2pPoolError> {
    let mut cmd = Command::new(bin);
    cmd.arg("--import");
    let output = run_command_bounded_io(
        &mut cmd,
        "nix-store --import",
        Some(nar_bytes.to_vec()),
        MAX_BUILD_CONTROL_STDOUT_BYTES,
        MAX_BUILD_STDERR_BYTES,
        build_timeout,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(P2pPoolError::ExecutorFailed(format!(
            "nix-store --import failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|_| {
        P2pPoolError::ExecutorFailed("nix-store --import emitted non-UTF-8 stdout".to_owned())
    })?;
    Ok(stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

fn run_nix_store_realise(
    bin: &PathBuf,
    drv_path: &str,
    build_timeout: Duration,
) -> Result<String, P2pPoolError> {
    let mut cmd = Command::new(bin);
    cmd.arg("--realise").arg(drv_path);
    let output = run_command_bounded_io(
        &mut cmd,
        "nix-store --realise",
        None,
        MAX_BUILD_CONTROL_STDOUT_BYTES,
        MAX_BUILD_STDERR_BYTES,
        build_timeout,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(P2pPoolError::ExecutorFailed(format!(
            "nix-store --realise failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|_| {
        P2pPoolError::ExecutorFailed("nix-store --realise emitted non-UTF-8 stdout".to_owned())
    })?;
    let output_path = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            P2pPoolError::ExecutorFailed("nix-store --realise emitted no output path".to_owned())
        })?;
    crate::fleet_state_sync::validate_nix_store_path(&output_path, "output_path").map_err(
        |err| {
            P2pPoolError::ExecutorFailed(format!(
                "nix-store --realise returned unsafe output path: {err}"
            ))
        },
    )?;
    Ok(output_path)
}

fn run_nix_store_export(
    bin: &PathBuf,
    output_path: &str,
    max_export_bytes: usize,
    build_timeout: Duration,
) -> Result<Vec<u8>, P2pPoolError> {
    crate::fleet_state_sync::validate_nix_store_path(output_path, "output_path").map_err(
        |err| {
            P2pPoolError::ExecutorFailed(format!(
                "nix-store --export refused unsafe output path: {err}"
            ))
        },
    )?;
    let mut cmd = Command::new(bin);
    cmd.arg("--export").arg(output_path);
    let output = run_command_bounded_io(
        &mut cmd,
        "nix-store --export",
        None,
        max_export_bytes,
        MAX_BUILD_STDERR_BYTES,
        build_timeout,
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(P2pPoolError::ExecutorFailed(format!(
            "nix-store --export failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    Ok(output.stdout)
}

/// Build executor selection for `kiln pool daemon`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum P2pPoolExecutorKind {
    #[default]
    Auto,
    Mantle,
    Nix,
}

impl P2pPoolExecutorKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "auto" => Ok(Self::Auto),
            "mantle" => Ok(Self::Mantle),
            "nix" => Ok(Self::Nix),
            other => Err(format!(
                "invalid --executor '{other}': expected auto, mantle, or nix"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Mantle => "mantle",
            Self::Nix => "nix",
        }
    }
}

/// Serialize a realized filesystem entry (regular file, executable file, symlink, or
/// recursively lexicographically sorted directory tree) into pure canonical Nix
/// `nix-archive-1` NAR bytes (zero timestamps, zero uid/gid, bounded by `max_bytes`).
pub fn encode_canonical_nar(root: &Path, max_bytes: usize) -> Result<Vec<u8>, P2pPoolError> {
    let mut out = Vec::new();
    write_nar_str(&mut out, b"nix-archive-1", max_bytes)?;
    encode_nar_node(&mut out, root, max_bytes)?;
    Ok(out)
}

fn write_nar_str(out: &mut Vec<u8>, data: &[u8], max_bytes: usize) -> Result<(), P2pPoolError> {
    let pad = (8 - (data.len() % 8)) % 8;
    let needed = 8usize
        .checked_add(data.len())
        .and_then(|n| n.checked_add(pad))
        .ok_or(P2pPoolError::FrameTooLarge {
            len: usize::MAX,
            max: max_bytes,
        })?;
    let next_len = out
        .len()
        .checked_add(needed)
        .ok_or(P2pPoolError::FrameTooLarge {
            len: usize::MAX,
            max: max_bytes,
        })?;
    if next_len > max_bytes {
        return Err(P2pPoolError::FrameTooLarge {
            len: next_len,
            max: max_bytes,
        });
    }
    let data_len_u64 = u64::try_from(data.len()).map_err(|_| P2pPoolError::FrameTooLarge {
        len: data.len(),
        max: max_bytes,
    })?;
    out.extend_from_slice(&data_len_u64.to_le_bytes());
    out.extend_from_slice(data);
    if pad > 0 {
        out.resize(out.len().saturating_add(pad), 0u8);
    }
    Ok(())
}

fn encode_nar_node(out: &mut Vec<u8>, path: &Path, max_bytes: usize) -> Result<(), P2pPoolError> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        P2pPoolError::ExecutorFailed(format!("stat realized output {}: {err}", path.display()))
    })?;
    write_nar_str(out, b"(", max_bytes)?;
    write_nar_str(out, b"type", max_bytes)?;
    let ft = meta.file_type();
    if ft.is_file() {
        write_nar_str(out, b"regular", max_bytes)?;
        if meta.permissions().mode() & 0o111 != 0 {
            write_nar_str(out, b"executable", max_bytes)?;
            write_nar_str(out, b"", max_bytes)?;
        }
        write_nar_str(out, b"contents", max_bytes)?;
        let declared_len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        let projected = out.len().saturating_add(8).saturating_add(declared_len);
        if projected > max_bytes {
            return Err(P2pPoolError::FrameTooLarge {
                len: projected,
                max: max_bytes,
            });
        }
        let contents = fs::read(path).map_err(|err| {
            P2pPoolError::ExecutorFailed(format!("read realized file {}: {err}", path.display()))
        })?;
        write_nar_str(out, &contents, max_bytes)?;
    } else if ft.is_symlink() {
        write_nar_str(out, b"symlink", max_bytes)?;
        write_nar_str(out, b"target", max_bytes)?;
        let target = fs::read_link(path).map_err(|err| {
            P2pPoolError::ExecutorFailed(format!("readlink {}: {err}", path.display()))
        })?;
        write_nar_str(out, target.as_os_str().as_bytes(), max_bytes)?;
    } else if ft.is_dir() {
        write_nar_str(out, b"directory", max_bytes)?;
        let read_dir = fs::read_dir(path).map_err(|err| {
            P2pPoolError::ExecutorFailed(format!("readdir {}: {err}", path.display()))
        })?;
        let mut entries: Vec<(Vec<u8>, PathBuf)> = Vec::new();
        for entry_res in read_dir {
            let entry = entry_res.map_err(|err| {
                P2pPoolError::ExecutorFailed(format!("readdir entry {}: {err}", path.display()))
            })?;
            entries.push((entry.file_name().as_bytes().to_vec(), entry.path()));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name_bytes, entry_path) in entries {
            write_nar_str(out, b"entry", max_bytes)?;
            write_nar_str(out, b"(", max_bytes)?;
            write_nar_str(out, b"name", max_bytes)?;
            write_nar_str(out, &name_bytes, max_bytes)?;
            write_nar_str(out, b"node", max_bytes)?;
            encode_nar_node(out, &entry_path, max_bytes)?;
            write_nar_str(out, b")", max_bytes)?;
        }
    } else {
        return Err(P2pPoolError::ExecutorFailed(format!(
            "unsupported special file type in realized output {}",
            path.display()
        )));
    }
    write_nar_str(out, b")", max_bytes)?;
    Ok(())
}
