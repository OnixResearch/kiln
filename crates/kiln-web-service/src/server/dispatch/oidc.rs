//! Public OIDC discovery and JWKS metadata proxy to `kiln-fleet`.
//!
//! `kiln-fleet` already serves `GET /.well-known/openid-configuration`,
//! `GET /.well-known/jwks.json`, and `GET /jwks.json` as public JSON metadata.
//! This module forwards read-only requests for those exact paths directly to
//! the configured loopback `kiln-fleet` client without requiring session auth.

pub(crate) const DISCOVERY_PATH: &str = "/.well-known/openid-configuration";
pub(crate) const WELL_KNOWN_JWKS_PATH: &str = "/.well-known/jwks.json";
pub(crate) const ROOT_JWKS_PATH: &str = "/jwks.json";

/// Pure matcher returning the canonical upstream path when `target` addresses
/// one of the three public OIDC discovery / JWKS endpoints.
#[must_use]
pub(crate) fn match_oidc_well_known_path(target: &str) -> Option<&'static str> {
    let path = target.split_once('?').map_or(target, |(p, _)| p);
    match path {
        DISCOVERY_PATH => Some(DISCOVERY_PATH),
        WELL_KNOWN_JWKS_PATH => Some(WELL_KNOWN_JWKS_PATH),
        ROOT_JWKS_PATH => Some(ROOT_JWKS_PATH),
        _ => None,
    }
}

/// Forward a public OIDC discovery or JWKS request to `kiln-fleet`.
#[must_use]
pub(crate) fn proxy_oidc_well_known(
    request: &crate::server::wire::framing::Request,
    fleet: Option<&crate::fleet::Client>,
    upstream_path: &'static str,
) -> crate::engine::ApiResponse {
    if request.method != "GET" && request.method != "HEAD" {
        return crate::server::wire::framing::error_response(405, "method_denied");
    }
    if !request.body.is_empty() {
        return crate::server::wire::framing::error_response(400, "oidc_body_denied");
    }
    let Some(client) = fleet else {
        return crate::server::wire::framing::error_response(503, "fleet_unavailable");
    };
    let forward_headers = crate::fleet::ForwardHeaders {
        if_none_match: crate::server::wire::framing::header(request, "if-none-match"),
        authorization: None,
    };
    match client.call_with_headers("GET", upstream_path, None, forward_headers) {
        Ok(reply) => {
            let mut headers = vec![("Cache-Control", "no-store".to_owned())];
            if let Some(etag) = reply.etag {
                headers.push(("ETag", etag));
            }
            let body = if request.method == "HEAD" {
                Vec::new()
            } else {
                reply.body
            };
            crate::engine::ApiResponse {
                status: reply.status,
                content_type: reply.content_type,
                body,
                download_name: None,
                headers,
            }
        }
        Err(()) => crate::server::wire::framing::error_response(503, "fleet_unavailable"),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    use super::{
        DISCOVERY_PATH, ROOT_JWKS_PATH, WELL_KNOWN_JWKS_PATH, match_oidc_well_known_path,
        proxy_oidc_well_known,
    };

    fn make_request(
        method: &str,
        target: &str,
        body: Vec<u8>,
    ) -> crate::server::wire::framing::Request {
        crate::server::wire::framing::Request {
            method: method.to_owned(),
            target: target.to_owned(),
            headers: std::collections::BTreeMap::from([(
                "host".to_owned(),
                "kiln.blr.dev".to_owned(),
            )]),
            body,
        }
    }

    fn spawn_mock_oidc_upstream(
        expected_calls: usize,
    ) -> Result<(std::net::SocketAddr, std::thread::JoinHandle<Vec<String>>), String> {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind: {e}"))?;
        let addr = listener.local_addr().map_err(|e| format!("addr: {e}"))?;
        let handle = std::thread::spawn(move || {
            let mut seen_paths = Vec::with_capacity(expected_calls);
            for _ in 0..expected_calls {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let slice = buf.get(..n).unwrap_or(&[]);
                let req_str = String::from_utf8_lossy(slice);
                let first_line = req_str.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("").to_owned();
                seen_paths.push(format!("{method} {path}"));
                let body = match path.as_str() {
                    DISCOVERY_PATH => {
                        r#"{"issuer":"https://kiln.blr.dev","jwks_uri":"https://kiln.blr.dev/.well-known/jwks.json"}"#
                    }
                    WELL_KNOWN_JWKS_PATH | ROOT_JWKS_PATH => {
                        r#"{"keys":[{"kty":"OKP","crv":"Ed25519","kid":"k1"}]}"#
                    }
                    _ => r#"{"error":"not_found"}"#,
                };
                let status = if matches!(
                    path.as_str(),
                    DISCOVERY_PATH | WELL_KNOWN_JWKS_PATH | ROOT_JWKS_PATH
                ) {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
            seen_paths
        });
        Ok((addr, handle))
    }

    fn fleet_client_for(addr: std::net::SocketAddr) -> Result<crate::fleet::Client, String> {
        crate::fleet::Client::new(&crate::fleet::FleetProfile {
            schema: crate::fleet::FLEET_PROFILE_SCHEMA.into(),
            address: addr.to_string(),
            timeout_ms: 1_000,
            max_response_bytes: crate::fleet::MIN_FLEET_RESPONSE_BYTES,
        })
    }

    #[test]
    fn matches_exact_oidc_paths_and_rejects_non_matching_targets() {
        assert_eq!(
            match_oidc_well_known_path("/.well-known/openid-configuration"),
            Some(DISCOVERY_PATH)
        );
        assert_eq!(
            match_oidc_well_known_path("/.well-known/openid-configuration?v=1"),
            Some(DISCOVERY_PATH)
        );
        assert_eq!(
            match_oidc_well_known_path("/.well-known/jwks.json"),
            Some(WELL_KNOWN_JWKS_PATH)
        );
        assert_eq!(
            match_oidc_well_known_path("/jwks.json"),
            Some(ROOT_JWKS_PATH)
        );
        // Negative cases
        assert_eq!(match_oidc_well_known_path("/.well-known/other"), None);
        assert_eq!(match_oidc_well_known_path("/jwks.json/extra"), None);
        assert_eq!(match_oidc_well_known_path("/api/jwks.json"), None);
        assert_eq!(match_oidc_well_known_path("/openid-configuration"), None);
        assert_eq!(match_oidc_well_known_path(""), None);
    }

    #[test]
    fn proxies_all_three_oidc_paths_and_head_without_auth() -> Result<(), String> {
        let (addr, handle) = spawn_mock_oidc_upstream(4)?;
        let client = fleet_client_for(addr)?;

        for (target, expected_snippet) in [
            (DISCOVERY_PATH, "\"issuer\":\"https://kiln.blr.dev\""),
            (WELL_KNOWN_JWKS_PATH, "\"kid\":\"k1\""),
            (ROOT_JWKS_PATH, "\"kid\":\"k1\""),
        ] {
            let path = match_oidc_well_known_path(target)
                .ok_or_else(|| format!("expected match for {target}"))?;
            let req = make_request("GET", target, Vec::new());
            let resp = proxy_oidc_well_known(&req, Some(&client), path);
            assert_eq!(resp.status, 200, "target={target}");
            assert_eq!(resp.content_type, crate::fleet::JSON_CONTENT_TYPE);
            let body = String::from_utf8_lossy(&resp.body);
            assert!(
                body.contains(expected_snippet),
                "target={target}, body={body}"
            );
        }

        let head_req = make_request("HEAD", DISCOVERY_PATH, Vec::new());
        let head_resp = proxy_oidc_well_known(&head_req, Some(&client), DISCOVERY_PATH);
        assert_eq!(head_resp.status, 200);
        assert_eq!(head_resp.content_type, crate::fleet::JSON_CONTENT_TYPE);
        assert!(head_resp.body.is_empty());

        let seen = handle
            .join()
            .map_err(|_| "mock upstream thread panicked".to_owned())?;
        assert_eq!(
            seen,
            vec![
                "GET /.well-known/openid-configuration",
                "GET /.well-known/jwks.json",
                "GET /jwks.json",
                "GET /.well-known/openid-configuration",
            ]
        );
        Ok(())
    }

    #[test]
    fn rejects_non_get_methods_and_returns_503_when_fleet_unavailable() {
        for method in ["POST", "PUT", "DELETE", "PATCH"] {
            for path in [DISCOVERY_PATH, WELL_KNOWN_JWKS_PATH, ROOT_JWKS_PATH] {
                let req = make_request(method, path, Vec::new());
                let resp = proxy_oidc_well_known(&req, None, path);
                assert_eq!(resp.status, 405, "method={method} path={path}");
                assert!(
                    String::from_utf8_lossy(&resp.body).contains("method_denied"),
                    "method={method} path={path}"
                );
            }
        }

        let body_req = make_request("GET", DISCOVERY_PATH, b"{}".to_vec());
        let body_resp = proxy_oidc_well_known(&body_req, None, DISCOVERY_PATH);
        assert_eq!(body_resp.status, 400);

        let unavail_req = make_request("GET", DISCOVERY_PATH, Vec::new());
        let unavail_resp = proxy_oidc_well_known(&unavail_req, None, DISCOVERY_PATH);
        assert_eq!(unavail_resp.status, 503);
        assert!(String::from_utf8_lossy(&unavail_resp.body).contains("fleet_unavailable"));
    }
}
