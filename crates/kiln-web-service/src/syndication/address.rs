//! SSRF-safe URL admission and global IP routability checks.

/// Validate a subscription URL before any DNS or network effect.
///
/// Public destinations must be HTTPS with no userinfo. Plain HTTP is accepted
/// only for an explicitly admitted private/test destination.
pub fn admit_url(url: &str, is_private_allowed: bool) -> Result<reqwest::Url, String> {
    if url.is_empty() || url.len() > super::MAX_URL_BYTES {
        return Err("feed URL is empty or exceeds its named bound".into());
    }
    if url
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err("feed URL contains whitespace or control bytes".into());
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| "feed URL is not a valid absolute URL")?;
    let is_scheme_ok =
        parsed.scheme() == "https" || (is_private_allowed && parsed.scheme() == "http");
    if !is_scheme_ok {
        return Err("feed URL must use HTTPS".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("feed URL must not embed credentials".into());
    }
    let host = parsed
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or("feed URL has no host")?;
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = bare.parse::<std::net::IpAddr>()
        && !is_private_allowed
        && !globally_routable(ip)
    {
        return Err("feed URL host is not a globally routable address".into());
    }
    if parsed.port().is_some() && parsed.port() != Some(443) && !is_private_allowed {
        return Err("feed URL must use the default HTTPS port".into());
    }
    if parsed.fragment().is_some() {
        return Err("feed URL must not contain a fragment".into());
    }
    Ok(parsed)
}

/// Reject non-global destinations used for SSRF and local-service access.
#[must_use]
pub fn globally_routable(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => globally_routable_v4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return globally_routable_v4(v4);
            }
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || (v6.segments()[0] & 0xffc0) == 0xfec0
                || is_documentation_v6(v6))
        }
    }
}

fn is_documentation_v6(ip: std::net::Ipv6Addr) -> bool {
    let segments = ip.segments();
    segments[0] == 0x2001 && segments[1] == 0x0db8
}

fn globally_routable_v4(ip: std::net::Ipv4Addr) -> bool {
    let octets = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || octets[0] == 0
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 198 && (18..=19).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        || (octets[0] == 192 && octets[1] == 88 && octets[2] == 99)
        || octets[0] >= 240)
}
