use std::io::Read;

const MAX_CHUNKS: usize = 1024;

pub(super) fn read_bounded_response(
    stream: &mut rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>,
    deadlines: super::parta::Deadlines,
) -> Option<(Vec<u8>, usize)> {
    let max_total = super::parta::HEADER_LIMIT
        .saturating_add(crate::harness::CLIENT_BODY_LIMIT)
        .saturating_add(1);
    let mut bytes = Vec::with_capacity(super::parta::READ_CHUNK);
    let mut header_end: Option<usize> = None;
    let mut chunk = [0_u8; super::parta::READ_CHUNK];
    let mut is_eof = false;
    for _ in 0..deadlines.max_reads {
        stream
            .sock
            .set_read_timeout(Some(deadlines.body_idle))
            .ok()?;
        let allowance = header_end.map_or(super::parta::READ_CHUNK, |end| {
            let body_len = bytes.len().saturating_sub(end);
            let remaining = crate::harness::CLIENT_BODY_LIMIT
                .saturating_sub(body_len)
                .saturating_add(1);
            remaining.min(super::parta::READ_CHUNK)
        });
        let target_slice = chunk.get_mut(..allowance)?;
        let count = match stream.read(target_slice) {
            Ok(count) => count,
            // TLS peers may close without close_notify. Framing and declared length
            // are checked below; a missing byte is still a transport failure.
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => 0,
            Err(_) => return None,
        };
        if count == 0 {
            is_eof = true;
            break;
        }
        if bytes.len().saturating_add(count) > max_total {
            return None;
        }
        bytes.extend_from_slice(chunk.get(..count)?);
        if header_end.is_none() {
            header_end = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|index| index.saturating_add(4));
        }
        if header_end.is_none() && bytes.len() > super::parta::HEADER_LIMIT {
            return None;
        }
        if let Some(end) = header_end
            && (end > super::parta::HEADER_LIMIT
                || bytes.len().saturating_sub(end) > crate::harness::CLIENT_BODY_LIMIT)
        {
            return None;
        }
    }
    if !is_eof {
        return None;
    }
    Some((bytes, header_end?))
}

pub(super) fn parse_headers(header_bytes: &[u8]) -> Option<(u16, Option<usize>, bool)> {
    let headers = std::str::from_utf8(header_bytes).ok()?;
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|text| text.parse::<u16>().ok())?;
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    for line in headers.lines().skip(1) {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length") {
            let parsed = value.trim().parse::<usize>().ok()?;
            if content_length.replace(parsed).is_some() {
                return None;
            }
        }
        if name.eq_ignore_ascii_case("transfer-encoding")
            && value.trim().eq_ignore_ascii_case("chunked")
        {
            is_chunked = true;
        }
    }
    Some((status, content_length, is_chunked))
}

pub(super) fn decode_chunked(raw: &[u8]) -> Option<Vec<u8>> {
    let mut remaining = raw;
    let mut body = Vec::new();
    for _ in 0..MAX_CHUNKS {
        let end = remaining.windows(2).position(|part| part == b"\r\n")?;
        let size =
            usize::from_str_radix(std::str::from_utf8(remaining.get(..end)?).ok()?, 16).ok()?;
        remaining = remaining.get(end.saturating_add(2)..)?;
        if size == 0 {
            return (remaining == b"\r\n").then_some(body);
        }
        if size > crate::harness::CLIENT_BODY_LIMIT.saturating_sub(body.len()) {
            return None;
        }
        body.extend_from_slice(remaining.get(..size)?);
        let trailer_end = size.saturating_add(2);
        if remaining.get(size..trailer_end)? != b"\r\n" {
            return None;
        }
        remaining = remaining.get(trailer_end..)?;
    }
    None
}
