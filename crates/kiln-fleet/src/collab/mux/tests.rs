//! Unit tests for pane caching, Base64 encoding, and brokered stream fanout.

fn sample_pane(id: &str) -> kiln_adapter_herdr::HerdrPane {
    kiln_adapter_herdr::HerdrPane {
        pane_id: id.to_owned(),
        workspace_id: "ws-1".to_owned(),
        tab_id: "t1".to_owned(),
        agent_status: Some(kiln_adapter_herdr::AgentStatus::Working),
        agent: Some("omp".to_owned()),
        name: Some("worker-1".to_owned()),
        pane_label: Some("build".to_owned()),
        cwd: Some("/tmp".to_owned()),
        foreground_cwd: None,
        focused: Some(true),
        seen: Some(true),
        terminal_title: Some("PRIVATE RAW TITLE".to_owned()),
        terminal_title_stripped: Some("safe title".to_owned()),
        scroll: None,
        revision: Some(1),
        terminal_id: Some(id.to_owned()),
        status_kind: None,
        status_msg: None,
        status_progress: None,
        status_ms: None,
        turn: None,
        unseen_turns: None,
        foreground_cmd: None,
        parent_pane_id: None,
        osc7501_reported: None,
        backend: Some("hc".to_owned()),
        listening_ports: None,
        resume_program: None,
        status_records_count: None,
    }
}

fn shell_attach_spec(command: &str) -> super::PaneAttachSpec {
    let path_env = option_env!("PATH").unwrap_or("/bin:/usr/bin").to_owned();
    super::PaneAttachSpec {
        executable: std::path::PathBuf::from("/bin/sh"),
        args: vec!["-c".to_owned(), command.to_owned()],
        env: vec![("PATH".to_owned(), path_env)],
    }
}

fn run_async<F>(future: F) -> Result<(), String>
where
    F: std::future::Future<Output = Result<(), String>>,
{
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to build tokio test runtime: {err}"))?
        .block_on(future)
}

#[test]
fn base64_encodes_rfc4648_vectors() {
    assert_eq!(super::encode_base64(b""), "");
    assert_eq!(super::encode_base64(b"f"), "Zg==");
    assert_eq!(super::encode_base64(b"fo"), "Zm8=");
    assert_eq!(super::encode_base64(b"foo"), "Zm9v");
    assert_eq!(super::encode_base64(b"foobar"), "Zm9vYmFy");
    assert_eq!(
        super::encode_base64(b"\x1b[32mhi\x1b[0m"),
        "G1szMm1oaRtbMG0="
    );
}

#[test]
fn pane_cache_coalesces_concurrent_misses_respects_ttl_and_invalidates() -> Result<(), String> {
    let cache = std::sync::Arc::new(super::PaneCache::new(1_500));
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));

    let mut threads = Vec::with_capacity(8);
    for _ in 0..8 {
        let cache = std::sync::Arc::clone(&cache);
        let calls = std::sync::Arc::clone(&calls);
        let barrier = std::sync::Arc::clone(&barrier);
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            cache.get_or_fetch("aspen3", 10_000, || {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(20));
                Ok(vec![sample_pane("t2p")])
            })
        }));
    }
    for handle in threads {
        let res = handle
            .join()
            .map_err(|_| "thread panicked".to_owned())?
            .map_err(|err| err.to_string())?;
        assert_eq!(res.windows.len(), 1);
        assert_eq!(res.machine, "aspen3");
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    let cached = cache
        .get_or_fetch("aspen3", 11_499, || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![])
        })
        .map_err(|err| err.to_string())?;
    assert_eq!(cached.windows.len(), 1);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    let rv_before = cache.rv();
    cache.invalidate("aspen3");
    assert!(cache.rv() > rv_before);
    let refreshed = cache
        .get_or_fetch("aspen3", 11_499, || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![sample_pane("t2p"), sample_pane("t3p")])
        })
        .map_err(|err| err.to_string())?;
    assert_eq!(refreshed.windows.len(), 2);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    let wire = super::herdr_pane_to_wire(&sample_pane("t2p"));
    let encoded = serde_json::to_string(&wire).unwrap_or_default();
    assert!(!encoded.contains("PRIVATE RAW TITLE"));
    assert!(encoded.contains("safe title"));
    Ok(())
}

#[test]
fn pane_stream_broker_shares_one_subprocess_replays_ring_and_cleans_up_on_last_drop()
-> Result<(), String> {
    run_async(async {
        let broker = super::PaneStreamBroker::new();
        let spec = shell_attach_spec("printf 'hello-stream\\n'; sleep 30");

        let mut sub1 = broker.subscribe("aspen3", "t2p", &spec)?;
        assert_eq!(broker.active_stream_count(), 1);
        assert_eq!(sub1.subscriber_count(), 1);

        let first = tokio::time::timeout(std::time::Duration::from_secs(3), sub1.next_event())
            .await
            .map_err(|_| "timed out waiting for stream chunk".to_owned())?;
        match first {
            Some(super::PaneStreamEvent::Chunk { seq, data }) => {
                assert_eq!(seq, 1);
                assert_eq!(data, b"hello-stream\n");
            }
            other => return Err(format!("expected Chunk, got {other:?}")),
        }

        let mut sub2 = broker.subscribe("aspen3", "t2p", &spec)?;
        assert_eq!(broker.active_stream_count(), 1);
        assert_eq!(sub2.subscriber_count(), 2);

        let replayed = tokio::time::timeout(std::time::Duration::from_secs(2), sub2.next_event())
            .await
            .map_err(|_| "timed out waiting for replayed chunk".to_owned())?;
        assert_eq!(
            replayed,
            Some(super::PaneStreamEvent::Chunk {
                seq: 1,
                data: b"hello-stream\n".to_vec(),
            })
        );

        drop(sub1);
        assert_eq!(broker.active_stream_count(), 1);
        assert_eq!(sub2.subscriber_count(), 1);
        drop(sub2);
        assert_eq!(broker.active_stream_count(), 0);
        Ok(())
    })
}

#[test]
fn pane_cache_and_stream_broker_isolate_connections() -> Result<(), String> {
    verify_cache_connection_isolation()?;
    run_async(verify_broker_connection_isolation())
}

fn verify_cache_connection_isolation() -> Result<(), String> {
    let cache = super::PaneCache::new(1_500);
    let all_snap = cache
        .get_or_fetch_for("all", "aspen3", 10_000, || Ok(vec![sample_pane("all-p1")]))
        .map_err(|err| err.to_string())?;
    let alice_snap = cache
        .get_or_fetch_for("alice-local", "aspen3", 10_000, || {
            Ok(vec![sample_pane("alice-p1"), sample_pane("alice-p2")])
        })
        .map_err(|err| err.to_string())?;
    assert_eq!(all_snap.windows.len(), 1);
    assert_eq!(alice_snap.windows.len(), 2);

    cache.invalidate_connection("alice-local");
    let all_hit = cache
        .get_or_fetch_for("all", "aspen3", 10_500, || Ok(vec![]))
        .map_err(|err| err.to_string())?;
    assert_eq!(all_hit.windows.len(), 1);

    let alice_refreshed = cache
        .get_or_fetch_for("alice-local", "aspen3", 10_500, || {
            Ok(vec![sample_pane("alice-p3")])
        })
        .map_err(|err| err.to_string())?;
    assert_eq!(alice_refreshed.windows.len(), 1);
    assert_eq!(
        alice_refreshed.windows.first().map(|p| p.pane_id.as_str()),
        Some("alice-p3")
    );
    Ok(())
}

async fn verify_broker_connection_isolation() -> Result<(), String> {
    let broker = super::PaneStreamBroker::new();
    let spec_all = shell_attach_spec("printf 'from-all\\n'; sleep 30");
    let spec_alice = shell_attach_spec("printf 'from-alice\\n'; sleep 30");

    let mut sub_all = broker.subscribe_for("all", "aspen3", "t2p", &spec_all)?;
    let mut sub_alice = broker.subscribe_for("alice-local", "aspen3", "t2p", &spec_alice)?;
    assert_eq!(broker.active_stream_count(), 2);
    assert_eq!(sub_all.subscriber_count(), 1);
    assert_eq!(sub_alice.subscriber_count(), 1);

    let ev_all = tokio::time::timeout(std::time::Duration::from_secs(3), sub_all.next_event())
        .await
        .map_err(|_| "timed out waiting for all stream".to_owned())?;
    let ev_alice = tokio::time::timeout(std::time::Duration::from_secs(3), sub_alice.next_event())
        .await
        .map_err(|_| "timed out waiting for alice stream".to_owned())?;
    assert_eq!(
        ev_all,
        Some(super::PaneStreamEvent::Chunk {
            seq: 1,
            data: b"from-all\n".to_vec()
        })
    );
    assert_eq!(
        ev_alice,
        Some(super::PaneStreamEvent::Chunk {
            seq: 1,
            data: b"from-alice\n".to_vec()
        })
    );

    drop(sub_all);
    assert_eq!(broker.active_stream_count(), 1);
    drop(sub_alice);
    assert_eq!(broker.active_stream_count(), 0);
    Ok(())
}
