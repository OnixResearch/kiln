use std::io::{BufRead, Write};

const CONCURRENT_SSE_TABS: usize = 5;
const MAX_ATTENTION_POLLS: usize = 16;

fn open_sse_clients(
    addr: std::net::SocketAddr,
    op_tok: &str,
) -> Result<Vec<std::io::BufReader<super::client::TlsStream>>, Box<dyn std::error::Error>> {
    let mut readers = Vec::with_capacity(CONCURRENT_SSE_TABS);
    for _ in 0..CONCURRENT_SSE_TABS {
        let mut stream = super::client::tls_connect(addr, std::time::Duration::from_secs(4))?;
        let req = format!(
            "GET /api/events HTTP/1.1\r\nHost: localhost:{}\r\nAuthorization: Bearer {op_tok}\r\nConnection: close\r\n\r\n",
            addr.port()
        );
        stream.write_all(req.as_bytes())?;
        stream.flush()?;
        let mut reader = std::io::BufReader::new(stream);
        let mut header_line = String::new();
        let _first = reader.read_line(&mut header_line)?;
        assert!(header_line.starts_with("HTTP/1.1 200 OK"), "{header_line}");
        loop {
            header_line.clear();
            let _next = reader.read_line(&mut header_line)?;
            if header_line == "\r\n" || header_line.is_empty() {
                break;
            }
        }
        let events = super::client::read_sse_until(
            &mut reader,
            &["ready", "ci", "fleet", "cairn", "attention"],
        )?;
        assert!(events.iter().any(|(ev, val)| {
            ev == "ready" && val.get("schema") == Some(&serde_json::json!("kiln.events.v1"))
        }));
        assert!(events.iter().any(|(ev, val)| {
            ev == "attention" && val.get("total").and_then(serde_json::Value::as_u64) == Some(3)
        }));
        readers.push(reader);
    }
    Ok(readers)
}

fn verify_fanout_and_disconnect(
    env: &super::spawn::ServedEnv,
    mock_fleet: &super::upstream::MockFleet,
) -> Result<std::io::BufReader<super::client::TlsStream>, Box<dyn std::error::Error>> {
    let mut readers = open_sse_clients(env.addr, &env.op_tok)?;
    assert_eq!(
        mock_fleet
            .snapshot_calls
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );

    // 2. Advance fleet version once -> all 5 tabs receive the new fleet frame from 1 upstream fetch!
    *mock_fleet
        .version
        .lock()
        .map_err(|_| "mock fleet mutex poisoned")? = "b".repeat(64);
    for reader in &mut readers {
        let events = super::client::read_sse_until(reader, &["fleet"])?;
        assert!(events.iter().any(|(ev, val)| {
            ev == "fleet" && val.get("version") == Some(&serde_json::json!("b".repeat(64)))
        }));
    }
    assert_eq!(
        mock_fleet
            .snapshot_calls
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );

    // 3. Close 4 SSE tabs -> server must promptly release their threads (within max_connections=6).
    let keeper = readers.pop().ok_or("missing keeper SSE reader")?;
    drop(readers);
    std::thread::sleep(std::time::Duration::from_millis(500));

    let (wk_status, _) = super::client::http_json(
        env.addr,
        "GET",
        "/api/implementation/attention",
        &env.wk_tok,
        None,
    )?;
    assert_eq!(wk_status, 403);
    let (vw_status, att) = super::client::http_json(
        env.addr,
        "GET",
        "/api/implementation/attention",
        &env.vw_tok,
        None,
    )?;
    assert_eq!(vw_status, 200);
    assert_eq!(
        att.get("schema"),
        Some(&serde_json::json!("kiln.implementation-attention.v1"))
    );
    assert_eq!(
        att.pointer("/counts/PlanReviewGate"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        att.pointer("/counts/UnknownTerminationOrDispatch"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        att.pointer("/counts/FleetSessionDecision"),
        Some(&serde_json::json!(1))
    );
    Ok(keeper)
}

fn verify_attention_recovery(
    env: &super::spawn::ServedEnv,
    seeded: &super::setup::SeededFixture,
) -> Result<(), Box<dyn std::error::Error>> {
    // 4. Resolve PlanReviewGate + UnknownTerminationOrDispatch + Wake campaign via HTTP.
    let (pr_status, pr_json) = super::client::http_json(
        env.addr,
        "POST",
        "/api/implementation/plan-review",
        &env.op_tok,
        Some(&serde_json::json!({
            "work_id": seeded.work_plan_id,
            "plan_id": seeded.plan_id,
            "verdict": "accepted",
            "request_id": "req-e2e-plan-1"
        })),
    )?;
    assert_eq!(pr_status, 200);
    assert_eq!(
        pr_json.pointer("/gate/gate"),
        Some(&serde_json::json!("accepted"))
    );

    let (rt_status, rt_json) = super::client::http_json(
        env.addr,
        "POST",
        "/api/implementation/reconcile-termination",
        &env.op_tok,
        Some(&serde_json::json!({
            "campaign_id": "camp-p1",
            "work_id": seeded.work_unknown_id,
            "attempt_id": seeded.attempt_id,
            "fence": seeded.fence,
            "request_id": "req-e2e-rt-1"
        })),
    )?;
    assert_eq!(rt_status, 200);
    assert_eq!(rt_json.get("reconciled"), Some(&serde_json::json!(true)));
    assert_eq!(
        rt_json.get("campaign_woken"),
        Some(&serde_json::json!(true))
    );

    let (wk_op_status, wk_op_json) = super::client::http_json(
        env.addr,
        "POST",
        "/api/implementation/campaigns/camp-p1/wake",
        &env.op_tok,
        Some(&serde_json::json!({
            "kind": "operator",
            "reason": "resume after termination",
            "request_id": "req-e2e-wake-1"
        })),
    )?;
    assert_eq!(wk_op_status, 200);
    assert_eq!(
        wk_op_json.get("campaign_id"),
        Some(&serde_json::json!("camp-p1"))
    );
    Ok(())
}

fn verify_sse_update_and_negatives(
    env: &super::spawn::ServedEnv,
    keeper: &mut std::io::BufReader<super::client::TlsStream>,
) -> Result<(), Box<dyn std::error::Error>> {
    // 5. Verify attention total dropped from 3 to 1 (only the open FleetSessionDecision remains)
    // and the surviving SSE tab received the updated attention frame!
    let (att2_status, att2) = super::client::http_json(
        env.addr,
        "GET",
        "/api/implementation/attention",
        &env.op_tok,
        None,
    )?;
    assert_eq!(att2_status, 200);
    assert_eq!(att2.get("total"), Some(&serde_json::json!(1)));
    assert_eq!(
        att2.pointer("/counts/PlanReviewGate"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        att2.pointer("/counts/UnknownTerminationOrDispatch"),
        Some(&serde_json::json!(0))
    );

    let mut has_seen_total_one = false;
    for _ in 0..MAX_ATTENTION_POLLS {
        if has_seen_total_one {
            break;
        }
        let updated = super::client::read_sse_until(keeper, &["attention"])?;
        has_seen_total_one = updated
            .iter()
            .any(|(ev, val)| ev == "attention" && val.get("total") == Some(&serde_json::json!(1)));
    }
    assert!(has_seen_total_one);

    // Negative /api/events checks
    let (bad_ev, _) = super::client::http_json(
        env.addr,
        "GET",
        "/api/events?channels=bogus",
        &env.op_tok,
        None,
    )?;
    assert_eq!(bad_ev, 400);
    let (wk_ev, _) = super::client::http_json(env.addr, "GET", "/api/events", &env.wk_tok, None)?;
    assert_eq!(wk_ev, 403);
    let (post_ev, _) = super::client::http_json(
        env.addr,
        "POST",
        "/api/events",
        &env.op_tok,
        Some(&serde_json::json!({})),
    )?;
    assert_eq!(post_ev, 405);
    Ok(())
}

#[test]
fn served_multiplexed_sse_fanout_disconnect_cleanup_and_attention_recovery()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let db_path = root.path().join("impl.sqlite");
    let seeded = super::setup::seed_implementer_and_campaign(&db_path)?;
    let mock_fleet = super::upstream::MockFleet::start(seeded.attempt_id.as_str())?;
    let env = super::spawn::launch_served_process(root.path(), &db_path, mock_fleet.addr)?;

    let mut keeper = verify_fanout_and_disconnect(&env, &mock_fleet)?;
    verify_attention_recovery(&env, &seeded)?;
    verify_sse_update_and_negatives(&env, &mut keeper)?;
    Ok(())
}
