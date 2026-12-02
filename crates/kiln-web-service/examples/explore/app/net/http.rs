//! Loopback HTTP/1.1 request admission, query parsing, and response writing.

use std::io::BufRead;
use std::io::Read;
use std::io::Write;

pub(crate) const MAX_HEADER_BYTES: usize = 16_384;
pub(crate) const MAX_BODY_BYTES: usize = 524_288;
const MAX_HEADER_COUNT: usize = 64;
pub(crate) const REQUEST_DEADLINE: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Debug)]
pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) body: Vec<u8>,
}

// r[impl kiln.web.exploration.scenario.admission]
pub(crate) fn request(
    stream: &std::net::TcpStream,
    authority: &str,
) -> std::result::Result<Request, kiln_web_service::engine::ApiResponse> {
    stream
        .set_read_timeout(Some(REQUEST_DEADLINE))
        .map_err(|_| crate::app::error(400, "Request deadline unavailable"))?;
    decode_request(std::io::BufReader::new(stream), authority)
}

fn read_header_bytes<R: BufRead>(
    reader: &mut R,
) -> std::result::Result<Vec<u8>, kiln_web_service::engine::ApiResponse> {
    let mut header = Vec::new();
    while header.len() <= MAX_HEADER_BYTES {
        let start = header.len();
        let remaining = u64::try_from(MAX_HEADER_BYTES.saturating_add(1).saturating_sub(start))
            .map_err(|_| crate::app::error(400, "Request header bound overflow"))?;
        reader
            .by_ref()
            .take(remaining)
            .read_until(b'\n', &mut header)
            .map_err(|_| crate::app::error(400, "Request header unavailable"))?;
        let line = header
            .get(start..)
            .ok_or_else(|| crate::app::error(400, "Invalid header boundary"))?;
        if header.len() > MAX_HEADER_BYTES || line.is_empty() || !line.ends_with(b"\r\n") {
            return Err(crate::app::error(
                400,
                "Request header is malformed or exceeds its bound",
            ));
        }
        if line == b"\r\n" {
            return Ok(header);
        }
    }
    Err(crate::app::error(
        400,
        "Request header is malformed or exceeds its bound",
    ))
}

fn parse_request_line(
    first_line: &str,
) -> std::result::Result<(&str, &str), kiln_web_service::engine::ApiResponse> {
    let mut parts = first_line.split(' ');
    let (Some(method), Some(target), Some(protocol), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(crate::app::error(
            400,
            "Only bounded GET and POST requests are supported",
        ));
    };
    if !matches!(method, "GET" | "POST")
        || protocol != "HTTP/1.1"
        || !target.starts_with('/')
        || target.starts_with("//")
        || target.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err(crate::app::error(
            400,
            "Only bounded GET and POST requests are supported",
        ));
    }
    Ok((method, target))
}

fn parse_headers<'a>(
    lines: impl Iterator<Item = &'a str>,
) -> std::result::Result<
    std::collections::BTreeMap<String, &'a str>,
    kiln_web_service::engine::ApiResponse,
> {
    let mut headers = std::collections::BTreeMap::new();
    for line in lines.filter(|line| !line.is_empty()) {
        if headers.len() >= MAX_HEADER_COUNT {
            return Err(crate::app::error(
                400,
                "Request header is malformed or exceeds its bound",
            ));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| crate::app::error(400, "Malformed header"))?;
        let name = name.to_ascii_lowercase();
        let is_valid_name = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        if !is_valid_name || headers.insert(name, value.trim()).is_some() {
            return Err(crate::app::error(
                400,
                "Duplicate or malformed headers are not admitted",
            ));
        }
    }
    Ok(headers)
}

fn validate_admission(
    method: &str,
    authority: &str,
    headers: &std::collections::BTreeMap<String, &str>,
) -> std::result::Result<usize, kiln_web_service::engine::ApiResponse> {
    let origin = format!("http://{authority}");
    if headers.get("host").copied() != Some(authority)
        || headers.get("origin").is_some_and(|value| *value != origin)
        || headers
            .get("sec-fetch-site")
            .is_some_and(|value| *value == "cross-site")
    {
        return Err(crate::app::error(
            403,
            "This example accepts only its exact loopback Host and Origin",
        ));
    }
    if headers.contains_key("transfer-encoding") {
        return Err(crate::app::error(400, "Transfer encoding is not supported"));
    }
    let length = match headers.get("content-length") {
        Some(value) if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
            value
                .parse::<usize>()
                .map_err(|_| crate::app::error(413, "Request body exceeds its bound"))?
        }
        Some(_) => return Err(crate::app::error(400, "Malformed Content-Length")),
        None => 0,
    };
    if length > MAX_BODY_BYTES {
        return Err(crate::app::error(413, "Request body exceeds its bound"));
    }
    if method == "POST"
        && (headers.get("origin").copied() != Some(origin.as_str())
            || headers.get("content-type").is_none_or(|value| {
                !matches!(
                    *value,
                    "application/json" | "application/json; charset=utf-8"
                )
            }))
    {
        return Err(crate::app::error(
            403,
            "Local writes require this exact Origin and JSON content",
        ));
    }
    if method == "GET" && length != 0 {
        return Err(crate::app::error(400, "GET bodies are not supported"));
    }
    Ok(length)
}

pub(crate) fn decode_request<R: BufRead>(
    mut reader: R,
    authority: &str,
) -> std::result::Result<Request, kiln_web_service::engine::ApiResponse> {
    let header = read_header_bytes(&mut reader)?;
    let text = std::str::from_utf8(&header)
        .map_err(|_| crate::app::error(400, "Request header must be text"))?;
    let mut lines = text.split("\r\n");
    let (method, target) = parse_request_line(lines.next().unwrap_or(""))?;
    let headers = parse_headers(lines)?;
    let length = validate_admission(method, authority, &headers)?;
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .map_err(|_| crate::app::error(400, "Request body is incomplete"))?;
    Ok(Request {
        method: method.into(),
        target: target.into(),
        body,
    })
}

pub(crate) fn respond(
    stream: &mut std::net::TcpStream,
    response: kiln_web_service::engine::ApiResponse,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(REQUEST_DEADLINE))?;
    write!(
        stream,
        "HTTP/1.1 {} Example\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'\r\n",
        response.status,
        response.content_type,
        response.body.len()
    )?;
    if let Some(name) = response.download_name {
        write!(
            stream,
            "Content-Disposition: attachment; filename=\"{}\"\r\n",
            name.replace(['\r', '\n', '"', '\\'], "_")
        )?;
    }
    for (name, value) in response.headers {
        if !name.contains(['\r', '\n']) && !value.contains(['\r', '\n']) {
            write!(stream, "{name}: {value}\r\n")?;
        }
    }
    stream.write_all(b"\r\n")?;
    stream.write_all(&response.body)
}
