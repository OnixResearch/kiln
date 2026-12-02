use std::io::Read as _;
use std::io::Write as _;

const MAX_MOCK_REQUEST_BYTES: usize = 64 * 1_024;

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos.saturating_add(4))
}

fn parse_content_length(header_str: &str) -> usize {
    let mut content_length: usize = 0;
    for line in header_str.split("\r\n").skip(1) {
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = val.trim().parse::<usize>().unwrap_or(0);
        }
    }
    content_length
}

fn parse_request_parts(
    raw: &[u8],
    end: usize,
    content_length: usize,
) -> Result<crate::mockch::RecordedRequest, String> {
    let header_bytes = raw
        .get(..end)
        .ok_or_else(|| "mock CH header bounds error".to_owned())?;
    let header_str = std::str::from_utf8(header_bytes)
        .map_err(|_| "mock CH request headers not UTF-8".to_owned())?;
    let request_line = header_str
        .split("\r\n")
        .next()
        .ok_or_else(|| "mock CH missing request line".to_owned())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "mock CH missing HTTP method".to_owned())?
        .to_owned();
    let path = parts
        .next()
        .ok_or_else(|| "mock CH missing HTTP path".to_owned())?
        .to_owned();
    let body_full = raw.get(end..).unwrap_or(&[]);
    let body = body_full
        .get(..content_length.min(body_full.len()))
        .unwrap_or(&[])
        .to_vec();
    Ok(crate::mockch::RecordedRequest { method, path, body })
}

pub fn read_mock_request(
    stream: &mut std::os::unix::net::UnixStream,
) -> Result<Option<crate::mockch::RecordedRequest>, String> {
    let mut raw = Vec::with_capacity(4_096);
    let mut chunk = [0_u8; 4_096];
    let mut header_end: Option<usize> = None;
    let mut content_length: usize = 0;

    loop {
        if let Some(end) = header_end
            && raw.len() >= end.saturating_add(content_length)
        {
            break;
        }
        let read_count = stream
            .read(&mut chunk)
            .map_err(|error| format!("mock CH read error: {error}"))?;
        if read_count == 0 {
            break;
        }
        let received = chunk
            .get(..read_count)
            .ok_or_else(|| "mock CH read slice bounds error".to_owned())?;
        raw.extend_from_slice(received);
        if raw.len() > MAX_MOCK_REQUEST_BYTES {
            stream
                .write_all(
                    b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .map_err(|error| format!("mock CH 413 reply failed: {error}"))?;
            return Ok(None);
        }
        if header_end.is_none()
            && let Some(end) = find_header_end(&raw)
        {
            let header_bytes = raw
                .get(..end)
                .ok_or_else(|| "mock CH header slice bounds error".to_owned())?;
            let header_str = std::str::from_utf8(header_bytes)
                .map_err(|_| "mock CH request headers not UTF-8".to_owned())?;
            content_length = parse_content_length(header_str);
            header_end = Some(end);
        }
    }

    let end = header_end.ok_or_else(|| "mock CH incomplete headers".to_owned())?;
    parse_request_parts(&raw, end, content_length).map(Some)
}

fn handle_snapshot_request(body: &[u8]) -> Result<Vec<u8>, String> {
    let parsed: serde_json::Value = serde_json::from_slice(body)
        .map_err(|error| format!("mock CH vm.snapshot invalid json: {error}"))?;
    let url = parsed
        .get("destination_url")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "mock CH vm.snapshot missing destination_url".to_owned())?;
    let dir_str = url
        .strip_prefix("file://")
        .ok_or_else(|| format!("mock CH destination_url missing file:// prefix: {url}"))?;
    let snap_dir = std::path::Path::new(dir_str);
    std::fs::create_dir_all(snap_dir)
        .map_err(|error| format!("mock CH mkdir snapshot dir: {error}"))?;
    std::fs::write(
        snap_dir.join("config.json"),
        br#"{"cpus":{"boot_vcpus":2},"memory":{"size":1073741824}}"#,
    )
    .map_err(|error| format!("mock CH write config.json: {error}"))?;
    std::fs::write(
        snap_dir.join("state.json"),
        br#"{"vm_state":"Paused","version":"v54.0"}"#,
    )
    .map_err(|error| format!("mock CH write state.json: {error}"))?;
    let mem_bytes: Vec<u8> = (0..4_096_u32)
        .map(|index| u8::try_from(index % 251))
        .collect::<Result<Vec<u8>, _>>()
        .map_err(|error| format!("mock CH memory byte overflow: {error}"))?;
    std::fs::write(snap_dir.join("memory-ranges"), &mem_bytes)
        .map_err(|error| format!("mock CH write memory-ranges: {error}"))?;
    Ok(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec())
}

fn handle_restore_request(
    body: &[u8],
    restore_mode: crate::mockch::RestoreMode,
) -> Result<Vec<u8>, String> {
    if restore_mode == crate::mockch::RestoreMode::FailWith500 {
        return Ok(
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 14\r\nConnection: close\r\n\r\nrestore failed"
                .to_vec(),
        );
    }
    let parsed: serde_json::Value = serde_json::from_slice(body)
        .map_err(|error| format!("mock CH vm.restore invalid json: {error}"))?;
    let url = parsed
        .get("source_url")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "mock CH vm.restore missing source_url".to_owned())?;
    let dir_str = url
        .strip_prefix("file://")
        .ok_or_else(|| format!("mock CH source_url missing file:// prefix: {url}"))?;
    let snap_dir = std::path::Path::new(dir_str);
    if snap_dir.join("config.json").is_file()
        && snap_dir.join("state.json").is_file()
        && snap_dir.join("memory-ranges").is_file()
    {
        Ok(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec())
    } else {
        Ok(
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 17\r\nConnection: close\r\n\r\nmissing snapshots"
                .to_vec(),
        )
    }
}

pub fn dispatch_mock_request(
    request: &crate::mockch::RecordedRequest,
    restore_mode: crate::mockch::RestoreMode,
) -> Result<Vec<u8>, String> {
    match (request.method.as_str(), request.path.as_str()) {
        ("PUT", "/api/v1/vm.pause")
        | ("PUT", "/api/v1/vm.resume")
        | ("PUT", "/api/v1/vm.shutdown") => {
            Ok(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec())
        }
        ("PUT", "/api/v1/vm.snapshot") => handle_snapshot_request(&request.body),
        ("PUT", "/api/v1/vm.restore") => handle_restore_request(&request.body, restore_mode),
        ("GET", "/api/v1/vm.info") => Ok(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"state\":\"Running\"}"
                .to_vec(),
        ),
        _ => Ok(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found"
                .to_vec(),
        ),
    }
}
