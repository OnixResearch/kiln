#[allow(
    non_trait_imports,
    reason = "canonical target rendering macro; owner: bounded-http"
)]
use alloc::format;
#[allow(
    non_trait_imports,
    reason = "bounded canonical target text; owner: bounded-http"
)]
use alloc::string::{String, ToString};
#[allow(
    non_trait_imports,
    reason = "canonical IP literal value types; owner: bounded-http"
)]
use core::net::{IpAddr, Ipv6Addr};
use core::str::FromStr;

const HTTPS_PREFIX: &str = "https://";
const HTTPS_DEFAULT_PORT: NetworkPort = NetworkPort(443);
const MAX_HOST_BYTES: usize = 253;
const MAX_TARGET_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct NetworkPort(u16);

/// A canonical URL admission error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlError {
    /// Only the HTTPS scheme is accepted.
    UnsupportedScheme,
    /// The authority is absent or malformed.
    InvalidAuthority,
    /// Plaintext user information is present.
    UserInformation,
    /// The host is absent or malformed.
    InvalidHost,
    /// The port is absent or malformed.
    InvalidPort,
    /// The request target is malformed or too large.
    InvalidTarget,
    /// A fragment is present.
    Fragment,
}

/// A canonical absolute HTTPS URL.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CanonicalUrl {
    host: String,
    port: NetworkPort,
    target: String,
    rendered: String,
}

impl CanonicalUrl {
    /// Parses and canonicalizes one absolute HTTPS URL.
    ///
    /// # Errors
    ///
    /// Returns [`UrlError`] for unsupported schemes, credentials, or malformed URL fields.
    pub fn parse_https(input: &str) -> Result<Self, UrlError> {
        if !input
            .get(..HTTPS_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(HTTPS_PREFIX))
        {
            return Err(UrlError::UnsupportedScheme);
        }
        let remainder = input
            .get(HTTPS_PREFIX.len()..)
            .ok_or(UrlError::InvalidAuthority)?;
        if remainder.contains('#') {
            return Err(UrlError::Fragment);
        }
        let split_at = remainder
            .find('/')
            .or_else(|| remainder.find('?'))
            .unwrap_or(remainder.len());
        let authority = remainder
            .get(..split_at)
            .ok_or(UrlError::InvalidAuthority)?;
        if authority.is_empty() {
            return Err(UrlError::InvalidAuthority);
        }
        if authority.contains('@') {
            return Err(UrlError::UserInformation);
        }
        let (host, port) = parse_authority(authority)?;
        let raw_target = remainder.get(split_at..).ok_or(UrlError::InvalidTarget)?;
        let target = canonical_target(raw_target)?;
        let rendered = render_canonical(&RenderInput {
            host: host.as_str(),
            port,
            target: target.as_str(),
        });
        Ok(Self {
            host,
            port,
            target,
            rendered,
        })
    }

    /// Returns the lowercase DNS host or canonical IP literal.
    #[must_use]
    pub fn host(&self) -> &str {
        self.host.as_str()
    }

    /// Returns the effective HTTPS port.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port.0
    }

    /// Returns the path and optional query.
    #[must_use]
    pub fn target(&self) -> &str {
        self.target.as_str()
    }

    /// Returns the canonical absolute URL.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.rendered.as_str()
    }

    /// Reports whether two URLs select the same host and port.
    #[must_use]
    pub fn has_same_authority(&self, other: &Self) -> bool {
        self.host == other.host && self.port == other.port
    }
}

fn parse_authority(authority: &str) -> Result<(String, NetworkPort), UrlError> {
    if authority.starts_with('[') {
        return parse_ipv6_authority(authority);
    }
    let mut parts = authority.rsplitn(2, ':');
    let last = parts.next().ok_or(UrlError::InvalidAuthority)?;
    let first = parts.next();
    let (host, port) = match first {
        Some(host) => (host, parse_port(last)?),
        None => (last, HTTPS_DEFAULT_PORT),
    };
    validate_dns_or_ipv4_host(host).map(|canonical| (canonical, port))
}

fn parse_ipv6_authority(authority: &str) -> Result<(String, NetworkPort), UrlError> {
    let closing = authority.find(']').ok_or(UrlError::InvalidHost)?;
    let literal = authority.get(1..closing).ok_or(UrlError::InvalidHost)?;
    let address = Ipv6Addr::from_str(literal).map_err(|_error| UrlError::InvalidHost)?;
    let suffix = authority
        .get(closing.saturating_add(1)..)
        .ok_or(UrlError::InvalidAuthority)?;
    let port = if suffix.is_empty() {
        HTTPS_DEFAULT_PORT
    } else {
        let text = suffix.strip_prefix(':').ok_or(UrlError::InvalidAuthority)?;
        parse_port(text)?
    };
    Ok((address.to_string(), port))
}

#[allow(
    missing_const_fn,
    reason = "host canonicalization allocates lowercase text and parses IP values; owner: bounded-http"
)]
fn validate_dns_or_ipv4_host(host: &str) -> Result<String, UrlError> {
    if host.is_empty() || host.len() > MAX_HOST_BYTES {
        return Err(UrlError::InvalidHost);
    }
    if let Ok(address) = IpAddr::from_str(host) {
        return Ok(address.to_string());
    }
    if !host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
    {
        return Err(UrlError::InvalidHost);
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return Err(UrlError::InvalidHost);
    }
    Ok(host.to_ascii_lowercase())
}

fn parse_port(text: &str) -> Result<NetworkPort, UrlError> {
    if text.is_empty() {
        return Err(UrlError::InvalidPort);
    }
    let value = u16::from_str(text).map_err(|_error| UrlError::InvalidPort)?;
    if value == 0 {
        return Err(UrlError::InvalidPort);
    }
    debug_assert!(value > 0);
    Ok(NetworkPort(value))
}

fn canonical_target(raw: &str) -> Result<String, UrlError> {
    let source = if raw.is_empty() {
        "/"
    } else if raw.starts_with('?') {
        return Ok(format!("/{raw}"));
    } else {
        raw
    };
    if source.len() > MAX_TARGET_BYTES || !source.starts_with('/') {
        return Err(UrlError::InvalidTarget);
    }
    if source
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte == b' ')
    {
        return Err(UrlError::InvalidTarget);
    }
    validate_percent_encoding(source)?;
    debug_assert!(source.starts_with('/'));
    Ok(source.to_string())
}

fn validate_percent_encoding(target: &str) -> Result<(), UrlError> {
    let bytes = target.as_bytes();
    let mut index = 0_usize;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = bytes
                .get(index.saturating_add(1))
                .copied()
                .ok_or(UrlError::InvalidTarget)?;
            let low = bytes
                .get(index.saturating_add(2))
                .copied()
                .ok_or(UrlError::InvalidTarget)?;
            if !high.is_ascii_hexdigit() || !low.is_ascii_hexdigit() {
                return Err(UrlError::InvalidTarget);
            }
            index = index.saturating_add(3);
        } else {
            index = index.saturating_add(1);
        }
    }
    debug_assert_eq!(index, bytes.len());
    Ok(())
}

struct RenderInput<'a> {
    host: &'a str,
    port: NetworkPort,
    target: &'a str,
}

fn render_canonical(input: &RenderInput<'_>) -> String {
    let host_text = if Ipv6Addr::from_str(input.host).is_ok() {
        format!("[{}]", input.host)
    } else {
        input.host.to_string()
    };
    if input.port == HTTPS_DEFAULT_PORT {
        format!("https://{host_text}{}", input.target)
    } else {
        format!("https://{host_text}:{}{}", input.port.0, input.target)
    }
}

#[cfg(test)]
mod tests {
    #[allow(
        non_trait_imports,
        reason = "focused target tests use local domain types; owner: bounded-http"
    )]
    use super::{CanonicalUrl, UrlError};

    #[test]
    fn canonical_url_accepts_https_and_normalizes_authority() -> Result<(), UrlError> {
        let admitted = CanonicalUrl::parse_https("HTTPS://Example.COM:443/a?b=1")?;
        assert_eq!(admitted.as_str(), "https://example.com/a?b=1");
        Ok(())
    }

    #[test]
    fn canonical_url_rejects_plaintext_user_information() {
        assert_eq!(
            CanonicalUrl::parse_https("https://name:secret@example.com/"),
            Err(UrlError::UserInformation)
        );
    }
}
