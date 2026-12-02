use std::io::{BufRead as _, Write as _};

// r[verify kiln.sdlc.guest_move]
#[test]
fn guest_move_bridge_enforces_operator_role_and_refuses_restricted_projection() {
    let viewer = crate::access::Principal {
        id: "viewer:reader".into(),
        label: "Reader".into(),
        role: crate::engine::Role::Viewer,
        agent: None,
    };
    let worker = crate::access::Principal {
        id: "worker:w".into(),
        label: "Worker".into(),
        role: crate::engine::Role::Worker,
        agent: None,
    };
    let operator = crate::access::Principal {
        id: "local:operator".into(),
        label: "Operator".into(),
        role: crate::engine::Role::Operator,
        agent: None,
    };
    let get_req = super::one::parse(
        b"GET /api/fleet/placement/guest-move HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .unwrap_or_else(|_| unreachable!());
    let post_req = super::one::parse(
        b"POST /api/fleet/placement/guest-move/plan HTTP/1.1\r\nHost: localhost\r\nOrigin: https://localhost:9443\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
    )
    .unwrap_or_else(|_| unreachable!());

    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&get_req, false, None, &viewer).err(),
        Some((403, "fleet_operator"))
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&post_req, false, None, &viewer).err(),
        Some((403, "fleet_operator"))
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&get_req, false, None, &worker).err(),
        Some((403, "fleet_operator"))
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&get_req, false, None, &operator)
            .map(|r| r.status),
        Ok(503)
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&post_req, false, None, &operator)
            .map(|r| r.status),
        Ok(503)
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&get_req, true, None, &operator).err(),
        Some((403, "fleet_projection_forbidden"))
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&post_req, true, None, &operator).err(),
        Some((403, "fleet_projection_forbidden"))
    );
}

fn spawn_etag_capture_listener() -> (std::net::SocketAddr, std::thread::JoinHandle<Vec<String>>) {
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!("listener"));
    let address = listener
        .local_addr()
        .unwrap_or_else(|_| unreachable!("address"));
    let handle = std::thread::spawn(move || {
        let mut captured = Vec::with_capacity(2);
        for step in 0..2 {
            let (stream, _) = listener.accept().unwrap_or_else(|_| unreachable!("accept"));
            let mut reader = std::io::BufReader::new(
                stream.try_clone().unwrap_or_else(|_| unreachable!("clone")),
            );
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                reader
                    .read_line(&mut line)
                    .unwrap_or_else(|_| unreachable!("header"));
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                headers.push_str(&line);
            }
            captured.push(headers);
            let response: &[u8] = if step == 0 {
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"rv-9\"\r\nContent-Length: 8\r\nConnection: close\r\n\r\n{\"rv\":9}"
            } else {
                b"HTTP/1.1 304 Not Modified\r\nETag: \"rv-9\"\r\nConnection: close\r\n\r\n"
            };
            stream
                .try_clone()
                .unwrap_or_else(|_| unreachable!("response"))
                .write_all(response)
                .unwrap_or_else(|_| unreachable!("write"));
        }
        captured
    });
    (address, handle)
}

fn assert_captured_etag_headers(captured: &[String]) {
    let first = captured
        .first()
        .unwrap_or_else(|| unreachable!("first"))
        .to_ascii_lowercase();
    assert!(first.contains("authorization: bearer kiln_abc\r\n"));
    let second = captured
        .get(1)
        .unwrap_or_else(|| unreachable!("second"))
        .to_ascii_lowercase();
    assert!(second.contains("authorization: bearer kiln_abc\r\n"));
    assert!(second.contains("if-none-match: \"rv-9\"\r\n"));
}

#[test]
fn fleet_bridge_call_forwards_if_none_match_authorization_etag_and_304() {
    let (address, upstream) = spawn_etag_capture_listener();
    let client = crate::fleet::Client::new(&crate::fleet::FleetProfile {
        schema: crate::fleet::FLEET_PROFILE_SCHEMA.into(),
        address: address.to_string(),
        timeout_ms: 1_000,
        max_response_bytes: crate::fleet::MIN_FLEET_RESPONSE_BYTES,
    })
    .unwrap_or_else(|_| unreachable!("fleet client"));
    let viewer = crate::access::Principal {
        id: "viewer:v".into(),
        label: "Viewer".into(),
        role: crate::engine::Role::Viewer,
        agent: None,
    };

    let req_initial = super::one::parse(
        b"GET /api/fleet/whoami HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer kiln_abc\r\n\r\n",
    )
    .unwrap_or_else(|_| unreachable!());
    let resp_initial = crate::server::dispatch::bridge::fleet_bridge_call(
        &req_initial,
        false,
        Some(&client),
        &viewer,
    )
    .unwrap_or_else(|_| unreachable!("200 response"));
    assert_eq!(resp_initial.status, 200);
    assert!(
        resp_initial
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("etag") && v == "\"rv-9\"")
    );

    let req_cached = super::one::parse(
        b"GET /api/fleet/work?mine=true HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer kiln_abc\r\nIf-None-Match: \"rv-9\"\r\n\r\n",
    )
    .unwrap_or_else(|_| unreachable!());
    let resp_cached = crate::server::dispatch::bridge::fleet_bridge_call(
        &req_cached,
        false,
        Some(&client),
        &viewer,
    )
    .unwrap_or_else(|_| unreachable!("304 response"));
    assert_eq!(resp_cached.status, 304);
    assert!(resp_cached.body.is_empty());
    let shell_resp = crate::server::wire::asyncnet::convert::api_response_to_shell(resp_cached);
    assert_eq!(shell_resp.status, 304);
    assert_eq!(shell_resp.etag.as_deref(), Some("\"rv-9\""));

    let windows_req = super::one::parse(
        b"GET /api/fleet/windows?machine=aspen3 HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(
            &windows_req,
            true,
            Some(&client),
            &viewer
        )
        .err(),
        Some((403, "fleet_projection_forbidden"))
    );

    let captured = upstream.join().unwrap_or_else(|_| unreachable!("upstream"));
    assert_captured_etag_headers(&captured);
}
