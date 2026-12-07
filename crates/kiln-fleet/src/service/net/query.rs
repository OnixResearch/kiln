//! Request classification and query rewriting helpers for the async server.

pub(super) fn parse_pane_stream_target(request: &crate::http::Request) -> Option<(String, String)> {
    if request.method != "GET" {
        return None;
    }
    let rest = request.path.strip_prefix("/v1/")?;
    if rest.ends_with('/') {
        return None;
    }
    let segments: Vec<&str> = rest.split('/').collect();
    match segments.as_slice() {
        ["machines", name, "windows", pane, "stream"] => {
            Some(((*name).to_owned(), (*pane).to_owned()))
        }
        _ => None,
    }
}

pub(super) fn is_read_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD")
}

pub(super) fn is_live_sse_watch(request: &crate::http::Request) -> bool {
    if request.method != "GET" || request.path != "/v1/watch" {
        return false;
    }
    let Some(query) = request.query.as_deref() else {
        return false;
    };
    let mut is_sse = false;
    let mut is_live = false;
    for pair in query.split('&').filter(|part| !part.is_empty()) {
        if let Some((key, value)) = pair.split_once('=') {
            if key == "format" && value == "sse" {
                is_sse = true;
            } else if key == "stream" && value == "live" {
                is_live = true;
            }
        }
    }
    is_sse && is_live
}

pub(super) fn rewrite_watch_replay_params(raw: &str) -> String {
    let pair_count = raw.split('&').filter(|part| !part.is_empty()).count();
    let mut parts = Vec::with_capacity(pair_count);
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        match pair.split_once('=') {
            Some(("stream", "live") | ("wait_ms", _)) => {}
            Some(("format", "sse")) => parts.push("format=json"),
            _ => parts.push(pair),
        }
    }
    parts.join("&")
}

pub(super) fn extract_watch_repo_filter(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        if let Some(("repo", val)) = pair.split_once('=') {
            let decoded = val.replace("%2F", "/").replace("%2f", "/");
            if !decoded.is_empty() {
                return Some(decoded.to_ascii_lowercase());
            }
        }
    }
    None
}

pub(super) fn into_shell_response(
    response: crate::http::Response,
) -> kiln_http_shell::HttpResponse {
    response.to_shell()
}

#[cfg(test)]
mod tests {
    #[test]
    fn live_sse_watch_detection_and_replay_rewriting() {
        let live = crate::http::Request::new(
            "GET".into(),
            "/v1/watch".into(),
            Some("since=4&format=sse&stream=live&wait_ms=1000".into()),
            Vec::new(),
        );
        assert!(super::is_live_sse_watch(&live));
        assert_eq!(
            super::rewrite_watch_replay_params("since=4&format=sse&stream=live&wait_ms=1000"),
            "since=4&format=json"
        );

        let batch = crate::http::Request::new(
            "GET".into(),
            "/v1/watch".into(),
            Some("since=4&format=sse".into()),
            Vec::new(),
        );
        assert!(!super::is_live_sse_watch(&batch));

        let post = crate::http::Request::new(
            "POST".into(),
            "/v1/watch".into(),
            Some("format=sse&stream=live".into()),
            Vec::new(),
        );
        assert!(!super::is_live_sse_watch(&post));
        assert!(super::is_read_method("GET"));
        assert!(super::is_read_method("HEAD"));
        assert!(!super::is_read_method("POST"));
    }
}
