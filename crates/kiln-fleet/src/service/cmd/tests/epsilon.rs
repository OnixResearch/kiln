//! Unit tests for `check-config` parsing and end-to-end exit codes.

#[test]
fn parses_check_config_options_and_rejects_invalid() {
    let parsed = super::super::decode::options::parse_check_config(&super::args(&[
        "--config",
        "/etc/kiln/fleet.json",
        "--inventory",
        "/etc/kiln/inventory.json",
        "--enrollment",
        "/etc/kiln/enrollment.json",
        "--skip-path-existence",
    ]));
    assert_eq!(
        parsed,
        Ok(super::super::args::CheckConfigOptions {
            config: std::path::PathBuf::from("/etc/kiln/fleet.json"),
            inventory: Some(std::path::PathBuf::from("/etc/kiln/inventory.json")),
            enrollment: Some(std::path::PathBuf::from("/etc/kiln/enrollment.json")),
            should_skip_path_existence: true,
        })
    );

    let minimal = super::super::decode::options::parse_check_config(&super::args(&[
        "--config",
        "/etc/kiln/fleet.json",
    ]));
    assert_eq!(
        minimal,
        Ok(super::super::args::CheckConfigOptions {
            config: std::path::PathBuf::from("/etc/kiln/fleet.json"),
            inventory: None,
            enrollment: None,
            should_skip_path_existence: false,
        })
    );

    assert!(super::super::decode::options::parse_check_config(&super::args(&[])).is_err());
    assert!(
        super::super::decode::options::parse_check_config(&super::args(&["--config"])).is_err()
    );
    assert!(
        super::super::decode::options::parse_check_config(&super::args(&[
            "--config",
            "/a.json",
            "--skip-path-existence",
            "--skip-path-existence",
        ]))
        .is_err()
    );
    assert!(
        super::super::decode::options::parse_check_config(&super::args(&[
            "--config", "/a.json", "--bogus",
        ]))
        .is_err()
    );
}

fn write_check_config_fixtures(dir: &std::path::Path) -> (String, String, String) {
    let cfg_path = dir.join("fleet.json");
    let inv_path = dir.join("inventory.json");
    let enr_path = dir.join("enrollment.json");

    let mut cfg = crate::config::tests_fixture_for_cli();
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert(
            "cairn_roots".into(),
            serde_json::json!({ "onixresearch/kiln": "/nonexistent/sandbox/kiln" }),
        );
    }
    std::fs::write(
        &cfg_path,
        serde_json::to_vec(&cfg).unwrap_or_else(|error| unreachable!("{error}")),
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    std::fs::write(
        &inv_path,
        serde_json::json!({
            "schema": "kiln.fleet-inventory.v1",
            "executable": "/run/current-system/sw/bin/hc",
            "session": "kiln",
            "environment": { "home": "/home/kiln", "path": "/run/current-system/sw/bin" },
            "machines": [{
                "label": "britton-desktop",
                "worktree_root": "/home/kiln/worktrees",
                "repositories": { "OnixResearch/kiln": "/home/kiln/kiln" },
                "agents": [{ "kind": "omp", "slots": 1 }]
            }]
        })
        .to_string(),
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    std::fs::write(
        &enr_path,
        br#"{"repositories":["OnixResearch/kiln"],"actors":["britton-desktop"]}"#,
    )
    .unwrap_or_else(|error| unreachable!("{error}"));

    (
        cfg_path.to_string_lossy().into_owned(),
        inv_path.to_string_lossy().into_owned(),
        enr_path.to_string_lossy().into_owned(),
    )
}

#[test]
fn validates_check_config_end_to_end_exit_codes() {
    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let (cfg_s, inv_s, enr_s) = write_check_config_fixtures(dir.path());
    assert_eq!(
        super::super::main_with(&super::args(&[
            "check-config",
            "--config",
            &cfg_s,
            "--inventory",
            &inv_s,
            "--enrollment",
            &enr_s,
            "--skip-path-existence",
        ])),
        super::super::EXIT_OK
    );

    let bad_enr = dir.path().join("bad-enrollment.json");
    std::fs::write(&bad_enr, br#"{"repositories":["bad"],"actors":[]}"#)
        .unwrap_or_else(|error| unreachable!("{error}"));
    let bad_enr_s = bad_enr.to_string_lossy().into_owned();
    assert_eq!(
        super::super::main_with(&super::args(&[
            "check-config",
            "--config",
            &cfg_s,
            "--enrollment",
            &bad_enr_s,
            "--skip-path-existence",
        ])),
        super::super::EXIT_REFUSED
    );

    assert_eq!(
        super::super::main_with(&super::args(&["check-config"])),
        super::super::EXIT_USAGE
    );
}

#[test]
fn parses_report_status_from_file_stdin_and_rejects_invalid() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let body_path = dir.path().join("status.json");
    std::fs::write(
        &body_path,
        br#"{"observed_rev":"rev-1","observed_generation":42}"#,
    )
    .map_err(|error| error.to_string())?;
    let body_path_s = body_path.to_string_lossy().into_owned();
    let iroh_url = format!("iroh://{}@127.0.0.1:9421", "a".repeat(64));

    // Reading from --body-file with an iroh:// --server URL.
    let mut empty_stdin = std::io::Cursor::new(Vec::<u8>::new());
    let (flags, host, body) = super::super::actions::parse_report_status(
        &super::args(&[
            "--machine",
            "aspen1",
            "--body-file",
            &body_path_s,
            "--server",
            &iroh_url,
        ]),
        &mut empty_stdin,
    )
    .map_err(|err| err.0)?;
    assert_eq!(host, "aspen1");
    assert_eq!(
        flags.get("--server").map(String::as_str),
        Some(iroh_url.as_str())
    );
    assert_eq!(
        body,
        serde_json::json!({ "observed_rev": "rev-1", "observed_generation": 42 })
    );

    // Reading from stdin when --body-file is omitted.
    let mut stdin_omitted = std::io::Cursor::new(br#"{"observed_rev":"stdin-1"}"#.as_slice());
    let (_, host_stdin, body_stdin) = super::super::actions::parse_report_status(
        &super::args(&["--machine", "aspen2"]),
        &mut stdin_omitted,
    )
    .map_err(|err| err.0)?;
    assert_eq!(host_stdin, "aspen2");
    assert_eq!(body_stdin, serde_json::json!({ "observed_rev": "stdin-1" }));

    // Reading from stdin when --body-file is "-".
    let mut stdin_dash = std::io::Cursor::new(br#"{"observed_rev":"stdin-dash"}"#.as_slice());
    let (_, host_dash, body_dash) = super::super::actions::parse_report_status(
        &super::args(&["--machine", "aspen3", "--body-file", "-"]),
        &mut stdin_dash,
    )
    .map_err(|err| err.0)?;
    assert_eq!(host_dash, "aspen3");
    assert_eq!(
        body_dash,
        serde_json::json!({ "observed_rev": "stdin-dash" })
    );

    // Invalid inputs must fail cleanly with Usage.
    let mut valid_stdin = std::io::Cursor::new(br#"{"ok":true}"#.as_slice());
    assert!(
        super::super::actions::parse_report_status(&super::args(&[]), &mut valid_stdin).is_err()
    );
    assert!(
        super::super::actions::parse_report_status(
            &super::args(&["--machine", "../bad"]),
            &mut valid_stdin,
        )
        .is_err()
    );
    assert!(
        super::super::actions::parse_report_status(
            &super::args(&[
                "--machine",
                "aspen1",
                "--body-file",
                "/nonexistent/status.json"
            ]),
            &mut valid_stdin,
        )
        .is_err()
    );
    for invalid_payload in [
        b"{not-json".as_slice(),
        b"[1,2]",
        b"\"text\"",
        b"42",
        b"null",
    ] {
        let mut reader = std::io::Cursor::new(invalid_payload);
        assert!(
            super::super::actions::parse_report_status(
                &super::args(&["--machine", "aspen1"]),
                &mut reader,
            )
            .is_err(),
            "payload {:?} must be rejected",
            String::from_utf8_lossy(invalid_payload)
        );
    }
    Ok(())
}

#[test]
fn report_status_end_to_end_invokes_machine_status_endpoint() -> Result<(), String> {
    use std::io::Write as _;

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let body_path = dir.path().join("payload.json");
    let expected_body = serde_json::json!({
        "observed_rev": "rev-e2e",
        "observed_generation": 7,
    });
    std::fs::write(
        &body_path,
        serde_json::to_vec(&expected_body).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
    let addr = listener.local_addr().map_err(|error| error.to_string())?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept()
            && let Ok(request) = crate::http::read_request(&mut stream)
        {
            let _ = tx.send((request.method, request.path, request.body));
            let reply = br#"{"status":"recorded"}"#;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(reply);
            let _ = stream.flush();
        }
    });

    let body_path_s = body_path.to_string_lossy().into_owned();
    let server_url = format!("http://{addr}");
    let exit_code = super::super::main_with(&super::args(&[
        "report-status",
        "--machine",
        "aspen1",
        "--body-file",
        &body_path_s,
        "--server",
        &server_url,
    ]));
    let _ = server.join();
    assert_eq!(exit_code, super::super::EXIT_OK);

    let (method, path, raw_body) = rx.recv().map_err(|error| error.to_string())?;
    assert_eq!(method, "POST");
    assert_eq!(path, "/v1/machines/aspen1/status");
    let decoded: serde_json::Value =
        serde_json::from_slice(&raw_body).map_err(|error| error.to_string())?;
    assert_eq!(decoded, expected_body);

    // Non-JSON file returns EXIT_USAGE without contacting any server.
    let bad_path = dir.path().join("bad.json");
    std::fs::write(&bad_path, b"not-json").map_err(|error| error.to_string())?;
    let bad_path_s = bad_path.to_string_lossy().into_owned();
    assert_eq!(
        super::super::main_with(&super::args(&[
            "report-status",
            "--machine",
            "aspen1",
            "--body-file",
            &bad_path_s,
            "--server",
            &server_url,
        ])),
        super::super::EXIT_USAGE
    );
    Ok(())
}

#[test]
fn forget_machine_cli_posts_empty_json_to_machine_forget_endpoint() -> Result<(), String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
    let addr = listener.local_addr().map_err(|error| error.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel::<(String, String, Vec<u8>)>();
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut stream, _)) = listener.accept() {
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4_096];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Some(chunk) = buf.get(..n) {
                            raw.extend_from_slice(chunk);
                        }
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(raw.get(..pos).unwrap_or_default());
                            let content_len = head
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            let body_start = pos.saturating_add(4);
                            let body_end = body_start.saturating_add(content_len);
                            if raw.len() >= body_end {
                                let first_line = head.lines().next().unwrap_or("");
                                let mut parts = first_line.split_whitespace();
                                let method = parts.next().unwrap_or("").to_owned();
                                let path = parts.next().unwrap_or("").to_owned();
                                let body =
                                    raw.get(body_start..body_end).unwrap_or_default().to_vec();
                                let _ = tx.send((method, path, body));
                                break;
                            }
                        }
                    }
                }
            }
            let payload = r#"{"machine":"aspen9","forgotten":true,"rv":2}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.flush();
        }
    });

    let server_url = format!("http://{addr}");
    let exit_code = super::super::main_with(&super::args(&[
        "forget-machine",
        "--machine",
        "aspen9",
        "--server",
        &server_url,
    ]));
    let _ = server.join();
    assert_eq!(exit_code, super::super::EXIT_OK);

    let (method, path, raw_body) = rx.recv().map_err(|error| error.to_string())?;
    assert_eq!(method, "POST");
    assert_eq!(path, "/v1/machines/aspen9/forget");
    let decoded: serde_json::Value =
        serde_json::from_slice(&raw_body).map_err(|error| error.to_string())?;
    assert_eq!(decoded, serde_json::json!({}));

    // Invalid machine label returns EXIT_USAGE without contacting any server.
    assert_eq!(
        super::super::main_with(&super::args(&[
            "forget-machine",
            "--machine",
            "INVALID_HOST",
            "--server",
            &server_url,
        ])),
        super::super::EXIT_USAGE
    );
    Ok(())
}

#[test]
fn mcp_cli_accepts_iroh_server_url_and_routes_over_quic() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let server_key = iroh::SecretKey::from_bytes(&[0x31; 32]);
    let client_key = iroh::SecretKey::from_bytes(&[0x32; 32]);
    let client_key_path = dir.path().join("client-iroh.key");
    std::fs::write(&client_key_path, client_key.to_bytes()).map_err(|error| error.to_string())?;
    let client_id =
        kiln_fleet_core::iroh_peer::IrohEndpointId::from_bytes(*client_key.public().as_bytes());

    let enrollment_path = dir.path().join("enrollment.json");
    std::fs::write(
        &enrollment_path,
        serde_json::json!({ "repositories": [], "actors": [] }).to_string(),
    )
    .map_err(|error| error.to_string())?;
    let doc = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {},
        "operators": ["britton-desktop", "aspen3"],
        "tailscale": dir.path().join("tailscale"),
        "implementer": {
            "database": dir.path().join("implementer.sqlite"),
            "enrollment": enrollment_path,
        },
        "inventory": dir.path().join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "britton-desktop",
        "wal_mode": true,
        "transport_policy": kiln_fleet_core::iroh_peer::TransportPolicy::IrohOnly,
        "iroh_peers": { client_id.to_hex(): "aspen3" },
        "iroh_listen": true,
    });
    let config = crate::config::FleetConfig::from_json(
        &serde_json::to_vec(&doc).map_err(|error| error.to_string())?,
    )?;
    let service = std::sync::Arc::new(crate::api::Service::new(config)?);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let server = rt.block_on(crate::service::net::IrohFleetServer::bind(
        service,
        None,
        crate::service::net::IrohServerConfig::local_direct(server_key),
    ))?;
    let socket_addr = server
        .endpoint_addr()
        .ip_addrs()
        .next()
        .copied()
        .ok_or("iroh server has no local ip addr")?;
    let iroh_url = format!("iroh://{}@{socket_addr}", server.endpoint_id().to_hex());

    // Exact same CLI flag parsing and client resolution path used by `kiln-fleet mcp`.
    let parsed = super::super::args::flags(
        &super::args(&["--server", &iroh_url, "--tool", "amp"]),
        &[],
        &["--server", "--tool"],
    )
    .map_err(|err| err.0)?;
    let client = super::super::transport::server(&parsed)
        .map_err(|err| err.0)?
        .with_iroh_key_path(Some(client_key_path));

    let mut session = crate::mcp::McpServer::new(client, parsed.get("--tool").cloned());
    let whoami_reply = session
        .handle_line(
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "kiln_whoami", "arguments": {} }
            })
            .to_string(),
        )
        .ok_or("expected JSON-RPC reply for kiln_whoami")?;
    let reply_json: serde_json::Value =
        serde_json::from_str(&whoami_reply).map_err(|error| error.to_string())?;
    assert_eq!(
        reply_json
            .pointer("/result/isError")
            .and_then(serde_json::Value::as_bool),
        Some(false),
        "kiln_whoami over iroh:// failed: {reply_json}"
    );
    let content_text = reply_json
        .pointer("/result/content/0/text")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing tool content text")?;
    assert!(
        content_text.contains("aspen3"),
        "expected authenticated Iroh peer identity 'aspen3', got: {content_text}"
    );

    rt.block_on(server.shutdown());
    Ok(())
}
