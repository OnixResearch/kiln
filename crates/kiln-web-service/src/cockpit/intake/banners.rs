/// Build a `303 See Other` redirect back to `/cockpit`.
#[must_use]
pub fn redirect_to_cockpit() -> crate::engine::ApiResponse {
    redirect_to_cockpit_with_modules(
        &crate::cockpit::core::layout::CockpitModules::default_enabled(),
    )
}

/// Build a `303 See Other` redirect back to `/cockpit` preserving custom `?modules=...`.
#[must_use]
pub fn redirect_to_cockpit_with_modules(
    modules: &crate::cockpit::core::layout::CockpitModules,
) -> crate::engine::ApiResponse {
    redirect_to_cockpit_with_modules_and_notice(modules, None)
}

/// Build a `303 See Other` redirect back to `/cockpit` preserving custom
/// `?modules=...` and an optional server-generated 16-hex notice token.
#[must_use]
pub fn redirect_to_cockpit_with_modules_and_notice(
    modules: &crate::cockpit::core::layout::CockpitModules,
    notice_token: Option<&str>,
) -> crate::engine::ApiResponse {
    let mut location = modules.to_href();
    if let Some(tok) = notice_token.filter(|t| is_valid_notice_token(t)) {
        let sep = if location.contains('?') { '&' } else { '?' };
        location.push(sep);
        location.push_str("notice=");
        location.push_str(tok);
    }
    crate::engine::ApiResponse {
        status: 303,
        content_type: "text/plain; charset=utf-8",
        body: b"redirecting to /cockpit\n".to_vec(),
        download_name: None,
        headers: vec![("Location", location)],
    }
}

/// Extract a validated 16-hex-character `notice` token from a `/cockpit` query string.
#[must_use]
pub fn extract_notice_token(query: Option<&str>) -> Option<&str> {
    let raw = query?;
    if raw.len() > crate::cockpit::core::constants::MAX_MODULES_QUERY_BYTES {
        return None;
    }
    for pair in raw.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "notice"
            && is_valid_notice_token(v)
        {
            return Some(v);
        }
    }
    None
}

fn is_valid_notice_token(token: &str) -> bool {
    token.len() == 16
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(in crate::cockpit) fn notice_pill_class(msg: &str) -> &'static str {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("rejected")
        || lower.contains("unavailable")
        || lower.contains("failed")
        || lower.contains("refused")
        || lower.starts_with("invalid_")
        || lower.starts_with("unknown_")
        || lower.starts_with("missing_")
        || lower.starts_with("empty_")
    {
        "pill danger pill-banner"
    } else if lower.contains("dry_run") || lower.contains("409") {
        "pill warn pill-banner"
    } else if lower.contains("complete")
        || lower.contains("submitted")
        || lower.contains("accepted")
    {
        "pill ok pill-banner"
    } else {
        "pill warn pill-banner"
    }
}
