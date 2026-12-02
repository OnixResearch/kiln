//! Unit tests for bounded metric registry cardinality caps and `iroh-metrics` bridging.

// r[verify kiln.eco.infra.observability.cardinality]
#[test]
fn metric_registry_caps_active_series_and_folds_excess_into_overflow()
-> Result<(), super::super::MetricRecordError> {
    let mut registry = super::super::BoundedMetricRegistry::new();
    for idx in 0..1_500_u32 {
        let repo = format!("OnixResearch/repo-{idx}");
        let outcome =
            registry.record_counter("kiln_fleet_claims_total", 1, &[("repo", repo.as_str())])?;
        if idx < super::super::MAX_SERIES_PER_METRIC {
            assert!(matches!(
                outcome,
                super::super::MetricRecordOutcome::Admitted { .. }
            ));
        } else {
            assert!(matches!(
                outcome,
                super::super::MetricRecordOutcome::CoalescedOverflow { .. }
            ));
        }
    }

    assert_eq!(
        registry.active_series_count("kiln_fleet_claims_total"),
        u64::from(super::super::MAX_SERIES_PER_METRIC)
    );
    assert_eq!(registry.overflow_count("kiln_fleet_claims_total"), 476);
    assert_eq!(
        registry.overflow_counter_total("kiln_fleet_claims_total"),
        476
    );

    // Existing series still updates in place without overflowing.
    let existing = registry.record_counter(
        "kiln_fleet_claims_total",
        2,
        &[("repo", "OnixResearch/repo-0")],
    )?;
    assert!(matches!(
        existing,
        super::super::MetricRecordOutcome::Admitted { .. }
    ));
    assert_eq!(registry.overflow_count("kiln_fleet_claims_total"), 476);

    let rendered = registry.render_openmetrics();
    assert!(rendered.contains("# TYPE kiln_fleet_claims_total counter"));
    assert!(rendered.contains("kiln_fleet_claims_total{series=\"__overflow__\"} 476"));
    assert!(rendered.contains("kiln_fleet_claims_total_overflow_total 476"));
    assert!(rendered.ends_with("# EOF\n"));
    Ok(())
}

#[test]
fn metric_registry_rejects_bad_inputs_kind_mismatch_and_denies_when_configured()
-> Result<(), super::super::MetricRecordError> {
    assert_eq!(
        super::super::BoundedMetricRegistry::try_with_limits(
            0,
            bounded_observability_core::policy::SeriesOverflow::Coalesce,
        ),
        Err(super::super::MetricRecordError::InvalidLimit)
    );

    let mut deny_reg = super::super::BoundedMetricRegistry::try_with_limits(
        2,
        bounded_observability_core::policy::SeriesOverflow::Deny,
    )?;
    let _first = deny_reg.record_gauge("kiln_active_agents", 3, &[("host", "aspen1")])?;
    let _second = deny_reg.record_gauge("kiln_active_agents", 4, &[("host", "aspen3")])?;
    assert_eq!(
        deny_reg.record_gauge("kiln_active_agents", 5, &[("host", "britton-desktop")]),
        Err(super::super::MetricRecordError::CardinalityDenied)
    );
    assert_eq!(
        deny_reg.record_counter("kiln_active_agents", 1, &[("host", "aspen1")]),
        Err(super::super::MetricRecordError::KindMismatch)
    );
    assert_eq!(
        deny_reg.record_counter("bad metric name!", 1, &[]),
        Err(super::super::MetricRecordError::InvalidMetricName)
    );
    assert_eq!(
        deny_reg.record_counter("ok_metric", 1, &[("host", "a"), ("host", "b")]),
        Err(super::super::MetricRecordError::DuplicateLabel)
    );

    let max_label_len = usize::try_from(super::super::MAX_LABEL_VALUE_BYTES)
        .map_err(|_| super::super::MetricRecordError::InvalidLimit)?;
    let oversized_label = "x".repeat(max_label_len.saturating_add(1));
    assert_eq!(
        deny_reg.record_counter("ok_metric", 1, &[("repo", oversized_label.as_str())]),
        Err(super::super::MetricRecordError::LabelOverBound)
    );

    // Sensitive label is redacted by bounded-observability-core and never appears in output.
    let secret_outcome = deny_reg.record_counter(
        "kiln_auth_events_total",
        1,
        &[
            ("host", "aspen1"),
            ("authorization", "Bearer ghp_secret123"),
        ],
    )?;
    assert!(matches!(
        secret_outcome,
        super::super::MetricRecordOutcome::Admitted {
            redacted_count: 1,
            ..
        }
    ));
    let rendered = deny_reg.render_openmetrics();
    assert!(!rendered.contains("ghp_secret123"));
    assert!(!rendered.contains("authorization"));
    Ok(())
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, iroh_metrics::EncodeLabelSet)]
struct SamplePeerLabels {
    peer: String,
}

#[derive(Debug, Default, iroh_metrics::MetricsGroup)]
#[metrics(name = "kiln_iroh_test")]
struct SampleIrohTransportMetrics {
    #[metrics(help = "Total packets relayed")]
    packets_relayed: iroh_metrics::Counter,
    #[metrics(help = "Connected peers gauge")]
    active_peers: iroh_metrics::Gauge,
    #[metrics(help = "Per-peer requests")]
    peer_requests: iroh_metrics::Family<SamplePeerLabels, iroh_metrics::Counter>,
}

#[test]
fn iroh_metrics_registry_exports_counters_gauges_and_deltas_into_bounded_registry()
-> Result<(), super::super::MetricRecordError> {
    let metrics = std::sync::Arc::new(SampleIrohTransportMetrics::default());
    metrics.packets_relayed.inc_by(5);
    metrics.active_peers.set(3);
    metrics
        .peer_requests
        .get_or_create(&SamplePeerLabels {
            peer: "aspen1".into(),
        })
        .inc_by(2);

    let mut iroh_reg = iroh_metrics::Registry::default();
    iroh_reg.register(
        std::sync::Arc::clone(&metrics) as std::sync::Arc<dyn iroh_metrics::MetricsGroup>
    );

    let mut bounded = super::super::BoundedMetricRegistry::new();
    let mut bridge = super::super::IrohMetricsBridge::new();

    let first = bridge.sync_registry(&iroh_reg, &mut bounded)?;
    assert_eq!(first.exported_series, 3);
    assert_eq!(first.overflow_series, 0);

    // Second scrape after incrementing by 4 more packets (total = 9) must
    // record only the delta (+4), not double-count the prior 5.
    metrics.packets_relayed.inc_by(4);
    metrics.active_peers.set(2);
    let second = bridge.sync_registry(&iroh_reg, &mut bounded)?;
    assert_eq!(second.overflow_series, 0);

    let rendered = bounded.render_openmetrics();
    assert!(rendered.contains("kiln_iroh_test_packets_relayed 9"));
    assert!(rendered.contains("kiln_iroh_test_active_peers 2"));
    assert!(rendered.contains("kiln_iroh_test_peer_requests{peer=\"aspen1\"} 2"));

    // One-shot helper also projects cleanly into a fresh registry.
    let mut one_shot = super::super::BoundedMetricRegistry::new();
    let one_shot_summary = one_shot.record_iroh_registry(&iroh_reg)?;
    assert_eq!(one_shot_summary.exported_series, 3);
    assert!(
        one_shot
            .render_openmetrics()
            .contains("kiln_iroh_test_packets_relayed 9")
    );
    Ok(())
}

#[test]
fn iroh_metrics_export_folds_excess_cardinality_into_overflow_and_denies_when_configured()
-> Result<(), super::super::MetricRecordError> {
    let metrics = std::sync::Arc::new(SampleIrohTransportMetrics::default());
    let total_peers = super::super::MAX_SERIES_PER_METRIC.saturating_add(50);
    for idx in 0..total_peers {
        metrics
            .peer_requests
            .get_or_create(&SamplePeerLabels {
                peer: format!("node-{idx}"),
            })
            .inc();
    }

    let mut iroh_reg = iroh_metrics::Registry::default();
    iroh_reg.register(
        std::sync::Arc::clone(&metrics) as std::sync::Arc<dyn iroh_metrics::MetricsGroup>
    );

    // Coalescing registry caps active series at MAX_SERIES_PER_METRIC and folds 50 into __overflow__.
    let mut coalescing = super::super::BoundedMetricRegistry::new();
    let summary = coalescing.record_iroh_registry(&iroh_reg)?;
    assert_eq!(
        coalescing.active_series_count("kiln_iroh_test_peer_requests"),
        u64::from(super::super::MAX_SERIES_PER_METRIC)
    );
    assert_eq!(
        coalescing.overflow_count("kiln_iroh_test_peer_requests"),
        50
    );
    assert_eq!(
        coalescing.overflow_counter_total("kiln_iroh_test_peer_requests"),
        50
    );
    assert_eq!(summary.overflow_series, 50);

    let rendered = coalescing.render_openmetrics();
    assert!(rendered.contains("kiln_iroh_test_peer_requests{series=\"__overflow__\"} 50"));
    assert!(rendered.contains("kiln_iroh_test_peer_requests_overflow_total 50"));

    // Strict SeriesOverflow::Deny registry refuses excess iroh-metrics cardinality fail-closed.
    let mut denying = super::super::BoundedMetricRegistry::try_with_limits(
        8,
        bounded_observability_core::policy::SeriesOverflow::Deny,
    )?;
    assert_eq!(
        denying.record_iroh_registry(&iroh_reg),
        Err(super::super::MetricRecordError::CardinalityDenied)
    );
    Ok(())
}
