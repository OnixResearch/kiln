//! Live TCP listener SSE concurrency test.

use std::io::BufRead;
use std::io::Read;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;

const MAX_SSE_HEAD_BYTES: usize = 65_536;

fn read_sse_head(
    reader: &mut std::io::BufReader<std::net::TcpStream>,
) -> crate::app::Result<String> {
    let mut sse_head = String::new();
    for _ in 0..48 {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || sse_head.len().saturating_add(line.len()) > MAX_SSE_HEAD_BYTES {
            break;
        }
        sse_head.push_str(&line);
        if sse_head.contains("event: repositories\n") && sse_head.ends_with("\n\n") {
            break;
        }
    }
    Ok(sse_head)
}

#[test]
fn live_sse_stream_stays_open_without_blocking_concurrent_requests() -> crate::app::Result {
    let listener = std::net::TcpListener::bind(std::net::SocketAddrV4::new(
        std::net::Ipv4Addr::LOCALHOST,
        0,
    ))?;
    let port = listener.local_addr()?.port();
    let authority = format!("127.0.0.1:{port}");
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let mut ws = crate::app::runtime::Workspace::seed(root.path(), port)?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server_stop = std::sync::Arc::clone(&stop);
    let server_authority = authority.clone();
    let server_handle = std::thread::spawn(move || {
        if let Err(cause) =
            crate::app::net::sse::serve_listener(listener, &server_authority, &mut ws, &server_stop)
        {
            eprintln!("SSE test server stopped: {cause}");
        }
    });

    let mut sse = std::net::TcpStream::connect(&authority)?;
    sse.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    write!(sse, "GET /api/events HTTP/1.1\r\nHost: {authority}\r\n\r\n")?;
    sse.flush()?;

    let mut reader = std::io::BufReader::new(sse);
    let sse_head = read_sse_head(&mut reader)?;
    assert!(sse_head.starts_with("HTTP/1.1 200 Example\r\n"));
    assert!(sse_head.contains("Content-Type: text/event-stream\r\n"));
    assert!(sse_head.contains("event: ready\n"));
    assert!(sse_head.contains("event: ci\n"));
    assert!(sse_head.contains("event: fleet\n"));
    assert!(sse_head.contains("event: repositories\n"));

    let mut api_sock = std::net::TcpStream::connect(&authority)?;
    api_sock.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    write!(
        api_sock,
        "GET /api/implementation/attention HTTP/1.1\r\nHost: {authority}\r\n\r\n"
    )?;
    api_sock.flush()?;
    let mut api_resp = String::new();
    api_sock.read_to_string(&mut api_resp)?;
    assert!(api_resp.starts_with("HTTP/1.1 200 Example\r\n"));
    assert!(api_resp.contains(crate::data::ATTENTION_SCHEMA));

    drop(reader);
    stop.store(true, std::sync::atomic::Ordering::Release);
    server_handle
        .join()
        .map_err(|_| "SSE server thread panicked")?;
    Ok(())
}
