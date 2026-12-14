pub(super) fn validated_watch_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > super::MAX_WATCH_QUERY_BYTES {
        return None;
    }
    let mut since: Option<u64> = None;
    let mut format: Option<&str> = None;
    let mut wait_ms: Option<u64> = None;
    let mut repo: Option<String> = None;
    for pair in raw.split('&') {
        let (key, val) = pair.split_once('=')?;
        match key {
            "since" if since.is_none() => {
                since = Some(val.parse::<u64>().ok()?);
            }
            "format" if format.is_none() && matches!(val, "json" | "sse") => {
                format = Some(val);
            }
            "wait_ms" if wait_ms.is_none() => {
                let parsed = val.parse::<u64>().ok()?;
                if parsed > super::MAX_WATCH_WAIT_MS {
                    return None;
                }
                wait_ms = Some(parsed);
            }
            "repo" if repo.is_none() => {
                repo = Some(validated_repo_slug_param(val)?);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::with_capacity(4);
    if let Some(rv) = since {
        parts.push(format!("since={rv}"));
    }
    if let Some(fmt) = format {
        parts.push(format!("format={fmt}"));
    }
    if let Some(wait) = wait_ms {
        parts.push(format!("wait_ms={wait}"));
    }
    if let Some(slug) = repo {
        parts.push(format!("repo={slug}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

fn validated_work_owner_param(value: &str) -> Option<&str> {
    if value.is_empty() || value.len() > super::MAX_WORK_OWNER_QUERY_BYTES {
        return None;
    }
    if value.bytes().any(|byte| {
        byte.is_ascii_control()
            || byte.is_ascii_whitespace()
            || matches!(byte, b'?' | b'#' | b'&' | b'=' | b'\\')
    }) || value.chars().any(char::is_control)
    {
        return None;
    }
    Some(value)
}

fn validated_decoded_param<T, E>(
    decoded: String,
    parse: fn(&str) -> Result<T, E>,
    into_inner: fn(T) -> String,
) -> Option<String> {
    if decoded.contains('%') {
        return None;
    }
    parse(&decoded).ok().map(into_inner)
}

pub(super) fn validated_tenant_param(value: &str) -> Option<String> {
    validated_decoded_param(
        value.replace("%40", "@"),
        kiln_fleet_core::wire_types::TenantId::parse,
        kiln_fleet_core::wire_types::TenantId::into_inner,
    )
}

const MAX_WORK_LIST_LIMIT: usize = 200;

pub(super) fn validated_work_list_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > super::MAX_WORK_LIST_QUERY_BYTES {
        return None;
    }
    let mut repo: Option<String> = None;
    let mut owner: Option<&str> = None;
    let mut tenant: Option<String> = None;
    let mut mine: Option<&str> = None;
    let mut actionable_only: Option<&str> = None;
    let mut compact: Option<&str> = None;
    let mut limit: Option<usize> = None;
    let mut offset: Option<usize> = None;
    let mut cursor: Option<usize> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "repo" if repo.is_none() => {
                repo = Some(validated_repo_slug_param(value)?);
            }
            "owner" if owner.is_none() => {
                owner = Some(validated_work_owner_param(value)?);
            }
            "tenant" if tenant.is_none() => {
                tenant = Some(validated_tenant_param(value)?);
            }
            "mine" if mine.is_none() && matches!(value, "true" | "false") => {
                mine = Some(value);
            }
            "actionable_only" if actionable_only.is_none() && matches!(value, "true" | "false") => {
                actionable_only = Some(value);
            }
            "compact" if compact.is_none() && matches!(value, "true" | "false") => {
                compact = Some(value);
            }
            "limit" if limit.is_none() => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let parsed = value.parse::<usize>().ok()?;
                if parsed == 0 || parsed > MAX_WORK_LIST_LIMIT {
                    return None;
                }
                limit = Some(parsed);
            }
            "offset" if offset.is_none() => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                offset = Some(value.parse::<usize>().ok()?);
            }
            "cursor" if cursor.is_none() => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                cursor = Some(value.parse::<usize>().ok()?);
            }
            _ => return None,
        }
    }
    if offset.is_some() && cursor.is_some() {
        return None;
    }
    let mut parts = Vec::with_capacity(9);
    if let Some(slug) = repo {
        parts.push(format!("repo={slug}"));
    }
    if let Some(owner) = owner {
        parts.push(format!("owner={owner}"));
    }
    if let Some(tenant) = tenant {
        parts.push(format!("tenant={tenant}"));
    }
    if let Some(flag) = mine {
        parts.push(format!("mine={flag}"));
    }
    if let Some(flag) = actionable_only {
        parts.push(format!("actionable_only={flag}"));
    }
    if let Some(flag) = compact {
        parts.push(format!("compact={flag}"));
    }
    if let Some(val) = limit {
        parts.push(format!("limit={val}"));
    }
    if let Some(val) = offset {
        parts.push(format!("offset={val}"));
    }
    if let Some(val) = cursor {
        parts.push(format!("cursor={val}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

pub(super) fn validated_hc_connection_param(value: &str) -> Option<String> {
    kiln_fleet_core::wire_types::HcConnectionId::parse(value)
        .ok()
        .map(kiln_fleet_core::wire_types::HcConnectionId::into_inner)
}

pub(super) fn validated_windows_connection_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > super::MAX_WINDOWS_CONNECTION_QUERY_BYTES {
        return None;
    }
    let (key, value) = raw.split_once('=')?;
    if key != "connection" || value.contains('&') {
        return None;
    }
    let connection = validated_hc_connection_param(value)?;
    Some(format!("connection={connection}"))
}

pub(super) fn validated_windows_list_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > super::MAX_WINDOWS_LIST_QUERY_BYTES {
        return None;
    }
    let mut machine: Option<String> = None;
    let mut connection: Option<String> = None;
    let mut owner: Option<String> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "machine" if machine.is_none() => {
                let label = kiln_fleet_core::wire_types::MachineLabel::parse(value).ok()?;
                machine = Some(label.into_inner());
            }
            "connection" if connection.is_none() => {
                connection = Some(validated_hc_connection_param(value)?);
            }
            "owner" if owner.is_none() => {
                owner = Some(validated_tenant_param(value)?);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::with_capacity(3);
    if let Some(label) = machine {
        parts.push(format!("machine={label}"));
    }
    if let Some(conn) = connection {
        parts.push(format!("connection={conn}"));
    }
    if let Some(owner) = owner {
        parts.push(format!("owner={owner}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

pub(super) fn validated_windows_stream_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > super::MAX_WINDOWS_STREAM_QUERY_BYTES {
        return None;
    }
    let mut history: Option<u32> = None;
    let mut observe: Option<&str> = None;
    let mut connection: Option<String> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "history" if history.is_none() => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let parsed = value.parse::<u32>().ok()?;
                if parsed > super::MAX_WINDOW_STREAM_HISTORY {
                    return None;
                }
                history = Some(parsed);
            }
            "observe" if observe.is_none() && matches!(value, "true" | "false") => {
                observe = Some(value);
            }
            "connection" if connection.is_none() => {
                connection = Some(validated_hc_connection_param(value)?);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::with_capacity(3);
    if let Some(lines) = history {
        parts.push(format!("history={lines}"));
    }
    if let Some(flag) = observe {
        parts.push(format!("observe={flag}"));
    }
    if let Some(conn) = connection {
        parts.push(format!("connection={conn}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

pub(super) fn validated_repo_slug_param(value: &str) -> Option<String> {
    validated_decoded_param(
        value.replace("%2F", "/").replace("%2f", "/"),
        kiln_fleet_core::wire_types::RepoSlug::parse,
        kiln_fleet_core::wire_types::RepoSlug::into_inner,
    )
}
