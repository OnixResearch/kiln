//! Deterministic OpenMetrics 1.0 text exposition for bounded metric registries.

impl super::store::BoundedMetricRegistry {
    /// Deterministic OpenMetrics 1.0 text exposition of all bounded series and
    /// overflow buckets.
    #[must_use]
    pub fn render_openmetrics(&self) -> String {
        let mut out = String::new();
        if write_openmetrics(&self.metrics, &mut out).is_err() {
            // `fmt::Write` for `String` is infallible in std.
        }
        out
    }
}

fn write_openmetrics(
    metrics: &std::collections::BTreeMap<String, super::model::MetricBucket>,
    out: &mut impl std::fmt::Write,
) -> std::fmt::Result {
    for (metric, bucket) in metrics {
        write_metric_bucket(metric, bucket, out)?;
    }
    out.write_str("# EOF\n")
}

fn write_metric_bucket(
    metric: &str,
    bucket: &super::model::MetricBucket,
    out: &mut impl std::fmt::Write,
) -> std::fmt::Result {
    writeln!(out, "# TYPE {metric} {}", bucket.kind.openmetrics_type())?;
    for point in bucket.series.values() {
        write_series_point(metric, bucket.kind, point, out)?;
    }
    if bucket.overflow_count > 0 {
        let overflow_label = super::super::policy::OVERFLOW_LABEL_VALUE;
        match bucket.kind {
            super::model::MetricKind::Counter => {
                writeln!(
                    out,
                    "{metric}{{series=\"{overflow_label}\"}} {}",
                    bucket.overflow_counter_total
                )?;
            }
            super::model::MetricKind::Gauge => {
                writeln!(
                    out,
                    "{metric}{{series=\"{overflow_label}\"}} {}",
                    bucket.overflow_gauge_value
                )?;
            }
        }
        writeln!(out, "# TYPE {metric}_overflow_total counter")?;
        writeln!(out, "{metric}_overflow_total {}", bucket.overflow_count)?;
    }
    Ok(())
}

fn write_series_point(
    metric: &str,
    kind: super::model::MetricKind,
    point: &super::model::MetricSeriesPoint,
    out: &mut impl std::fmt::Write,
) -> std::fmt::Result {
    write!(out, "{metric}")?;
    if !point.labels.is_empty() {
        out.write_char('{')?;
        for (idx, (key, val)) in point.labels.iter().enumerate() {
            if idx > 0 {
                out.write_char(',')?;
            }
            write!(out, "{key}=\"{}\"", escape_openmetrics_label(val))?;
        }
        out.write_char('}')?;
    }
    match kind {
        super::model::MetricKind::Counter => writeln!(out, " {}", point.counter_total),
        super::model::MetricKind::Gauge => writeln!(out, " {}", point.gauge_value),
    }
}

fn escape_openmetrics_label(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            other => escaped.push(other),
        }
    }
    escaped
}
