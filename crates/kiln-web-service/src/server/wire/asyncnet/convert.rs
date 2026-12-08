#[derive(Clone)]
pub(super) struct AsyncDispatchState {
    pub(super) context: std::sync::Arc<crate::server::wire::state::ServiceContext>,
    pub(super) pool: kiln_http_shell::blocking_pool::BlockingPool,
    pub(super) watch_hub: kiln_http_shell::watch_hub::WatchHub<String>,
    pub(super) sse_shutdown: tokio::sync::watch::Receiver<bool>,
    pub(super) sse_tasks: std::sync::Arc<tokio::sync::Mutex<tokio::task::JoinSet<()>>>,
}

// r[impl kiln.transport.shell_header_passthrough]
pub(crate) fn shell_request_to_internal(
    http_req: kiln_http_shell::HttpRequest,
) -> Result<crate::server::wire::framing::Request, crate::engine::ApiResponse> {
    let target = match http_req.query {
        Some(query) => format!("{}?{query}", http_req.path),
        None => http_req.path,
    };
    let mut headers = std::collections::BTreeMap::new();
    for (name, value) in http_req.headers {
        let key = name.to_ascii_lowercase();
        match headers.entry(key) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(value);
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                // Match sync framing.rs: reject duplicate headers with HTTP 400 rather than
                // dropping or overwriting inbound header values.
                return Err(crate::server::wire::framing::error_response(
                    400,
                    "duplicate_header",
                ));
            }
        }
    }
    if let Some(auth) = http_req.authorization {
        headers.entry("authorization".to_owned()).or_insert(auth);
    }
    if let Some(if_none_match) = http_req.if_none_match {
        headers
            .entry("if-none-match".to_owned())
            .or_insert(if_none_match);
    }
    Ok(crate::server::wire::framing::Request {
        method: http_req.method,
        target,
        body: http_req.body,
        headers,
    })
}

const DEFAULT_WEB_CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";

pub(crate) fn web_security_headers(include_default_csp: bool) -> Vec<(String, String)> {
    let mut headers = Vec::with_capacity(if include_default_csp { 5 } else { 4 });
    headers.push(("x-content-type-options".to_owned(), "nosniff".to_owned()));
    headers.push(("referrer-policy".to_owned(), "no-referrer".to_owned()));
    headers.push(("x-frame-options".to_owned(), "DENY".to_owned()));
    headers.push((
        "strict-transport-security".to_owned(),
        "max-age=31536000".to_owned(),
    ));
    if include_default_csp {
        headers.push((
            "content-security-policy".to_owned(),
            DEFAULT_WEB_CSP.to_owned(),
        ));
    }
    headers
}

pub(crate) fn api_response_to_shell(
    response: crate::engine::ApiResponse,
) -> kiln_http_shell::HttpResponse {
    let mut location = None;
    let mut etag = None;
    let has_custom_csp = response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-security-policy"));
    let mut extra_headers = web_security_headers(!has_custom_csp);
    for (name, value) in response.headers {
        if value.contains(['\r', '\n']) {
            continue;
        }
        if name.eq_ignore_ascii_case("location") {
            location = Some(value);
        } else if name.eq_ignore_ascii_case("etag") {
            etag = Some(value);
        } else {
            extra_headers.push((name.to_owned(), value));
        }
    }
    if let Some(name) = response.download_name {
        let safe: String = name
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                    character
                } else {
                    '_'
                }
            })
            .collect();
        extra_headers.push((
            "content-disposition".to_owned(),
            format!("attachment; filename=\"{safe}\""),
        ));
    }
    if response.status == 304 {
        return kiln_http_shell::HttpResponse {
            status: 304,
            body: serde_json::Value::Null,
            raw_json: None,
            raw_body: None,
            html: None,
            text: None,
            sse: None,
            location,
            etag,
            extra_headers: (!extra_headers.is_empty()).then(|| Box::new(extra_headers)),
        };
    }
    let mut shell = if response.content_type.starts_with("application/json") {
        kiln_http_shell::HttpResponse::raw_json(response.status, response.body)
    } else {
        kiln_http_shell::HttpResponse::raw_body(
            response.status,
            response.content_type,
            response.body,
        )
    };
    shell.location = location;
    shell.etag = etag;
    shell = shell.with_headers(extra_headers);
    shell
}

pub(super) async fn dispatch_async_web_request(
    state: AsyncDispatchState,
    http_req: kiln_http_shell::HttpRequest,
) -> kiln_http_shell::async_server::AsyncHttpResponse {
    if let Some(sse_route) = crate::server::wire::asyncsse::classify_async_sse_route(
        &http_req,
        state.context.fleet.is_some(),
    ) {
        return crate::server::wire::asyncsse::handle_async_sse_route(
            crate::server::wire::asyncsse::SseDispatchInput {
                context: state.context,
                pool: state.pool,
                watch_hub: state.watch_hub,
                sse_shutdown: state.sse_shutdown,
                sse_tasks: state.sse_tasks,
                http_req,
                sse_route,
            },
        )
        .await;
    }

    let is_read = matches!(http_req.method.as_str(), "GET" | "HEAD");
    let method_label = http_req.method.clone();
    let path_label = http_req.path.clone();
    let is_repo_mutation = !is_read
        && (path_label == "/api/repositories" || path_label.starts_with("/api/repositories/"));
    let request = match shell_request_to_internal(http_req) {
        Ok(request) => request,
        Err(response) => {
            return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
                api_response_to_shell(response),
            );
        }
    };
    let ctx_for_work = std::sync::Arc::clone(&state.context);

    let outcome = run_pooled_route(
        &state.pool,
        ctx_for_work,
        request,
        is_read,
        is_repo_mutation,
    )
    .await;

    match outcome {
        Ok(response) => {
            if !is_read
                && (200..300).contains(&response.status)
                && state.watch_hub.active_subscribers() > 0
            {
                let payload = serde_json::json!({
                    "method": method_label,
                    "path": path_label,
                    "status": response.status,
                })
                .to_string();
                let _published = state.watch_hub.publish(payload);
            }
            kiln_http_shell::async_server::AsyncHttpResponse::Buffered(api_response_to_shell(
                response,
            ))
        }
        Err(pool_error) => kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
            pool_error.into_http_response(),
        ),
    }
}

async fn run_pooled_route(
    pool: &kiln_http_shell::blocking_pool::BlockingPool,
    ctx_for_work: std::sync::Arc<crate::server::wire::state::ServiceContext>,
    request: crate::server::wire::framing::Request,
    is_read: bool,
    is_repo_mutation: bool,
) -> Result<crate::engine::ApiResponse, kiln_http_shell::blocking_pool::PoolError> {
    if is_read {
        pool.read(move || {
            crate::server::dispatch::entry::route(
                request,
                &ctx_for_work.as_context(),
                &ctx_for_work.repository_catalog,
            )
        })
        .await
    } else {
        pool.write(move || {
            let response = crate::server::dispatch::entry::route(
                request,
                &ctx_for_work.as_context(),
                &ctx_for_work.repository_catalog,
            );
            if (200..300).contains(&response.status) {
                if is_repo_mutation {
                    let version = ctx_for_work.repository_catalog.catalog_digest();
                    let payload = serde_json::json!({
                        "invalidated": true,
                        "version": version,
                    })
                    .to_string()
                    .into_bytes();
                    ctx_for_work.events.publish_repositories(version, payload);
                }
                ctx_for_work.events.wake_watcher();
            }
            response
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shell_request_to_internal_preserves_headers_and_does_not_forge_origin() -> Result<(), String>
    {
        let operator = crate::access::Principal {
            id: "local:operator".to_owned(),
            label: "Operator".to_owned(),
            role: crate::engine::Role::Operator,
            agent: None,
        };
        let without_origin = kiln_http_shell::HttpRequest {
            method: "POST".to_owned(),
            path: "/api/runs".to_owned(),
            query: Some("dry=1".to_owned()),
            body: b"{}".to_vec(),
            headers: vec![
                ("host".to_owned(), "localhost:9443".to_owned()),
                ("content-type".to_owned(), "application/json".to_owned()),
                ("x-kiln-proxy-key".to_owned(), "proxy-secret".to_owned()),
                ("x-kiln-principal".to_owned(), "op@example".to_owned()),
                ("x-github-delivery".to_owned(), "deliv-42".to_owned()),
                ("x-github-event".to_owned(), "push".to_owned()),
                ("x-hub-signature-256".to_owned(), "sha256=deadbeef".to_owned()),
                ("accept".to_owned(), "application/json".to_owned()),
                ("last-event-id".to_owned(), "99".to_owned()),
                ("authorization".to_owned(), "Bearer tok".to_owned()),
            ],
            authorization: Some("Bearer tok".to_owned()),
            if_none_match: Some("\"etag-1\"".to_owned()),
            keep_alive: true,
        };
        let Ok(internal) = super::shell_request_to_internal(without_origin) else {
            return Err(String::from("unique headers must convert cleanly"));
        };
        assert_eq!(internal.target, "/api/runs?dry=1");
        assert_eq!(
            crate::server::wire::framing::header(&internal, "host"),
            Some("localhost:9443")
        );
        assert_eq!(
            crate::server::wire::framing::header(&internal, "origin"),
            None
        );
        assert_eq!(
            crate::server::wire::framing::header(&internal, "x-kiln-proxy-key"),
            Some("proxy-secret")
        );
        assert_eq!(
            crate::server::wire::framing::header(&internal, "x-kiln-principal"),
            Some("op@example")
        );
        assert_eq!(
            crate::server::wire::framing::header(&internal, "x-github-delivery"),
            Some("deliv-42")
        );
        assert_eq!(
            crate::server::wire::framing::header(&internal, "x-github-event"),
            Some("push")
        );
        assert_eq!(
            crate::server::wire::framing::header(&internal, "x-hub-signature-256"),
            Some("sha256=deadbeef")
        );
        assert_eq!(
            crate::server::wire::framing::header(&internal, "accept"),
            Some("application/json")
        );
        assert_eq!(
            crate::server::wire::framing::header(&internal, "last-event-id"),
            Some("99")
        );
        assert_eq!(
            crate::server::wire::framing::header(&internal, "if-none-match"),
            Some("\"etag-1\"")
        );
        // Missing Origin on POST must be rejected by CSRF admission check.
        assert_eq!(
            crate::server::dispatch::bridge::api_admission(
                &internal,
                "https://localhost:9443",
                Some(&operator),
            ),
            Err((403, "origin_required"))
        );

        // Mismatched Origin on POST must also be rejected.
        let Ok(wrong_origin) = super::shell_request_to_internal(kiln_http_shell::HttpRequest {
            method: "POST".to_owned(),
            path: "/api/runs".to_owned(),
            query: None,
            body: b"{}".to_vec(),
            headers: vec![
                ("host".to_owned(), "localhost:9443".to_owned()),
                ("origin".to_owned(), "https://evil.example".to_owned()),
                ("content-type".to_owned(), "application/json".to_owned()),
            ],
            authorization: None,
            if_none_match: None,
            keep_alive: false,
        }) else {
            return Err(String::from("unique headers must convert cleanly"));
        };
        assert_eq!(
            crate::server::dispatch::bridge::api_admission(
                &wrong_origin,
                "https://localhost:9443",
                Some(&operator),
            ),
            Err((403, "origin_required"))
        );

        // Missing Content-Type on POST is not forged either.
        let Ok(no_ct) = super::shell_request_to_internal(kiln_http_shell::HttpRequest {
            method: "POST".to_owned(),
            path: "/api/runs".to_owned(),
            query: None,
            body: b"{}".to_vec(),
            headers: vec![
                ("host".to_owned(), "localhost:9443".to_owned()),
                ("origin".to_owned(), "https://localhost:9443".to_owned()),
            ],
            authorization: None,
            if_none_match: None,
            keep_alive: false,
        }) else {
            return Err(String::from("unique headers must convert cleanly"));
        };
        assert_eq!(
            crate::server::dispatch::bridge::api_admission(
                &no_ct,
                "https://localhost:9443",
                Some(&operator),
            ),
            Err((415, "json_required"))
        );

        // Negative: duplicate inbound headers (case-insensitive) fail closed with HTTP 400
        // instead of silently overwriting the header with an empty string.
        let dup_err = super::shell_request_to_internal(kiln_http_shell::HttpRequest {
            method: "POST".to_owned(),
            path: "/api/webhooks/github/demo".to_owned(),
            query: None,
            body: b"{}".to_vec(),
            headers: vec![
                ("X-Hub-Signature-256".to_owned(), "sha256=first".to_owned()),
                ("x-hub-signature-256".to_owned(), "sha256=second".to_owned()),
            ],
            authorization: None,
            if_none_match: None,
            keep_alive: false,
        });
        let Err(err_resp) = dup_err else {
            return Err(String::from(
                "duplicate headers must be rejected with HTTP 400",
            ));
        };
        assert_eq!(err_resp.status, 400);
        assert!(
            String::from_utf8_lossy(&err_resp.body).contains("duplicate_header"),
            "unexpected body: {}",
            String::from_utf8_lossy(&err_resp.body)
        );
        Ok(())
    }

    #[test]
    fn api_response_to_shell_forwards_raw_json_bytes_without_reencoding() {
        let raw = b"{  \"z\": 1, \"a\": [ true, false ] }".to_vec();
        let shell = super::api_response_to_shell(crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body: raw.clone(),
            download_name: None,
            headers: vec![("ETag", "\"rv-7\"".to_owned())],
        });
        assert_eq!(shell.status, 200);
        assert_eq!(shell.raw_json.as_deref().map(Vec::as_slice), Some(raw.as_slice()));
        assert_eq!(shell.body, serde_json::Value::Null);
        assert_eq!(shell.etag.as_deref(), Some("\"rv-7\""));
    }

    #[test]
    fn api_response_to_shell_preserves_binary_svg_atom_headers_and_security_headers() {
        let binary_payload = vec![0x00, 0xff, 0xfe, 0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let bin_shell = super::api_response_to_shell(crate::engine::ApiResponse {
            status: 200,
            content_type: "application/octet-stream",
            body: binary_payload.clone(),
            download_name: Some("dir/../artifact 1.bin".to_owned()),
            headers: vec![("Cache-Control", "private, max-age=60".to_owned())],
        });
        assert_eq!(bin_shell.status, 200);
        let Some(raw_body) = bin_shell.raw_body.as_deref() else {
            assert!(bin_shell.raw_body.is_some(), "expected raw_body");
            return;
        };
        assert_eq!(raw_body.0, "application/octet-stream");
        assert_eq!(raw_body.1, binary_payload);
        let headers = bin_shell.extra_headers();
        assert!(headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("content-disposition")
            && v == "attachment; filename=\"dir_.._artifact_1.bin\""));
        assert!(headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("cache-control")
            && v == "private, max-age=60"));
        assert!(headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("strict-transport-security")
            && v == "max-age=31536000"));
        assert!(headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("x-frame-options")
            && v == "DENY"));
        assert!(headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("referrer-policy")
            && v == "no-referrer"));
        assert!(headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-security-policy")));

        // SVG and Atom/RSS/OPML preserve exact Content-Type without text/plain clobbering.
        let svg_shell = super::api_response_to_shell(crate::engine::ApiResponse {
            status: 200,
            content_type: "image/svg+xml; charset=utf-8",
            body: b"<svg/>".to_vec(),
            download_name: None,
            headers: vec![("Content-Security-Policy", "default-src 'none'".to_owned())],
        });
        assert_eq!(
            svg_shell.raw_body.as_deref().map(|(ct, _)| ct.as_str()),
            Some("image/svg+xml; charset=utf-8")
        );
        let csp_count = svg_shell
            .extra_headers()
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("content-security-policy"))
            .count();
        assert_eq!(csp_count, 1, "custom CSP must replace default CSP without duplication");

        let atom_shell = super::api_response_to_shell(crate::engine::ApiResponse {
            status: 200,
            content_type: "application/atom+xml; charset=utf-8",
            body: b"<feed/>".to_vec(),
            download_name: None,
            headers: Vec::new(),
        });
        assert_eq!(
            atom_shell.raw_body.as_deref().map(|(ct, _)| ct.as_str()),
            Some("application/atom+xml; charset=utf-8")
        );
    }
}
