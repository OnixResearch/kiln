//! Out-of-band Unix domain socket JSON-RPC control plane for Kiln workspace
//! branches.
//!
//! Replaces upstream `multikernel/branchfs`'s in-band `/.branchfs_ctl` magic
//! file so worker processes inside a mount have zero authority to commit,
//! abort, or switch branches.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, BranchDeltaManifest, BranchSummary, WorkspaceMountPort,
};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use serde::{Deserialize, Serialize};

use crate::branch::{BranchManager, FencedSandboxCreateRequest, FencedSandboxSummary};

/// Maximum serialized request/response line length accepted on the control UDS.
const MAX_CONTROL_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Newline-delimited JSON-RPC request sent by Kiln over the out-of-band UDS.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControlRequest {
    CreateBranch {
        request: BranchCreateRequest,
    },
    CreateFencedSandbox {
        request: FencedSandboxCreateRequest,
    },
    ExportDelta {
        branch_id: String,
    },
    AbortBranch {
        branch_id: String,
    },
    ListBranches,
    Status,
}

/// Newline-delimited JSON-RPC response returned by [`ControlServer`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ControlResponse {
    Created {
        branch: BranchSummary,
    },
    FencedSandboxCreated {
        sandbox: FencedSandboxSummary,
    },
    Delta {
        manifest: BranchDeltaManifest,
    },
    Aborted {
        branch_id: String,
    },
    Branches {
        branches: Vec<BranchSummary>,
    },
    Status {
        base_snapshot_blake3: String,
        active_branches: usize,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Out-of-band Unix domain socket server owned by Kiln outside any workspace
/// mount.
#[derive(Debug)]
pub struct ControlServer {
    socket_path: PathBuf,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ControlServer {
    /// Bind an owner-only (`0o600`) Unix domain socket at `socket_path` and
    /// spawn the control loop serving `manager`.
    ///
    /// # Errors
    /// Fails if `socket_path` cannot be bound or permissions cannot be set.
    #[cfg(unix)]
    pub fn bind(socket_path: PathBuf, manager: Arc<Mutex<BranchManager>>) -> io::Result<Self> {
        if let Some(parent) = socket_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if socket_path.exists() {
            fs::remove_file(&socket_path)?;
        }
        let listener = UnixListener::bind(&socket_path)?;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_thread = Arc::clone(&shutdown);
        let worker = thread::spawn(move || {
            for incoming in listener.incoming() {
                if shutdown_thread.load(Ordering::Acquire) {
                    break;
                }
                if let Ok(stream) = incoming {
                    let _ = handle_connection(stream, &manager);
                }
            }
        });

        Ok(Self {
            socket_path,
            shutdown,
            worker: Some(worker),
        })
    }

    /// Return the path to the bound Unix domain socket.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Stop the control server and remove the socket file.
    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        #[cfg(unix)]
        {
            let _ = UnixStream::connect(&self.socket_path);
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        if self.socket_path.exists() {
            let _ = fs::remove_file(&self.socket_path);
        }
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(unix)]
fn handle_connection(
    mut stream: UnixStream,
    manager: &Arc<Mutex<BranchManager>>,
) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    let read = read_bounded_line(&mut reader, &mut line)?;
    if read == 0 {
        return Ok(());
    }
    let response = match serde_json::from_str::<ControlRequest>(line.trim()) {
        Ok(request) => dispatch_request(manager, request),
        Err(error) => ControlResponse::Error {
            code: "control_decode_error".to_string(),
            message: error.to_string(),
        },
    };
    let mut encoded =
        serde_json::to_vec(&response).map_err(|error| io::Error::other(error.to_string()))?;
    encoded.push(b'\n');
    stream.write_all(&encoded)?;
    stream.flush()
}

fn read_bounded_line<R: BufRead>(reader: &mut R, out: &mut String) -> io::Result<usize> {
    let mut total = 0usize;
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let newline_pos = available.iter().position(|byte| *byte == b'\n');
        let take = newline_pos.map_or(available.len(), |pos| pos + 1);
        total = total.saturating_add(take);
        if total > MAX_CONTROL_LINE_BYTES {
            return Err(io::Error::other(
                "control message exceeded maximum byte bound",
            ));
        }
        if let Some(slice) = available.get(..take) {
            buf.extend_from_slice(slice);
        }
        reader.consume(take);
        if newline_pos.is_some() {
            break;
        }
    }
    let decoded = String::from_utf8(buf)
        .map_err(|_| io::Error::other("control message is not valid UTF-8"))?;
    out.push_str(&decoded);
    Ok(total)
}

fn dispatch_request(
    manager: &Arc<Mutex<BranchManager>>,
    request: ControlRequest,
) -> ControlResponse {
    let Ok(mut guard) = manager.lock() else {
        return ControlResponse::Error {
            code: "control_lock_poisoned".to_string(),
            message: "branch manager mutex is poisoned".to_string(),
        };
    };
    match request {
        ControlRequest::CreateBranch { request } => match guard.create_branch(request) {
            Ok(branch) => ControlResponse::Created { branch },
            Err(error) => response_from_port_failure(error),
        },
        ControlRequest::CreateFencedSandbox { request } => {
            match guard.create_fenced_sandbox(request) {
                Ok(sandbox) => ControlResponse::FencedSandboxCreated { sandbox },
                Err(error) => response_from_port_failure(error),
            }
        }
        ControlRequest::ExportDelta { branch_id } => match guard.export_delta(&branch_id) {
            Ok(manifest) => ControlResponse::Delta { manifest },
            Err(error) => response_from_port_failure(error),
        },
        ControlRequest::AbortBranch { branch_id } => match guard.abort_branch(&branch_id) {
            Ok(()) => ControlResponse::Aborted { branch_id },
            Err(error) => response_from_port_failure(error),
        },
        ControlRequest::ListBranches => match guard.list_branches() {
            Ok(branches) => ControlResponse::Branches { branches },
            Err(error) => response_from_port_failure(error),
        },
        ControlRequest::Status => {
            let active = guard.list_branches().map_or(0, |list| list.len());
            ControlResponse::Status {
                base_snapshot_blake3: guard.base_snapshot_blake3().to_string(),
                active_branches: active,
            }
        }
    }
}

fn response_from_port_failure(failure: PortFailure) -> ControlResponse {
    match failure {
        PortFailure::Domain(diag) => ControlResponse::Error {
            code: diag.code,
            message: diag.message,
        },
        PortFailure::Infrastructure(info)
        | PortFailure::Retryable(info)
        | PortFailure::TimedOut(info)
        | PortFailure::Cancelled(info)
        | PortFailure::Unknown(info) => ControlResponse::Error {
            code: info.code,
            message: info.message,
        },
    }
}

/// Client for Kiln's out-of-band branch control Unix domain socket.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ControlClient {
    socket_path: PathBuf,
}

impl ControlClient {
    /// Connect to a control server at `socket_path`.
    #[must_use]
    pub const fn new(socket_path: PathBuf) -> Self {
        Self { socket_path }
    }

    /// Send one [`ControlRequest`] and decode the [`ControlResponse`].
    ///
    /// # Errors
    /// Returns [`PortFailure::Infrastructure`] on socket or framing errors.
    #[cfg(unix)]
    pub fn send(&self, request: &ControlRequest) -> PortResult<ControlResponse> {
        let mut stream = UnixStream::connect(&self.socket_path).map_err(transport_failure)?;
        let mut encoded = serde_json::to_vec(request).map_err(|error| {
            PortFailure::Infrastructure(InfrastructureFailure {
                code: "control_encode_error".to_string(),
                message: error.to_string(),
            })
        })?;
        encoded.push(b'\n');
        stream.write_all(&encoded).map_err(transport_failure)?;
        stream.flush().map_err(transport_failure)?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        read_bounded_line(&mut reader, &mut line).map_err(transport_failure)?;
        serde_json::from_str(line.trim()).map_err(|error| {
            PortFailure::Infrastructure(InfrastructureFailure {
                code: "control_decode_error".to_string(),
                message: error.to_string(),
            })
        })
    }

    /// Provision a claim-fenced speculative sandbox over the out-of-band UDS.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] if fence validation fails, or
    /// [`PortFailure::Infrastructure`] on socket/framing errors.
    #[cfg(unix)]
    pub fn create_fenced_sandbox(
        &mut self,
        request: FencedSandboxCreateRequest,
    ) -> PortResult<FencedSandboxSummary> {
        match self.send(&ControlRequest::CreateFencedSandbox { request })? {
            ControlResponse::FencedSandboxCreated { sandbox } => Ok(sandbox),
            ControlResponse::Error { code, message } => Err(PortFailure::Domain(
                kiln_core::types::Diagnostic::new(&code, "branchfs.control", &message),
            )),
            other => Err(unexpected_response(&other)),
        }
    }
}

#[cfg(unix)]
impl WorkspaceMountPort for ControlClient {
    fn create_branch(&mut self, request: BranchCreateRequest) -> PortResult<BranchSummary> {
        match self.send(&ControlRequest::CreateBranch { request })? {
            ControlResponse::Created { branch } => Ok(branch),
            ControlResponse::Error { code, message } => Err(PortFailure::Domain(
                kiln_core::types::Diagnostic::new(&code, "branchfs.control", &message),
            )),
            other => Err(unexpected_response(&other)),
        }
    }

    fn export_delta(&self, branch_id: &str) -> PortResult<BranchDeltaManifest> {
        match self.send(&ControlRequest::ExportDelta {
            branch_id: branch_id.to_string(),
        })? {
            ControlResponse::Delta { manifest } => Ok(manifest),
            ControlResponse::Error { code, message } => Err(PortFailure::Domain(
                kiln_core::types::Diagnostic::new(&code, "branchfs.control", &message),
            )),
            other => Err(unexpected_response(&other)),
        }
    }

    fn abort_branch(&mut self, branch_id: &str) -> PortResult<()> {
        match self.send(&ControlRequest::AbortBranch {
            branch_id: branch_id.to_string(),
        })? {
            ControlResponse::Aborted { .. } => Ok(()),
            ControlResponse::Error { code, message } => Err(PortFailure::Domain(
                kiln_core::types::Diagnostic::new(&code, "branchfs.control", &message),
            )),
            other => Err(unexpected_response(&other)),
        }
    }

    fn list_branches(&self) -> PortResult<Vec<BranchSummary>> {
        match self.send(&ControlRequest::ListBranches)? {
            ControlResponse::Branches { branches } => Ok(branches),
            ControlResponse::Error { code, message } => Err(PortFailure::Domain(
                kiln_core::types::Diagnostic::new(&code, "branchfs.control", &message),
            )),
            other => Err(unexpected_response(&other)),
        }
    }
}

fn transport_failure(error: io::Error) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: "branchfs_control_transport".to_string(),
        message: error.to_string(),
    })
}

fn unexpected_response(response: &ControlResponse) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: "branchfs_control_protocol".to_string(),
        message: format!("unexpected control response variant: {response:?}"),
    })
}
