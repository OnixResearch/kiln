//! Bounded HTTP/1.1 transport over local Unix domain sockets.

#[cfg(unix)]
use std::io::{Read, Write};

pub(super) struct UnixHttpRequest<'a> {
    pub(super) socket_path: &'a std::path::Path,
    pub(super) method: &'a str,
    pub(super) target_path: &'a str,
    pub(super) json_body: Option<&'a [u8]>,
    pub(super) timeout: std::time::Duration,
    pub(super) max_response_bytes: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct UnixHttpResponse {
    pub(super) status: u16,
    pub(super) body: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum UnixHttpError {
    /// Failed before transmitting request bytes (e.g. connect error or invalid path).
    BeforeSend(String),
    /// Request bytes were written, but response was timed out, truncated, or malformed.
    AfterSend(String),
}

#[cfg(unix)]
fn open_unix_socket(
    socket_path: &std::path::Path,
    timeout: std::time::Duration,
) -> Result<std::os::unix::net::UnixStream, UnixHttpError> {
    if !socket_path.exists() {
        return Err(UnixHttpError::BeforeSend(format!(
            "Cloud Hypervisor API socket does not exist: {}",
            socket_path.display()
        )));
    }
    let stream = std::os::unix::net::UnixStream::connect(socket_path).map_err(|e| {
        UnixHttpError::BeforeSend(format!(
            "cannot connect to Cloud Hypervisor socket {}: {e}",
            socket_path.display()
        ))
    })?;
    stream.set_read_timeout(Some(timeout)).map_err(|e| {
        UnixHttpError::BeforeSend(format!("cannot configure socket read timeout: {e}"))
    })?;
    stream.set_write_timeout(Some(timeout)).map_err(|e| {
        UnixHttpError::BeforeSend(format!("cannot configure socket write timeout: {e}"))
    })?;
    Ok(stream)
}

#[cfg(unix)]
fn read_http_response(
    stream: &mut std::os::unix::net::UnixStream,
    req: &UnixHttpRequest<'_>,
) -> Result<(Vec<u8>, super::proto::ParsedResponseHeader), UnixHttpError> {
    let mut raw = Vec::with_capacity(req.max_response_bytes.min(4_096));
    let mut chunk = [0u8; 4_096];
    let mut parsed_header: Option<super::proto::ParsedResponseHeader> = None;

    loop {
        if let Some(header) = parsed_header
            && super::proto::is_response_complete(raw.len(), header)
        {
            break;
        }
        let remaining = req
            .max_response_bytes
            .saturating_add(1)
            .saturating_sub(raw.len());
        if remaining == 0 {
            return Err(UnixHttpError::AfterSend(format!(
                "Cloud Hypervisor response for {} {} exceeded {} bytes",
                req.method, req.target_path, req.max_response_bytes
            )));
        }
        let to_read = remaining.min(chunk.len());
        let read_slice = chunk
            .get_mut(..to_read)
            .ok_or_else(|| UnixHttpError::AfterSend("response read slice bounds error".into()))?;
        let n = stream.read(read_slice).map_err(|e| {
            UnixHttpError::AfterSend(format!(
                "failed reading reply for {} {} from {}: {e}",
                req.method,
                req.target_path,
                req.socket_path.display()
            ))
        })?;
        if n == 0 {
            break;
        }
        let received = read_slice
            .get(..n)
            .ok_or_else(|| UnixHttpError::AfterSend("received slice bounds error".into()))?;
        raw.extend_from_slice(received);
        if raw.len() > req.max_response_bytes {
            return Err(UnixHttpError::AfterSend(format!(
                "Cloud Hypervisor response for {} {} exceeded {} bytes",
                req.method, req.target_path, req.max_response_bytes
            )));
        }
        if parsed_header.is_none() {
            parsed_header = super::proto::try_parse_response_header(&raw, req.max_response_bytes)?;
        }
    }

    let header = parsed_header.ok_or_else(|| {
        UnixHttpError::AfterSend(format!(
            "Cloud Hypervisor closed connection before complete HTTP headers for {} {}",
            req.method, req.target_path
        ))
    })?;
    Ok((raw, header))
}

#[cfg(unix)]
pub(super) fn send_unix_http_request(
    req: &UnixHttpRequest<'_>,
) -> Result<UnixHttpResponse, UnixHttpError> {
    let mut stream = open_unix_socket(req.socket_path, req.timeout)?;
    let payload = super::proto::encode_http_request(req);
    stream.write_all(&payload).map_err(|e| {
        UnixHttpError::AfterSend(format!(
            "failed writing {} {} to {}: {e}",
            req.method,
            req.target_path,
            req.socket_path.display()
        ))
    })?;
    stream.flush().map_err(|e| {
        UnixHttpError::AfterSend(format!(
            "failed flushing {} {} to {}: {e}",
            req.method,
            req.target_path,
            req.socket_path.display()
        ))
    })?;
    let (raw, header) = read_http_response(&mut stream, req)?;
    super::proto::finalize_http_body(&raw, header, req)
}

#[cfg(not(unix))]
pub(super) fn send_unix_http_request(
    _req: &UnixHttpRequest<'_>,
) -> Result<UnixHttpResponse, UnixHttpError> {
    Err(UnixHttpError::BeforeSend(
        "Cloud Hypervisor Unix domain sockets are unsupported on this platform".into(),
    ))
}
