//! Pure validation helpers for URLs, emails, allowlists, stream names, and triggers.

/// Validate a Kiln or Zulip server URL (HTTPS by default; loopback HTTP allowed for local tests).
///
/// # Errors
/// Returns [`super::ConfigError`] when the URL is malformed or violates scheme rules.
pub fn validate_site_url(
    raw: &str,
    allow_insecure_local_http: bool,
) -> Result<url::Url, super::sections::ConfigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > super::values::MAX_SITE_URL_BYTES {
        return Err(super::sections::ConfigError::new(
            "site_url",
            format!("must be 1..={} bytes", super::values::MAX_SITE_URL_BYTES),
        ));
    }
    let parsed = url::Url::parse(trimmed).map_err(|err| {
        super::sections::ConfigError::new("site_url", format!("invalid URL: {err}"))
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(super::sections::ConfigError::new(
            "site_url",
            "must not embed credentials in URL",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(super::sections::ConfigError::new(
            "site_url",
            "must not contain query parameters or fragments",
        ));
    }
    let Some(host) = parsed.host() else {
        return Err(super::sections::ConfigError::new(
            "site_url",
            "must contain a host",
        ));
    };
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" => {
            if allow_insecure_local_http && is_loopback_host(&host) {
                Ok(parsed)
            } else {
                Err(super::sections::ConfigError::new(
                    "site_url",
                    "HTTPS is required (plain HTTP is allowed only for loopback hosts when allow_insecure_local_http is true)",
                ))
            }
        }
        other => Err(super::sections::ConfigError::new(
            "site_url",
            format!("unsupported scheme `{other}` (expected https)"),
        )),
    }
}

fn is_loopback_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    }
}

pub(super) fn validate_email(
    field: &'static str,
    email: &str,
) -> Result<(), super::sections::ConfigError> {
    let trimmed = email.trim();
    if trimmed.is_empty() || trimmed.len() > super::values::MAX_EMAIL_BYTES {
        return Err(super::sections::ConfigError::new(
            field,
            format!("must be 1..={} bytes", super::values::MAX_EMAIL_BYTES),
        ));
    }
    if trimmed != email
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(super::sections::ConfigError::new(
            field,
            "must not contain whitespace or control characters",
        ));
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err(super::sections::ConfigError::new(
            field,
            "must be a valid email address",
        ));
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return Err(super::sections::ConfigError::new(
            field,
            "must be a valid email address",
        ));
    }
    Ok(())
}

pub(super) fn validate_allowlist(
    field: &'static str,
    list: &std::collections::BTreeSet<String>,
) -> Result<(), super::sections::ConfigError> {
    if list.len() > super::values::MAX_ALLOWLIST_ENTRIES {
        return Err(super::sections::ConfigError::new(
            field,
            format!(
                "must contain at most {} entries",
                super::values::MAX_ALLOWLIST_ENTRIES
            ),
        ));
    }
    for entry in list {
        validate_email(field, entry)?;
    }
    Ok(())
}

pub(super) fn validate_stream_name(
    field: &'static str,
    value: &str,
) -> Result<(), super::sections::ConfigError> {
    validate_bounded_line(field, value, super::values::MAX_STREAM_NAME_BYTES)
}

pub(super) fn validate_trigger(
    field: &'static str,
    value: &str,
) -> Result<(), super::sections::ConfigError> {
    validate_bounded_line(field, value, super::values::MAX_TRIGGER_BYTES)?;
    if value.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(super::sections::ConfigError::new(
            field,
            "must not contain whitespace",
        ));
    }
    Ok(())
}

pub(super) fn validate_bounded_line(
    field: &'static str,
    value: &str,
    max_bytes: usize,
) -> Result<(), super::sections::ConfigError> {
    if value.is_empty() || value.len() > max_bytes {
        return Err(super::sections::ConfigError::new(
            field,
            format!("must be 1..={max_bytes} bytes"),
        ));
    }
    if value.trim() != value || value.chars().any(char::is_control) {
        return Err(super::sections::ConfigError::new(
            field,
            "must not contain control characters or surrounding whitespace",
        ));
    }
    Ok(())
}
