use base64::Engine;

struct SingleRefCase<'a> {
    stdout: &'a [u8],
    stderr: &'a [u8],
    is_out_truncated: bool,
    is_err_truncated: bool,
    expected_stream: Option<&'a str>,
}

#[test]
fn execution_log_https_consumer_fits_minimum_http_envelope_across_chunks()
-> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    let mut bound = super::harness::execution_fixture(&data.source, &data.binding)?;
    bound.log_bounds.maximum_chunk_bytes = bound.maximum_upload_chunk_bytes(4097)?;
    bound.log_bounds.maximum_chunks = 2;
    bound.log_bounds.maximum_total_bytes = 8192;
    let maximum = bound.log_bounds.maximum_chunk_bytes;
    let bytes = vec![b'x'; maximum.saturating_add(1)];
    let server = super::tls::receiver(vec![
        (std::time::Duration::ZERO, serde_json::to_value(&bound)?),
        (
            std::time::Duration::ZERO,
            serde_json::json!({"next_cursor": maximum}),
        ),
        (
            std::time::Duration::ZERO,
            serde_json::json!({"next_cursor": bytes.len()}),
        ),
    ])?;
    data.profile.service_origin = server.origin.clone();
    let client = crate::jobrunner::rpc::ServiceClient::new(&data.profile)?;
    client.upload_execution_logs(
        &bound,
        &crate::jobrunner::rpc::ExecutionLogUpload {
            node_id: "build",
            stdout: &bytes,
            stderr: b"",
            is_stdout_truncated: true,
            is_stderr_truncated: false,
        },
    )?;
    // Reference exhaustion must reject before another binding lookup or upload.
    let oversize = vec![b'x'; maximum.saturating_mul(2).saturating_add(1)];
    assert!(
        client
            .upload_execution_logs(
                &bound,
                &crate::jobrunner::rpc::ExecutionLogUpload {
                    node_id: "build",
                    stdout: &oversize,
                    stderr: b"",
                    is_stdout_truncated: false,
                    is_stderr_truncated: false,
                },
            )
            .is_err()
    );
    let recorded = server.recorded.clone();
    assert_eq!(server.finish()?, 3);
    assert_uploaded_envelope(&recorded, &bytes)?;
    Ok(())
}

fn assert_uploaded_envelope(
    recorded: &super::tls::RecordedRequests,
    expected_bytes: &[u8],
) -> super::harness::TestResult {
    let requests = recorded.lock().map_err(|_| "recorded lock poisoned")?;
    let mut retained = Vec::with_capacity(expected_bytes.len());
    for (index, (_, body)) in requests.iter().skip(1).enumerate() {
        assert!(
            body.len() <= 4097,
            "HTTPS upload exceeded HTTP request bound"
        );
        let chunk: serde_json::Value = serde_json::from_slice(body)?;
        assert_eq!(
            chunk.get("cursor"),
            Some(&serde_json::json!(retained.len()))
        );
        assert_eq!(
            chunk.get("stream").and_then(serde_json::Value::as_str),
            Some("stdout")
        );
        assert_eq!(
            chunk.get("truncated").and_then(serde_json::Value::as_bool),
            Some(index == 1)
        );
        let encoded = chunk
            .get("body_base64")
            .and_then(serde_json::Value::as_str)
            .ok_or("base64 body missing")?;
        let decoded = base64::engine::general_purpose::STANDARD.decode(encoded)?;
        if retained.len().saturating_add(decoded.len()) <= expected_bytes.len() {
            retained.extend_from_slice(&decoded);
        }
    }
    assert_eq!(retained, expected_bytes);
    Ok(())
}

fn run_single_ref_case(case: &SingleRefCase<'_>) -> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    let mut bound = super::harness::execution_fixture(&data.source, &data.binding)?;
    bound.log_bounds.maximum_chunks = 1;
    let bytes = if case.expected_stream == Some("stderr") {
        case.stderr
    } else {
        case.stdout
    };
    let mut replies = Vec::with_capacity(2);
    replies.push((std::time::Duration::ZERO, serde_json::to_value(&bound)?));
    if case.expected_stream.is_some() {
        replies.push((
            std::time::Duration::ZERO,
            serde_json::json!({"next_cursor": bytes.len()}),
        ));
    }
    let server = super::tls::receiver(replies)?;
    data.profile.service_origin = server.origin.clone();
    let client = crate::jobrunner::rpc::ServiceClient::new(&data.profile)?;
    client.upload_execution_logs(
        &bound,
        &crate::jobrunner::rpc::ExecutionLogUpload {
            node_id: "build",
            stdout: case.stdout,
            stderr: case.stderr,
            is_stdout_truncated: case.is_out_truncated,
            is_stderr_truncated: case.is_err_truncated,
        },
    )?;
    let recorded = server.recorded.clone();
    let expected_count = 1usize.saturating_add(usize::from(case.expected_stream.is_some()));
    assert_eq!(server.finish()?, expected_count);
    if let Some(stream) = case.expected_stream {
        let requests = recorded.lock().map_err(|_| "recorded lock poisoned")?;
        let (_, body) = requests.get(1).ok_or("upload request missing")?;
        let chunk: serde_json::Value = serde_json::from_slice(body)?;
        assert_eq!(
            chunk.get("stream").and_then(serde_json::Value::as_str),
            Some(stream)
        );
        assert_eq!(
            chunk.get("body_base64"),
            Some(&serde_json::json!(
                base64::engine::general_purpose::STANDARD.encode(bytes)
            ))
        );
        assert_eq!(
            chunk.get("truncated").and_then(serde_json::Value::as_bool),
            Some(case.is_out_truncated || case.is_err_truncated)
        );
    }
    assert!(
        crate::jobrunner::rpc::http::execution_log_chunks(
            &bound.log_bounds,
            b"a",
            b"b",
            false,
            false
        )
        .is_err()
    );
    assert!(
        crate::jobrunner::rpc::http::execution_log_chunks(&bound.log_bounds, b"", b"", true, true)
            .is_err()
    );
    Ok(())
}

#[test]
fn execution_log_single_reference_preserves_nonempty_and_truncated_streams()
-> super::harness::TestResult {
    let cases = [
        SingleRefCase {
            stdout: b"out",
            stderr: b"",
            is_out_truncated: false,
            is_err_truncated: false,
            expected_stream: Some("stdout"),
        },
        SingleRefCase {
            stdout: b"",
            stderr: b"err",
            is_out_truncated: false,
            is_err_truncated: false,
            expected_stream: Some("stderr"),
        },
        SingleRefCase {
            stdout: b"",
            stderr: b"",
            is_out_truncated: false,
            is_err_truncated: false,
            expected_stream: None,
        },
        SingleRefCase {
            stdout: b"",
            stderr: b"",
            is_out_truncated: true,
            is_err_truncated: false,
            expected_stream: Some("stdout"),
        },
    ];
    for case in &cases {
        run_single_ref_case(case)?;
    }
    Ok(())
}
