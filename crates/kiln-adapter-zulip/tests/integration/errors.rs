//! HTTP client retry, auth denial, malformed JSON, oversized response, and secret-file failure tests.

use kiln_adapter_zulip::ZulipMessageTransport as _;

fn assert_retry_429_and_503(key_file: &std::path::Path) {
    let responses = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(
        vec![
            super::harness::MockResponse::json(
                429,
                &serde_json::json!({ "result": "error", "code": "RATE_LIMIT_HIT", "msg": "slow down", "retry-after": 0.02 }),
            )
            .with_header("Retry-After", "0.02"),
            super::harness::MockResponse::raw(503, "temporarily unavailable"),
            super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "result": "success", "id": 4242 }),
            ),
        ],
    )));
    let retry_server = super::harness::MockHttpServer::start(Box::new(move |_| {
        responses
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .pop_front()
            .unwrap_or_else(|| super::harness::MockResponse::raw(500, "empty"))
    }));

    let cfg = super::build_local_config(retry_server.url(), key_file.to_path_buf());
    let client =
        kiln_adapter_zulip::ZulipHttpClient::from_config(cfg).unwrap_or_else(|_| unreachable!());
    let receipt = client
        .send_stream_message("kiln-announce", "fleet", "hello")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(receipt.id, 4242);
    assert_eq!(retry_server.recorded().len(), 3);
}

fn assert_auth_and_preflight_denials(key_file: &std::path::Path) {
    let auth_server = super::harness::MockHttpServer::start(Box::new(|_| {
        super::harness::MockResponse::json(
            401,
            &serde_json::json!({ "result": "error", "msg": "Invalid API key" }),
        )
    }));
    let auth_client = kiln_adapter_zulip::ZulipHttpClient::from_config(super::build_local_config(
        auth_server.url(),
        key_file.to_path_buf(),
    ))
    .unwrap_or_else(|_| unreachable!());
    let auth_err = auth_client
        .send_stream_message("kiln-announce", "fleet", "hello")
        .err()
        .unwrap_or_else(|| unreachable!());
    assert!(matches!(
        auth_err,
        kiln_adapter_zulip::ZulipError::AuthDenied { status: 401, .. }
    ));
    assert_eq!(auth_server.recorded().len(), 1);

    assert!(matches!(
        auth_client.send_stream_message("kiln-announce", &"t".repeat(61), "ok"),
        Err(kiln_adapter_zulip::ZulipError::PayloadTooLarge { field: "topic", .. })
    ));
    assert!(matches!(
        auth_client.send_stream_message("kiln-announce", "ok", &"m".repeat(10_001)),
        Err(kiln_adapter_zulip::ZulipError::PayloadTooLarge {
            field: "content",
            ..
        })
    ));
}

#[test]
fn http_client_handles_rate_limit_429_auth_401_transient_503_malformed_and_oversized() {
    let dir = tempfile::TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = super::write_temp_secret(&dir, "zulip.key", "secret-token");

    assert_retry_429_and_503(&key_file);
    assert_auth_and_preflight_denials(&key_file);

    let bad_json_server = super::harness::MockHttpServer::start(Box::new(|_| {
        super::harness::MockResponse::raw(200, "{not valid json")
    }));
    let bad_json_client = kiln_adapter_zulip::ZulipHttpClient::from_config(
        super::build_local_config(bad_json_server.url(), key_file.clone()),
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        bad_json_client.send_stream_message("kiln-announce", "fleet", "hello"),
        Err(kiln_adapter_zulip::ZulipError::MalformedResponse { .. })
    ));

    let huge_body = "x".repeat(5_000);
    let huge_server = super::harness::MockHttpServer::start(Box::new(move |_| {
        super::harness::MockResponse::raw(200, huge_body.clone())
    }));
    let mut small_cap_cfg = super::build_local_config(huge_server.url(), key_file.clone());
    small_cap_cfg.limits.max_response_bytes = 4_096;
    let small_cap_client = kiln_adapter_zulip::ZulipHttpClient::from_config(small_cap_cfg)
        .unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        small_cap_client.send_stream_message("kiln-announce", "fleet", "hello"),
        Err(kiln_adapter_zulip::ZulipError::ResponseTooLarge { max: 4_096 })
    ));

    assert!(matches!(
        kiln_adapter_zulip::load_secret_file(std::path::Path::new("/nonexistent/kiln/secret.key")),
        Err(kiln_adapter_zulip::ZulipError::SecretLoad { .. })
    ));
    let empty_key = super::write_temp_secret(&dir, "empty.key", "   \n");
    assert!(matches!(
        kiln_adapter_zulip::load_secret_file(&empty_key),
        Err(kiln_adapter_zulip::ZulipError::SecretLoad { .. })
    ));
}
