use http_body_util::BodyExt as _;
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

fn server_tls_config() -> super::support::TestResult<std::sync::Arc<rustls::ServerConfig>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    use rustls_pki_types::pem::PemObject as _;
    let certs = rustls_pki_types::CertificateDer::pem_slice_iter(TLS_CERT)
        .collect::<Result<Vec<_>, _>>()
        .map_err(super::support::err)?;
    let key =
        rustls_pki_types::PrivateKeyDer::from_pem_slice(TLS_KEY).map_err(super::support::err)?;
    let mut cfg = rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(super::support::err)?;
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(std::sync::Arc::new(cfg))
}

fn client_tls_config(
    alpn: &[&[u8]],
) -> super::support::TestResult<std::sync::Arc<rustls::ClientConfig>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = rustls::RootCertStore::empty();
    use rustls_pki_types::pem::PemObject as _;
    for cert in rustls_pki_types::CertificateDer::pem_slice_iter(TLS_CA) {
        roots
            .add(cert.map_err(super::support::err)?)
            .map_err(super::support::err)?;
    }
    let mut cfg = rustls::ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = alpn.iter().map(|proto| (*proto).to_vec()).collect();
    Ok(std::sync::Arc::new(cfg))
}

// r[verify kiln.transport.web_async_cutover]
// r[verify kiln.transport.web_async_cutover.scenario]
#[test]
fn async_tls13_serves_http2_binary_headers_concurrent_sse_and_slowloris_timeout()
-> super::support::TestResult {
    super::support::run_async(async {
        let tls_server = server_tls_config()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(super::support::err)?;
        let binary_bytes: Vec<u8> = vec![0x00, 0xff, 0xfe, 0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a];
        let binary_for_handler = binary_bytes.clone();

        let mut limits = super::support::default_limits();
        limits.header_read_timeout = std::time::Duration::from_millis(250);

        let handle = kiln_http_shell::async_server::serve_async_tls(
            listener,
            tls_server,
            limits,
            move |req, _peer| {
                let binary = binary_for_handler.clone();
                async move {
                    if req.path == "/artifact.bin" {
                        kiln_http_shell::HttpResponse::raw_body(
                            200,
                            "application/octet-stream",
                            binary,
                        )
                        .with_header(
                            "content-disposition",
                            "attachment; filename=\"artifact.bin\"",
                        )
                        .with_header("cache-control", "private, max-age=120")
                        .with_header("strict-transport-security", "max-age=31536000")
                        .with_header("x-frame-options", "DENY")
                        .into()
                    } else if req.path == "/sse" {
                        let (tx, stream) =
                            kiln_http_shell::async_server::SseStreamHandle::channel(8);
                        let stream = stream.with_headers(vec![
                            ("x-frame-options".to_owned(), "DENY".to_owned()),
                            (
                                "strict-transport-security".to_owned(),
                                "max-age=31536000".to_owned(),
                            ),
                        ]);
                        tokio::spawn(async move {
                            let _ = tx.send_event(Some("ready"), r#"{"tls":"1.3"}"#).await;
                        });
                        kiln_http_shell::async_server::AsyncHttpResponse::SseStream(stream)
                    } else {
                        kiln_http_shell::HttpResponse::raw_json(200, br#"{"ok":true}"#.to_vec())
                            .into()
                    }
                }
            },
        )
        .await
        .map_err(super::support::err)?;
        let addr = handle.local_addr();

        // Negative: slowloris client opens raw TCP and never sends TLS ClientHello -> server
        // closes it after header_read_timeout without blocking healthy TLS 1.3 clients.
        let mut slow_tcp = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(super::support::err)?;

        // Positive 1: HTTP/2 over TLS 1.3 with binary + custom header fidelity.
        let h2_connector =
            tokio_rustls::TlsConnector::from(client_tls_config(&[b"h2", b"http/1.1"])?);
        let tcp = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(super::support::err)?;
        let server_name =
            rustls::pki_types::ServerName::try_from("localhost").map_err(super::support::err)?;
        let tls_stream = h2_connector
            .connect(server_name, tcp)
            .await
            .map_err(super::support::err)?;
        assert_eq!(
            tls_stream.get_ref().1.alpn_protocol(),
            Some(b"h2".as_slice())
        );

        let (mut sender, conn) = hyper::client::conn::http2::handshake(
            hyper_util::rt::TokioExecutor::new(),
            hyper_util::rt::TokioIo::new(tls_stream),
        )
        .await
        .map_err(super::support::err)?;
        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });

        let bin_req = http::Request::builder()
            .method("GET")
            .uri("https://localhost/artifact.bin")
            .body(http_body_util::Empty::<bytes::Bytes>::new())
            .map_err(super::support::err)?;
        let bin_resp = sender
            .send_request(bin_req)
            .await
            .map_err(super::support::err)?;
        assert_eq!(bin_resp.status(), http::StatusCode::OK);
        assert_eq!(
            bin_resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/octet-stream")
        );
        assert_eq!(
            bin_resp
                .headers()
                .get("content-disposition")
                .and_then(|v| v.to_str().ok()),
            Some("attachment; filename=\"artifact.bin\"")
        );
        assert_eq!(
            bin_resp
                .headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("private, max-age=120")
        );
        assert_eq!(
            bin_resp
                .headers()
                .get("x-frame-options")
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        let received_bytes = bin_resp
            .into_body()
            .collect()
            .await
            .map_err(super::support::err)?
            .to_bytes();
        assert_eq!(
            received_bytes.as_ref(),
            binary_bytes.as_slice(),
            "binary bytes must traverse AsyncWeb TLS 1.3 HTTP/2 without UTF-8 corruption"
        );

        // Positive 2: HTTP/1.1 SSE over TLS 1.3 receives streaming frames + security headers.
        let h1_connector = tokio_rustls::TlsConnector::from(client_tls_config(&[b"http/1.1"])?);
        let sse_tcp = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(super::support::err)?;
        let server_name =
            rustls::pki_types::ServerName::try_from("localhost").map_err(super::support::err)?;
        let mut sse_tls = h1_connector
            .connect(server_name, sse_tcp)
            .await
            .map_err(super::support::err)?;
        sse_tls
            .write_all(b"GET /sse HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .map_err(super::support::err)?;
        sse_tls.flush().await.map_err(super::support::err)?;
        let mut sse_raw = Vec::new();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            sse_tls.read_to_end(&mut sse_raw),
        )
        .await
        .map_err(|_| String::from("sse read timeout"))?
        .map_err(super::support::err)?;
        let sse_text = String::from_utf8_lossy(&sse_raw);
        assert!(
            sse_text.contains("event: ready"),
            "missing ready: {sse_text}"
        );
        assert!(
            sse_text.contains("strict-transport-security: max-age=31536000"),
            "missing HSTS on SSE: {sse_text}"
        );

        // Confirm slowloris TLS socket was dropped by server's header_read_timeout.
        let mut probe = [0_u8; 8];
        let slow_closed =
            tokio::time::timeout(std::time::Duration::from_secs(2), slow_tcp.read(&mut probe))
                .await
                .map_err(|_| String::from("slowloris TLS socket was not closed on timeout"))?;
        assert!(
            matches!(slow_closed, Ok(0) | Err(_)),
            "expected slowloris TLS handshake to close, got {slow_closed:?}"
        );

        drop(sender);
        conn_task.abort();
        assert!(handle.shutdown().await.is_ok());
        Ok(())
    })
}
