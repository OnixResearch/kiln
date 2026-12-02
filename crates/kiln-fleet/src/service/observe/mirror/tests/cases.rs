//! Unit test cases for Herdr Core projection, handshake, framing, and refresh flow.

use std::io::BufRead as _;
use std::io::Read as _;
use std::io::Write as _;

#[test]
fn projects_only_enrolled_hosts_and_closed_status_totals() -> Result<(), String> {
    let list = serde_json::from_str(
        r#"{
            "terminals": [
                {"address":"raw-address","state":"live","name":"raw-name","title":"raw-title","cwd":"/secret/cwd","argv":["secret-argument"],"labels":{"secret-label":"secret-value"},"status":{"state":"working","msg":"secret-message"}},
                {"address":"t2","state":"live","status":{"state":"idle"}},
                {"address":"t3","state":"live","status":{"state":"done"}},
                {"address":"t4","state":"live","status":{"state":"blocked"}},
                {"address":"t5","state":"live","status":{"state":"error"}},
                {"address":"t6","state":"live","status":{"state":"sensitive custom state"}},
                {"address":"t7","state":"live","status":null},
                {"address":"t8","state":"live"},
                {"address":"t9","state":"finished","status":{"state":"done"}},
                {"address":"up/t1","state":"live","status":{"state":"working"}},
                {"address":"down/t1","state":"live","status":{"state":"working"}},
                {"address":"unmapped/t1","state":"live","status":{"state":"working"}}
            ],
            "machines":[
                {"name":"up","state":"connected","host":"secret-host","target":"secret-target"},
                {"name":"down","state":"needs_update"},
                {"name":"empty","state":"connected"},
                {"name":"unmapped","state":"connected"}
            ]
        }"#,
    )
    .map_err(|error| error.to_string())?;
    let hosts = super::super::summary::project(
        list,
        &super::fixture::aliases(&[
            ("here", ""),
            ("there", "up"),
            ("lost", "down"),
            ("unconfirmed", "empty"),
            ("absent", "missing"),
        ]),
    );
    assert_eq!(
        serde_json::to_value(hosts).map_err(|error| error.to_string())?,
        serde_json::json!({
            "here": {"connected":true,"terminals":8,"statuses":{"idle":1,"working":1,"done":1,"blocked":1,"error":1,"unknown":3}},
            "there": {"connected":true,"terminals":1,"statuses":{"idle":0,"working":1,"done":0,"blocked":0,"error":0,"unknown":0}},
            "lost": {"connected":false,"terminals":null,"statuses":null},
            "unconfirmed": {"connected":false,"terminals":null,"statuses":null}
        })
    );
    Ok(())
}

#[test]
fn list_without_machines_reports_local_zero_only() -> Result<(), String> {
    let list = serde_json::from_str(r#"{"hidden_finished":0,"terminals":[]}"#)
        .map_err(|error| error.to_string())?;
    let hosts = super::super::summary::project(
        list,
        &super::fixture::aliases(&[("local", ""), ("remote", "peer")]),
    );
    assert_eq!(
        hosts,
        std::collections::BTreeMap::from([(
            "local".to_owned(),
            super::super::summary::CoreHost::new(true)
        )])
    );
    Ok(())
}

#[test]
fn refreshes_after_missed_and_heartbeat_on_separate_connections() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let socket = directory.path().join("core");
    let listener =
        std::os::unix::net::UnixListener::bind(&socket).map_err(|error| error.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let server = std::thread::spawn(move || super::fixture::serve_refresh_sequence(&listener));

    let mut seen = Vec::new();
    let labels = super::fixture::aliases(&[("local", ""), ("remote", "peer")]);
    assert_eq!(
        super::super::session::run(&socket, super::fixture::VERSION, &labels, |value| {
            seen.push(value)
        }),
        Err("Core socket closed")
    );
    server.join().map_err(|_| "server panicked".to_owned())??;

    let [first, missed, refreshed, heartbeat]: [_; 4] = seen
        .try_into()
        .map_err(|_| "expected exactly 4 updates".to_owned())?;
    let first = first.ok_or_else(|| "missing first snapshot".to_owned())?;
    assert_eq!(
        first.get("local"),
        Some(&super::super::summary::CoreHost::new(true))
    );
    assert_eq!(
        first
            .get("remote")
            .and_then(|host| host.statuses.as_ref())
            .and_then(|statuses| statuses.get("working")),
        Some(&1)
    );
    assert_eq!(missed, None);
    assert_eq!(
        refreshed
            .as_ref()
            .and_then(|hosts| hosts.get("remote"))
            .and_then(|host| host.statuses.as_ref())
            .and_then(|statuses| statuses.get("done")),
        Some(&1)
    );
    assert_eq!(
        heartbeat.as_ref().and_then(|hosts| hosts.get("remote")),
        Some(&super::super::summary::CoreHost::new(false))
    );
    Ok(())
}

#[test]
fn rejects_incompatible_hello_before_sending_any_other_rpc() -> Result<(), String> {
    for (generation, version, is_framed) in [
        (2, super::fixture::VERSION, false),
        (1, "0.2.0", false),
        (1, "", false),
        (1, "0.1.bad", false),
        (1, super::fixture::VERSION, true),
    ] {
        let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
        let socket = directory.path().join("core");
        let listener =
            std::os::unix::net::UnixListener::bind(&socket).map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let server = std::thread::spawn(move || -> Result<(), String> {
            let mut stream = super::fixture::accept(&listener)?;
            super::fixture::hello(&mut stream, generation, version, is_framed)?;
            let mut line = String::new();
            assert_eq!(
                stream
                    .read_line(&mut line)
                    .map_err(|error| error.to_string())?,
                0
            );
            Ok(())
        });
        let mut is_published = false;
        assert_eq!(
            super::super::session::run(
                &socket,
                super::fixture::VERSION,
                &std::collections::BTreeMap::new(),
                |_| is_published = true,
            ),
            Err("incompatible Core handshake")
        );
        assert!(!is_published);
        server.join().map_err(|_| "server panicked".to_owned())??;
    }
    Ok(())
}

#[test]
fn accepts_generation_one_patch_versions_like_0_1_18_and_0_1_19() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let socket = directory.path().join("core");
    let listener =
        std::os::unix::net::UnixListener::bind(&socket).map_err(|error| error.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let server = std::thread::spawn(move || -> Result<(), String> {
        let mut stream = super::fixture::accept(&listener)?;
        super::fixture::hello(&mut stream, 1, "0.1.18", false)?;
        assert_eq!(
            super::fixture::request(&mut stream)?,
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"events.subscribe","params":{}})
        );
        super::fixture::reply(&mut stream, 3, serde_json::json!({"seq":1,"terminals":[]}))?;
        let mut list_stream = super::fixture::accept(&listener)?;
        super::fixture::hello(&mut list_stream, 1, "0.1.18", false)?;
        assert_eq!(
            super::fixture::request(&mut list_stream)?,
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"terminal.list","params":{"all":false}})
        );
        super::fixture::reply(
            &mut list_stream,
            2,
            serde_json::json!({
                "terminals": [{"address":"t2p","state":"live","status":{"state":"working"}}],
                "machines": [],
                "hidden_finished": 0
            }),
        )
    });

    let mut seen = Vec::new();
    let labels = super::fixture::aliases(&[("local", "")]);
    assert_eq!(
        super::super::session::run(&socket, "0.1.19", &labels, |value| seen.push(value)),
        Err("Core socket closed")
    );
    server.join().map_err(|_| "server panicked".to_owned())??;
    assert_eq!(seen.len(), 1);
    let first = seen
        .first()
        .and_then(Option::as_ref)
        .ok_or_else(|| "missing initial observation".to_owned())?;
    assert_eq!(first.get("local").and_then(|host| host.terminals), Some(1));
    Ok(())
}

#[test]
fn enforces_frame_budget_including_delimiter() -> Result<(), String> {
    let (client, mut server) =
        std::os::unix::net::UnixStream::pair().map_err(|error| error.to_string())?;
    let sender = std::thread::spawn(move || -> Result<(), String> {
        let _copied = std::io::copy(
            &mut std::io::repeat(b' ').take(super::super::wire::MAX_FRAME_BYTES_U64),
            &mut server,
        )
        .map_err(|error| error.to_string())?;
        server.write_all(b"\n").map_err(|error| error.to_string())
    });
    let mut connection = super::super::link::Connection::from_stream(client);
    let deadline_ms =
        crate::runtime::now_monotonic_ms().saturating_add(super::super::wire::RPC_TIMEOUT_MS);
    assert_eq!(
        connection.frame(deadline_ms),
        Err("Core frame exceeds size limit")
    );
    sender.join().map_err(|_| "sender panicked".to_owned())??;
    Ok(())
}

#[test]
fn partial_frame_survives_a_coalescing_timeout() -> Result<(), String> {
    let (client, mut server) =
        std::os::unix::net::UnixStream::pair().map_err(|error| error.to_string())?;
    let mut connection = super::super::link::Connection::from_stream(client);
    server
        .write_all(b"{\"first\":")
        .map_err(|error| error.to_string())?;
    let short_deadline_ms = crate::runtime::now_monotonic_ms().saturating_add(30);
    assert_eq!(connection.frame(short_deadline_ms), Ok(false));
    server
        .write_all(b"true}\n{\"second\":true}\n")
        .map_err(|error| error.to_string())?;
    let deadline_first_ms =
        crate::runtime::now_monotonic_ms().saturating_add(super::super::wire::RPC_TIMEOUT_MS);
    assert_eq!(connection.frame(deadline_first_ms), Ok(true));
    assert_eq!(
        connection
            .decode::<serde_json::Value>()
            .map_err(str::to_owned)?,
        serde_json::json!({"first":true})
    );
    let deadline_second_ms =
        crate::runtime::now_monotonic_ms().saturating_add(super::super::wire::RPC_TIMEOUT_MS);
    assert_eq!(connection.frame(deadline_second_ms), Ok(true));
    assert_eq!(
        connection
            .decode::<serde_json::Value>()
            .map_err(str::to_owned)?,
        serde_json::json!({"second":true})
    );
    Ok(())
}
