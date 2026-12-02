fn parse(bytes: &[u8]) -> Result<super::Request, super::HttpError> {
    super::read_request(&mut std::io::Cursor::new(bytes.to_vec()))
}

#[test]
// r[verify kiln.fleet.api.scenario.identity]
fn bounded_requests_parse_and_oversized_ones_are_refused() -> Result<(), String> {
    let request = parse(b"POST /v1/claims?x=1 HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\n\r\n{}")
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/claims");
    assert_eq!(request.body, b"{}");
    let get = parse(b"GET /v1/health HTTP/1.1\r\n\r\n").map_err(|error| format!("{error:?}"))?;
    assert!(get.body.is_empty());

    let oversized = format!(
        "POST /v1/claims HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        super::MAX_BODY_BYTES.saturating_add(1)
    );
    assert_eq!(
        parse(oversized.as_bytes()),
        Err(super::HttpError::PayloadTooLarge)
    );
    assert_eq!(
        parse(b"POST /v1/claims HTTP/1.1\r\n\r\n{}"),
        Err(super::HttpError::LengthRequired)
    );
    assert!(matches!(
        parse(b"POST /v1/claims HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"),
        Err(super::HttpError::Unsupported(_))
    ));
    assert!(matches!(
        parse(b"POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n"),
        Err(super::HttpError::Malformed(_))
    ));
    assert_eq!(
        parse(b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\n{}"),
        Err(super::HttpError::Closed)
    );
    assert!(matches!(
        parse(b"GET http://x/ HTTP/1.1\r\n\r\n"),
        Err(super::HttpError::Malformed(_))
    ));
    assert!(matches!(
        parse(b"GET / HTTP/2\r\n\r\n"),
        Err(super::HttpError::Unsupported(_))
    ));
    let mut huge = b"GET / HTTP/1.1\r\n".to_vec();
    huge.extend(std::iter::repeat_n(
        b'a',
        super::MAX_HEADER_BYTES.saturating_add(10),
    ));
    assert_eq!(parse(&huge), Err(super::HttpError::HeadersTooLarge));
    let many: String = (0..=super::MAX_HEADERS)
        .map(|index| format!("X-{index}: 1\r\n"))
        .collect();
    assert_eq!(
        parse(format!("GET / HTTP/1.1\r\n{many}\r\n").as_bytes()),
        Err(super::HttpError::HeadersTooLarge)
    );
    Ok(())
}

#[test]
fn responses_carry_length_and_close() -> Result<(), String> {
    let mut out = Vec::new();
    super::write_response(
        &mut out,
        &super::Response::new(201, serde_json::json!({"a": 1})),
    )
    .map_err(|error| error.to_string())?;
    let text = String::from_utf8(out).map_err(|error| error.to_string())?;
    assert!(text.starts_with("HTTP/1.1 201 Created\r\n"));
    assert!(text.contains("Content-Length: 7\r\n"));
    assert!(text.contains("Connection: close\r\n"));
    assert!(text.ends_with("{\"a\":1}"));
    Ok(())
}

#[test]
fn authorization_propagates_and_bearer_token_is_extracted() -> Result<(), String> {
    let req = parse(
        b"GET /v1/health HTTP/1.1\r\nHost: a\r\nAuthorization:   bEaReR  secret-token-1 \r\n\r\n",
    )
    .map_err(|error| format!("{error:?}"))?;
    assert_eq!(req.authorization.as_deref(), Some("bEaReR  secret-token-1"));
    assert_eq!(req.bearer_token(), Some("secret-token-1"));

    let missing = super::Request::new("GET".into(), "/v1/health".into(), None, Vec::new());
    assert_eq!(missing.bearer_token(), None);

    for raw in [
        "Basic dXNlcjpwYXNz",
        "Bearer ",
        "Bearer    ",
        "Bearertok",
        "Bearer",
    ] {
        let mut r = super::Request::new("GET".into(), "/".into(), None, Vec::new());
        r.authorization = Some(raw.to_owned());
        assert_eq!(r.bearer_token(), None, "unexpected token for {raw:?}");
    }
    Ok(())
}

#[test]
fn if_none_match_and_304_etag_roundtrip_cleanly() -> Result<(), String> {
    let req = parse(b"GET /v1/snapshot HTTP/1.1\r\nHost: a\r\niF-nOnE-mAtCh:  \"rv-42\" \r\n\r\n")
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(req.if_none_match.as_deref(), Some("\"rv-42\""));
    assert!(req.matches_etag("\"rv-42\""));
    assert!(req.matches_etag("W/\"rv-42\""));
    assert!(!req.matches_etag("\"rv-43\""));

    let mut list_req = super::Request::new("GET".into(), "/v1/snapshot".into(), None, Vec::new());
    list_req.if_none_match = Some("\"rv-1\", W/\"rv-42\"".to_owned());
    assert!(list_req.matches_etag("\"rv-42\""));

    let mut out = Vec::new();
    super::write_response(&mut out, &super::Response::not_modified("\"rv-42\""))
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8(out).map_err(|error| error.to_string())?;
    assert!(text.starts_with("HTTP/1.1 304 Not Modified\r\n"), "{text}");
    assert!(text.contains("ETag: \"rv-42\"\r\n"), "{text}");
    assert!(
        text.ends_with("\r\n\r\n"),
        "304 must have empty body: {text}"
    );
    Ok(())
}
