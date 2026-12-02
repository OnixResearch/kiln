//! Unit tests for log admission, secret scrubbing, bounded log sink, and readiness watch.

use n0_watcher::Watcher as _;

#[test]
fn admits_bounded_fields_and_redacts_secrets() -> Result<(), super::super::LogAdmissionError> {
    let admitted = super::super::admit_log_fields(
        "info",
        "api.handoff",
        &serde_json::json!({
            "attempt": "att-1",
            "fence": 3,
            "draining": false,
            "reason": null,
            "token": "ghp_supersecret123456",
            "detail": "Authorization Bearer xyz-secret",
        }),
    )?;

    assert_eq!(admitted.redacted_count, 2);
    assert_eq!(
        admitted.fields.get("attempt"),
        Some(&serde_json::json!("att-1"))
    );
    assert_eq!(admitted.fields.get("fence"), Some(&serde_json::json!(3)));
    assert_eq!(
        admitted.fields.get("draining"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        admitted.fields.get("reason"),
        Some(&serde_json::Value::Null)
    );
    assert!(!admitted.fields.contains_key("token"));
    assert!(!admitted.fields.contains_key("detail"));
    Ok(())
}

#[test]
fn rejects_oversized_fields_too_many_fields_and_invalid_inputs() -> Result<(), String> {
    assert_eq!(
        super::super::admit_log_fields("trace", "api.handoff", &serde_json::json!({})),
        Err(super::super::LogAdmissionError::InvalidLevel)
    );
    assert_eq!(
        super::super::admit_log_fields("info", "", &serde_json::json!({})),
        Err(super::super::LogAdmissionError::InvalidEventName)
    );
    assert_eq!(
        super::super::admit_log_fields(
            "info",
            "api.handoff",
            &serde_json::json!(["not-an-object"])
        ),
        Err(super::super::LogAdmissionError::InvalidFieldsShape)
    );

    let max_field_len = usize::try_from(super::super::MAX_LOG_FIELD_VALUE_BYTES)
        .map_err(|error| error.to_string())?;
    let oversized_value = "a".repeat(max_field_len.saturating_add(1));
    assert_eq!(
        super::super::admit_log_fields(
            "warn",
            "api.error",
            &serde_json::json!({ "error": oversized_value })
        ),
        Err(super::super::LogAdmissionError::FieldOverBound)
    );

    let mut too_many = serde_json::Map::new();
    for idx in 0..=super::super::MAX_LOG_FIELDS {
        too_many.insert(format!("k{idx}"), serde_json::Value::from(idx));
    }
    assert_eq!(
        super::super::admit_log_fields("info", "api.many", &serde_json::Value::Object(too_many)),
        Err(super::super::LogAdmissionError::TooManyFields)
    );

    let big_field = "b".repeat(max_field_len);
    let mut envelope_overflow = serde_json::Map::new();
    for idx in 0..5 {
        envelope_overflow.insert(
            format!("f{idx}"),
            serde_json::Value::String(big_field.clone()),
        );
    }
    assert_eq!(
        super::super::admit_log_fields(
            "info",
            "api.overflow",
            &serde_json::Value::Object(envelope_overflow)
        ),
        Err(super::super::LogAdmissionError::EnvelopeOverBound)
    );
    Ok(())
}

// r[verify kiln.eco.infra.observability.redaction]
#[test]
fn scrubs_bearer_api_keys_tokens_and_pem_blocks_deterministically() {
    assert_eq!(
        super::super::scrub_secret_text("Authorization: Bearer ghp_secret123"),
        "Authorization: Bearer [REDACTED]"
    );
    assert_eq!(
        super::super::scrub_secret_text("header X-Api-Key: sk-live-99999 failed"),
        "header X-Api-Key: [REDACTED] failed"
    );
    assert_eq!(
        super::super::scrub_secret_text("leaked github_pat_abc123 and glpat-xyz987 on task-1"),
        "leaked [REDACTED] and [REDACTED] on task-1"
    );
    assert_eq!(
        super::super::scrub_secret_text(
            "prefix -----BEGIN OPENSSH PRIVATE KEY-----\nabc123\n-----END OPENSSH PRIVATE KEY----- suffix"
        ),
        "prefix [REDACTED] suffix"
    );

    let formatted = super::super::format_log_line(
        "warn",
        "api.auth_failed",
        &serde_json::json!({
            "task": "task-1",
            "x-api-key": "raw-api-key-value",
            "header": "Authorization: Bearer ghp_secret123",
        }),
        1_700_000_000_000,
    );
    assert!(formatted.contains("\"task\":\"task-1\""));
    assert!(formatted.contains("\"redacted_fields\":2"));
    assert!(!formatted.contains("ghp_secret123"));
    assert!(!formatted.contains("raw-api-key-value"));
}

fn small_queue_limits() -> bounded_observability_core::buffer::QueueLimits {
    bounded_observability_core::buffer::QueueLimits {
        max_events: 2,
        max_bytes: 16_384,
        max_batches: 2,
        max_batch_events: 2,
        max_batch_bytes: 16_384,
        max_age_ticks: 60_000,
    }
}

#[test]
fn bounded_log_sink_enforces_capacity_and_surfaces_drops_and_blocking_failures()
-> Result<(), super::super::LogAdmissionError> {
    let best_effort = bounded_observability_core::policy::ObservationClass::BestEffortTelemetry;
    let mandatory_class = bounded_observability_core::policy::ObservationClass::MandatoryEvidence;
    let mut sink = super::super::BoundedLogSink::try_new(
        small_queue_limits(),
        bounded_observability_core::buffer::OverflowAction::Drop,
    )?;

    let first = sink.enqueue(
        "info",
        "fleet.tick",
        &serde_json::json!({ "tick": 1 }),
        1_000,
        best_effort,
    )?;
    let second = sink.enqueue(
        "info",
        "fleet.tick",
        &serde_json::json!({ "tick": 2, "token": "ghp_secret123" }),
        2_000,
        best_effort,
    )?;
    assert!(matches!(
        (first, second),
        (
            bounded_observability_core::buffer::QueueDecision::Enqueue(_),
            bounded_observability_core::buffer::QueueDecision::Enqueue(_)
        )
    ));

    // Third best-effort event drops visibly without growing the queue.
    let third = sink.enqueue(
        "info",
        "fleet.tick",
        &serde_json::json!({ "tick": 3 }),
        3_000,
        best_effort,
    )?;
    assert_eq!(
        third,
        bounded_observability_core::buffer::QueueDecision::Dropped
    );
    assert_eq!(sink.len(), 2);
    assert_eq!(sink.dropped_count(), 1);

    // Mandatory evidence fails closed with BlockingFailure when saturated.
    let mandatory = sink.enqueue(
        "warn",
        "fleet.audit",
        &serde_json::json!({ "action": "force_clear" }),
        4_000,
        mandatory_class,
    )?;
    assert_eq!(
        mandatory,
        bounded_observability_core::buffer::QueueDecision::BlockingFailure
    );
    assert_eq!(sink.blocked_count(), 1);

    let drained = sink.drain_all();
    assert_eq!(drained.len(), 2);
    assert!(sink.is_empty());
    assert!(drained.iter().all(|line| !line.contains("ghp_secret123")));
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum NodePhase {
    Booting,
    Syncing { peers: u32 },
    Ready { generation: u64 },
}

#[test]
fn readiness_watch_delivers_latest_state_without_backpressure_and_notifies_async_readers()
-> Result<(), String> {
    let watch = super::super::ReadinessWatch::new(NodePhase::Booting);
    assert!(!watch.has_watchers());
    assert_eq!(watch.current(), NodePhase::Booting);

    let mut slow_observer = watch.watch();
    let mut fast_observer = watch.watch();
    assert!(watch.has_watchers());
    assert!(slow_observer.is_connected());

    // Publishing identical state is a no-op returning false.
    assert!(!watch.publish(NodePhase::Booting));

    // Rapid producer updates never block; slow_observer skips intermediate
    // states and observes only the latest state.
    assert!(watch.publish(NodePhase::Syncing { peers: 2 }));
    assert!(watch.publish(NodePhase::Syncing { peers: 4 }));
    assert!(watch.publish(NodePhase::Ready { generation: 7 }));

    assert!(slow_observer.update());
    assert_eq!(slow_observer.peek(), &NodePhase::Ready { generation: 7 });
    assert!(!slow_observer.update());
    assert_eq!(fast_observer.get(), NodePhase::Ready { generation: 7 });

    // Async updated() wakes on change and reports Disconnected once dropped.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    rt.block_on(async move {
        let mut async_obs = watch.watch();
        let next_watch = watch.clone();
        let handle = tokio::spawn(async move {
            next_watch.publish(NodePhase::Ready { generation: 8 });
        });
        let updated = async_obs
            .updated()
            .await
            .map_err(|error| format!("unexpected disconnect: {error}"))?;
        assert_eq!(updated, NodePhase::Ready { generation: 8 });
        handle.await.map_err(|error| error.to_string())?;

        drop(watch);
        let disconnected = async_obs.updated().await;
        assert!(disconnected.is_err());
        assert!(!async_obs.is_connected());
        Ok::<(), String>(())
    })
}
