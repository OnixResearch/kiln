//! Live end-to-end integration tests for `onix-creds-agent`:
//! spins up a local HTTP mock Kiln Secret Authority + live `CredentialSocketServer`
//! on a temporary AF_UNIX socket and proves fail-closed unit/credential enforcement,
//! native systemd abstract peer-address handling, fallback line handling, and
//! AEAD-encrypted offline cache + TTL expiry behavior.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use onix_creds_agent::client::{FetchResponsePayload, KilnSecretClient, ManualClock};
use onix_creds_agent::core::cache::{SEALING_KEY_LEN, SealingKey};
use onix_creds_agent::core::mapping::{AgentConfig, CredentialMapping};
use onix_creds_agent::core::protocol::PeerVerificationPolicy;
use onix_creds_agent::socket::{CredentialSocketServer, PeerCgroupResolver, SocketServerConfig};
use socket2::{Domain, SockAddr, Socket, Type};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
struct MockSecretRecord {
    allowed_unit: String,
    version: u64,
    plaintext: Vec<u8>,
    lease_secs: u64,
    allow_offline_cache: bool,
}

#[derive(Debug)]
struct StaticCgroupResolver {
    unit: Option<String>,
}

impl PeerCgroupResolver for StaticCgroupResolver {
    fn resolve_cgroup_unit(&self, _pid: u32) -> Option<String> {
        self.unit.clone()
    }
}

struct MockKilnServer {
    base_url: String,
    shutdown_tx: watch::Sender<bool>,
    handle: JoinHandle<()>,
    conn_handles: Arc<tokio::sync::Mutex<Vec<JoinHandle<()>>>>,
    requests_served: Arc<std::sync::atomic::AtomicUsize>,
}

impl MockKilnServer {
    async fn start(secrets: HashMap<String, MockSecretRecord>) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base_url = format!("http://{addr}");
        let secrets = Arc::new(secrets);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let conn_handles: Arc<tokio::sync::Mutex<Vec<JoinHandle<()>>>> =
            Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let conn_handles_clone = Arc::clone(&conn_handles);
        let requests_served = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let requests_served_clone = Arc::clone(&requests_served);

        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        match changed {
                            Ok(()) if *shutdown_rx.borrow() => break,
                            Ok(()) => continue,
                            Err(_) => break,
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            break;
                        };
                        let secrets = Arc::clone(&secrets);
                        let requests_served = Arc::clone(&requests_served_clone);
                        let conn = tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let svc = service_fn(move |req: Request<Incoming>| {
                                let secrets = Arc::clone(&secrets);
                                let requests_served = Arc::clone(&requests_served);
                                async move {
                                    requests_served.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                    handle_mock_kiln_req(req, secrets).await
                                }
                            });
                            let _ = http1::Builder::new().serve_connection(io, svc).await;
                        });
                        conn_handles_clone.lock().await.push(conn);
                    }
                }
            }
        });

        Ok(Self {
            base_url,
            shutdown_tx,
            handle,
            conn_handles,
            requests_served,
        })
    }

    fn requests_served(&self) -> usize {
        self.requests_served
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    async fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.handle.await;
        let mut conns = self.conn_handles.lock().await;
        for conn in conns.drain(..) {
            conn.abort();
        }
    }
}

/// Exact mirror of `kiln-fleet`'s `POST /v1/secrets/fetch` wire contract
/// (`FetchSecretBody` with `#[serde(deny_unknown_fields)]`) so any schema drift
/// between `onix-creds-agent` and `kiln-fleet` fails this integration test.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KilnWireFetchBody {
    id: String,
    unit: String,
    #[serde(default)]
    machine: Option<String>,
}

fn is_valid_kiln_secret_id(raw: &str) -> bool {
    let mut parts = raw.split('/');
    let (Some(scope), Some(artifact), Some(file), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let valid_scope = scope == "shared"
        || scope
            .strip_prefix("machine:")
            .is_some_and(|m| !m.is_empty());
    valid_scope && !artifact.is_empty() && !file.is_empty()
}

async fn handle_mock_kiln_req(
    req: Request<Incoming>,
    secrets: Arc<HashMap<String, MockSecretRecord>>,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    if req.method() != Method::POST || req.uri().path() != "/v1/secrets/fetch" {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            b"{\"error\":\"not found\"}",
        ));
    }

    let body_bytes = req.into_body().collect().await?.to_bytes();
    let Ok(payload) = serde_json::from_slice::<KilnWireFetchBody>(&body_bytes) else {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            b"{\"error\":\"invalid payload\"}",
        ));
    };
    if !is_valid_kiln_secret_id(&payload.id) || payload.machine.as_deref().is_none_or(str::is_empty)
    {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            b"{\"error\":\"invalid secret id or machine\"}",
        ));
    }

    let Some(record) = secrets.get(&payload.id) else {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            b"{\"error\":\"unknown secret\"}",
        ));
    };

    if record.allowed_unit != payload.unit {
        return Ok(json_response(
            StatusCode::FORBIDDEN,
            b"{\"error\":\"unit not authorized\"}",
        ));
    }

    let response = FetchResponsePayload {
        version: record.version,
        plaintext_b64: BASE64_STANDARD.encode(&record.plaintext),
        lease_secs: record.lease_secs,
        allow_offline_cache: record.allow_offline_cache,
    };
    let encoded = serde_json::to_vec(&response).unwrap_or_default();
    Ok(json_response(StatusCode::OK, &encoded))
}

fn json_response(status: StatusCode, body: &[u8]) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::copy_from_slice(body)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

/// Simulates systemd's native `LoadCredential=<cred>:/path/to/socket` client:
/// binds an abstract AF_UNIX address `\0<hex>/unit/<unit>/<cred>`, connects to
/// the daemon socket, writes ZERO bytes, and reads raw secret bytes until EOF.
async fn fetch_via_systemd_abstract_socket(
    socket_path: &Path,
    conn_hex_id: &str,
    unit: &str,
    credential_name: &str,
) -> io::Result<Vec<u8>> {
    let abstract_name = format!("\0{conn_hex_id}/unit/{unit}/{credential_name}");
    let socket_path = socket_path.to_path_buf();

    let std_stream =
        tokio::task::spawn_blocking(move || -> io::Result<std::os::unix::net::UnixStream> {
            let sock = Socket::new(Domain::UNIX, Type::STREAM, None)?;
            let bind_addr = SockAddr::unix(&abstract_name)?;
            sock.bind(&bind_addr)?;
            let target_addr = SockAddr::unix(&socket_path)?;
            sock.connect(&target_addr)?;
            sock.set_nonblocking(true)?;
            Ok(std::os::unix::net::UnixStream::from(sock))
        })
        .await
        .map_err(|err| io::Error::other(format!("blocking connect task failed: {err}")))??;

    let mut stream = UnixStream::from_std(std_stream)?;
    let mut out = Vec::new();
    stream.read_to_end(&mut out).await?;
    Ok(out)
}

/// Connects over an unnamed AF_UNIX client socket using the newline-delimited
/// fallback protocol (`<unit> <cred>\n`) and reads raw secret bytes until EOF.
async fn fetch_via_fallback_line(
    socket_path: &Path,
    unit: &str,
    credential_name: &str,
) -> io::Result<Vec<u8>> {
    let mut stream = UnixStream::connect(socket_path).await?;
    let line = format!("{unit} {credential_name}\n");
    stream.write_all(line.as_bytes()).await?;
    stream.flush().await?;

    let mut out = Vec::new();
    stream.read_to_end(&mut out).await?;
    Ok(out)
}

#[tokio::test]
async fn e2e_systemd_socket_authorization_and_offline_cache_ttl()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let socket_path = tmp.path().join("onix-creds.sock");
    let cache_path = tmp.path().join("offline-cache.json");

    let mut mock_secrets = HashMap::new();
    mock_secrets.insert(
        "shared/vaultwarden/admin_token".to_owned(),
        MockSecretRecord {
            allowed_unit: "vaultwarden.service".to_owned(),
            version: 1,
            plaintext: b"vw-super-secret-token-v1".to_vec(),
            lease_secs: 60,
            allow_offline_cache: true,
        },
    );
    mock_secrets.insert(
        "shared/vaultwarden/ephemeral_key".to_owned(),
        MockSecretRecord {
            allowed_unit: "vaultwarden.service".to_owned(),
            version: 1,
            plaintext: b"vw-online-only-ephemeral-key".to_vec(),
            lease_secs: 60,
            allow_offline_cache: false,
        },
    );

    let mock_kiln = MockKilnServer::start(mock_secrets).await?;

    let agent_config = Arc::new(AgentConfig {
        machine_name: "britton-desktop".to_owned(),
        kiln_endpoints: vec![mock_kiln.base_url.clone()],
        cache_path: cache_path.clone(),
        mappings: vec![
            CredentialMapping {
                unit: "vaultwarden.service".to_owned(),
                credential_name: "admin_token".to_owned(),
                scope: "shared".to_owned(),
                artifact: "vaultwarden".to_owned(),
                file: "admin_token".to_owned(),
            },
            CredentialMapping {
                unit: "vaultwarden.service".to_owned(),
                credential_name: "ephemeral_key".to_owned(),
                scope: "shared".to_owned(),
                artifact: "vaultwarden".to_owned(),
                file: "ephemeral_key".to_owned(),
            },
        ],
    });
    agent_config.validate()?;

    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let sealing_key = SealingKey::from_bytes([0x5au8; SEALING_KEY_LEN]);
    let client = Arc::new(KilnSecretClient::with_options(
        agent_config.machine_name.clone(),
        agent_config.kiln_endpoints.clone(),
        agent_config.cache_path.clone(),
        sealing_key,
        clock.clone(),
        Duration::from_secs(2),
        None,
    )?);

    // Use a test resolver that reports the peer as having no conflicting cgroup
    // and allows the current unprivileged test UID, so all unit/credential checks
    // are exercised cleanly over real Linux AF_UNIX sockets.
    let current_uid = current_process_uid()?;
    let mut server_cfg = SocketServerConfig::new(socket_path.clone());
    server_cfg.peer_policy = PeerVerificationPolicy::AllowUid {
        allowed_uid: current_uid,
    };

    let server = CredentialSocketServer::bind(
        server_cfg,
        Arc::clone(&agent_config),
        Arc::clone(&client),
        Arc::new(StaticCgroupResolver { unit: None }),
    )?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server_handle = tokio::spawn(async move { server.serve_until_shutdown(shutdown_rx).await });

    // 1. Authorized unit (`vaultwarden.service`, `admin_token`) over native systemd abstract socket
    let secret_bytes = fetch_via_systemd_abstract_socket(
        &socket_path,
        "a1b2c3d4e5f60708",
        "vaultwarden.service",
        "admin_token",
    )
    .await?;
    assert_eq!(secret_bytes, b"vw-super-secret-token-v1");

    // Also fetch online-only secret (`allow_offline_cache = false`) while Kiln is online
    let online_only_bytes =
        fetch_via_fallback_line(&socket_path, "vaultwarden.service", "ephemeral_key").await?;
    assert_eq!(online_only_bytes, b"vw-online-only-ephemeral-key");

    // 2. Unauthorized unit (`evil.service`, `admin_token`) -> denied fail-closed (0 bytes)
    let evil_abstract = fetch_via_systemd_abstract_socket(
        &socket_path,
        "1122334455667788",
        "evil.service",
        "admin_token",
    )
    .await?;
    assert!(evil_abstract.is_empty());

    let evil_fallback =
        fetch_via_fallback_line(&socket_path, "evil.service", "admin_token").await?;
    assert!(evil_fallback.is_empty());

    // 3. Unmapped credential (`vaultwarden.service`, `other_secret`) -> denied fail-closed (0 bytes)
    let unmapped_abstract = fetch_via_systemd_abstract_socket(
        &socket_path,
        "8877665544332211",
        "vaultwarden.service",
        "other_secret",
    )
    .await?;
    assert!(unmapped_abstract.is_empty());

    let unmapped_fallback =
        fetch_via_fallback_line(&socket_path, "vaultwarden.service", "other_secret").await?;
    assert!(unmapped_fallback.is_empty());

    // Verify encrypted cache on disk never contains plaintext secret bytes
    let on_disk_cache = std::fs::read_to_string(&cache_path)?;
    assert!(!on_disk_cache.contains("vw-super-secret-token-v1"));
    assert!(!on_disk_cache.contains("vw-online-only-ephemeral-key"));

    // Verify unauthorized and unmapped requests NEVER even hit mock Kiln!
    assert_eq!(mock_kiln.requests_served(), 2);

    // 4. Stop mock Kiln -> offline cache serves `allow_offline_cache=true` until TTL expiry,
    //    while `allow_offline_cache=false` is denied fail-closed!
    mock_kiln.stop().await;

    // Advance 30s (within 60s lease) -> cached `admin_token` STILL serves!
    clock.advance_ms(30_000);
    let offline_cached = fetch_via_systemd_abstract_socket(
        &socket_path,
        "deadbeefcafebabe",
        "vaultwarden.service",
        "admin_token",
    )
    .await?;
    assert_eq!(offline_cached, b"vw-super-secret-token-v1");

    // `ephemeral_key` had `allow_offline_cache = false` -> denied fail-closed (0 bytes)!
    let offline_ephemeral =
        fetch_via_fallback_line(&socket_path, "vaultwarden.service", "ephemeral_key").await?;
    assert!(offline_ephemeral.is_empty());

    // Advance another 35s (total 65s >= 60s lease) -> TTL expired -> denied fail-closed (0 bytes)!
    clock.advance_ms(35_000);
    let expired_cached = fetch_via_systemd_abstract_socket(
        &socket_path,
        "0011223344556677",
        "vaultwarden.service",
        "admin_token",
    )
    .await?;
    assert!(expired_cached.is_empty());

    let _ = shutdown_tx.send(true);
    let _ = server_handle.await?;
    Ok(())
}

#[tokio::test]
async fn e2e_strict_cgroup_mismatch_denies_impersonation() -> Result<(), Box<dyn std::error::Error>>
{
    let tmp = tempfile::tempdir()?;
    let socket_path = tmp.path().join("onix-creds-strict.sock");
    let cache_path = tmp.path().join("offline-cache-strict.json");

    let mut mock_secrets = HashMap::new();
    mock_secrets.insert(
        "shared/vaultwarden/admin_token".to_owned(),
        MockSecretRecord {
            allowed_unit: "vaultwarden.service".to_owned(),
            version: 1,
            plaintext: b"strict-secret-bytes".to_vec(),
            lease_secs: 60,
            allow_offline_cache: true,
        },
    );
    let mock_kiln = MockKilnServer::start(mock_secrets).await?;

    let agent_config = Arc::new(AgentConfig {
        machine_name: "britton-desktop".to_owned(),
        kiln_endpoints: vec![mock_kiln.base_url.clone()],
        cache_path,
        mappings: vec![CredentialMapping {
            unit: "vaultwarden.service".to_owned(),
            credential_name: "admin_token".to_owned(),
            scope: "shared".to_owned(),
            artifact: "vaultwarden".to_owned(),
            file: "admin_token".to_owned(),
        }],
    });

    let client = Arc::new(KilnSecretClient::new(
        agent_config.machine_name.clone(),
        agent_config.kiln_endpoints.clone(),
        agent_config.cache_path.clone(),
        SealingKey::from_bytes([0x33u8; SEALING_KEY_LEN]),
    )?);

    // Server uses StrictSystemd and resolver reports connecting process is in `evil.service`
    let server = CredentialSocketServer::bind(
        SocketServerConfig::new(socket_path.clone()),
        Arc::clone(&agent_config),
        Arc::clone(&client),
        Arc::new(StaticCgroupResolver {
            unit: Some("evil.service".to_owned()),
        }),
    )?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server_handle = tokio::spawn(async move { server.serve_until_shutdown(shutdown_rx).await });

    // Peer tries to impersonate `vaultwarden.service`, but its cgroup is `evil.service` -> 0 bytes!
    let impersonated = fetch_via_systemd_abstract_socket(
        &socket_path,
        "fedcba9876543210",
        "vaultwarden.service",
        "admin_token",
    )
    .await?;
    assert!(impersonated.is_empty());

    let _ = shutdown_tx.send(true);
    let _ = server_handle.await?;
    mock_kiln.stop().await;
    Ok(())
}

#[tokio::test]
async fn e2e_cold_restart_offline_cache_persistence_and_wrong_key_rejection()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let cache_path = tmp.path().join("persisted-cache.json");

    let mut mock_secrets = HashMap::new();
    mock_secrets.insert(
        "shared/vaultwarden/admin_token".to_owned(),
        MockSecretRecord {
            allowed_unit: "vaultwarden.service".to_owned(),
            version: 7,
            plaintext: b"persisted-secret-v7".to_vec(),
            lease_secs: 120,
            allow_offline_cache: true,
        },
    );
    let mock_kiln = MockKilnServer::start(mock_secrets).await?;

    let mapping = CredentialMapping {
        unit: "vaultwarden.service".to_owned(),
        credential_name: "admin_token".to_owned(),
        scope: "shared".to_owned(),
        artifact: "vaultwarden".to_owned(),
        file: "admin_token".to_owned(),
    };

    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let key = SealingKey::from_bytes([0x77u8; SEALING_KEY_LEN]);
    let client1 = KilnSecretClient::with_options(
        "britton-desktop".to_owned(),
        vec![mock_kiln.base_url.clone()],
        cache_path.clone(),
        key.clone(),
        clock.clone(),
        Duration::from_secs(2),
        None,
    )?;

    // Fetch live from mock Kiln -> persists encrypted cache to disk
    let live = client1.fetch(&mapping).await?;
    assert_eq!(live.version, 7);
    assert_eq!(live.plaintext.as_bytes(), b"persisted-secret-v7");

    // Stop mock Kiln completely
    let stopped_url = mock_kiln.base_url.clone();
    mock_kiln.stop().await;

    // Cold restart with same sealing key -> decrypts from on-disk AEAD cache while Kiln is offline!
    clock.advance_ms(60_000);
    let client_restarted = KilnSecretClient::with_options(
        "britton-desktop".to_owned(),
        vec![stopped_url.clone()],
        cache_path.clone(),
        key,
        clock.clone(),
        Duration::from_secs(2),
        None,
    )?;
    let from_disk = client_restarted.fetch(&mapping).await?;
    assert_eq!(from_disk.version, 7);
    assert_eq!(from_disk.plaintext.as_bytes(), b"persisted-secret-v7");

    // Cold restart with WRONG sealing key -> fails closed!
    let wrong_key_client = KilnSecretClient::with_options(
        "britton-desktop".to_owned(),
        vec![stopped_url],
        cache_path,
        SealingKey::from_bytes([0x11u8; SEALING_KEY_LEN]),
        clock,
        Duration::from_secs(2),
        None,
    )?;
    assert!(wrong_key_client.fetch(&mapping).await.is_err());

    Ok(())
}

#[tokio::test]
async fn e2e_upstream_403_denial_does_not_fallback_to_cache()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let cache_path = tmp.path().join("revoked-cache.json");

    // First run: authorized and cached
    let mut initial_secrets = HashMap::new();
    initial_secrets.insert(
        "shared/vaultwarden/admin_token".to_owned(),
        MockSecretRecord {
            allowed_unit: "vaultwarden.service".to_owned(),
            version: 1,
            plaintext: b"revocable-token".to_vec(),
            lease_secs: 300,
            allow_offline_cache: true,
        },
    );
    let mock1 = MockKilnServer::start(initial_secrets).await?;
    let mapping = CredentialMapping {
        unit: "vaultwarden.service".to_owned(),
        credential_name: "admin_token".to_owned(),
        scope: "shared".to_owned(),
        artifact: "vaultwarden".to_owned(),
        file: "admin_token".to_owned(),
    };
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let key = SealingKey::from_bytes([0x22u8; SEALING_KEY_LEN]);
    let client1 = KilnSecretClient::with_options(
        "britton-desktop".to_owned(),
        vec![mock1.base_url.clone()],
        cache_path.clone(),
        key.clone(),
        clock.clone(),
        Duration::from_secs(2),
        None,
    )?;
    assert_eq!(
        client1.fetch(&mapping).await?.plaintext.as_bytes(),
        b"revocable-token"
    );
    mock1.stop().await;

    // Second run: Kiln is reachable and now denies `vaultwarden.service` (403 Forbidden)
    let mut revoked_secrets = HashMap::new();
    revoked_secrets.insert(
        "shared/vaultwarden/admin_token".to_owned(),
        MockSecretRecord {
            allowed_unit: "other.service".to_owned(),
            version: 2,
            plaintext: b"new-token".to_vec(),
            lease_secs: 300,
            allow_offline_cache: true,
        },
    );
    let mock2 = MockKilnServer::start(revoked_secrets).await?;
    let client2 = KilnSecretClient::with_options(
        "britton-desktop".to_owned(),
        vec![mock2.base_url.clone()],
        cache_path,
        key,
        clock,
        Duration::from_secs(2),
        None,
    )?;

    // Must fail closed with UpstreamDenied (403) instead of serving stale cached secret!
    let denied = client2.fetch(&mapping).await;
    assert!(denied.is_err());

    mock2.stop().await;
    Ok(())
}

/// Reads the current process UID from `/proc/self/status` without `unsafe`.
fn current_process_uid() -> io::Result<u32> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:")
            && let Some(first) = rest.split_whitespace().next()
            && let Ok(uid) = first.parse::<u32>()
        {
            return Ok(uid);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "could not parse Uid from /proc/self/status",
    ))
}
