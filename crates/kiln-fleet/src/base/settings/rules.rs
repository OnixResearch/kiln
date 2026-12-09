pub(super) fn validate_capture(capture: &super::CaptureConfig) -> Result<(), String> {
    for (path, field) in [
        (&capture.git, "capture.git"),
        (&capture.tar, "capture.tar"),
        (&capture.export_root, "capture.export_root"),
        (
            &capture.verification_profiles,
            "capture.verification_profiles",
        ),
    ] {
        absolute(path, field)?;
    }
    if capture.repositories.len() > super::MAX_CAPTURE_REPOSITORIES {
        return Err("too many capture repositories".to_owned());
    }
    let mut seen = std::collections::BTreeSet::new();
    for (repository, entry) in &capture.repositories {
        if !repository_name(repository) || !seen.insert(repository.to_ascii_lowercase()) {
            return Err(format!(
                "capture repository {repository:?} is not a unique owner/name"
            ));
        }
        absolute(&entry.authority, "capture.repositories.authority")?;
        if let Some(profile_path) = &entry.verification_profile {
            absolute(profile_path, "capture.repositories.verification_profile")?;
        }
    }
    for (argv, field) in [
        (&capture.verify_argv, "capture.verify_argv"),
        (&capture.publish_argv, "capture.publish_argv"),
    ] {
        if let Some(argv) = argv {
            validate_argv(argv, field)?;
        }
    }
    Ok(())
}

fn validate_argv(argv: &[String], field: &str) -> Result<(), String> {
    let Some(program) = argv.first() else {
        return Err(format!("{field} must name a program"));
    };
    if argv.len() > super::MAX_ARGV || !std::path::Path::new(program).is_absolute() {
        return Err(format!(
            "{field} must start with an absolute program and hold at most {} arguments",
            super::MAX_ARGV
        ));
    }
    for argument in argv {
        if argument.len() > super::MAX_ARG_BYTES || argument.contains('\0') {
            return Err(format!("{field} has an oversized or NUL-bearing argument"));
        }
        if (argument.contains('{') || argument.contains('}'))
            && !super::PLACEHOLDERS.contains(&argument.as_str())
        {
            return Err(format!(
                "{field} argument {argument:?} is not a whole known placeholder"
            ));
        }
    }
    Ok(())
}

/// Validate and normalize a `kiln-web-service` Factory Control Plane base URL.
///
/// # Errors
/// Returns a diagnostic when the URL is empty, oversized, malformed, or unsafe.
pub fn validate_console_url(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > super::MAX_CONSOLE_URL_BYTES {
        return Err(format!(
            "console_url must be non-empty and at most {} bytes",
            super::MAX_CONSOLE_URL_BYTES
        ));
    }
    if raw
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err("console_url must not contain whitespace or control characters".to_owned());
    }
    let after_scheme = if let Some(rest) = raw.strip_prefix("https://") {
        rest
    } else if let Some(rest) = raw.strip_prefix("http://") {
        rest
    } else {
        return Err("console_url must use http:// or https://".to_owned());
    };
    let normalized_rest = after_scheme.trim_end_matches('/');
    let authority = normalized_rest.split('/').next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || authority.starts_with(':')
        || normalized_rest.contains('?')
        || normalized_rest.contains('#')
        || normalized_rest
            .bytes()
            .any(|byte| matches!(byte, b'<' | b'>' | b'"' | b'\'' | b'`' | b'\\'))
    {
        return Err(
            "console_url must be a clean http:// or https:// base URL without credentials, query, or fragment"
                .to_owned(),
        );
    }
    let scheme = raw
        .get(..raw.len().saturating_sub(after_scheme.len()))
        .unwrap_or_default();
    Ok(format!("{scheme}{normalized_rest}"))
}

/// Resolve the unified Factory Control Plane Steering Cockpit destination URL (`<base>/cockpit/`).
///
/// # Errors
/// Returns a diagnostic when `base_url` is malformed or unsafe.
pub fn fleet_console_target(base_url: &str) -> Result<String, String> {
    let normalized = validate_console_url(base_url)?;
    Ok(format!("{normalized}/cockpit/"))
}

pub(super) fn absolute(path: &std::path::Path, field: &str) -> Result<(), String> {
    let text = path.to_string_lossy();
    if !path.is_absolute()
        || text.len() > super::MAX_PATH_BYTES
        || text.contains('\0')
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(format!("{field} must be an absolute path without `..`"));
    }
    Ok(())
}

/// Generation-1 Herdr Core protocol version: `0.1.<patch>` with bounded numeric patch.
#[must_use]
pub fn valid_herdr_core_version(version: &str) -> bool {
    let Some(patch) = version.strip_prefix("0.1.") else {
        return false;
    };
    !patch.is_empty()
        && patch.len() <= super::MAX_HERDR_CORE_PATCH_DIGITS
        && patch.bytes().all(|byte| byte.is_ascii_digit())
}

/// `[a-z0-9][a-z0-9-]*`, bounded.
#[must_use]
pub fn machine_label(value: &str) -> bool {
    value.len() <= super::MAX_MACHINE_LABEL_BYTES
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub(super) fn node_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::MAX_NODE_NAME_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
}

pub(super) fn repository_name(value: &str) -> bool {
    let Some((owner, name)) = value.split_once('/') else {
        return false;
    };
    let part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    value.len() <= super::MAX_REPOSITORY_BYTES && part(owner) && part(name)
}

pub(super) fn group_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::MAX_GROUP_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
        && !value.starts_with('.')
        && !value.ends_with('.')
}

pub(super) fn slurm_identifier(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(super) fn slurm_gres_prefix(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::MAX_SLURM_GRES_PREFIX_BYTES
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_' | b'.'))
        && !value.ends_with(':')
}

/// Validate an `hc` saved machine alias (`[A-Za-z0-9][A-Za-z0-9._-]*`, bounded, no `..`).
#[must_use]
pub fn valid_herdr_machine_alias(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::MAX_HERDR_MACHINE_ALIAS_BYTES
        && !value.contains("..")
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(super) fn valid_env_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= super::MAX_HC_CONNECTION_ENV_KEY_BYTES
        && key
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub(super) fn valid_merge_train_hook_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= super::MAX_MERGE_TRAIN_HOOK_ID_BYTES
        && !matches!(id, "." | "..")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn tailnet_v4(v4: std::net::Ipv4Addr) -> bool {
    let [first, second, ..] = v4.octets();
    first == 100 && (second & 0xc0) == 64
}

/// Tailscale's address ranges: 100.64.0.0/10 and fd7a:115c:a1e0::/48.
#[must_use]
pub fn tailnet(address: std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(v4) => tailnet_v4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return tailnet_v4(v4);
            }
            let [first, second, third, ..] = v6.segments();
            first == 0xfd7a && second == 0x115c && third == 0xa1e0
        }
    }
}
