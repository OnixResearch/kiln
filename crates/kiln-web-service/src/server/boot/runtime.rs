pub(crate) const ACCEPT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);
pub(crate) const FEED_REFRESH_TICK: std::time::Duration = std::time::Duration::from_secs(10);
pub(crate) const MAX_HEADER_FIELDS: usize = 64;

// 'wasm-unsafe-eval' admits only WebAssembly compilation of same-origin bytes
// (the Herdr viewer); JavaScript eval stays refused.
pub(crate) const SECURITY_HEADERS_BASE: &str = "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nStrict-Transport-Security: max-age=31536000\r\n";
pub(crate) const SECURITY_HEADERS: &str = "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'; form-action 'none'\r\nStrict-Transport-Security: max-age=31536000\r\n";

pub(crate) struct Context<'a> {
    pub(crate) profile: &'a crate::profile::ServiceProfile,
    pub(crate) credentials: &'a crate::auth::Credentials,
    pub(crate) engine: &'a std::sync::Mutex<crate::engine::Engine>,
    pub(crate) cobs: &'a crate::cobs::Browser,
    pub(crate) sources: &'a crate::sources::Browser,
    pub(crate) reviews: &'a crate::reviews::Browser,
    pub(crate) work: &'a crate::work::Workspace,
    pub(crate) code_review: &'a crate::code_review::Workspace,
    pub(crate) inventory: Option<&'a std::path::Path>,
    pub(crate) implementation_work: Option<&'a std::path::Path>,
    pub(crate) campaign_controls: Option<&'a crate::campaign_controls::Controls>,
    pub(crate) dispatch_recovery: Option<&'a crate::dispatch_recovery::RecoveryConfig>,
    pub(crate) native_runtime_evidence: Option<&'a crate::runtime_evidence::RuntimeEvidenceProfile>,
    pub(crate) execution_artifacts:
        Option<&'a crate::execution_artifacts::ExecutionArtifactsProfile>,
    pub(crate) fleet: Option<&'a crate::fleet::Client>,
    pub(crate) lattice_sources: Option<&'a crate::lattice_authoring::SourceCatalog>,
    pub(crate) lattice_drafts: Option<&'a crate::lattice_drafts::DraftOwner>,
    pub(crate) cairn_authoring: Option<&'a crate::cairn_authoring::Authoring>,
    pub(crate) delivery_observations: Option<&'a std::path::Path>,
    pub(crate) mantle: &'a crate::mantle::MantleService,
    pub(crate) events: Option<&'a crate::server::bus::fanout::EventHub>,
    pub(crate) stop: &'a std::sync::atomic::AtomicBool,
}

pub(crate) fn tls_config(
    profile: &crate::profile::ServiceProfile,
) -> Result<std::sync::Arc<rustls::ServerConfig>, String> {
    static PROVIDER: std::sync::Once = std::sync::Once::new();
    PROVIDER.call_once(|| {
        if rustls::crypto::ring::default_provider()
            .install_default()
            .is_err()
        {
            // Default crypto provider already installed by caller.
        }
    });
    const MAX_TLS_BYTES: usize = 1_048_576;
    let certificate = crate::worker::files::regular(
        std::path::Path::new(&profile.tls.certificate_path),
        MAX_TLS_BYTES,
        false,
    )
    .map_err(|_| "TLS certificate unavailable or unsafe".to_owned())?;
    use rustls_pki_types::pem::{Error as PemError, PemObject as _};
    let certificates = rustls_pki_types::CertificateDer::pem_slice_iter(certificate.as_slice())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "TLS certificate malformed".to_owned())?;
    if certificates.is_empty() {
        return Err("TLS certificate empty".to_owned());
    }
    let key_bytes = zeroize::Zeroizing::new(
        crate::worker::files::regular(
            std::path::Path::new(&profile.tls.private_key_path),
            MAX_TLS_BYTES,
            true,
        )
        .map_err(|_| "TLS key unavailable or unsafe".to_owned())?,
    );
    let key =
        rustls_pki_types::PrivateKeyDer::from_pem_slice(key_bytes.as_slice()).map_err(|error| {
            match error {
                PemError::NoItemsFound => "TLS key empty".to_owned(),
                _ => "TLS key malformed".to_owned(),
            }
        })?;
    let mut config =
        rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .with_no_client_auth()
            .with_single_cert(certificates, key)
            .map_err(|_| "TLS configuration invalid".to_owned())?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(std::sync::Arc::new(config))
}

fn async_limits_for_profile(
    bounds: &crate::profile::ServiceBounds,
) -> kiln_http_shell::async_server::AsyncHttpLimits {
    let timeout = std::time::Duration::from_secs(bounds.timeout_seconds.max(1));
    kiln_http_shell::async_server::AsyncHttpLimits {
        max_header_bytes: bounds.max_header_bytes,
        max_headers: MAX_HEADER_FIELDS,
        max_body_bytes: bounds.max_request_bytes,
        max_connections: bounds
            .max_connections
            .max(kiln_http_shell::async_server::MAX_CONCURRENT_CONNECTIONS),
        header_read_timeout: timeout.min(std::time::Duration::from_millis(
            kiln_http_shell::async_server::HEADER_READ_TIMEOUT_MS,
        )),
        idle_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::IDLE_KEEPALIVE_TIMEOUT_MS,
        ),
        request_timeout: timeout.max(std::time::Duration::from_millis(
            kiln_http_shell::async_server::DEFAULT_REQUEST_TIMEOUT_MS,
        )),
        graceful_shutdown_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT_MS,
        ),
    }
}

pub fn run(path: &std::path::Path) -> Result<(), String> {
    run_with_options(path, &super::flags::Options::default())
}

// r[impl kiln.transport.web_async_cutover]
pub fn run_with_options(
    path: &std::path::Path,
    options: &super::flags::Options,
) -> Result<(), String> {
    let profile = crate::profile::ServiceProfile::load(path)?;
    let tls = tls_config(&profile)?;
    super::admission::runtime_inputs(&profile)?;
    let service = std::sync::Arc::new(crate::server::wire::state::ServiceContext::from_profile(
        profile, options,
    )?);
    let stop = service.stop_flag();
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, std::sync::Arc::clone(&stop))
            .map_err(|_| "shutdown handler could not register".to_owned())?;
    }
    run_async_service(service, tls, true, None)
}

pub(crate) fn run_async_service(
    service: std::sync::Arc<crate::server::wire::state::ServiceContext>,
    tls: std::sync::Arc<rustls::ServerConfig>,
    notify_ready: bool,
    bound_tx: Option<std::sync::mpsc::Sender<std::net::SocketAddr>>,
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("kiln-web-rt")
        .build()
        .map_err(|error| format!("async runtime could not start: {error}"))?;
    let listen_address = service.profile().listen_address;
    let limits = async_limits_for_profile(&service.profile().bounds);
    let async_web = runtime.block_on(crate::server::wire::asyncnet::serve_async_https(
        listen_address,
        tls,
        std::sync::Arc::clone(&service),
        limits,
    ))?;
    let bound_addr = async_web.local_addr();
    // r[impl kiln.web.deploy.runtime] Readiness follows TLS, listener and canonical state initialization.
    if notify_ready {
        super::notify::ready()?;
    }
    if let Some(tx) = bound_tx {
        let _ = tx.send(bound_addr);
    }
    let poll_failed = std::sync::atomic::AtomicBool::new(false);
    run_scoped_workers(&service, &runtime, async_web, &poll_failed)?;
    if poll_failed.load(std::sync::atomic::Ordering::Acquire) {
        Err("canonical workflow reconciliation failed; service stopped".to_owned())
    } else {
        Ok(())
    }
}

fn run_scoped_workers(
    service: &std::sync::Arc<crate::server::wire::state::ServiceContext>,
    runtime: &tokio::runtime::Runtime,
    async_web: crate::server::wire::asyncnet::AsyncWeb,
    poll_failed: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    let context = service.as_context();
    let ctx = &context;
    let stop = service.stop_flag();
    std::thread::scope(|scope| -> Result<(), String> {
        let polling = scope.spawn(move || super::loops::run_engine_poll_loop(ctx, poll_failed));
        let watcher_tick =
            std::time::Duration::from_millis(ctx.profile.bounds.poll_interval_ms.clamp(100, 1_000));
        let _watcher = scope.spawn(move || {
            if let Some(hub) = ctx.events {
                crate::server::bus::poll::run_coordinator_watcher(
                    crate::server::bus::poll::WatcherParams {
                        hub,
                        engine: ctx.engine,
                        fleet: ctx.fleet,
                        implementation_work: ctx.implementation_work,
                        stop: ctx.stop,
                        tick: watcher_tick,
                    },
                );
            }
        });
        let feeds_policy = ctx
            .profile
            .feeds
            .as_ref()
            .filter(|feeds| feeds.refresh_interval_ms != 0);
        let feed_refresh = feeds_policy.map(|feeds| {
            scope.spawn(move || super::loops::run_feed_refresh_loop(ctx, feeds, poll_failed))
        });
        println!("kiln-web-service: listening {}", ctx.profile.origin);
        let shutdown_result = runtime.block_on(async {
            while !stop.load(std::sync::atomic::Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            async_web.shutdown().await
        });
        polling.thread().unpark();
        if let Some(handle) = feed_refresh {
            handle.thread().unpark();
        }
        if let Some(hub) = ctx.events {
            hub.wake_watcher();
        }
        shutdown_result
    })
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt as _;
    use std::os::unix::fs::PermissionsExt as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    const TLS_CERT: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/http-observation/tls/cert.pem"
    ));
    const TLS_KEY: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/http-observation/tls/key.pem"
    ));
    const TLS_CA: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/http-observation/tls/ca-cert.pem"
    ));

    fn test_client_tls_config(
        alpn: &[&[u8]],
    ) -> Result<std::sync::Arc<rustls::ClientConfig>, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut roots = rustls::RootCertStore::empty();
        use rustls_pki_types::pem::PemObject as _;
        for cert in rustls_pki_types::CertificateDer::pem_slice_iter(TLS_CA) {
            let der = cert.map_err(|err| format!("ca cert parse: {err}"))?;
            roots
                .add(der)
                .map_err(|err| format!("ca cert add: {err}"))?;
        }
        let mut cfg =
            rustls::ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
                .with_root_certificates(roots)
                .with_no_client_auth();
        cfg.alpn_protocols = alpn.iter().map(|proto| (*proto).to_vec()).collect();
        Ok(std::sync::Arc::new(cfg))
    }

    fn build_tls_service_context(
        root: &std::path::Path,
    ) -> Result<
        (
            std::sync::Arc<crate::server::wire::state::ServiceContext>,
            std::sync::Arc<rustls::ServerConfig>,
            String,
        ),
        String,
    > {
        let repo_path = root.join("repo");
        let repository =
            git2::Repository::init(&repo_path).map_err(|err| format!("git init: {err}"))?;
        std::fs::write(repo_path.join("source.txt"), b"hello\n")
            .map_err(|err| format!("write source: {err}"))?;
        let mut index = repository
            .index()
            .map_err(|err| format!("git index: {err}"))?;
        index
            .add_path(std::path::Path::new("source.txt"))
            .map_err(|err| format!("git add: {err}"))?;
        let tree_id = index
            .write_tree()
            .map_err(|err| format!("git write_tree: {err}"))?;
        let tree = repository
            .find_tree(tree_id)
            .map_err(|err| format!("git find_tree: {err}"))?;
        let sig = git2::Signature::now("test", "test@example.invalid")
            .map_err(|err| format!("git sig: {err}"))?;
        let _ = repository
            .commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
            .map_err(|err| format!("git commit: {err}"))?;

        let cert_path = root.join("cert.pem");
        let key_path = root.join("key.pem");
        std::fs::write(&cert_path, TLS_CERT).map_err(|err| format!("write cert: {err}"))?;
        std::fs::write(&key_path, TLS_KEY).map_err(|err| format!("write key: {err}"))?;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o400))
            .map_err(|err| format!("chmod key: {err}"))?;

        let operator_token = "a".repeat(64);
        let worker_token = "b".repeat(64);
        let op_path = root.join("op.token");
        let wk_path = root.join("wk.token");
        for (p, tok) in [(&op_path, &operator_token), (&wk_path, &worker_token)] {
            std::fs::write(p, tok.as_bytes()).map_err(|err| format!("write token: {err}"))?;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o400))
                .map_err(|err| format!("chmod token: {err}"))?;
        }

        let probe = std::net::TcpListener::bind("127.0.0.1:0")
            .map_err(|err| format!("probe port: {err}"))?;
        let port = probe
            .local_addr()
            .map_err(|err| format!("probe addr: {err}"))?
            .port();
        drop(probe);

        let profile: crate::profile::ServiceProfile = serde_json::from_value(serde_json::json!({
            "schema": "kiln.web-service.v1",
            "service_id": "runtime-async-cutover-test",
            "listen_address": format!("127.0.0.1:{port}"),
            "origin": "https://localhost:9443",
            "tls": {
                "certificate_path": cert_path,
                "private_key_path": key_path,
                "min_version": "TLS1.3"
            },
            "operator_token_file": op_path,
            "worker_token_file": wk_path,
            "state_directory": root.join("state"),
            "projects": [{
                "id": "fixture",
                "label": "Fixture",
                "repository_path": repo_path,
                "reference": "refs/heads/main",
                "source_limits": {
                    "max_entries": 32, "max_path_bytes": 1024,
                    "max_file_bytes": 4096, "max_total_bytes": 16384
                },
                "workflow": {
                    "socket_path": root.join("lattice.sock"),
                    "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                    "transport_limits": {
                        "maximum_frame_bytes": 1_048_576, "maximum_log_bytes": 65_536,
                        "maximum_connections": 4, "read_deadline_milliseconds": 1000,
                        "write_deadline_milliseconds": 1000
                    },
                    "adapter_limits": {
                        "maximum_request_bytes": 1_048_576, "maximum_response_bytes": 1_048_576
                    },
                    "policy_id": "reviewed-policy",
                    "provider_profile_id": "reviewed-lattice",
                    "platform": "linux-x86_64",
                    "nodes": [{
                        "id": "job", "kind": "test", "effect_class": "test",
                        "adapter_kind": "local",
                        "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    }],
                    "edges": [],
                    "controls": {"cancel": true, "pause": false, "resume": false},
                    "bounds": {
                        "max_nodes": 8, "max_edges": 16, "max_log_references": 32,
                        "max_log_read_bytes": 4096, "max_total_log_bytes": 65_536
                    }
                }
            }],
            "bounds": {
                "max_request_bytes": 16_384, "max_response_bytes": 1_048_576,
                "max_header_bytes": 4096, "max_connections": 4,
                "timeout_seconds": 2, "poll_interval_ms": 200,
                "max_projects": 2, "max_runs": 4,
                "max_artifact_bytes": 1024, "max_artifacts": 2,
                "max_run_artifact_bytes": 2048, "max_total_artifact_bytes": 4096,
                "max_log_read_bytes": 4096, "max_requests": 32,
                "max_events_per_run": 8, "max_state_bytes": 1_048_576
            }
        }))
        .map_err(|err| format!("profile json: {err}"))?;

        let tls = super::tls_config(&profile)?;
        let context = crate::server::wire::state::ServiceContext::from_profile(
            profile,
            &crate::server::boot::flags::Options::default(),
        )?;
        Ok((std::sync::Arc::new(context), tls, operator_token))
    }

    // r[verify kiln.transport.web_async_cutover]
    // r[verify kiln.transport.web_async_cutover.scenario]
    #[test]
    fn production_runtime_serves_tls13_http2_http11_and_eventhub_sse_concurrently()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| format!("tempdir: {err}"))?;
        let (service, tls, operator_token) = build_tls_service_context(dir.path())?;
        assert_eq!(
            tls.alpn_protocols,
            vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            "TLS 1.3 config must advertise h2 and http/1.1 ALPN"
        );

        // Seed an initial CI snapshot on EventHub so SSE clients receive initial snapshot + live events.
        let _ = service
            .events
            .publish_ci(1, br#"{"version":1,"runs":[]}"#.to_vec());

        let stop = service.stop_flag();
        let service_for_thread = std::sync::Arc::clone(&service);
        let (bound_tx, bound_rx) = std::sync::mpsc::channel();
        let server_thread = std::thread::spawn(move || {
            super::run_async_service(service_for_thread, tls, false, Some(bound_tx))
        });

        let addr = bound_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|err| format!("wait bound addr: {err}"))?;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|err| format!("client rt: {err}"))?;

        let client_result = rt.block_on(async {
            // 1. Real TLS 1.3 + ALPN h2 multiplexed requests.
            let h2_connector =
                tokio_rustls::TlsConnector::from(test_client_tls_config(&[b"h2", b"http/1.1"])?);
            let tcp = tokio::net::TcpStream::connect(addr)
                .await
                .map_err(|err| format!("tcp connect h2: {err}"))?;
            let server_name = rustls::pki_types::ServerName::try_from("localhost")
                .map_err(|err| format!("server name: {err}"))?;
            let tls_stream = h2_connector
                .connect(server_name, tcp)
                .await
                .map_err(|err| format!("tls h2 connect: {err}"))?;
            assert_eq!(
                tls_stream.get_ref().1.alpn_protocol(),
                Some(b"h2".as_slice()),
                "must negotiate ALPN h2 over TLS 1.3"
            );
            assert_eq!(
                tls_stream.get_ref().1.protocol_version(),
                Some(rustls::ProtocolVersion::TLSv1_3),
                "must negotiate TLS 1.3"
            );

            let (mut sender, conn) = hyper::client::conn::http2::handshake(
                hyper_util::rt::TokioExecutor::new(),
                hyper_util::rt::TokioIo::new(tls_stream),
            )
            .await
            .map_err(|err| format!("h2 handshake: {err}"))?;
            let conn_task = tokio::spawn(async move {
                let _ = conn.await;
            });

            // Multiplex 8 concurrent HTTP/2 requests over the single TLS 1.3 connection.
            let mut futs = Vec::new();
            for idx in 0..8_usize {
                let req = if idx % 2 == 0 {
                    http::Request::builder()
                        .method("GET")
                        .uri("https://localhost:9443/badges/OnixResearch/kiln.svg")
                        .body(http_body_util::Empty::<bytes::Bytes>::new())
                        .map_err(|err| format!("build req: {err}"))?
                } else {
                    http::Request::builder()
                        .method("GET")
                        .uri("https://localhost:9443/api/projects")
                        .header("authorization", format!("Bearer {operator_token}"))
                        .body(http_body_util::Empty::<bytes::Bytes>::new())
                        .map_err(|err| format!("build req: {err}"))?
                };
                futs.push((idx, sender.send_request(req)));
            }
            for (idx, fut) in futs {
                let resp = tokio::time::timeout(std::time::Duration::from_secs(5), fut)
                    .await
                    .map_err(|_| format!("h2 req {idx} timeout"))?
                    .map_err(|err| format!("h2 req {idx} err: {err}"))?;
                assert_eq!(resp.status(), http::StatusCode::OK);
                assert_eq!(
                    resp.headers()
                        .get("x-frame-options")
                        .and_then(|v| v.to_str().ok()),
                    Some("DENY")
                );
                assert_eq!(
                    resp.headers()
                        .get("strict-transport-security")
                        .and_then(|v| v.to_str().ok()),
                    Some("max-age=31536000")
                );
                if idx % 2 == 0 {
                    let ct = resp
                        .headers()
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert!(ct.starts_with("image/svg+xml"), "unexpected svg ct: {ct}");
                }
                let body = resp
                    .into_body()
                    .collect()
                    .await
                    .map_err(|err| format!("h2 body: {err}"))?
                    .to_bytes();
                assert!(!body.is_empty());
            }
            drop(sender);
            conn_task.abort();

            // 2. Concurrent TLS 1.3 HTTP/1.1 SSE subscriber verifying EventHub initial snapshot + live fanout.
            let h1_connector =
                tokio_rustls::TlsConnector::from(test_client_tls_config(&[b"http/1.1"])?);
            let sse_tcp = tokio::net::TcpStream::connect(addr)
                .await
                .map_err(|err| format!("tcp connect sse: {err}"))?;
            let server_name = rustls::pki_types::ServerName::try_from("localhost")
                .map_err(|err| format!("server name: {err}"))?;
            let mut sse_tls = h1_connector
                .connect(server_name, sse_tcp)
                .await
                .map_err(|err| format!("tls h1 connect: {err}"))?;
            assert_eq!(
                sse_tls.get_ref().1.alpn_protocol(),
                Some(b"http/1.1".as_slice())
            );
            let req = format!(
                "GET /api/events HTTP/1.1\r\nHost: localhost:9443\r\nAuthorization: Bearer {operator_token}\r\n\r\n"
            );
            sse_tls
                .write_all(req.as_bytes())
                .await
                .map_err(|err| format!("sse write: {err}"))?;
            sse_tls
                .flush()
                .await
                .map_err(|err| format!("sse flush: {err}"))?;

            let mut sse_buf = String::new();
            let mut chunk = [0_u8; 2048];
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while !sse_buf.contains("event: ci") {
                let read = tokio::time::timeout_at(deadline, sse_tls.read(&mut chunk))
                    .await
                    .map_err(|_| format!("sse initial ci timeout; buf={sse_buf}"))?
                    .map_err(|err| format!("sse read: {err}"))?;
                if read == 0 {
                    return Err(format!("sse closed early: {sse_buf}"));
                }
                if let Some(slice) = chunk.get(..read) {
                    sse_buf.push_str(&String::from_utf8_lossy(slice));
                }
            }
            assert!(sse_buf.contains("event: ready"), "missing ready: {sse_buf}");
            assert!(
                sse_buf.contains("\"version\":1"),
                "missing initial EventHub ci snapshot: {sse_buf}"
            );

            // Publish a live EventHub repositories + ci delta and verify SSE receives it without polling!
            service.events.publish_repositories(
                "repo-v2".to_owned(),
                br#"{"invalidated":true,"version":"repo-v2"}"#.to_vec(),
            );
            let live_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while !sse_buf.contains("event: repositories") {
                let read = tokio::time::timeout_at(live_deadline, sse_tls.read(&mut chunk))
                    .await
                    .map_err(|_| format!("sse live event timeout; buf={sse_buf}"))?
                    .map_err(|err| format!("sse live read: {err}"))?;
                if read == 0 {
                    return Err(format!("sse closed before live event: {sse_buf}"));
                }
                if let Some(slice) = chunk.get(..read) {
                    sse_buf.push_str(&String::from_utf8_lossy(slice));
                }
            }
            assert!(
                sse_buf.contains("repo-v2"),
                "missing live EventHub repositories payload: {sse_buf}"
            );
            Ok::<(), String>(())
        });

        stop.store(true, std::sync::atomic::Ordering::Release);
        let server_result = server_thread
            .join()
            .map_err(|_| "server thread panicked".to_owned())?;
        client_result?;
        server_result?;
        Ok(())
    }
}
