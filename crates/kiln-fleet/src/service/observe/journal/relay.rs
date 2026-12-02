//! Incremental `iroh_metrics::Registry` exporter into [`super::tally::BoundedMetricRegistry`].

/// Summary returned after exporting an `iroh_metrics::Registry` into
/// [`super::tally::BoundedMetricRegistry`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IrohMetricsExportSummary {
    pub exported_series: usize,
    pub overflow_series: usize,
}

type CounterSeriesKey = Vec<(String, String)>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct BridgeCounterTracker {
    series_totals: std::collections::BTreeMap<CounterSeriesKey, u64>,
    overflow_total: u64,
    has_recorded_overflow: bool,
}

impl BridgeCounterTracker {
    const fn new() -> Self {
        Self {
            series_totals: std::collections::BTreeMap::new(),
            overflow_total: 0,
            has_recorded_overflow: false,
        }
    }
}

struct TrackedCounterSample<'a> {
    metric_name: &'a str,
    labels: &'a [(String, String)],
    label_refs: &'a [(&'a str, &'a str)],
    current_total: u64,
}

struct OverflowScrapeState {
    sums: std::collections::BTreeMap<String, u64>,
    first_overflow: std::collections::BTreeMap<String, bool>,
}

impl OverflowScrapeState {
    const fn new() -> Self {
        Self {
            sums: std::collections::BTreeMap::new(),
            first_overflow: std::collections::BTreeMap::new(),
        }
    }
}

/// Stateful incremental exporter projecting `iroh_metrics::Registry` counters
/// and gauges into [`super::tally::BoundedMetricRegistry`] without double-counting monotonic
/// counters across scrapes, while keeping internal delta state bounded by
/// [`super::policy::MAX_SERIES_PER_METRIC`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrohMetricsBridge {
    max_tracked_series_per_metric: u32,
    last_counters: std::collections::BTreeMap<String, BridgeCounterTracker>,
}

impl Default for IrohMetricsBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl IrohMetricsBridge {
    /// Construct a bridge bounded to [`super::policy::MAX_SERIES_PER_METRIC`] tracked counter
    /// series per metric name.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_tracked_series_per_metric: super::policy::MAX_SERIES_PER_METRIC,
            last_counters: std::collections::BTreeMap::new(),
        }
    }

    /// Construct a bridge with an explicit per-metric counter delta cap.
    ///
    /// # Errors
    /// Returns [`super::tally::MetricRecordError::InvalidLimit`] when `max_tracked_series_per_metric == 0`.
    pub const fn try_with_max_tracked_series(
        max_tracked_series_per_metric: u32,
    ) -> Result<Self, super::tally::MetricRecordError> {
        if max_tracked_series_per_metric == 0 {
            return Err(super::tally::MetricRecordError::InvalidLimit);
        }
        Ok(Self {
            max_tracked_series_per_metric,
            last_counters: std::collections::BTreeMap::new(),
        })
    }

    /// Export all metrics currently registered in `iroh_registry` into `target`,
    /// preserving `target`'s series cap and `__overflow__` folding.
    ///
    /// # Errors
    /// Returns [`super::tally::MetricRecordError`] if schema/value alignment fails or `target`
    /// rejects an exported metric under its bounds or overflow policy.
    pub fn sync_registry(
        &mut self,
        iroh_registry: &iroh_metrics::Registry,
        target: &mut super::tally::BoundedMetricRegistry,
    ) -> Result<IrohMetricsExportSummary, super::tally::MetricRecordError> {
        let mut schema = iroh_metrics::encoding::Schema::new_without_help();
        let mut values = iroh_metrics::encoding::Values { items: Vec::new() };
        iroh_registry.encode_schema(Some(&mut schema), &mut values);
        if schema.items.len() != values.items.len() {
            return Err(super::tally::MetricRecordError::AdmissionRejected);
        }

        let mut summary = IrohMetricsExportSummary {
            exported_series: 0,
            overflow_series: 0,
        };
        let mut overflow = OverflowScrapeState::new();

        for (item, value) in schema.items.iter().zip(values.items.iter()) {
            let outcome = self.sync_metric_item(item, value, target, &mut overflow)?;
            record_export_outcome(&mut summary, outcome);
        }

        self.flush_overflow_sums(overflow.sums, target, &mut summary)?;
        Ok(summary)
    }

    fn sync_metric_item(
        &mut self,
        item: &iroh_metrics::encoding::ItemSchema,
        value: &iroh_metrics::MetricValue,
        target: &mut super::tally::BoundedMetricRegistry,
        overflow: &mut OverflowScrapeState,
    ) -> Result<Option<super::tally::MetricRecordOutcome>, super::tally::MetricRecordError> {
        let metric_name = normalize_iroh_metric_name(&item.prefixed_name());
        let label_refs: Vec<(&str, &str)> = item
            .labels
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        match value {
            iroh_metrics::MetricValue::Counter(total) => {
                let sample = TrackedCounterSample {
                    metric_name: &metric_name,
                    labels: &item.labels,
                    label_refs: &label_refs,
                    current_total: *total,
                };
                self.record_tracked_counter(&sample, target, overflow)
            }
            iroh_metrics::MetricValue::Gauge(gauge) => target
                .record_gauge(&metric_name, *gauge, &label_refs)
                .map(Some),
            iroh_metrics::MetricValue::Histogram { count, .. } => {
                let count_name = format!("{metric_name}_count");
                let sample = TrackedCounterSample {
                    metric_name: &count_name,
                    labels: &item.labels,
                    label_refs: &label_refs,
                    current_total: *count,
                };
                self.record_tracked_counter(&sample, target, overflow)
            }
            _ => Ok(None),
        }
    }

    fn flush_overflow_sums(
        &mut self,
        scrape_overflow_sums: std::collections::BTreeMap<String, u64>,
        target: &mut super::tally::BoundedMetricRegistry,
        summary: &mut IrohMetricsExportSummary,
    ) -> Result<(), super::tally::MetricRecordError> {
        for (metric_name, observed_overflow_sum) in scrape_overflow_sums {
            let tracker = self
                .last_counters
                .entry(metric_name.clone())
                .or_insert_with(BridgeCounterTracker::new);
            if tracker.has_recorded_overflow {
                let delta = observed_overflow_sum.saturating_sub(tracker.overflow_total);
                tracker.overflow_total = observed_overflow_sum;
                if delta > 0 {
                    let outcome = target.record_counter(
                        &metric_name,
                        delta,
                        &[("series", super::policy::OVERFLOW_LABEL_VALUE)],
                    )?;
                    record_export_outcome(summary, Some(outcome));
                }
            } else {
                tracker.overflow_total = observed_overflow_sum;
                tracker.has_recorded_overflow = true;
            }
        }
        Ok(())
    }

    fn record_tracked_counter(
        &mut self,
        sample: &TrackedCounterSample<'_>,
        target: &mut super::tally::BoundedMetricRegistry,
        overflow: &mut OverflowScrapeState,
    ) -> Result<Option<super::tally::MetricRecordOutcome>, super::tally::MetricRecordError> {
        let max_tracked = self.max_tracked_series_per_metric;
        let tracker = self
            .last_counters
            .entry(sample.metric_name.to_owned())
            .or_insert_with(BridgeCounterTracker::new);
        let key: CounterSeriesKey = sample.labels.to_vec();

        if let Some(prev) = tracker.series_totals.get_mut(&key) {
            let delta = if sample.current_total >= *prev {
                sample.current_total.saturating_sub(*prev)
            } else {
                sample.current_total
            };
            *prev = sample.current_total;
            if delta == 0 && target.has_metric(sample.metric_name) {
                return Ok(None);
            }
            return target
                .record_counter(sample.metric_name, delta, sample.label_refs)
                .map(Some);
        }

        if u32::try_from(tracker.series_totals.len()).is_ok_and(|count| count < max_tracked) {
            tracker.series_totals.insert(key, sample.current_total);
            return target
                .record_counter(sample.metric_name, sample.current_total, sample.label_refs)
                .map(Some);
        }

        // Excess series beyond the bridge's cardinality cap: accumulate the
        // scrape's aggregate overflow sum without growing `series_totals`.
        let sum_entry = overflow
            .sums
            .entry(sample.metric_name.to_owned())
            .or_insert(0);
        *sum_entry = sum_entry.saturating_add(sample.current_total);

        let is_first_overflow = *overflow
            .first_overflow
            .entry(sample.metric_name.to_owned())
            .or_insert(!tracker.has_recorded_overflow);
        if is_first_overflow {
            target
                .record_counter(sample.metric_name, sample.current_total, sample.label_refs)
                .map(Some)
        } else {
            Ok(None)
        }
    }
}

fn record_export_outcome(
    summary: &mut IrohMetricsExportSummary,
    outcome: Option<super::tally::MetricRecordOutcome>,
) {
    match outcome {
        Some(super::tally::MetricRecordOutcome::Admitted { .. }) => {
            summary.exported_series = summary.exported_series.saturating_add(1);
        }
        Some(super::tally::MetricRecordOutcome::CoalescedOverflow { .. }) => {
            summary.overflow_series = summary.overflow_series.saturating_add(1);
        }
        None => {}
    }
}

fn normalize_iroh_metric_name(raw: &str) -> String {
    raw.chars()
        .map(|ch| if ch == '-' { '_' } else { ch })
        .collect()
}
