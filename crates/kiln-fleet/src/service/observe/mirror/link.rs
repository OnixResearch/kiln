//! Bounded Unix-socket JSON-RPC connection framing for Herdr Core.

use std::io::BufRead as _;
use std::io::Write as _;

pub(super) struct Connection {
    reader: std::io::BufReader<std::os::unix::net::UnixStream>,
    bytes: Vec<u8>,
    is_complete: bool,
}

impl Connection {
    #[cfg(test)]
    pub(super) fn from_stream(stream: std::os::unix::net::UnixStream) -> Self {
        Self {
            reader: std::io::BufReader::new(stream),
            bytes: Vec::new(),
            is_complete: false,
        }
    }

    pub(super) fn hello(path: &std::path::Path, version: &str) -> Result<Self, &'static str> {
        let addr = socket2::SockAddr::unix(path).map_err(|_| "invalid Core socket path")?;
        let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)
            .map_err(|_| "Core socket creation failed")?;
        socket
            .connect_timeout(&addr, super::wire::CONNECT_TIMEOUT)
            .map_err(|_| "Core socket connect failed")?;
        let stream = std::os::unix::net::UnixStream::from(std::os::fd::OwnedFd::from(socket));
        stream
            .set_write_timeout(Some(super::wire::RPC_TIMEOUT))
            .map_err(|_| "Core socket timeout setup failed")?;
        let mut connection = Self {
            reader: std::io::BufReader::new(stream),
            bytes: Vec::new(),
            is_complete: false,
        };
        let hello: super::wire::Hello<'_> = connection.call(super::wire::HELLO, 1)?;
        if hello.generation != 1
            || !crate::config::valid_herdr_core_version(&hello.version)
            || !crate::config::valid_herdr_core_version(version)
            || hello.is_framed
        {
            return Err("incompatible Core handshake");
        }
        Ok(connection)
    }

    pub(super) fn call<'a, T: serde::Deserialize<'a>>(
        &'a mut self,
        request: &[u8],
        id: u64,
    ) -> Result<T, &'static str> {
        let deadline_ms =
            crate::runtime::now_monotonic_ms().saturating_add(super::wire::RPC_TIMEOUT_MS);
        self.reader
            .get_mut()
            .write_all(request)
            .map_err(|_| "Core request write failed")?;
        if !self.frame(deadline_ms)? {
            return Err("Core response timeout");
        }
        let reply: super::wire::Reply<T> = self.decode()?;
        if reply.id != id || reply.error.is_some() {
            return Err("invalid Core reply");
        }
        reply.result.ok_or("missing Core result")
    }

    /// Read one newline-delimited frame, including its delimiter in the size
    /// limit. Preserve a partial frame across a coalescing wake-up, but never
    /// let it extend the caller's absolute timeout.
    pub(super) fn frame(&mut self, deadline_ms: u64) -> Result<bool, &'static str> {
        if self.is_complete {
            self.bytes.clear();
            self.is_complete = false;
        }
        loop {
            let remaining_ms = deadline_ms.saturating_sub(crate::runtime::now_monotonic_ms());
            if remaining_ms == 0 {
                return Ok(false);
            }
            if self.reader.buffer().is_empty() {
                self.reader
                    .get_ref()
                    .set_read_timeout(Some(std::time::Duration::from_millis(remaining_ms)))
                    .map_err(|_| "Core socket timeout setup failed")?;
            }
            let data = match self.reader.fill_buf() {
                Ok([]) => return Err("Core socket closed"),
                Ok(data) => data,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(false);
                }
                Err(_) => return Err("Core socket read failed"),
            };
            let piece = data
                .split_inclusive(|&byte| byte == b'\n')
                .next()
                .ok_or("empty Core read")?;
            let count = piece.len();
            if self.bytes.len().saturating_add(count) > super::wire::MAX_FRAME_BYTES {
                return Err("Core frame exceeds size limit");
            }
            let is_complete = piece.ends_with(b"\n");
            self.bytes.extend_from_slice(piece);
            self.reader.consume(count);
            if is_complete {
                self.is_complete = true;
                return Ok(true);
            }
        }
    }

    pub(super) fn decode<'a, T: serde::Deserialize<'a>>(&'a self) -> Result<T, &'static str> {
        serde_json::from_slice(&self.bytes).map_err(|_| "invalid Core JSON frame")
    }
}
