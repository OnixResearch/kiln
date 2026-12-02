//! Cardinality-capped metric registry and OpenMetrics 1.0 text exposition.

mod expose;
mod intake;
mod model;
mod store;

pub use self::model::{MetricKind, MetricRecordError, MetricRecordOutcome};
pub use self::store::BoundedMetricRegistry;
