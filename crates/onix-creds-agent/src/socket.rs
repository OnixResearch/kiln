//! AF_UNIX credential socket server implementing systemd's native
//! `LoadCredential=<name>:/run/onix-creds/socket` protocol and a bounded
//! newline-delimited fallback protocol for CLI/testing clients.
//!
//! All Linux-specific `UnixListener` / `peer_cred()` / `std::os::unix` calls
//! are strictly confined to the `#[cfg(target_os = "linux")]` adapter module.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use crate::core::protocol::{PeerVerificationPolicy, parse_proc_cgroup_unit};

/// Default maximum number of concurrent socket connections handled by the daemon.
pub const DEFAULT_MAX_CONCURRENT_CONNECTIONS: usize = 128;

/// Default total timeout for handling a single credential request connection.
pub const DEFAULT_CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);

/// Default read timeout for the fallback newline-delimited request protocol.
pub const DEFAULT_FALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Resolver for mapping a peer PID to its systemd `.service` unit via cgroups.
pub trait PeerCgroupResolver: fmt::Debug + Send + Sync {
    /// Returns the systemd `.service` unit owning `pid`, if any.
    fn resolve_cgroup_unit(&self, pid: u32) -> Option<String>;
}

/// Production cgroup resolver reading `/proc/<pid>/cgroup`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcfsCgroupResolver;

impl PeerCgroupResolver for ProcfsCgroupResolver {
    fn resolve_cgroup_unit(&self, pid: u32) -> Option<String> {
        let path = format!("/proc/{pid}/cgroup");
        let content = std::fs::read_to_string(path).ok()?;
        parse_proc_cgroup_unit(&content)
    }
}

/// Configuration for the AF_UNIX credential socket listener.
#[derive(Debug, Clone)]
pub struct SocketServerConfig {
    pub socket_path: PathBuf,
    pub peer_policy: PeerVerificationPolicy,
    pub max_concurrent_connections: usize,
    pub connection_timeout: Duration,
    pub fallback_read_timeout: Duration,
}

impl SocketServerConfig {
    /// Creates a production-default `SocketServerConfig` using `StrictSystemd` peer verification.
    pub fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            peer_policy: PeerVerificationPolicy::StrictSystemd,
            max_concurrent_connections: DEFAULT_MAX_CONCURRENT_CONNECTIONS,
            connection_timeout: DEFAULT_CONNECTION_TIMEOUT,
            fallback_read_timeout: DEFAULT_FALLBACK_READ_TIMEOUT,
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_unix_socket {
    use std::io;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::{Semaphore, watch};
    use tracing::{error, info, warn};

    use crate::client::KilnSecretClient;
    use crate::core::mapping::AgentConfig;
    use crate::core::protocol::{
        CredentialRequest, MAX_FALLBACK_LINE_BYTES, PeerIdentity, PeerVerificationPolicy,
        ProtocolError, parse_fallback_request_line, parse_systemd_peer_address,
        verify_peer_identity,
    };
    use crate::socket::{PeerCgroupResolver, SocketServerConfig};

    /// Linux AF_UNIX credential socket server bound to a filesystem socket path.
    #[derive(Debug)]
    pub struct CredentialSocketServer {
        listener: UnixListener,
        socket_path: PathBuf,
        peer_policy: PeerVerificationPolicy,
        connection_timeout: Duration,
        fallback_read_timeout: Duration,
        semaphore: Arc<Semaphore>,
        agent_config: Arc<AgentConfig>,
        client: Arc<KilnSecretClient>,
        cgroup_resolver: Arc<dyn PeerCgroupResolver>,
    }

    impl CredentialSocketServer {
        /// Binds the AF_UNIX stream listener at `server_cfg.socket_path` with mode `0600`.
        pub fn bind(
            server_cfg: SocketServerConfig,
            agent_config: Arc<AgentConfig>,
            client: Arc<KilnSecretClient>,
            cgroup_resolver: Arc<dyn PeerCgroupResolver>,
        ) -> io::Result<Self> {
            if let Some(parent) = server_cfg.socket_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }

            // Safely remove a stale socket file left over from a previous run.
            if let Ok(meta) = std::fs::symlink_metadata(&server_cfg.socket_path) {
                if meta.file_type().is_socket() {
                    std::fs::remove_file(&server_cfg.socket_path)?;
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!(
                            "refusing to overwrite non-socket path: {}",
                            server_cfg.socket_path.display()
                        ),
                    ));
                }
            }

            let listener = UnixListener::bind(&server_cfg.socket_path)?;
            std::fs::set_permissions(
                &server_cfg.socket_path,
                std::fs::Permissions::from_mode(0o600),
            )?;

            Ok(Self {
                listener,
                socket_path: server_cfg.socket_path,
                peer_policy: server_cfg.peer_policy,
                connection_timeout: server_cfg.connection_timeout,
                fallback_read_timeout: server_cfg.fallback_read_timeout,
                semaphore: Arc::new(Semaphore::new(server_cfg.max_concurrent_connections.max(1))),
                agent_config,
                client,
                cgroup_resolver,
            })
        }

        /// Returns the filesystem path where this credential socket is listening.
        pub fn socket_path(&self) -> &Path {
            &self.socket_path
        }

        /// Serves credential requests until `shutdown` transitions to `true` or is closed.
        pub async fn serve_until_shutdown(
            self,
            mut shutdown: watch::Receiver<bool>,
        ) -> io::Result<()> {
            info!(
                socket = %self.socket_path.display(),
                machine = %self.agent_config.machine_name,
                mappings = self.agent_config.mappings.len(),
                "onix-creds-agent credential socket listening"
            );

            loop {
                if *shutdown.borrow() {
                    break;
                }

                tokio::select! {
                    changed = shutdown.changed() => {
                        match changed {
                            Ok(()) if *shutdown.borrow() => break,
                            Ok(()) => continue,
                            Err(_) => break,
                        }
                    }
                    accepted = self.listener.accept() => {
                        match accepted {
                            Ok((stream, _addr)) => {
                                let Ok(permit) = self.semaphore.clone().try_acquire_owned() else {
                                    warn!("max concurrent credential socket connections reached; dropping peer");
                                    drop(stream);
                                    continue;
                                };

                                let agent_config = Arc::clone(&self.agent_config);
                                let client = Arc::clone(&self.client);
                                let cgroup_resolver = Arc::clone(&self.cgroup_resolver);
                                let peer_policy = self.peer_policy;
                                let conn_timeout = self.connection_timeout;
                                let fallback_timeout = self.fallback_read_timeout;

                                tokio::spawn(async move {
                                    let _permit = permit;
                                    let handled = tokio::time::timeout(
                                        conn_timeout,
                                        handle_connection(
                                            stream,
                                            agent_config,
                                            client,
                                            cgroup_resolver,
                                            peer_policy,
                                            fallback_timeout,
                                        ),
                                    )
                                    .await;

                                    if handled.is_err() {
                                        warn!("credential socket connection timed out; closing fail-closed");
                                    }
                                });
                            }
                            Err(err) => {
                                error!(error = %err, "failed to accept credential socket connection");
                            }
                        }
                    }
                }
            }

            info!(
                socket = %self.socket_path.display(),
                "onix-creds-agent credential socket shutting down"
            );
            drop(self.listener);
            let _ = std::fs::remove_file(&self.socket_path);
            Ok(())
        }
    }

    async fn read_bounded_fallback_line(
        stream: &mut UnixStream,
        timeout: Duration,
    ) -> Result<String, ProtocolError> {
        let mut buf = Vec::with_capacity(128);
        let mut byte = [0u8; 1];

        let read_fut = async {
            loop {
                match stream.read(&mut byte).await {
                    Ok(0) => break,
                    Ok(_) => {
                        let b = byte[0];
                        buf.push(b);
                        if b == b'\n' {
                            break;
                        }
                        if buf.len() > MAX_FALLBACK_LINE_BYTES {
                            return Err(ProtocolError::OversizedInput {
                                actual: buf.len(),
                                max: MAX_FALLBACK_LINE_BYTES,
                            });
                        }
                    }
                    Err(_) => return Err(ProtocolError::MalformedFallbackRequest),
                }
            }
            String::from_utf8(buf).map_err(|_| ProtocolError::InvalidUtf8)
        };

        tokio::time::timeout(timeout, read_fut)
            .await
            .map_err(|_| ProtocolError::MalformedFallbackRequest)?
    }

    async fn parse_peer_request(
        stream: &mut UnixStream,
        fallback_timeout: Duration,
    ) -> Result<CredentialRequest, ProtocolError> {
        if let Ok(peer_addr) = stream.peer_addr()
            && let Some(abstract_name) = peer_addr.as_abstract_name()
        {
            return parse_systemd_peer_address(abstract_name);
        }

        let line = read_bounded_fallback_line(stream, fallback_timeout).await?;
        parse_fallback_request_line(&line)
    }

    async fn handle_connection(
        mut stream: UnixStream,
        agent_config: Arc<AgentConfig>,
        client: Arc<KilnSecretClient>,
        cgroup_resolver: Arc<dyn PeerCgroupResolver>,
        peer_policy: PeerVerificationPolicy,
        fallback_timeout: Duration,
    ) {
        let Ok(ucred) = stream.peer_cred() else {
            warn!("failed to read SO_PEERCRED from peer; closing fail-closed");
            return;
        };

        let pid = ucred.pid().and_then(|p| u32::try_from(p).ok());
        let cgroup_unit = pid.and_then(|p| cgroup_resolver.resolve_cgroup_unit(p));
        let peer_identity = PeerIdentity {
            uid: ucred.uid(),
            gid: ucred.gid(),
            pid,
            cgroup_unit,
        };

        let request = match parse_peer_request(&mut stream, fallback_timeout).await {
            Ok(req) => req,
            Err(err) => {
                warn!(
                    peer_uid = peer_identity.uid,
                    peer_pid = ?peer_identity.pid,
                    error = %err,
                    "invalid credential request; closing fail-closed"
                );
                return;
            }
        };

        if let Err(err) = verify_peer_identity(&request, &peer_identity, peer_policy) {
            warn!(
                unit = %request.unit,
                credential = %request.credential_name,
                peer_uid = peer_identity.uid,
                peer_pid = ?peer_identity.pid,
                peer_cgroup = ?peer_identity.cgroup_unit,
                error = %err,
                "peer identity verification denied; closing fail-closed"
            );
            return;
        }

        let Some(mapping) = agent_config.resolve(&request.unit, &request.credential_name) else {
            warn!(
                unit = %request.unit,
                credential = %request.credential_name,
                peer_uid = peer_identity.uid,
                "credential mapping not declared in config; closing fail-closed"
            );
            return;
        };

        let fetched = match client.fetch(mapping).await {
            Ok(secret) => secret,
            Err(err) => {
                warn!(
                    unit = %request.unit,
                    credential = %request.credential_name,
                    secret_id = %mapping.secret_id(),
                    error = %err,
                    "failed to fetch secret; closing fail-closed"
                );
                return;
            }
        };

        let byte_len = fetched.plaintext.len();
        if let Err(err) = stream.write_all(fetched.plaintext.as_bytes()).await {
            warn!(
                unit = %request.unit,
                credential = %request.credential_name,
                secret_id = %fetched.secret_id,
                error = %err,
                "failed to stream credential bytes to peer"
            );
            return;
        }
        let _ = stream.flush().await;
        let _ = stream.shutdown().await;

        // Log metadata ONLY — NEVER log secret bytes.
        info!(
            unit = %request.unit,
            credential = %request.credential_name,
            secret_id = %fetched.secret_id,
            version = fetched.version,
            source = %fetched.source,
            bytes_len = byte_len,
            peer_uid = peer_identity.uid,
            protocol = ?request.protocol,
            "delivered systemd credential"
        );
    }
}

#[cfg(target_os = "linux")]
pub use linux_unix_socket::CredentialSocketServer;
