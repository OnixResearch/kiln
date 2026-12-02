pub(super) fn parse(bytes: &[u8]) -> Result<crate::server::wire::framing::Request, u16> {
    crate::server::wire::framing::read_request(&mut std::io::Cursor::new(bytes), 1024, 16)
}

#[test]
fn fleet_event_cursor_is_one_exact_identity() {
    let identity = "a".repeat(64);
    assert_eq!(
        crate::server::bus::sse::event_after("/api/fleet/events"),
        Ok(None)
    );
    assert_eq!(
        crate::server::bus::sse::event_after(&format!("/api/fleet/events?after={identity}")),
        Ok(Some(identity.clone()))
    );
    for target in [
        "/api/fleet/events?after=0".to_string(),
        format!("/api/fleet/events?after={identity}&after={identity}"),
        format!("/api/fleet/events?after={identity}&other=2"),
        "/api/fleet/events?after".to_string(),
        "/api/fleet/events?after=".to_string(),
        "/api/fleet/events?before=1".to_string(),
        format!("/api/fleet/events?after={}", "A".repeat(64)),
        format!("/api/fleet/events?after={}", "a".repeat(63)),
    ] {
        assert_eq!(
            crate::server::bus::sse::event_after(&target),
            Err(()),
            "{target}"
        );
    }
}

// r[verify kiln.web.authentication.scenario.denied]
#[test]
fn framing_accepts_one_bounded_json_request_and_rejects_ambiguous_bodies() {
    let request = parse(b"POST /api/projects HTTP/1.1\r\nHost: localhost:8443\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(request.body, b"{}");
    for bytes in [
        b"POST /api/projects HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}".as_slice(),
        b"POST /api/projects HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n",
        b"GET /api/runs HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer a\r\nAuthorization: Bearer b\r\n\r\n",
        b"GET / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\n\r\nx",
        b"GET / HTTP/1.1\r\nHost: localhost\r\n folded: value\r\n\r\n",
        b"POST /api/projects HTTP/1.1\r\nHost: localhost\r\nContent-Length: +2\r\n\r\n{}",
        b"GET /api/session HTTP/1.1\r\nHost: localhost\r\nX-Kiln-Principal: tailscale:1\r\nx-kiln-principal: tailscale:2\r\n\r\n",
        b"POST /api/triggers/github HTTP/1.1\r\nHost: localhost\r\nX-GitHub-Delivery: first\r\nX-GitHub-Delivery: second\r\nContent-Length: 2\r\n\r\n{}",
        b"POST /api/triggers/github HTTP/1.1\r\nHost: localhost\r\nX-Hub-Signature-256: first\r\nx-hub-signature-256: second\r\nContent-Length: 2\r\n\r\n{}",
    ] {
        assert!(parse(bytes).is_err());
    }
    assert_eq!(
        parse(b"POST /api/projects HTTP/1.1\r\nHost: localhost\r\nContent-Length: 17\r\n\r\n")
            .err(),
        Some(413)
    );
    assert_eq!(
        crate::server::wire::framing::read_request(
            &mut std::io::Cursor::new(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n"),
            16,
            16,
        )
        .err(),
        Some(431)
    );
}

// r[verify kiln.web.authentication.scenario.operator] r[verify kiln.web.authentication.scenario.denied]
// r[verify kiln.web.network.boundaries]
#[test]
fn viewer_reads_but_never_mutates_and_writes_require_exact_origin() {
    let viewer = crate::access::Principal {
        id: "viewer:reader".into(),
        label: "Reader".into(),
        role: crate::engine::Role::Viewer,
        agent: None,
    };
    let operator = crate::access::Principal {
        role: crate::engine::Role::Operator,
        ..viewer.clone()
    };
    let read = parse(b"GET /api/runs HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        crate::server::dispatch::bridge::api_admission(&read, "https://localhost", Some(&viewer)),
        Ok(())
    );
    assert_eq!(
        crate::server::dispatch::bridge::api_admission(&read, "https://localhost", None),
        Err((401, "unauthorized"))
    );
    let mut write = parse(b"POST /api/runs HTTP/1.1\r\nHost: localhost\r\nOrigin: https://localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        crate::server::dispatch::bridge::api_admission(
            &write,
            "https://localhost",
            Some(&operator)
        ),
        Ok(())
    );
    assert_eq!(
        crate::server::dispatch::bridge::api_admission(&write, "https://localhost", Some(&viewer)),
        Err((403, "operator_required"))
    );
    write.headers.remove("origin");
    assert_eq!(
        crate::server::dispatch::bridge::api_admission(
            &write,
            "https://localhost",
            Some(&operator)
        ),
        Err((403, "origin_required"))
    );
    write
        .headers
        .insert("origin".into(), "https://foreign.example".into());
    assert_eq!(
        crate::server::dispatch::bridge::api_admission(
            &write,
            "https://localhost",
            Some(&operator)
        ),
        Err((403, "origin_required"))
    );
}

#[test]
fn review_collaboration_does_not_grant_ci_operator_or_cross_origin_access() {
    let reviewer = crate::access::Principal {
        id: "viewer:reviewer".into(),
        label: "Reviewer".into(),
        role: crate::engine::Role::Viewer,
        agent: None,
    };
    let mut request = parse(b"POST /api/code-review/commands HTTP/1.1\r\nHost: localhost\r\nOrigin: https://localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        crate::server::dispatch::bridge::api_admission(
            &request,
            "https://localhost",
            Some(&reviewer)
        ),
        Ok(())
    );
    for target in [
        "/api/runs",
        "/api/projects",
        "/api/code-review/commands?bypass=1",
        "/api/code-review/commands/extra",
    ] {
        request.target = target.into();
        assert_eq!(
            crate::server::dispatch::bridge::api_admission(
                &request,
                "https://localhost",
                Some(&reviewer)
            ),
            Err((403, "operator_required"))
        );
    }
    request.target = "/api/code-review/commands".into();
    request
        .headers
        .insert("origin".into(), "https://foreign.example".into());
    assert_eq!(
        crate::server::dispatch::bridge::api_admission(
            &request,
            "https://localhost",
            Some(&reviewer)
        ),
        Err((403, "origin_required"))
    );
    assert_eq!(
        crate::server::dispatch::bridge::api_admission(&request, "https://localhost", None),
        Err((401, "unauthorized"))
    );
}

#[test]
fn only_exact_registered_trigger_path_can_enter_signed_ingress() {
    let raw =
        b"POST /api/triggers/github HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}";
    let mut request = parse(raw).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        crate::server::wire::framing::trigger_id(&request),
        Some("github")
    );
    for target in [
        "/api/triggers/",
        "/api/triggers/github/extra",
        "/api/triggers/github?bypass=1",
        "/api/runs",
    ] {
        request.target = target.into();
        assert_eq!(crate::server::wire::framing::trigger_id(&request), None);
    }
    request.target = "/api/triggers/github".into();
    request.method = "GET".into();
    assert_eq!(crate::server::wire::framing::trigger_id(&request), None);
    request
        .headers
        .insert("x-kiln-role".into(), "operator".into());
    assert!(crate::server::wire::framing::forbidden_identity(&request));
}
