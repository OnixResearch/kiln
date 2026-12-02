use std::io::{BufRead as _, Read as _};

// Headers remain private, are bounded by the framing reader, and are never logged.
pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) body: Vec<u8>,
    pub(crate) headers: std::collections::BTreeMap<String, String>,
}

fn line<R: std::io::BufRead>(reader: &mut R, remaining: &mut usize) -> Result<Vec<u8>, u16> {
    let mut bytes = Vec::new();
    let count = reader
        .take((*remaining as u64).saturating_add(1))
        .read_until(b'\n', &mut bytes)
        .map_err(|_| 400_u16)?;
    if count > *remaining {
        return Err(431);
    }
    *remaining -= count;
    if !bytes.ends_with(b"\r\n") {
        return Err(400);
    }
    bytes.truncate(bytes.len() - 2);
    if !bytes.iter().all(|byte| (b' '..=b'~').contains(byte)) {
        return Err(400);
    }
    Ok(bytes)
}

fn parse_header_field(
    bytes: &[u8],
    request: &mut Request,
    length: &mut Option<usize>,
    max_body: usize,
) -> Result<(), u16> {
    let header_line = std::str::from_utf8(bytes).map_err(|_| 400_u16)?;
    let (name, value) = header_line.split_once(':').ok_or(400_u16)?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
    {
        return Err(400);
    }
    let value = value.trim_matches(' ');
    let name = name.to_ascii_lowercase();
    if request.headers.contains_key(&name) {
        return Err(400);
    }
    match name.as_str() {
        "content-length" if length.is_none() => {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(400);
            }
            let size = value.parse::<usize>().map_err(|_| 413_u16)?;
            if size > max_body {
                return Err(413);
            }
            *length = Some(size);
        }
        "transfer-encoding" | "expect" => return Err(400),
        _ => {}
    }
    request.headers.insert(name, value.to_owned());
    Ok(())
}

pub(crate) fn read_request<R: std::io::BufRead>(
    reader: &mut R,
    max_header: usize,
    max_body: usize,
) -> Result<Request, u16> {
    let mut remaining = max_header;
    let first = line(reader, &mut remaining)?;
    let first = std::str::from_utf8(&first).map_err(|_| 400_u16)?;
    let mut parts = first.split(' ');
    let method = parts.next().ok_or(400_u16)?;
    let target = parts.next().ok_or(400_u16)?;
    if parts.next() != Some("HTTP/1.1")
        || parts.next().is_some()
        || !target.starts_with('/')
        || target.starts_with("//")
        || target.contains('#')
    {
        return Err(400);
    }
    if !matches!(method, "GET" | "HEAD" | "POST") {
        return Err(405);
    }
    let mut request = Request {
        method: method.to_owned(),
        target: target.to_owned(),
        body: Vec::new(),
        headers: std::collections::BTreeMap::new(),
    };
    let mut length = None;
    let mut has_ended = false;
    for _ in 0..crate::server::boot::runtime::MAX_HEADER_FIELDS {
        let bytes = line(reader, &mut remaining)?;
        if bytes.is_empty() {
            has_ended = true;
            break;
        }
        parse_header_field(&bytes, &mut request, &mut length, max_body)?;
    }
    if !has_ended {
        return Err(431);
    }
    if header(&request, "host").is_none_or(str::is_empty) {
        return Err(400);
    }
    if matches!(request.method.as_str(), "GET" | "HEAD") && length.unwrap_or(0) != 0 {
        return Err(400);
    }
    if request.method == "POST" && length.is_none() {
        return Err(411);
    }
    request.body.resize(length.unwrap_or(0), 0);
    reader.read_exact(&mut request.body).map_err(|_| 400_u16)?;
    Ok(request)
}

pub(crate) fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request.headers.get(name).map(String::as_str)
}

pub(crate) fn forbidden_identity(request: &Request) -> bool {
    request.headers.keys().any(|name| {
        (name.starts_with("x-kiln-")
            && !matches!(name.as_str(), "x-kiln-proxy-key" | "x-kiln-principal"))
            || name.starts_with("tailscale-")
            || matches!(
                name.as_str(),
                "x-forwarded-user" | "x-auth-request-user" | "remote-user"
            )
    })
}

pub(crate) fn trigger_id(request: &Request) -> Option<&str> {
    if request.method != "POST" {
        return None;
    }
    request
        .target
        .strip_prefix("/api/triggers/")
        .filter(|id| crate::profile::identifier(id))
}

pub(crate) fn json_content(request: &Request) -> bool {
    matches!(
        header(request, "content-type"),
        Some("application/json" | "application/json; charset=utf-8")
    )
}

pub(crate) fn error_response(status: u16, code: &str) -> crate::engine::ApiResponse {
    crate::engine::ApiResponse {
        status,
        content_type: "application/json",
        body: format!("{{\"code\":\"{code}\",\"message\":\"Request could not be admitted\"}}")
            .into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}

pub(crate) fn write_response<W: std::io::Write>(
    writer: &mut W,
    response: crate::engine::ApiResponse,
) -> std::io::Result<()> {
    write_response_with_body(writer, response, true)
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        303 => "See Other",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Response",
    }
}

pub(crate) fn write_response_with_body<W: std::io::Write>(
    writer: &mut W,
    response: crate::engine::ApiResponse,
    is_body_included: bool,
) -> std::io::Result<()> {
    let reason = status_reason(response.status);
    let has_custom_cache = response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("cache-control"));
    let cache = if has_custom_cache {
        String::new()
    } else {
        "Cache-Control: no-store\r\n".to_string()
    };
    let has_custom_csp = response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-security-policy"));
    let security_headers = if has_custom_csp {
        crate::server::boot::runtime::SECURITY_HEADERS_BASE
    } else {
        crate::server::boot::runtime::SECURITY_HEADERS
    };
    let mut additional = String::new();
    for (name, value) in &response.headers {
        if value.contains(['\r', '\n']) {
            continue;
        }
        additional.push_str(name);
        additional.push_str(": ");
        additional.push_str(value);
        additional.push_str("\r\n");
    }
    let content_length = if response.status == 304 {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", response.body.len())
    };
    write!(
        writer,
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\n{content_length}Connection: close\r\n{cache}{security_headers}{additional}",
        response.status, response.content_type,
    )?;
    if let Some(name) = response.download_name {
        let safe: String = name
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                    character
                } else {
                    '_'
                }
            })
            .collect();
        write!(
            writer,
            "Content-Disposition: attachment; filename=\"{safe}\"\r\n"
        )?;
    }
    writer.write_all(b"\r\n")?;
    if is_body_included {
        writer.write_all(&response.body)?;
    }
    writer.flush()
}
