use tokio::io::AsyncReadExt as _;
use tokio::io::AsyncWriteExt as _;

const MAX_RESPONSE_BYTES: usize = 256 * 1_024;

pub async fn read_to_eof(stream: &mut tokio::net::TcpStream) -> Result<String, String> {
    let mut buf = Vec::with_capacity(4_096);
    let mut chunk = [0_u8; 2_048];
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(3), stream.read(&mut chunk)).await
        {
            Ok(Ok(0)) => break,
            Ok(Ok(read)) => {
                if buf.len().saturating_add(read) > MAX_RESPONSE_BYTES {
                    return Err("HTTP response exceeded test buffer limit".to_owned());
                }
                if let Some(slice) = chunk.get(..read) {
                    buf.extend_from_slice(slice);
                }
            }
            Ok(Err(error)) => {
                if buf.is_empty() {
                    return Err(format!("read failed: {error}"));
                }
                break;
            }
            Err(_) => return Err("timed out reading HTTP response".to_owned()),
        }
    }
    String::from_utf8(buf).map_err(|error| format!("response was not UTF-8: {error}"))
}

pub struct BufferedStream {
    stream: tokio::net::TcpStream,
    buffer: String,
}

impl BufferedStream {
    pub async fn connect_and_send(
        addr: std::net::SocketAddr,
        request_bytes: &[u8],
    ) -> crate::fixture::TestResult<Self> {
        let mut stream = tokio::net::TcpStream::connect(addr).await?;
        stream.write_all(request_bytes).await?;
        stream.flush().await?;
        Ok(Self {
            stream,
            buffer: String::with_capacity(2_048),
        })
    }

    pub async fn read_until_contains(
        &mut self,
        needle: &str,
        timeout: std::time::Duration,
    ) -> Result<(), String> {
        let mut chunk = [0_u8; 2_048];
        let outcome = tokio::time::timeout(timeout, async {
            while !self.buffer.contains(needle) {
                let read = self
                    .stream
                    .read(&mut chunk)
                    .await
                    .map_err(|error| format!("stream read error: {error}"))?;
                if read == 0 {
                    return Err(format!(
                        "stream closed before observing {needle:?}; received: {:?}",
                        self.buffer
                    ));
                }
                if self.buffer.len().saturating_add(read) > MAX_RESPONSE_BYTES {
                    return Err("stream buffer exceeded test limit".to_owned());
                }
                let slice = chunk
                    .get(..read)
                    .ok_or_else(|| "short chunk slice".to_owned())?;
                self.buffer.push_str(&String::from_utf8_lossy(slice));
            }
            Ok(())
        })
        .await;
        match outcome {
            Ok(inner) => inner,
            Err(_) => Err(format!(
                "timed out waiting for {needle:?}; received: {:?}",
                self.buffer
            )),
        }
    }

    pub fn text(&self) -> &str {
        &self.buffer
    }
}

pub async fn http1_json_request(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    body: Option<&serde_json::Value>,
) -> Result<(u16, serde_json::Value), String> {
    let payload = body
        .map(std::string::ToString::to_string)
        .unwrap_or_default();
    let wire = if body.is_some() {
        format!(
            "{method} {target} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        )
    } else {
        format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
    };

    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(|error| format!("connect failed: {error}"))?;
    stream
        .write_all(wire.as_bytes())
        .await
        .map_err(|error| format!("write failed: {error}"))?;
    stream
        .flush()
        .await
        .map_err(|error| format!("flush failed: {error}"))?;

    let raw = read_to_eof(&mut stream).await?;
    let (head, body_text) = raw
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("malformed HTTP response without header delimiter: {raw:?}"))?;
    let status_line = head
        .lines()
        .next()
        .ok_or_else(|| "missing HTTP status line".to_owned())?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("missing status code in {status_line:?}"))?
        .parse::<u16>()
        .map_err(|error| format!("invalid status code in {status_line:?}: {error}"))?;
    let json_body: serde_json::Value = serde_json::from_str(body_text)
        .map_err(|error| format!("invalid JSON body {body_text:?}: {error}"))?;
    Ok((status, json_body))
}
