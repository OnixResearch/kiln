//! Protected local Cloud Hypervisor migration sockets.
//!
//! Each socket lives in a service-owned private directory. The source binds a
//! fresh listener that Cloud Hypervisor's `send-migration` connects to; the
//! target connects to the listener Cloud Hypervisor's `receive-migration`
//! created. Every accepted or connected peer must be the exact admitted VMM
//! process. Nothing here unlinks or reuses an existing socket.
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use kiln_microvm::bridge::MigrationBridgePlan;
use tokio::net::UnixStream;

use crate::service::LocalProcess;
use crate::{BridgeError, Side};

const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
const SOCKET_MODE: u32 = 0o600;
const PERMISSION_BITS: u32 = 0o777;
const GROUP_OTHER_BITS: u32 = 0o077;

#[derive(Debug)]
pub(crate) enum LocalSocket {
    /// Bound before the operation; accepted only by `open` after consumption.
    Source(Option<std::os::unix::net::UnixListener>),
    Target(PathBuf),
}

impl LocalSocket {
    pub(crate) fn prepare(plan: &MigrationBridgePlan, side: Side) -> Result<Self, BridgeError> {
        let path = PathBuf::from(match side {
            Side::Source => &plan.source_socket,
            Side::Target => &plan.target_socket,
        });
        protected_directory(&path)?;
        match side {
            Side::Source => {
                // Binding fails on any existing path: an old listener may belong
                // to an in-flight operation or another VMM, so it is never removed.
                let listener = std::os::unix::net::UnixListener::bind(&path)
                    .map_err(|error| BridgeError::Denied(format!("bind source socket: {error}")))?;
                fs::set_permissions(&path, fs::Permissions::from_mode(SOCKET_MODE)).map_err(
                    |error| BridgeError::Denied(format!("protect source socket: {error}")),
                )?;
                listener
                    .set_nonblocking(true)
                    .map_err(|error| BridgeError::Denied(format!("source socket mode: {error}")))?;
                Ok(Self::Source(Some(listener)))
            }
            Side::Target => Ok(Self::Target(path)),
        }
    }

    /// Accept or connect exactly once, then require the admitted VMM peer.
    pub(crate) async fn open(&mut self, process: LocalProcess) -> Result<UnixStream, String> {
        let socket = match self {
            Self::Source(listener) => {
                let listener = listener
                    .take()
                    .ok_or_else(|| "source socket was already accepted".to_owned())?;
                let listener = tokio::net::UnixListener::from_std(listener)
                    .map_err(|error| format!("source socket runtime: {error}"))?;
                listener
                    .accept()
                    .await
                    .map_err(|error| format!("accept source VMM: {error}"))?
                    .0
            }
            Self::Target(path) => {
                target_socket(path)?;
                UnixStream::connect(&*path)
                    .await
                    .map_err(|error| format!("connect target VMM: {error}"))?
            }
        };
        check_peer(&socket, process)?;
        Ok(socket)
    }
}

pub(crate) fn effective_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The parent must be a canonical, non-symlink directory owned by this user
/// with mode 0700.
pub(crate) fn protected_directory(path: &Path) -> Result<(), BridgeError> {
    let parent = path
        .parent()
        .ok_or_else(|| BridgeError::Denied("socket has no parent directory".to_owned()))?;
    let metadata = fs::symlink_metadata(parent)
        .map_err(|error| BridgeError::Denied(format!("socket directory: {error}")))?;
    let canonical = fs::canonicalize(parent)
        .map_err(|error| BridgeError::Denied(format!("socket directory: {error}")))?;
    if !metadata.is_dir()
        || metadata.uid() != effective_uid()
        || metadata.mode() & PERMISSION_BITS != PRIVATE_DIRECTORY_MODE
        || canonical != parent
    {
        return Err(BridgeError::Denied(format!(
            "socket directory {} is not a private service-owned directory",
            parent.display()
        )));
    }
    Ok(())
}

fn target_socket(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| format!("target socket: {error}"))?;
    if !metadata.file_type().is_socket()
        || metadata.uid() != effective_uid()
        || metadata.mode() & GROUP_OTHER_BITS != 0
    {
        return Err(format!("target socket {} is not protected", path.display()));
    }
    Ok(())
}

pub(crate) fn check_peer(socket: &UnixStream, process: LocalProcess) -> Result<(), String> {
    let credentials = socket
        .peer_cred()
        .map_err(|error| format!("peer credentials: {error}"))?;
    let pid = credentials.pid().and_then(|pid| u32::try_from(pid).ok());
    if credentials.uid() != process.uid || pid != Some(process.pid) {
        return Err(format!(
            "peer uid {} pid {pid:?} is not the admitted VMM uid {} pid {}",
            credentials.uid(),
            process.uid,
            process.pid
        ));
    }
    Ok(())
}
