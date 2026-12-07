//! Declarative query-string bound enforcement for Fleet RPC endpoints.

/// Validate one query string against the declarative [`super::QueryParamBound`] list
/// for `spec`.
///
/// # Errors
/// Returns a bounded diagnostic when unknown keys or out-of-range values appear.
pub fn validate_rpc_query(
    spec: &kiln_fleet_core::rpc_registry::FleetRpcSpec,
    query: Option<&str>,
) -> Result<(), String> {
    let bounds = super::table::rpc_query_bounds(spec.id);
    let Some(raw) = query else {
        return Ok(());
    };
    if bounds.is_empty() {
        return Err(format!(
            "{} does not accept query parameters",
            spec.authority_route
        ));
    }
    let is_empty_allowed = matches!(
        spec.id,
        "fleet.snapshot"
            | "fleet.watch"
            | "fleet.version"
            | "fleet.swarms.board.read"
            | "fleet.swarms.graph"
            | "fleet.work.list"
            | "fleet.windows.list"
            | "fleet.machines.windows.stream"
    );
    if raw.is_empty() {
        if is_empty_allowed {
            return Ok(());
        }
        return Err("query must not be empty".to_owned());
    }
    let should_skip_empty_pairs = matches!(
        spec.id,
        "fleet.snapshot"
            | "fleet.watch"
            | "fleet.version"
            | "fleet.work.list"
            | "fleet.windows.list"
            | "fleet.machines.windows.stream"
    );
    for pair in raw.split('&') {
        if pair.is_empty() && should_skip_empty_pairs {
            continue;
        }
        let Some((key, value)) = pair.split_once('=') else {
            return Err("malformed query parameter".to_owned());
        };
        let Some(param) = bounds.iter().find(|entry| entry.key == key) else {
            return Err(format!(
                "unknown query parameter `{key}` for {}",
                spec.authority_route
            ));
        };
        validate_query_bound(key, value, param.bound)?;
    }
    Ok(())
}

fn validate_query_bound(
    key: &str,
    value: &str,
    bound: super::table::QueryParamBound,
) -> Result<(), String> {
    match bound {
        super::table::QueryParamBound::UnsignedRange { min, max } => {
            validate_unsigned_range(key, value, min, max)
        }
        super::table::QueryParamBound::Enum(allowed) => {
            if allowed.contains(&value) {
                Ok(())
            } else {
                Err(format!("{key} must be one of {}", allowed.join(", ")))
            }
        }
        super::table::QueryParamBound::Hex64 => validate_hex64(key, value),
        super::table::QueryParamBound::CommaSet(allowed) => validate_comma_set(key, value, allowed),
        super::table::QueryParamBound::CommaU64List => {
            for token in value.split(',').filter(|part| !part.is_empty()) {
                token
                    .parse::<u64>()
                    .map_err(|_| format!("{key} must be comma-separated integers"))?;
            }
            Ok(())
        }
        super::table::QueryParamBound::NonEmptyText { max_bytes } => {
            validate_non_empty_text(key, value, max_bytes)
        }
        super::table::QueryParamBound::RepoSlug => validate_repo_slug(key, value),
        super::table::QueryParamBound::ChangeId => {
            if value.len() > crate::cairn_lifecycle::MAX_CAIRN_CHANGE_ID_BYTES {
                return Err(format!(
                    "{key} exceeds {} bytes",
                    crate::cairn_lifecycle::MAX_CAIRN_CHANGE_ID_BYTES
                ));
            }
            crate::cairn_lifecycle::validate_change_id(value).map(|_| ())
        }
        super::table::QueryParamBound::TenantId => {
            kiln_fleet_core::wire_types::TenantId::parse(value).map(|_| ())
        }
        super::table::QueryParamBound::MachineLabel => {
            kiln_fleet_core::wire_types::MachineLabel::parse(value).map(|_| ())
        }
        super::table::QueryParamBound::HcConnectionId => {
            kiln_fleet_core::wire_types::HcConnectionId::parse(value).map(|_| ())
        }
    }
}

fn validate_unsigned_range(key: &str, value: &str, min: u64, max: u64) -> Result<(), String> {
    let parsed = value
        .parse::<u64>()
        .map_err(|_| format!("{key} must be an unsigned integer"))?;
    if !(min..=max).contains(&parsed) {
        return Err(format!("{key} must be within {min}..={max}"));
    }
    Ok(())
}

fn validate_hex64(key: &str, value: &str) -> Result<(), String> {
    let is_valid = value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if is_valid {
        Ok(())
    } else {
        Err(format!("{key} must be a 64-character lowercase hex value"))
    }
}

fn validate_comma_set(key: &str, value: &str, allowed: &[&str]) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!("{key} must not be empty"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for token in value.split(',') {
        if !allowed.contains(&token) {
            return Err(format!(
                "{key} accepts only values in {}",
                allowed.join(", ")
            ));
        }
        if !seen.insert(token) {
            return Err(format!("duplicate {key} token: {token}"));
        }
    }
    Ok(())
}

fn validate_non_empty_text(key: &str, value: &str, max_bytes: usize) -> Result<(), String> {
    if value.is_empty()
        || value.len() > max_bytes
        || value.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err(format!(
            "{key} must be non-empty single-line text within {max_bytes} bytes"
        ));
    }
    Ok(())
}

fn validate_repo_slug(key: &str, value: &str) -> Result<(), String> {
    let decoded = value.replace("%2F", "/").replace("%2f", "/");
    if decoded.contains('%') {
        return Err(format!("{key} contains unsupported percent encoding"));
    }
    crate::projects::validate_repo_name(&decoded).map(|_| ())
}
