//! End-to-end `ClaimTracker` widening, existing-claim, and `kiln_touched` fence tests.

use std::io::Read as _;
use std::io::Write as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn tracker_updates_on_widened_and_existing_and_resolves_fence() -> TestResult {
    let claim_id = "b".repeat(64);
    let responses = vec![
        (
            201u16,
            serde_json::json!({
                "outcome": "granted",
                "claim": { "identity": claim_id, "fence": 10, "expires_ms": 2_000_000_000_000u64 }
            }),
        ),
        (
            200u16,
            serde_json::json!({
                "outcome": "widened",
                "claim": { "identity": claim_id, "fence": 11, "expires_ms": 2_000_000_500_000u64 }
            }),
        ),
        (
            200u16,
            serde_json::json!({
                "outcome": "touched",
                "claim": { "identity": claim_id, "fence": 11, "expires_ms": 2_000_000_500_000u64 }
            }),
        ),
        (
            200u16,
            serde_json::json!({
                "outcome": "existing",
                "claim": { "identity": claim_id, "fence": 11, "expires_ms": 2_000_000_900_000u64 }
            }),
        ),
    ];
    let stub = spawn_stub_server(responses)?;
    let client = crate::client::ApiClient::new(&format!("http://{}", stub.addr))?;
    let mut server = super::super::McpServer::new(client, Some("omp".to_owned()))
        .with_clock(std::sync::Arc::new(|| 1_700_000_000_000u64));

    let r1 = server.invoke_tool(
        "kiln_claim",
        serde_json::json!({
            "scope": "onixresearch/kiln crates/kiln-fleet",
            "purpose": "initial",
            "session": "s-widen",
        }),
    )?;
    assert_eq!(r1.get("isError"), Some(&serde_json::json!(false)), "{r1}");
    assert_eq!(server.tracked_fence(&claim_id), Some(10));

    let r2 = server.invoke_tool(
        "kiln_claim",
        serde_json::json!({
            "scope": ["onixresearch/kiln crates/kiln-cli"],
            "purpose": "widen",
            "session": "s-widen",
        }),
    )?;
    assert_eq!(r2.get("isError"), Some(&serde_json::json!(false)), "{r2}");
    assert_eq!(server.tracked_fence(&claim_id), Some(11));

    // Stale fence 10 is automatically substituted with widened fence 11 on kiln_touched.
    let r3 = server.invoke_tool(
        "kiln_touched",
        serde_json::json!({
            "claim": claim_id,
            "fence": 10,
            "files": ["crates/kiln-fleet/src/lib.rs"],
            "pinned": ["crates/kiln-cli"],
        }),
    )?;
    assert_eq!(r3.get("isError"), Some(&serde_json::json!(false)), "{r3}");

    let r4 = server.invoke_tool(
        "kiln_claim",
        serde_json::json!({
            "scope": "onixresearch/kiln crates/kiln-fleet",
            "purpose": "existing",
            "session": "s-widen",
        }),
    )?;
    assert_eq!(r4.get("isError"), Some(&serde_json::json!(false)), "{r4}");
    assert_eq!(server.tracked_fence(&claim_id), Some(11));

    stub.handle
        .join()
        .map_err(|_| "stub server thread panicked")?;
    let requests = stub
        .recorded
        .lock()
        .map_err(|_| "recorded mutex poisoned")?
        .clone();
    assert_eq!(requests.len(), 4);
    let touched_req = requests.get(2).ok_or("missing touched request")?;
    assert!(touched_req.contains(&format!("POST /v1/claims/{claim_id}/touched")));
    assert!(touched_req.contains("\"fence\":11"));
    assert!(touched_req.contains("crates/kiln-fleet/src/lib.rs"));
    Ok(())
}

struct StubServer {
    addr: std::net::SocketAddr,
    recorded: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    handle: std::thread::JoinHandle<()>,
}

fn spawn_stub_server(
    responses: Vec<(u16, serde_json::Value)>,
) -> Result<StubServer, Box<dyn std::error::Error>> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded_clone = std::sync::Arc::clone(&recorded);
    let handle = std::thread::spawn(move || {
        for (status, body) in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let raw = read_http_request(&mut stream);
            if let Ok(mut guard) = recorded_clone.lock() {
                guard.push(raw);
            }
            let json = body.to_string();
            let reply = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                json.len()
            );
            if stream.write_all(reply.as_bytes()).is_err() {
                break;
            }
        }
    });
    Ok(StubServer {
        addr,
        recorded,
        handle,
    })
}

pub(super) fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let mut data = Vec::new();
    let mut chunk = [0u8; 2048];
    let mut header_end: Option<usize> = None;
    let mut content_len = 0usize;
    while let Ok(read) = stream.read(&mut chunk) {
        if read == 0 {
            break;
        }
        if let Some(slice) = chunk.get(..read) {
            data.extend_from_slice(slice);
        }
        if header_end.is_none()
            && let Some(pos) = data.windows(4).position(|win| win == b"\r\n\r\n")
        {
            header_end = Some(pos.saturating_add(4));
            let header_text = String::from_utf8_lossy(data.get(..pos).unwrap_or(&[]));
            for line in header_text.lines() {
                if let Some((name, val)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_len = val.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && data.len() >= end.saturating_add(content_len)
        {
            break;
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}
