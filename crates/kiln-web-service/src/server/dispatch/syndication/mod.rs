mod write;

// r[impl kiln.web.authentication] r[impl kiln.web.network.boundaries]
// r[impl kiln.web.feeds.token]
pub(crate) fn feed_publication(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
) -> crate::engine::ApiResponse {
    let (path, query_token) = match feed_target(&request.target) {
        Some(value) => value,
        None => return crate::server::wire::framing::error_response(400, "feed_invalid"),
    };
    let bearer_token = crate::server::wire::framing::header(request, "authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| is_feed_token(value));
    let token = match (query_token, bearer_token) {
        (Some(token), _) => token,
        (None, Some(token)) => token,
        (None, None) => return crate::server::wire::framing::error_response(400, "feed_invalid"),
    };
    if !context.credentials.feed_matches(token.as_bytes()) {
        return crate::server::wire::framing::error_response(403, "feed_denied");
    }
    match context.engine.lock() {
        Ok(engine) => match engine.render_feed(path) {
            Some(mut response) => {
                let etag = format!("\"{}\"", blake3::hash(&response.body).to_hex());
                response.headers.push(("ETag", etag.clone()));
                response
                    .headers
                    .push(("Cache-Control", "no-cache".to_string()));
                let has_matching_etag =
                    crate::server::wire::framing::header(request, "if-none-match").is_some_and(
                        |value| {
                            value == "*"
                                || value
                                    .split(',')
                                    .map(str::trim)
                                    .any(|candidate| candidate == etag)
                        },
                    );
                if has_matching_etag {
                    response.status = 304;
                    response.body.clear();
                }
                response
            }
            None => crate::server::wire::framing::error_response(404, "feed_missing"),
        },
        Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
    }
}

/// Feed paths accept one optional `token` query parameter with a 64-hex value.
/// A missing query token may instead be supplied as a bearer header.
fn feed_target(target: &str) -> Option<(&str, Option<&str>)> {
    let Some((path, query)) = target.split_once('?') else {
        return Some((target, None));
    };
    if query.contains('&') {
        return None;
    }
    let token = query.strip_prefix("token=")?;
    if !is_feed_token(token) {
        return None;
    }
    Some((path, Some(token)))
}

fn is_feed_token(value: &str) -> bool {
    kiln_types::is_lowercase_hex_len(value, 64)
}

// r[impl kiln.web.feeds.subscriptions.scenario.viewer]
// r[impl kiln.web.feeds.ui.scenario.search]
fn feed_query(target: &str) -> Result<Option<String>, ()> {
    let Some((_, query)) = target.split_once('?') else {
        return Ok(None);
    };
    let value = query.strip_prefix("q=").ok_or(())?;
    if value.len() > 1024 || value.contains('&') {
        return Err(());
    }
    let decoded = crate::engine::api::decoded(value)?;
    if decoded.len() > 256 || decoded.chars().any(char::is_control) {
        return Err(());
    }
    Ok(Some(decoded))
}

pub(crate) fn feed_api(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
    path: &str,
) -> crate::engine::ApiResponse {
    let now = match crate::engine::host_time_ms() {
        Ok(now) => now,
        Err(_) => return crate::server::wire::framing::error_response(503, "clock_unavailable"),
    };
    if request.method == "GET" && path == "/api/feeds/export" {
        if principal.role != crate::engine::Role::Operator {
            return crate::server::wire::framing::error_response(403, "operator_required");
        }
        return match context.engine.lock() {
            Ok(engine) => engine.feeds_opml().unwrap_or_else(|_| {
                crate::server::wire::framing::error_response(503, "feed_state_unavailable")
            }),
            Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
        };
    }
    if request.method == "GET" && path == "/api/feeds" {
        let query = match feed_query(&request.target) {
            Ok(query) => query,
            Err(()) => {
                return crate::server::wire::framing::error_response(400, "feed_query_invalid");
            }
        };
        return match context.engine.lock() {
            Ok(engine) => engine
                .feeds_view(principal.role, query.as_deref())
                .unwrap_or_else(|_| {
                    crate::server::wire::framing::error_response(503, "feed_state_unavailable")
                }),
            Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
        };
    }
    let Some(profile) = &context.profile.feeds else {
        return crate::server::wire::framing::error_response(404, "feeds_disabled");
    };
    if request.method == "POST" && path == "/api/feeds/import" {
        return write::feed_api_import(request, context, principal);
    }
    if request.method == "POST" && path == "/api/feeds" {
        return write::feed_api_add(request, context, principal, profile, now);
    }
    write::feed_api_item_action(request, context, principal, path, now)
}

#[cfg(test)]
mod tests {
    use super::{feed_target, is_feed_token};

    #[test]
    fn feed_token_enforces_canonical_lowercase_hex64() {
        let lower = "a".repeat(64);
        let upper = "A".repeat(64);
        let mixed = format!("{}A", "a".repeat(63));
        let short = "a".repeat(63);

        assert!(is_feed_token(&lower));
        assert!(!is_feed_token(&upper));
        assert!(!is_feed_token(&mixed));
        assert!(!is_feed_token(&short));

        assert_eq!(
            feed_target(&format!("/feeds.xml?token={lower}")),
            Some(("/feeds.xml", Some(lower.as_str())))
        );
        assert_eq!(feed_target(&format!("/feeds.xml?token={upper}")), None);
        assert_eq!(feed_target(&format!("/feeds.xml?token={mixed}")), None);
        assert_eq!(feed_target(&format!("/feeds.xml?token={short}")), None);
    }
}
