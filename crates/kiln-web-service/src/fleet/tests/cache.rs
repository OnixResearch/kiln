use std::io::BufRead as _;
use std::io::Write as _;
use std::sync::Arc;

use super::super::http::head_rv_of_etag;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Serve one scripted raw HTTP response per connection and return the request
/// heads in arrival order.
fn serve_script(
    responses: &'static [&'static str],
) -> std::io::Result<(
    std::net::SocketAddr,
    std::thread::JoinHandle<std::io::Result<Vec<String>>>,
)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let server = std::thread::spawn(move || -> std::io::Result<Vec<String>> {
        let mut seen = Vec::with_capacity(responses.len());
        for response in responses {
            let (stream, _) = listener.accept()?;
            let mut reader = std::io::BufReader::new(stream.try_clone()?);
            let mut request = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line)?;
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                request.push_str(&line);
            }
            seen.push(request.to_ascii_lowercase());
            stream.try_clone()?.write_all(response.as_bytes())?;
        }
        Ok(seen)
    });
    Ok((address, server))
}

#[test]
fn etag_head_rv_is_read_from_strong_weak_and_digest_validators() {
    assert_eq!(head_rv_of_etag("\"rv-42\""), Some(42));
    assert_eq!(head_rv_of_etag("\"rv-42-0123abcd\""), Some(42));
    assert_eq!(head_rv_of_etag("W/\"rv-7-ffff\""), Some(7));
    for unversioned in [
        "",
        "rv-1",
        "\"snap-1\"",
        "\"rv-\"",
        "\"rv-x-1\"",
        "\"rv--1\"",
    ] {
        assert_eq!(head_rv_of_etag(unversioned), None, "{unversioned:?}");
    }
}

#[test]
fn unchanged_head_rv_reuses_the_shared_claims_snapshot_and_a_new_one_replaces_it() -> TestResult {
    let (address, server) = serve_script(&[
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"rv-7-aaaa\"\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"claims\":[]}",
        "HTTP/1.1 304 Not Modified\r\nETag: \"rv-7-aaaa\"\r\nConnection: close\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"rv-8-bbbb\"\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"claims\":[]}",
        "HTTP/1.1 304 Not Modified\r\nETag: \"rv-8-bbbb\"\r\nConnection: close\r\n\r\n",
    ])?;
    let client = super::super::Client::new(&super::profile(address))?;

    let first = client.live_claims_shared().map_err(|()| "first read")?;
    let unchanged = client.live_claims_shared().map_err(|()| "unchanged read")?;
    assert!(
        Arc::ptr_eq(&first, &unchanged),
        "a 304 must reuse the cached snapshot instead of decoding a new one"
    );
    let advanced = client.live_claims_shared().map_err(|()| "advanced read")?;
    assert!(
        !Arc::ptr_eq(&first, &advanced),
        "a new head_rv must replace the cached snapshot"
    );
    let reused = client.live_claims_shared().map_err(|()| "reused read")?;
    assert!(Arc::ptr_eq(&advanced, &reused));

    let seen = server.join().map_err(|_| "server panicked")??;
    let validators: Vec<bool> = seen
        .iter()
        .map(|request| request.contains("if-none-match: \"rv-"))
        .collect();
    assert_eq!(validators, [false, true, true, true]);
    assert!(
        seen.get(1)
            .ok_or("second request")?
            .contains("\"rv-7-aaaa\"")
    );
    assert!(
        seen.get(2)
            .ok_or("third request")?
            .contains("\"rv-7-aaaa\"")
    );
    assert!(
        seen.get(3)
            .ok_or("fourth request")?
            .contains("\"rv-8-bbbb\"")
    );
    Ok(())
}

#[test]
fn claims_without_a_head_rv_validator_are_never_cached() -> TestResult {
    let (address, server) = serve_script(&[
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"claims\":[]}",
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"opaque\"\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"claims\":[]}",
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"claims\":[]}",
    ])?;
    let client = super::super::Client::new(&super::profile(address))?;
    for _ in 0..3 {
        client.live_claims_shared().map_err(|()| "read")?;
    }
    let seen = server.join().map_err(|_| "server panicked")??;
    assert!(
        seen.iter()
            .all(|request| !request.contains("if-none-match")),
        "no validator without a resource version: {seen:?}"
    );
    Ok(())
}
