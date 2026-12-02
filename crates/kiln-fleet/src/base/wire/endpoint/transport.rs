use std::io::{Read, Write};
use std::net::ToSocketAddrs;

const SCHEME: &str = "http://";
const MAX_RESPONSE_LIMIT: usize = 4 * 1_024 * 1_024;
const TEXT_READ_CHUNK_BYTES: usize = 4_096;

/// One API endpoint, `http://host:port`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiClient {
    authority: String,
    bearer_token: Option<String>,
}

impl ApiClient {
    /// # Errors
    /// Refuses anything but `http://host:port` with an optional trailing `/`.
    pub fn new(server: &str) -> Result<Self, String> {
        let authority = server
            .strip_prefix(SCHEME)
            .ok_or("server must be an http:// URL")?
            .trim_end_matches('/');
        if authority.is_empty()
            || authority.contains('/')
            || authority.contains('@')
            || authority
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b' ')
            || authority
                .rsplit_once(':')
                .is_none_or(|(_, port)| port.parse::<u16>().is_err())
        {
            return Err("server must be http://host:port".to_owned());
        }
        Ok(Self {
            authority: authority.to_owned(),
            bearer_token: None,
        })
    }

    /// Attach or clear an optional Bearer token sent in `Authorization`.
    #[must_use]
    pub fn with_bearer_token(mut self, token: Option<String>) -> Self {
        self.bearer_token = token;
        self
    }

    pub(super) fn build_request_head(
        &self,
        method: &str,
        path: &str,
        should_include_content_headers: bool,
        content_length: usize,
    ) -> Result<String, String> {
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nConnection: close\r\n",
            self.authority
        );
        if let Some(token) = &self.bearer_token {
            if token.trim().is_empty() || token.chars().any(char::is_control) {
                return Err("bearer token must be non-empty without control characters".to_owned());
            }
            head.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        if should_include_content_headers {
            head.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {content_length}\r\n"
            ));
        }
        head.push_str("\r\n");
        Ok(head)
    }

    fn connect_and_send(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
        read_timeout_ms: u64,
    ) -> Result<std::net::TcpStream, String> {
        let payload = match body {
            Some(body) => serde_json::to_vec(body).map_err(|error| error.to_string())?,
            None => Vec::new(),
        };
        let head = self.build_request_head(
            method,
            path,
            body.is_some() || method == "POST",
            payload.len(),
        )?;
        let address = self
            .authority
            .to_socket_addrs()
            .map_err(|error| format!("cannot resolve {}: {error}", self.authority))?
            .next()
            .ok_or_else(|| format!("cannot resolve {}", self.authority))?;
        let mut stream = std::net::TcpStream::connect_timeout(
            &address,
            std::time::Duration::from_millis(super::CONNECT_TIMEOUT_MS),
        )
        .map_err(|error| format!("cannot reach {}: {error}", self.authority))?;
        stream
            .set_read_timeout(Some(std::time::Duration::from_millis(read_timeout_ms)))
            .map_err(|error| error.to_string())?;
        stream
            .set_write_timeout(Some(std::time::Duration::from_millis(
                super::RESPONSE_TIMEOUT_MS,
            )))
            .map_err(|error| error.to_string())?;
        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(&payload))
            .and_then(|()| stream.flush())
            .map_err(|error| format!("cannot send the request: {error}"))?;
        Ok(stream)
    }

    /// Send one request and return the status and JSON body.
    ///
    /// # Errors
    /// Returns a diagnostic for connection failures and malformed responses;
    /// an HTTP error status is a successful exchange.
    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<(u16, serde_json::Value), String> {
        let stream = self.connect_and_send(method, path, body, super::RESPONSE_TIMEOUT_MS)?;
        let mut response = Vec::new();
        stream
            .take(super::MAX_RESPONSE_BYTES.saturating_add(1))
            .read_to_end(&mut response)
            .map_err(|error| format!("cannot read the response: {error}"))?;
        if response.len() > MAX_RESPONSE_LIMIT {
            return Err("response exceeds its bound".to_owned());
        }
        parse_response(&response)
    }

    /// Send one request and return the HTTP status and raw UTF-8 body text.
    ///
    /// # Errors
    /// Returns a diagnostic for connection failures or non-UTF-8 responses.
    pub fn request_text(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
        read_timeout_ms: Option<u64>,
        max_bytes: u64,
    ) -> Result<(u16, String), String> {
        let stream = self.connect_and_send(
            method,
            path,
            body,
            read_timeout_ms.unwrap_or(super::RESPONSE_TIMEOUT_MS),
        )?;
        let bound = max_bytes.min(super::MAX_RESPONSE_BYTES);
        let bound_usize = usize::try_from(bound)
            .map_err(|_| "response bound exceeds host address space".to_owned())?;
        let mut response = Vec::with_capacity(bound_usize.min(TEXT_READ_CHUNK_BYTES));
        let mut limited = stream.take(bound);
        let mut chunk = [0_u8; TEXT_READ_CHUNK_BYTES];
        let max_reads = bound_usize.saturating_add(TEXT_READ_CHUNK_BYTES);
        for _ in 0..max_reads {
            match limited.read(&mut chunk) {
                Ok(0) => break,
                Ok(read_len) => {
                    if let Some(slice) = chunk.get(..read_len) {
                        response.extend_from_slice(slice);
                    }
                    if response.len() >= bound_usize {
                        break;
                    }
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) && !response.is_empty() =>
                {
                    break;
                }
                Err(error) => return Err(format!("cannot read the response: {error}")),
            }
        }
        parse_text_response(&response)
    }
}

pub(super) fn parse_response(bytes: &[u8]) -> Result<(u16, serde_json::Value), String> {
    let (status, body) = split_http_response(bytes)?;
    let value = if body.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(body).map_err(|_| "response body is not JSON")?
    };
    Ok((status, value))
}

fn parse_text_response(bytes: &[u8]) -> Result<(u16, String), String> {
    let (status, body) = split_http_response(bytes)?;
    let text = String::from_utf8_lossy(body).into_owned();
    Ok((status, text))
}

fn split_http_response(bytes: &[u8]) -> Result<(u16, &[u8]), String> {
    let split = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("response has no header terminator")?;
    let head = std::str::from_utf8(bytes.get(..split).unwrap_or_default())
        .map_err(|_| "response head is not UTF-8")?;
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse::<u16>().ok())
        .ok_or("response has no status")?;
    let body = bytes.get(split.saturating_add(4)..).unwrap_or_default();
    Ok((status, body))
}
