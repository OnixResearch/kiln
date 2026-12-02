//! HTTP/1.1 framing, header parsing, and body extraction for Cloud Hypervisor IPC.

#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
pub(super) struct ParsedResponseHeader {
    pub(super) header_end: usize,
    pub(super) status: u16,
    pub(super) content_length: Option<usize>,
}

#[cfg(unix)]
fn find_http_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos.saturating_add(4))
}

#[cfg(unix)]
fn parse_http_headers(header_bytes: &[u8]) -> Result<(u16, Option<usize>), String> {
    let header_text = std::str::from_utf8(header_bytes)
        .map_err(|_| "Cloud Hypervisor HTTP response headers are not valid UTF-8".to_owned())?;
    let mut lines = header_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "Cloud Hypervisor HTTP response missing status line".to_owned())?;
    let mut parts = status_line.split_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| "Cloud Hypervisor HTTP response missing protocol version".to_owned())?;
    if !version.starts_with("HTTP/1.") {
        return Err(format!(
            "Cloud Hypervisor HTTP response has unsupported version '{version}'"
        ));
    }
    let status_str = parts
        .next()
        .ok_or_else(|| "Cloud Hypervisor HTTP response missing status code".to_owned())?;
    let status = status_str
        .parse::<u16>()
        .map_err(|_| format!("Cloud Hypervisor HTTP response invalid status '{status_str}'"))?;

    let mut content_length: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            let parsed = value.trim().parse::<usize>().map_err(|_| {
                format!(
                    "Cloud Hypervisor HTTP response invalid Content-Length '{}'",
                    value.trim()
                )
            })?;
            if let Some(prev) = content_length
                && prev != parsed
            {
                return Err(
                    "Cloud Hypervisor HTTP response has conflicting Content-Length headers"
                        .to_owned(),
                );
            }
            content_length = Some(parsed);
        }
    }
    Ok((status, content_length))
}

#[cfg(unix)]
pub(super) fn encode_http_request(req: &super::ipc::UnixHttpRequest<'_>) -> Vec<u8> {
    let mut payload = Vec::new();
    match req.json_body {
        Some(body) => {
            let head = format!(
                "{} {} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                req.method,
                req.target_path,
                body.len()
            );
            payload.extend_from_slice(head.as_bytes());
            payload.extend_from_slice(body);
        }
        None => {
            let head = format!(
                "{} {} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                req.method, req.target_path
            );
            payload.extend_from_slice(head.as_bytes());
        }
    }
    payload
}

#[cfg(unix)]
pub(super) fn try_parse_response_header(
    raw: &[u8],
    max_response_bytes: usize,
) -> Result<Option<ParsedResponseHeader>, super::ipc::UnixHttpError> {
    let Some(header_end) = find_http_header_end(raw) else {
        return Ok(None);
    };
    let header_bytes = raw.get(..header_end).ok_or_else(|| {
        super::ipc::UnixHttpError::AfterSend("response header bounds error".into())
    })?;
    let (status, content_length) =
        parse_http_headers(header_bytes).map_err(super::ipc::UnixHttpError::AfterSend)?;
    if let Some(cl) = content_length
        && header_end.saturating_add(cl) > max_response_bytes
    {
        return Err(super::ipc::UnixHttpError::AfterSend(format!(
            "Cloud Hypervisor Content-Length {cl} exceeds max {max_response_bytes} bytes"
        )));
    }
    Ok(Some(ParsedResponseHeader {
        header_end,
        status,
        content_length,
    }))
}

#[cfg(unix)]
pub(super) fn is_response_complete(raw_len: usize, header: ParsedResponseHeader) -> bool {
    if header.status == 204 || header.status == 304 || (100..200).contains(&header.status) {
        return true;
    }
    header
        .content_length
        .is_some_and(|cl| raw_len >= header.header_end.saturating_add(cl))
}

#[cfg(unix)]
pub(super) fn finalize_http_body(
    raw: &[u8],
    header: ParsedResponseHeader,
    req: &super::ipc::UnixHttpRequest<'_>,
) -> Result<super::ipc::UnixHttpResponse, super::ipc::UnixHttpError> {
    let body_slice = raw.get(header.header_end..).unwrap_or(&[]);
    let body = match header.content_length {
        Some(cl) if body_slice.len() >= cl => body_slice.get(..cl).unwrap_or(&[]).to_vec(),
        Some(cl) => {
            return Err(super::ipc::UnixHttpError::AfterSend(format!(
                "Cloud Hypervisor truncated response body ({} < {cl} bytes) for {} {}",
                body_slice.len(),
                req.method,
                req.target_path
            )));
        }
        None => body_slice.to_vec(),
    };
    Ok(super::ipc::UnixHttpResponse {
        status: header.status,
        body,
    })
}
