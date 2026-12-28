use std::io::{Read, Write};
use std::net::{SocketAddr, ToSocketAddrs};

const SCHEME: &str = "http://";
const IROH_KEY_FILE_ENV: &str = "KILN_FLEET_IROH_KEY_FILE";
const MAX_RESPONSE_LIMIT: usize = 4 * 1_024 * 1_024;
const TEXT_READ_CHUNK_BYTES: usize = 4_096;

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClientTarget {
    Http {
        authority: String,
    },
    Iroh {
        endpoint_id: kiln_fleet_core::iroh_peer::IrohEndpointId,
        socket_addr: SocketAddr,
    },
}

/// One API endpoint: `http://host:port` or `iroh://<64-hex-endpoint-id>@<ip:port>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiClient {
    target: ClientTarget,
    bearer_token: Option<String>,
    iroh_key_path: Option<std::path::PathBuf>,
}

impl ApiClient {
    /// # Errors
    /// Refuses anything other than `http://host:port` or
    /// `iroh://<64-hex-endpoint-id>@<ip:port>` (with optional trailing `/`).
    pub fn new(server: &str) -> Result<Self, String> {
        if server.starts_with(crate::service::net::IROH_URL_SCHEME) {
            let (endpoint_id, socket_addr) = crate::service::net::parse_iroh_endpoint_url(server)?;
            return Ok(Self {
                target: ClientTarget::Iroh {
                    endpoint_id,
                    socket_addr,
                },
                bearer_token: None,
                iroh_key_path: None,
            });
        }
        let authority = server
            .strip_prefix(SCHEME)
            .ok_or("server must be an http:// or iroh:// URL")?
            .trim_end_matches('/');
        let outbound_policy = kiln_http_shell::outbound::OutboundHttpPolicy {
            allowed_schemes: kiln_http_shell::outbound::AllowedSchemes::HttpAndHttps,
            max_response_bytes: MAX_RESPONSE_LIMIT,
            ..kiln_http_shell::outbound::OutboundHttpPolicy::default()
        };
        kiln_http_shell::outbound::admit_outbound_url(server, &outbound_policy)
            .map_err(|_| "server must be http://host:port".to_owned())?;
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
            target: ClientTarget::Http {
                authority: authority.to_owned(),
            },
            bearer_token: None,
            iroh_key_path: None,
        })
    }

    /// Attach or clear an optional Bearer token sent in `Authorization`.
    #[must_use]
    pub fn with_bearer_token(mut self, token: Option<String>) -> Self {
        self.bearer_token = token;
        self
    }

    /// Attach or clear an explicit Ed25519 Iroh secret key path (overrides
    /// `$KILN_FLEET_IROH_KEY_FILE` when set).
    #[must_use]
    pub fn with_iroh_key_path(mut self, path: Option<std::path::PathBuf>) -> Self {
        self.iroh_key_path = path;
        self
    }

    fn authority_label(&self) -> String {
        match &self.target {
            ClientTarget::Http { authority } => authority.clone(),
            ClientTarget::Iroh {
                endpoint_id,
                socket_addr,
            } => format!("{}@{socket_addr}", endpoint_id.to_hex()),
        }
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
            self.authority_label()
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
        authority: &str,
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
        let address = authority
            .to_socket_addrs()
            .map_err(|error| format!("cannot resolve {authority}: {error}"))?
            .next()
            .ok_or_else(|| format!("cannot resolve {authority}"))?;
        let mut stream = std::net::TcpStream::connect_timeout(
            &address,
            std::time::Duration::from_millis(super::CONNECT_TIMEOUT_MS),
        )
        .map_err(|error| format!("cannot reach {authority}: {error}"))?;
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

    fn request_via_iroh(
        &self,
        endpoint_id: kiln_fleet_core::iroh_peer::IrohEndpointId,
        socket_addr: SocketAddr,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<crate::service::net::IrohHttpResponse, String> {
        let payload = match body {
            Some(body) => serde_json::to_vec(body).map_err(|error| error.to_string())?,
            None => Vec::new(),
        };
        let mut owned_headers: Vec<(String, String)> =
            vec![("Accept".to_owned(), "application/json".to_owned())];
        if let Some(token) = &self.bearer_token {
            if token.trim().is_empty() || token.chars().any(char::is_control) {
                return Err("bearer token must be non-empty without control characters".to_owned());
            }
            owned_headers.push(("Authorization".to_owned(), format!("Bearer {token}")));
        }
        if body.is_some() || method == "POST" {
            owned_headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
        }
        let header_refs: Vec<(&str, &str)> = owned_headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        let key_path = self.iroh_key_path.clone().or_else(|| {
            std::env::var(IROH_KEY_FILE_ENV)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(std::path::PathBuf::from)
        });
        let secret_key = crate::service::net::load_or_generate_secret_key(key_path.as_deref())?;
        let target = crate::service::net::endpoint_addr_from_parts(endpoint_id, socket_addr)?;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("cannot start iroh client runtime: {error}"))?;
        rt.block_on(async move {
            let client =
                crate::service::net::IrohFleetClient::bind_direct_for(secret_key, socket_addr)
                    .await?;
            let response = client
                .request(target, method, path, &header_refs, &payload)
                .await;
            client.close().await;
            response
        })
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
        match &self.target {
            ClientTarget::Iroh {
                endpoint_id,
                socket_addr,
            } => {
                let resp = self.request_via_iroh(*endpoint_id, *socket_addr, method, path, body)?;
                let value = resp.json()?;
                Ok((resp.status, value))
            }
            ClientTarget::Http { authority } => {
                let stream = self.connect_and_send(
                    authority,
                    method,
                    path,
                    body,
                    super::RESPONSE_TIMEOUT_MS,
                )?;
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
        }
    }

    /// Query the unified autonomous rollout and canary status surface
    /// (`GET /v1/fleet/rollout/status`).
    ///
    /// # Errors
    /// Returns a diagnostic for connection failures or malformed JSON responses.
    pub fn rollout_status(&self) -> Result<(u16, serde_json::Value), String> {
        self.rollout_status_since(None)
    }

    /// Query the unified autonomous rollout and canary status surface with an
    /// optional incremental transition cursor
    /// (`GET /v1/fleet/rollout/status[?since_seq=N]`).
    ///
    /// # Errors
    /// Returns a diagnostic for connection failures or malformed JSON responses.
    pub fn rollout_status_since(
        &self,
        since_seq: Option<u64>,
    ) -> Result<(u16, serde_json::Value), String> {
        let path = match since_seq {
            Some(seq) => format!("/v1/fleet/rollout/status?since_seq={seq}"),
            None => "/v1/fleet/rollout/status".to_owned(),
        };
        self.request("GET", &path, None)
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
        match &self.target {
            ClientTarget::Iroh {
                endpoint_id,
                socket_addr,
            } => {
                let resp = self.request_via_iroh(*endpoint_id, *socket_addr, method, path, body)?;
                Ok((
                    resp.status,
                    String::from_utf8_lossy(&resp.body).into_owned(),
                ))
            }
            ClientTarget::Http { authority } => {
                let stream = self.connect_and_send(
                    authority,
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
