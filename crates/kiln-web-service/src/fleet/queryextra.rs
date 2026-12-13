const MAX_BOARD_QUERY_PARTS: usize = 8;
const MAX_BOARD_SEQ_ITEMS: usize = 64;

pub(super) fn validated_claims_query(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let (key, value) = raw.split_once('=')?;
    if key != "include" || value.is_empty() || value.contains('&') {
        return None;
    }
    let mut has_foreign = false;
    let mut has_expired = false;
    let mut tokens = Vec::with_capacity(2);
    for token in value.split(',') {
        match token {
            "foreign" if !has_foreign => {
                has_foreign = true;
                tokens.push("foreign");
            }
            "expired" if !has_expired => {
                has_expired = true;
                tokens.push("expired");
            }
            _ => return None,
        }
    }
    Some(format!("include={}", tokens.join(",")))
}

pub(super) fn validated_pane_query(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let (key, value) = raw.split_once('=')?;
    if key != "lines"
        || value.is_empty()
        || value.contains('&')
        || !value.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let parsed = value.parse::<u32>().ok()?;
    if !(1..=super::MAX_PANE_READ_LINES).contains(&parsed) {
        return None;
    }
    Some(format!("lines={parsed}"))
}

/// The capture route's exact query: optional `lines`, optionally `format=text`
/// or `format=ansi` with `source=visible`, and optional `connection`, each once.
pub(super) fn validated_window_capture_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > super::MAX_WINDOW_CAPTURE_QUERY_BYTES {
        return None;
    }
    let mut lines = None;
    let mut format = None;
    let mut is_visible = false;
    let mut connection = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match (key, value) {
            ("lines", _) if lines.is_none() => lines = Some(validated_pane_query(pair)?),
            ("format", "text" | "ansi") if format.is_none() => format = Some(value),
            ("source", "visible") if !is_visible => is_visible = true,
            ("connection", _) if connection.is_none() => {
                connection = Some(super::params::validated_hc_connection_param(value)?);
            }
            _ => return None,
        }
    }
    if (format == Some("ansi")) != is_visible {
        return None;
    }
    let mut parts: Vec<String> = lines.into_iter().collect();
    if let Some(format) = format {
        parts.push(format!("format={format}"));
    }
    if is_visible {
        parts.push("source=visible".to_owned());
    }
    if let Some(conn) = connection {
        parts.push(format!("connection={conn}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

pub(super) fn validated_graph_query(raw: &str) -> Option<String> {
    let (key, value) = raw.split_once('=')?;
    if key != "up_to_seq" || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed = value.parse::<u64>().ok()?;
    Some(format!("up_to_seq={parsed}"))
}

pub(super) fn validated_rollout_status_query(raw: &str) -> Option<String> {
    let (key, value) = raw.split_once('=')?;
    if key != "since_seq" || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed = value.parse::<u64>().ok()?;
    Some(format!("since_seq={parsed}"))
}

pub(super) fn validated_board_query(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let mut parts = Vec::with_capacity(MAX_BOARD_QUERY_PARTS);
    for pair in raw.split('&') {
        if parts.len() >= MAX_BOARD_QUERY_PARTS {
            return None;
        }
        let (key, value) = pair.split_once('=')?;
        match key {
            "since" | "limit" => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let parsed = value.parse::<u64>().ok()?;
                parts.push(format!("{key}={parsed}"));
            }
            "seqs" => parts.push(parse_board_seqs(value)?),
            "member" => {
                let is_valid = !value.is_empty()
                    && value.len() <= 64
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if !is_valid {
                    return None;
                }
                parts.push(format!("member={value}"));
            }
            _ => return None,
        }
    }
    Some(parts.join("&"))
}

fn parse_board_seqs(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let mut seqs = Vec::with_capacity(MAX_BOARD_SEQ_ITEMS);
    for token in value.split(',') {
        if seqs.len() >= MAX_BOARD_SEQ_ITEMS
            || token.is_empty()
            || !token.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        seqs.push(token.parse::<u64>().ok()?.to_string());
    }
    Some(format!("seqs={}", seqs.join(",")))
}

fn validated_cairn_change_param(value: &str) -> Option<&str> {
    kiln_fleet_core::wire_types::CairnChangeId::parse(value)
        .ok()
        .map(|_| value)
}

pub(super) fn validated_cairn_changes_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 256 {
        return None;
    }
    let mut repo: Option<String> = None;
    let mut include_archived: Option<&str> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "repository" if repo.is_none() => {
                repo = Some(super::params::validated_repo_slug_param(value)?);
            }
            "include_archived"
                if include_archived.is_none() && matches!(value, "true" | "false") =>
            {
                include_archived = Some(value);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::with_capacity(2);
    if let Some(repo) = repo {
        parts.push(format!("repository={repo}"));
    }
    if let Some(flag) = include_archived {
        parts.push(format!("include_archived={flag}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

pub(super) fn validated_cairn_detail_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 256 {
        return None;
    }
    let mut repo: Option<String> = None;
    let mut change: Option<&str> = None;
    let mut archived: Option<&str> = None;
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=')?;
        match key {
            "repository" if repo.is_none() => {
                repo = Some(super::params::validated_repo_slug_param(value)?);
            }
            "change" if change.is_none() => {
                change = Some(validated_cairn_change_param(value)?);
            }
            "archived" if archived.is_none() && matches!(value, "true" | "false") => {
                archived = Some(value);
            }
            _ => return None,
        }
    }
    let mut parts = Vec::with_capacity(3);
    if let Some(repo) = repo {
        parts.push(format!("repository={repo}"));
    }
    if let Some(change) = change {
        parts.push(format!("change={change}"));
    }
    if let Some(flag) = archived {
        parts.push(format!("archived={flag}"));
    }
    (!parts.is_empty()).then(|| parts.join("&"))
}

pub(super) fn validated_claims_units_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 256 || raw.contains('&') {
        return None;
    }
    let (key, value) = raw.split_once('=')?;
    if !matches!(key, "repo" | "repository") {
        return None;
    }
    let repo = super::params::validated_repo_slug_param(value)?;
    Some(format!("{key}={repo}"))
}
