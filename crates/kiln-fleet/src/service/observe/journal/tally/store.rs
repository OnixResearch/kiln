//! Bounded metric registry state, series admission, and overflow folding.

// r[impl kiln.eco.infra.observability]
// r[impl kiln.eco.infra.observability.cardinality]
/// Cardinality-capped, secret-scrubbing metric registry backed by
/// `bounded-observability-core` series admission and coalescing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundedMetricRegistry {
    max_series_per_metric: u32,
    series_overflow: bounded_observability_core::policy::SeriesOverflow,
    pub(super) metrics: std::collections::BTreeMap<String, super::model::MetricBucket>,
}

impl Default for BoundedMetricRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BoundedMetricRegistry {
    /// Construct a registry with [`super::super::policy::MAX_SERIES_PER_METRIC`] (`1_024`) active series
    /// per metric and deterministic [`bounded_observability_core::policy::SeriesOverflow::Coalesce`]
    /// overflow folding.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_series_per_metric: super::super::policy::MAX_SERIES_PER_METRIC,
            series_overflow: bounded_observability_core::policy::SeriesOverflow::Coalesce,
            metrics: std::collections::BTreeMap::new(),
        }
    }

    /// Construct a registry with explicit series cap and overflow policy.
    ///
    /// # Errors
    /// Returns [`super::model::MetricRecordError::InvalidLimit`] when `max_series_per_metric == 0`.
    pub const fn try_with_limits(
        max_series_per_metric: u32,
        series_overflow: bounded_observability_core::policy::SeriesOverflow,
    ) -> Result<Self, super::model::MetricRecordError> {
        if max_series_per_metric == 0 {
            return Err(super::model::MetricRecordError::InvalidLimit);
        }
        Ok(Self {
            max_series_per_metric,
            series_overflow,
            metrics: std::collections::BTreeMap::new(),
        })
    }

    /// Record a monotonic counter increment through `bounded-observability-core`.
    ///
    /// # Errors
    /// Returns [`super::model::MetricRecordError`] if the metric name, labels, bounds, kind,
    /// or `SeriesOverflow::Deny` policy rejects the sample.
    pub fn record_counter(
        &mut self,
        metric: &str,
        delta: u64,
        labels: &[(&str, &str)],
    ) -> Result<super::model::MetricRecordOutcome, super::model::MetricRecordError> {
        self.record_sample(
            metric,
            bounded_observability_core::model::MetricValue::Counter(delta),
            labels,
        )
    }

    /// Record a signed gauge observation through `bounded-observability-core`.
    ///
    /// # Errors
    /// Returns [`super::model::MetricRecordError`] if the metric name, labels, bounds, kind,
    /// or `SeriesOverflow::Deny` policy rejects the sample.
    pub fn record_gauge(
        &mut self,
        metric: &str,
        value: i64,
        labels: &[(&str, &str)],
    ) -> Result<super::model::MetricRecordOutcome, super::model::MetricRecordError> {
        self.record_sample(
            metric,
            bounded_observability_core::model::MetricValue::Gauge(value),
            labels,
        )
    }

    /// Number of active tracked series for `metric` (bounded by `max_series_per_metric`).
    #[must_use]
    pub fn active_series_count(&self, metric: &str) -> u64 {
        self.metrics
            .get(metric)
            .map_or(0, |bucket| bucket.active_count)
    }

    /// Number of samples folded into [`super::super::policy::OVERFLOW_LABEL_VALUE`] for `metric`.
    #[must_use]
    pub fn overflow_count(&self, metric: &str) -> u64 {
        self.metrics
            .get(metric)
            .map_or(0, |bucket| bucket.overflow_count)
    }

    /// Accumulated counter value folded into the `__overflow__` bucket for `metric`.
    #[must_use]
    pub fn overflow_counter_total(&self, metric: &str) -> u64 {
        self.metrics
            .get(metric)
            .map_or(0, |bucket| bucket.overflow_counter_total)
    }

    pub(in crate::service::observe::journal) fn has_metric(&self, metric: &str) -> bool {
        self.metrics.contains_key(metric)
    }

    /// Export a one-shot snapshot of all counters, gauges, and histogram counts
    /// from an `iroh_metrics::Registry` into this bounded registry, preserving
    /// `MAX_SERIES_PER_METRIC` and `__overflow__` folding.
    ///
    /// # Errors
    /// Returns [`super::model::MetricRecordError`] if a metric name, label, bound, or
    /// `SeriesOverflow::Deny` cap rejects an exported sample.
    pub fn record_iroh_registry(
        &mut self,
        iroh_registry: &iroh_metrics::Registry,
    ) -> Result<super::super::relay::IrohMetricsExportSummary, super::model::MetricRecordError>
    {
        let mut bridge = super::super::relay::IrohMetricsBridge::new();
        bridge.sync_registry(iroh_registry, self)
    }

    fn record_sample(
        &mut self,
        metric: &str,
        value: bounded_observability_core::model::MetricValue,
        labels: &[(&str, &str)],
    ) -> Result<super::model::MetricRecordOutcome, super::model::MetricRecordError> {
        let kind = super::intake::validate_metric_sample(&self.metrics, metric, value, labels)?;
        let prepared = super::intake::prepare_metric_labels(labels)?;
        let identities = super::intake::derive_metric_identities(metric)?;
        let active_series = match self.metrics.get(metric) {
            Some(bucket) => bucket.series.keys().copied().collect::<Vec<_>>(),
            None => Vec::new(),
        };
        let policy = super::intake::SeriesPolicy {
            max_series_per_metric: self.max_series_per_metric,
            series_overflow: self.series_overflow,
            active_series,
        };
        let outcome =
            super::intake::evaluate_metric_sample(metric, value, prepared, identities, policy)?;
        let bucket =
            self.metrics
                .entry(metric.to_owned())
                .or_insert_with(|| super::model::MetricBucket {
                    kind,
                    series: std::collections::BTreeMap::new(),
                    active_count: 0,
                    overflow_series_identity: None,
                    overflow_count: 0,
                    overflow_counter_total: 0,
                    overflow_gauge_value: 0,
                });
        apply_metric_outcome(bucket, value, outcome)
    }
}

fn record_admitted_point(
    bucket: &mut super::model::MetricBucket,
    value: bounded_observability_core::model::MetricValue,
    envelope: &bounded_observability_core::model::SafeEnvelope,
) -> super::model::MetricRecordOutcome {
    let series_identity = envelope.series_identity();
    let redacted_count = envelope.redacted_field_count();
    let safe_labels = envelope
        .fields()
        .iter()
        .filter_map(|field| match field.value() {
            bounded_observability_core::model::SafeValue::Text(text) => {
                Some((field.name().to_owned(), text.clone()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let is_new_series = !bucket.series.contains_key(&series_identity);
    let entry =
        bucket
            .series
            .entry(series_identity)
            .or_insert_with(|| super::model::MetricSeriesPoint {
                labels: safe_labels,
                counter_total: 0,
                gauge_value: 0,
            });
    if is_new_series {
        bucket.active_count = bucket.active_count.saturating_add(1);
    }
    match value {
        bounded_observability_core::model::MetricValue::Counter(delta) => {
            entry.counter_total = entry.counter_total.saturating_add(delta);
        }
        bounded_observability_core::model::MetricValue::Gauge(gauge) => {
            entry.gauge_value = gauge;
        }
    }
    super::model::MetricRecordOutcome::Admitted {
        series_identity,
        redacted_count,
    }
}

fn record_coalesced_point(
    bucket: &mut super::model::MetricBucket,
    value: bounded_observability_core::model::MetricValue,
    envelope: &bounded_observability_core::model::SafeEnvelope,
) -> super::model::MetricRecordOutcome {
    let overflow_series_identity = envelope.series_identity();
    let redacted_count = envelope.redacted_field_count();
    bucket.overflow_series_identity = Some(overflow_series_identity);
    bucket.overflow_count = bucket.overflow_count.saturating_add(1);
    match value {
        bounded_observability_core::model::MetricValue::Counter(delta) => {
            bucket.overflow_counter_total = bucket.overflow_counter_total.saturating_add(delta);
        }
        bounded_observability_core::model::MetricValue::Gauge(gauge) => {
            bucket.overflow_gauge_value = gauge;
        }
    }
    super::model::MetricRecordOutcome::CoalescedOverflow {
        overflow_series_identity,
        redacted_count,
    }
}

fn apply_metric_outcome(
    bucket: &mut super::model::MetricBucket,
    value: bounded_observability_core::model::MetricValue,
    outcome: bounded_observability_core::admit::AdmissionOutcome,
) -> Result<super::model::MetricRecordOutcome, super::model::MetricRecordError> {
    match outcome {
        bounded_observability_core::admit::AdmissionOutcome::Admitted { envelope, .. } => {
            Ok(record_admitted_point(bucket, value, &envelope))
        }
        bounded_observability_core::admit::AdmissionOutcome::Coalesced { envelope, .. } => {
            Ok(record_coalesced_point(bucket, value, &envelope))
        }
        bounded_observability_core::admit::AdmissionOutcome::SampledOut { .. } => {
            Err(super::model::MetricRecordError::AdmissionRejected)
        }
    }
}
