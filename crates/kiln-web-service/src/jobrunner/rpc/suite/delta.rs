use base64::Engine;

#[test]
fn execution_log_capture_is_chunked_hashed_and_marks_only_final_chunk_truncated()
-> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    let mut bound = super::harness::execution_fixture(&data.source, &data.binding)?;
    bound.log_bounds = crate::jobrunner::rpc::LogBounds {
        maximum_chunk_bytes: 3,
        maximum_total_bytes: 8,
        maximum_chunks: 3,
    };
    let server = super::tls::receiver(vec![
        (std::time::Duration::ZERO, serde_json::to_value(&bound)?),
        (
            std::time::Duration::ZERO,
            serde_json::json!({"next_cursor": 3}),
        ),
        (
            std::time::Duration::ZERO,
            serde_json::json!({"next_cursor": 5}),
        ),
        (
            std::time::Duration::ZERO,
            serde_json::json!({"next_cursor": 2}),
        ),
    ])?;
    data.profile.service_origin = server.origin.clone();
    let client = crate::jobrunner::rpc::ServiceClient::new(&data.profile)?;
    client.upload_execution_logs(
        &bound,
        &crate::jobrunner::rpc::ExecutionLogUpload {
            node_id: "build",
            stdout: b"hello",
            stderr: b"no",
            is_stdout_truncated: true,
            is_stderr_truncated: false,
        },
    )?;
    let recorded = server.recorded.clone();
    assert_eq!(server.finish()?, 4);
    assert_captured_chunks(&recorded)?;
    Ok(())
}

fn assert_captured_chunks(recorded: &super::tls::RecordedRequests) -> super::harness::TestResult {
    let requests = recorded.lock().map_err(|_| "recorded lock poisoned")?;
    let expected = [
        ("stdout", 0u64, b"hel".as_slice(), false),
        ("stdout", 3u64, b"lo".as_slice(), true),
        ("stderr", 0u64, b"no".as_slice(), false),
    ];
    for ((line, body), (stream, cursor, bytes, is_truncated)) in
        requests.iter().skip(1).zip(expected)
    {
        assert!(line.starts_with("POST /api/runs/deadline-run/logs "));
        let chunk: serde_json::Value = serde_json::from_slice(body)?;
        assert_eq!(
            chunk.get("stream").and_then(serde_json::Value::as_str),
            Some(stream)
        );
        assert_eq!(
            chunk.get("cursor").and_then(serde_json::Value::as_u64),
            Some(cursor)
        );
        assert_eq!(
            chunk.get("truncated").and_then(serde_json::Value::as_bool),
            Some(is_truncated)
        );
        let encoded = chunk
            .get("body_base64")
            .and_then(serde_json::Value::as_str)
            .ok_or("base64 missing")?;
        assert_eq!(
            base64::engine::general_purpose::STANDARD.decode(encoded)?,
            bytes
        );
        assert_eq!(
            chunk.get("blake3").and_then(serde_json::Value::as_str),
            Some(blake3::hash(bytes).to_hex().as_str())
        );
    }
    Ok(())
}

#[test]
fn execution_log_limits_reserve_both_streams_and_reject_before_upload() -> super::harness::TestResult
{
    let bounds = crate::jobrunner::rpc::LogBounds {
        maximum_chunk_bytes: 3,
        maximum_total_bytes: 8,
        maximum_chunks: 3,
    };
    assert_eq!(
        crate::jobrunner::rpc::http::execution_log_chunks(&bounds, b"12345", b"67", false, false)?,
        [2, 1]
    );
    assert!(
        crate::jobrunner::rpc::http::execution_log_chunks(&bounds, b"1234567", b"89", false, false)
            .is_err()
    );
    assert!(
        crate::jobrunner::rpc::http::execution_log_chunks(&bounds, b"1234567", b"8", false, false)
            .is_err()
    );
    assert_eq!(
        crate::jobrunner::rpc::http::execution_log_chunks(&bounds, b"", b"", false, false)?,
        [0, 0]
    );
    let mut data = super::harness::fixture()?;
    let bound = super::harness::execution_fixture(&data.source, &data.binding)?;
    let mut stale = bound.clone();
    stale.execution = Some(
        kiln_core::types::ExternalRef::new("lattice", "execution", "replacement")
            .map_err(|error| format!("{error:?}"))?,
    );
    let server = super::tls::receiver(vec![(
        std::time::Duration::ZERO,
        serde_json::to_value(stale)?,
    )])?;
    data.profile.service_origin = server.origin.clone();
    let client = crate::jobrunner::rpc::ServiceClient::new(&data.profile)?;
    assert!(
        client
            .upload_execution_logs(
                &bound,
                &crate::jobrunner::rpc::ExecutionLogUpload {
                    node_id: "build",
                    stdout: b"captured",
                    stderr: b"",
                    is_stdout_truncated: false,
                    is_stderr_truncated: false,
                },
            )
            .is_err()
    );
    assert_eq!(server.finish()?, 1, "stale execution received a log upload");
    Ok(())
}
