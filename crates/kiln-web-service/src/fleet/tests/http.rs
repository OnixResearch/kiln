use std::io::BufRead as _;
use std::io::Read as _;
use std::io::Write as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn read_headers(
    reader: &mut std::io::BufReader<std::net::TcpStream>,
) -> std::io::Result<(String, usize)> {
    let mut request = String::new();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        request.push_str(&line);
    }
    Ok((request, length))
}

#[test]
fn forwards_one_request_and_bounds_the_response() -> TestResult {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let server = std::thread::spawn(move || -> std::io::Result<(String, Vec<u8>)> {
        let (stream, _) = listener.accept()?;
        let mut reader = std::io::BufReader::new(stream.try_clone()?);
        let (request, length) = read_headers(&mut reader)?;
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let response = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"attempts\":[]}";
        stream.try_clone()?.write_all(response)?;
        Ok((request, body))
    });
    let client = super::super::Client::new(&super::profile(address))?;
    let reply = client
        .call("POST", "/v1/claims", Some(br#"{"scope":"repo"}"#))
        .map_err(|()| "reply failed")?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.content_type, super::super::JSON_CONTENT_TYPE);
    assert_eq!(reply.body, br#"{"attempts":[]}"#);
    let (request, body) = server.join().map_err(|_| "server panicked")??;
    assert!(request.starts_with("POST /v1/claims HTTP/1.1\r\n"));
    assert_eq!(body, br#"{"scope":"repo"}"#);
    Ok(())
}

#[test]
// r[verify kiln.fleet.unified_console_surface.scenario.proxy]
fn preserves_prometheus_and_json_content_types_for_metrics_and_version() -> TestResult {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        for _ in 0..3 {
            let (stream, _) = listener.accept()?;
            let mut reader = std::io::BufReader::new(stream.try_clone()?);
            let (request_line, _) = read_headers(&mut reader)?;
            let path = request_line.split_whitespace().nth(1).unwrap_or("/");
            let (status, content_type, body) = match path {
                "/v1/metrics" => (
                    "200 OK",
                    "text/plain; version=0.0.4; charset=utf-8",
                    "# TYPE kiln_fleet_claims gauge\nkiln_fleet_claims 2\n",
                ),
                "/v1/version" => (
                    "200 OK",
                    "application/json",
                    r#"{"machine":"m","version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#,
                ),
                _ => ("404 Not Found", "application/json", r#"{"error":"nope"}"#),
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.try_clone()?.write_all(response.as_bytes())?;
        }
        Ok(())
    });
    let client = super::super::Client::new(&super::profile(address))?;
    let metrics = client
        .call("GET", "/v1/metrics", None)
        .map_err(|()| "metrics")?;
    assert_eq!(metrics.status, 200);
    assert_eq!(metrics.content_type, super::super::PROMETHEUS_CONTENT_TYPE);
    assert!(String::from_utf8_lossy(&metrics.body).contains("kiln_fleet_claims 2"));
    let version = client
        .call("GET", "/v1/version", None)
        .map_err(|()| "version")?;
    assert_eq!(version.status, 200);
    assert_eq!(version.content_type, super::super::JSON_CONTENT_TYPE);
    assert!(String::from_utf8_lossy(&version.body).contains("aaaaaaaaaaaaaaaa"));
    let missing = client
        .call("GET", "/v1/unknown", None)
        .map_err(|()| "missing")?;
    assert_eq!(missing.status, 404);
    assert_eq!(missing.content_type, super::super::JSON_CONTENT_TYPE);
    server.join().map_err(|_| "server panicked")??;
    Ok(())
}

#[test]
fn rejects_an_oversized_response() -> TestResult {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut stream, _) = listener.accept()?;
        let body_len = super::super::MIN_FLEET_RESPONSE_BYTES + 10_000;
        let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {body_len}\r\n\r\n");
        if stream.write_all(header.as_bytes()).is_ok()
            && stream.write_all(&vec![b'x'; body_len]).is_err()
        {
            return Ok(());
        }
        Ok(())
    });
    let client = super::super::Client::new(&super::profile(address))?;
    assert!(client.call("GET", "/v1/claims", None).is_err());
    server.join().map_err(|_| "server panicked")??;
    Ok(())
}

fn event_server(
    expected: usize,
    is_snapshot_supported: bool,
) -> std::io::Result<(
    std::net::SocketAddr,
    std::thread::JoinHandle<std::io::Result<()>>,
)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        for _ in 0..expected {
            let (stream, _) = listener.accept()?;
            let mut reader = std::io::BufReader::new(stream.try_clone()?);
            let (request, _) = read_headers(&mut reader)?;
            let path = request.split_whitespace().nth(1).unwrap_or("/");
            let (status, body) = match path {
                "/v1/snapshot" if is_snapshot_supported => (
                    "200 OK",
                    r#"{"version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","health":{"machine":"m","version":"0","api":"v1"},"claims":{"claims":[]},"work":{"ready_unclaimed":0,"ranked":[],"blocked":[]},"attempts":{"attempts":[]},"decisions":{"decisions":[]}}"#,
                ),
                "/v1/snapshot" => ("404 Not Found", r#"{"error":"not_found"}"#),
                "/v1/version" => (
                    "200 OK",
                    r#"{"version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#,
                ),
                "/v1/health" => ("200 OK", r#"{"machine":"m","version":"0","api":"v1"}"#),
                "/v1/claims" => ("200 OK", r#"{"claims":[]}"#),
                "/v1/work" => (
                    "200 OK",
                    r#"{"ready_unclaimed":0,"ranked":[],"blocked":[]}"#,
                ),
                "/v1/attempts" => ("200 OK", r#"{"attempts":[]}"#),
                "/v1/decisions" => ("200 OK", r#"{"decisions":[]}"#),
                _ => ("200 OK", r#"{}"#),
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.try_clone()?.write_all(response.as_bytes())?;
        }
        Ok(())
    });
    Ok((address, server))
}

#[test]
fn events_wait_for_a_change_then_return_one_consistent_snapshot() -> TestResult {
    let (address, server) = event_server(1, true)?;
    let client = super::super::Client::new(&super::profile(address))?;
    assert!(matches!(
        client.events_with_wait(Some("a".repeat(64)), 0),
        Ok(super::super::EventFrame::Heartbeat)
    ));
    server.join().map_err(|_| "server panicked")??;

    for (expected, is_supported) in [(1, true), (7, false)] {
        let (address, server) = event_server(expected, is_supported)?;
        let client = super::super::Client::new(&super::profile(address))?;
        let super::super::EventFrame::Snapshot { version, data } = client
            .events_with_wait(None, 0)
            .map_err(|()| "snapshot failed")?
        else {
            return Err("expected snapshot frame".into());
        };
        assert_eq!(version, "a".repeat(64));
        let value: serde_json::Value = serde_json::from_slice(&data)?;
        assert_eq!(
            value.pointer("/version"),
            Some(&serde_json::json!("a".repeat(64)))
        );
        assert_eq!(
            value.pointer("/claims/claims"),
            Some(&serde_json::json!([]))
        );
        assert_eq!(
            value.pointer("/work/ready_unclaimed"),
            Some(&serde_json::json!(0))
        );
        server.join().map_err(|_| "server panicked")??;
    }
    Ok(())
}

#[test]
fn profile_admission_is_loopback_only() -> TestResult {
    let mut profile = super::profile("127.0.0.1:8095".parse()?);
    assert!(profile.admit().is_ok());
    profile.address = "10.0.0.1:8095".into();
    assert!(profile.admit().is_err());
    profile.address = "127.0.0.1:8095".into();
    profile.timeout_ms = 100;
    assert!(profile.admit().is_err());
    profile.timeout_ms = 2_000;
    profile.max_response_bytes = 65_536;
    assert!(profile.admit().is_err());
    profile.max_response_bytes = 1_048_576;
    profile.schema = "kiln.web-fleet.v2".into();
    assert!(profile.admit().is_err());
    Ok(())
}
