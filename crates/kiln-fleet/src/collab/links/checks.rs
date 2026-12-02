//! Pure validation, deterministic slug derivation, path helpers, and ownership checks.

const MAX_SLUG_BYTES: usize = kiln_fleet_core::wire_types::HcConnectionId::MAX_BYTES + 1;

/// Pure validation of a connection display label.
///
/// # Errors
/// Returns a diagnostic if empty, oversized, or containing control characters.
pub fn validate_connection_label(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > crate::config::MAX_HC_CONNECTION_LABEL_BYTES
        || raw.chars().any(char::is_control)
    {
        return Err(format!(
            "connection label must be non-empty single-line text within {} bytes",
            crate::config::MAX_HC_CONNECTION_LABEL_BYTES
        ));
    }
    Ok(trimmed.to_owned())
}

/// Pure validation of an optional clean absolute `HERDR_SOCKET` path.
///
/// # Errors
/// Returns a diagnostic if relative, oversized, or containing `..` or control chars.
pub fn validate_socket_path(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    let path = std::path::Path::new(trimmed);
    if trimmed.is_empty()
        || trimmed.len() > crate::config::MAX_PATH_BYTES
        || !path.is_absolute()
        || value.chars().any(char::is_control)
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(
            "socket_path must be a clean absolute path without `..` or control characters"
                .to_owned(),
        );
    }
    Ok(Some(trimmed.to_owned()))
}

/// Pure validation of an optional `hc` machine alias.
///
/// # Errors
/// Returns a diagnostic if the alias is empty, oversized, or contains unsafe characters.
pub fn validate_herdr_machine(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if !crate::config::valid_herdr_machine_alias(trimmed) {
        return Err(
            "herdr_machine must be an alphanumeric alias matching `[A-Za-z0-9][A-Za-z0-9._-]*` without `..`"
                .to_owned(),
        );
    }
    Ok(Some(trimmed.to_owned()))
}

/// Derive a canonical [`kiln_fleet_core::wire_types::HcConnectionId`] slug from
/// `(owner, label)` when `id` is omitted.
///
/// # Errors
/// Returns a diagnostic if neither `owner` nor `label` yields an ASCII alphanumeric slug.
pub fn derive_connection_id(
    owner: &str,
    label: &str,
) -> Result<kiln_fleet_core::wire_types::HcConnectionId, String> {
    let owner_part = match owner.split_once('@') {
        Some((head, _)) => head,
        None => owner,
    };
    let owner_slug = slugify_segment(owner_part);
    let label_slug = slugify_segment(label);
    let mut combined = match (owner_slug.is_empty(), label_slug.is_empty()) {
        (false, false) => format!("{owner_slug}-{label_slug}"),
        (false, true) => owner_slug,
        (true, false) => label_slug,
        (true, true) => {
            return Err("cannot derive connection id from owner and label".to_owned());
        }
    };
    let max_bytes = kiln_fleet_core::wire_types::HcConnectionId::MAX_BYTES;
    if combined.len() > max_bytes {
        combined.truncate(max_bytes);
        while combined.ends_with('-') {
            combined.pop();
        }
    }
    if combined.eq_ignore_ascii_case(kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID) {
        combined.push_str("-user");
    }
    kiln_fleet_core::wire_types::HcConnectionId::parse(&combined)
}

fn slugify_segment(raw: &str) -> String {
    let cap = raw.len().min(MAX_SLUG_BYTES);
    let mut out = String::with_capacity(cap);
    let mut is_prev_dash = true;
    for byte in raw.bytes() {
        if out.len() >= MAX_SLUG_BYTES {
            break;
        }
        if byte.is_ascii_alphanumeric() {
            out.push(char::from(byte.to_ascii_lowercase()));
            is_prev_dash = false;
        } else if !is_prev_dash {
            out.push('-');
            is_prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Derive the store file path beside `implementer_database` (`<parent>/hc-connections.json`).
#[must_use]
pub fn connections_path_for(implementer_database: &std::path::Path) -> std::path::PathBuf {
    match implementer_database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            parent.join(super::defs::HC_CONNECTIONS_FILENAME)
        }
        _ => std::path::PathBuf::from(super::defs::HC_CONNECTIONS_FILENAME),
    }
}

/// Check whether `principal` is authorized to view, route, or mutate a connection
/// owned by `owner`.
#[must_use]
pub fn principal_owns_or_admin(
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    owner: &str,
) -> bool {
    principal.is_admin() || owner.eq_ignore_ascii_case(&principal.display_name())
}
