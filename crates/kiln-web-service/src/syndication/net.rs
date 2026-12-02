//! DNS pinning and bounded conditional HTTP fetching.

use std::io::Read as _;
use std::net::ToSocketAddrs as _;

// r[impl kiln.web.feeds.security]
// r[impl kiln.web.feeds.bounds]
/// Fetch and parse one external feed under the declared bounds.
///
/// DNS is resolved here, every address is admitted, and the connection is
/// pinned to the admitted address so a second resolution cannot rebind it.
/// Redirects are manual and re-admitted, and proxy environment variables are
/// ignored.
// r[impl kiln.web.feeds.bounds.scenario.body]
// r[impl kiln.web.feeds.security.scenario.conditional]
pub fn fetch(url: &str, options: super::FetchOptions<'_>) -> Result<super::FetchOutcome, String> {
    validate_fetch_bounds(&options)?;
    let is_private_allowed = options.allow_private;
    let mut current = super::address::admit_url(url, is_private_allowed)?;
    let mut etag = options.etag;
    let mut last_modified = options.last_modified;
    for hop in 0..=options.max_redirects {
        let response = send_hop(&current, &options, etag, last_modified)?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_MODIFIED {
            return handle_not_modified(&response, etag, last_modified);
        }
        if status.is_redirection() {
            if hop == options.max_redirects {
                return Err("external feed exceeded its redirect bound".into());
            }
            current = resolve_redirect(&current, &response, is_private_allowed)?;
            // Validators belong to the origin that issued them; a redirect is a
            // different resource and must be fetched without conditional headers.
            etag = None;
            last_modified = None;
            continue;
        }
        if status != reqwest::StatusCode::OK {
            return Err("external feed returned a non-success status".into());
        }
        return read_bounded_body(response, options.max_bytes, options.max_entries);
    }
    Err("external feed exceeded its redirect bound".into())
}

fn validate_fetch_bounds(options: &super::FetchOptions<'_>) -> Result<(), String> {
    if options.max_bytes == 0 || options.max_bytes > super::ABSOLUTE_MAX_FEED_BYTES {
        return Err("feed byte bound is invalid".into());
    }
    if options.max_entries == 0 || options.max_entries > super::ABSOLUTE_MAX_ENTRIES_PER_FEED {
        return Err("feed entry bound is invalid".into());
    }
    if options.max_redirects > super::ABSOLUTE_MAX_REDIRECTS
        || options.timeout_seconds == 0
        || options.timeout_seconds > super::ABSOLUTE_MAX_TIMEOUT_SECONDS
    {
        return Err("feed fetch bounds are invalid".into());
    }
    Ok(())
}

fn send_hop(
    current: &reqwest::Url,
    options: &super::FetchOptions<'_>,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> Result<reqwest::blocking::Response, String> {
    let client = pinned_client(current, options.timeout_seconds, options.allow_private)?;
    let mut request = client
        .get(current.clone())
        .header(reqwest::header::ACCEPT, super::FEED_ACCEPT)
        .header(reqwest::header::USER_AGENT, super::USER_AGENT_VALUE);
    if let Some(value) = etag.filter(|value| valid_validator(value)) {
        request = request.header(reqwest::header::IF_NONE_MATCH, value);
    }
    if let Some(value) = last_modified.filter(|value| valid_validator(value)) {
        request = request.header(reqwest::header::IF_MODIFIED_SINCE, value);
    }
    request
        .send()
        .map_err(|_| "external feed could not be reached".into())
}

fn handle_not_modified(
    response: &reqwest::blocking::Response,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> Result<super::FetchOutcome, String> {
    if etag.is_none() && last_modified.is_none() {
        return Err("external feed returned not-modified without a validator".into());
    }
    Ok(super::FetchOutcome::NotModified {
        etag: response_validator(response, reqwest::header::ETAG)
            .or_else(|| etag.map(ToString::to_string)),
        last_modified: response_validator(response, reqwest::header::LAST_MODIFIED)
            .or_else(|| last_modified.map(ToString::to_string)),
    })
}

fn resolve_redirect(
    current: &reqwest::Url,
    response: &reqwest::blocking::Response,
    is_private_allowed: bool,
) -> Result<reqwest::Url, String> {
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or("external feed redirect has no valid location")?;
    if location.len() > super::MAX_URL_BYTES {
        return Err("external feed redirect location exceeds its bound".into());
    }
    let next = current
        .join(location)
        .map_err(|_| "external feed redirect location is invalid")?;
    super::address::admit_url(next.as_str(), is_private_allowed)
}

fn read_bounded_body(
    response: reqwest::blocking::Response,
    max_bytes: usize,
    max_entries: usize,
) -> Result<super::FetchOutcome, String> {
    if let Some(length) = response
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        && length > max_bytes
    {
        return Err("external feed content length exceeds its bound".into());
    }
    let etag = response_validator(&response, reqwest::header::ETAG);
    let last_modified = response_validator(&response, reqwest::header::LAST_MODIFIED);
    let max_bytes_u64 =
        u64::try_from(max_bytes).map_err(|_| "feed byte bound is invalid".to_owned())?;
    let mut bytes = Vec::with_capacity(max_bytes.min(65_536));
    response
        .take(max_bytes_u64.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "external feed body could not be read")?;
    if bytes.len() > max_bytes {
        return Err("external feed body exceeds its bound".into());
    }
    Ok(super::FetchOutcome::Modified {
        feed: super::parse(&bytes, max_entries)?,
        etag,
        last_modified,
    })
}

fn response_validator(
    response: &reqwest::blocking::Response,
    header: reqwest::header::HeaderName,
) -> Option<String> {
    response
        .headers()
        .get(header)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| valid_validator(value))
        .map(str::to_string)
}

fn valid_validator(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b'\r' || byte == b'\n')
}

fn pinned_client(
    url: &reqwest::Url,
    timeout_seconds: u64,
    is_private_allowed: bool,
) -> Result<reqwest::blocking::Client, String> {
    let host = url
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or("feed URL has no host")?
        .to_string();
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host.as_str())
        .to_string();
    let port = url.port_or_known_default().ok_or("feed URL has no port")?;
    let addresses: Vec<std::net::SocketAddr> = if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        vec![std::net::SocketAddr::new(ip, port)]
    } else {
        (bare.as_str(), port)
            .to_socket_addrs()
            .map_err(|_| "feed host could not be resolved")?
            .collect()
    };
    if addresses.is_empty() {
        return Err("feed host resolved to no addresses".into());
    }
    if !is_private_allowed
        && addresses
            .iter()
            .any(|address| !super::address::globally_routable(address.ip()))
    {
        return Err("feed host resolved to a non-global address".into());
    }
    let pinned = addresses
        .first()
        .copied()
        .ok_or("feed host resolved to no addresses")?;
    let mut builder = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(std::time::Duration::from_secs(timeout_seconds))
        .connect_timeout(std::time::Duration::from_secs(timeout_seconds))
        .https_only(!is_private_allowed);
    if bare.parse::<std::net::IpAddr>().is_err() {
        builder = builder.resolve(bare.as_str(), pinned);
    }
    builder
        .build()
        .map_err(|_| "bounded feed client could not be created".into())
}
