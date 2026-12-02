//! Loopback HTTP GraphQL server for CLI integration tests.

use std::io::{Read as _, Write as _};

pub(crate) fn spawn_graphql_server(
    responses: Vec<(&'static str, String)>,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let addr = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let handle = std::thread::spawn(move || {
        let mut requests = Vec::with_capacity(responses.len());
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().unwrap_or_else(|_| unreachable!());
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap_or_else(|_| unreachable!());
            requests.push(read_http_request(&mut stream));
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(resp.as_bytes())
                .unwrap_or_else(|_| unreachable!());
        }
        requests
    });
    (format!("http://{addr}/graphql"), handle)
}

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    let mut header_end = None;
    let mut content_length = 0usize;
    for _ in 0..1024_u32 {
        let read = stream.read(&mut buf).unwrap_or(0);
        if read == 0 {
            break;
        }
        raw.extend_from_slice(buf.get(..read).unwrap_or(&[]));
        if header_end.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let headers = String::from_utf8_lossy(raw.get(..pos).unwrap_or(&[]));
            for line in headers.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && raw.len() >= end + content_length
        {
            break;
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}
