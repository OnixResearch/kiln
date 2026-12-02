//! Mock Herdr Core Unix-socket helpers for observation tests.

use std::io::BufRead as _;
use std::io::Write as _;

pub(super) const VERSION: &str = "0.1.19";

pub(super) fn aliases(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    pairs
        .iter()
        .map(|&(label, alias)| (label.into(), alias.into()))
        .collect()
}

pub(super) fn accept(
    listener: &std::os::unix::net::UnixListener,
) -> Result<std::io::BufReader<std::os::unix::net::UnixStream>, String> {
    let deadline_ms =
        crate::runtime::now_monotonic_ms().saturating_add(super::super::wire::RPC_TIMEOUT_MS);
    let mut attempts = 0_u32;
    let stream = loop {
        match listener.accept() {
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    && crate::runtime::now_monotonic_ms() < deadline_ms
                    && attempts < 1_000 =>
            {
                attempts = attempts.saturating_add(1);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok((stream, _)) => break stream,
            Err(error) => return Err(format!("accept failed: {error}")),
        }
    };
    stream
        .set_nonblocking(false)
        .map_err(|error| format!("set_nonblocking failed: {error}"))?;
    stream
        .set_read_timeout(Some(super::super::wire::RPC_TIMEOUT))
        .map_err(|error| format!("set_read_timeout failed: {error}"))?;
    Ok(std::io::BufReader::new(stream))
}

pub(super) fn request(
    stream: &mut std::io::BufReader<std::os::unix::net::UnixStream>,
) -> Result<serde_json::Value, String> {
    let mut line = String::new();
    let _read = stream
        .read_line(&mut line)
        .map_err(|error| format!("read request line failed: {error}"))?;
    serde_json::from_str(&line).map_err(|error| format!("parse request json failed: {error}"))
}

pub(super) fn reply(
    stream: &mut std::io::BufReader<std::os::unix::net::UnixStream>,
    id: u64,
    result: serde_json::Value,
) -> Result<(), String> {
    writeln!(
        stream.get_mut(),
        "{}",
        serde_json::json!({"jsonrpc":"2.0","id":id,"result":result})
    )
    .map_err(|error| format!("write reply failed: {error}"))
}

pub(super) fn hello(
    stream: &mut std::io::BufReader<std::os::unix::net::UnixStream>,
    generation: u32,
    version: &str,
    is_framed: bool,
) -> Result<(), String> {
    assert_eq!(
        request(stream)?,
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"hello","params":{"generation":1}})
    );
    reply(
        stream,
        1,
        serde_json::json!({
            "generation": generation,
            "version": version,
            "framed": is_framed,
            "core": {"name":"test","id":"fixture"},
            "methods": [],
            "features": []
        }),
    )
}

pub(super) fn list(
    listener: &std::os::unix::net::UnixListener,
    state: &str,
    terminals: serde_json::Value,
) -> Result<(), String> {
    let mut stream = accept(listener)?;
    hello(&mut stream, 1, VERSION, false)?;
    assert_eq!(
        request(&mut stream)?,
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"terminal.list","params":{"all":false}})
    );
    reply(
        &mut stream,
        2,
        serde_json::json!({
            "terminals": terminals,
            "machines": [{"name":"peer","state":state}],
            "hidden_finished": 0
        }),
    )
}

pub(super) fn serve_refresh_sequence(
    listener: &std::os::unix::net::UnixListener,
) -> Result<(), String> {
    let mut stream = accept(listener)?;
    hello(&mut stream, 1, VERSION, false)?;
    assert_eq!(
        request(&mut stream)?,
        serde_json::json!({"jsonrpc":"2.0","id":3,"method":"events.subscribe","params":{}})
    );
    reply(
        &mut stream,
        3,
        serde_json::json!({"seq":10,"channel":null,"terminals":[{"secret":"subscription is not the list"}]}),
    )?;
    list(
        listener,
        "connected",
        serde_json::json!([{"address":"peer/t1","state":"live","status":{"state":"working"}}]),
    )?;
    // Only the following list can supply facts, including after losing continuity.
    let burst = concat!(
        "{\"jsonrpc\":\"2.0\",\"method\":\"event\",\"params\":{\"seq\":11,\"data\":{\"status\":\"working\"}}}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"missed\",\"params\":{\"seq\":12,\"terminals\":[]}}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"event\",\"params\":{\"seq\":13,\"data\":{\"status\":\"error\"}}}\n"
    );
    stream
        .get_mut()
        .write_all(burst.as_bytes())
        .map_err(|error| format!("write burst failed: {error}"))?;
    list(
        listener,
        "connected",
        serde_json::json!([{"address":"peer/t2","state":"live","status":{"state":"done"}}]),
    )?;
    writeln!(
        stream.get_mut(),
        "{}",
        serde_json::json!({"jsonrpc":"2.0","method":"heartbeat","params":{"seq":13}})
    )
    .map_err(|error| format!("write heartbeat failed: {error}"))?;
    list(listener, "unreachable", serde_json::json!([]))
}
